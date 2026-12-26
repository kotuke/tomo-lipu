//! Чтение RTF.
//!
//! Файл это поток команд `\b`, `\par` и вложенных групп `{…}`: группа запоминает оформление и
//! возвращает его на выходе. Незнакомую группу, помеченную `\*`, по правилам пропускают целиком.

use std::collections::{BTreeMap, HashMap};

use rune::Block;
use shelf::cfb::decode;
use shelf::tr;

use crate::draft::{Draft, Look, Numbers, block_of_style, field_link, text_color};
use crate::face::{Align, Face};
use crate::old::{Column, Grid, Row};
use crate::text::Text;

/// Глубже группы не вкладывают, а испорченный файл мог бы занять всю память.
const DEEPEST: usize = 2_000;

pub fn is(bytes: &[u8]) -> bool {
    bytes.trim_ascii_start().starts_with(b"{\\rtf")
}

/// Куда идёт текст группы.
#[derive(Clone, Copy, PartialEq)]
enum To {
    Body,
    Skip,
    Fonts,
    Colors,
    Styles,
    Lists,
    Overrides,
    /// Команда поля.
    Command,
    /// Колонтитул: сам он не нужен, но о непустом надо сказать.
    Edge,
    /// Описание пункта в старых файлах: `{\*\pn\pnlvlblt …}`.
    Point,
}

#[derive(Clone)]
struct State {
    to: To,
    look: Look,
    color: usize,
    font: i32,
    /// Сколько знаков замены идёт после `\u`.
    spare: usize,
    link: Option<String>,
    deleted: bool,
    /// Номер в таблице, которую сейчас читаем: шрифта или стиля.
    entry: i32,
}

/// Свойства абзаца: живут до `\pard`, а не до конца группы.
#[derive(Clone, Default)]
struct Para {
    style: i32,
    list: i32,
    level: u8,
    outline: Option<u8>,
    in_table: bool,
    align: Option<Align>,
    border: bool,
    point: Option<Block>,
    start: u32,
}

#[derive(Default, Clone)]
struct Font {
    page: Option<u16>,
    name: String,
}

#[derive(Default)]
struct Style {
    name: String,
    outline: Option<u8>,
    base: Option<i32>,
    align: Option<Align>,
    font: Option<i32>,
    size: Option<u16>,
}

/// Уровень списка: `None` без знака, `Some(None)` точка, `Some(Some(n))` счёт с `n`.
type Level = Option<Option<u32>>;

struct Reader {
    at: State,
    stack: Vec<State>,
    para: Para,
    page: u16,
    /// Шрифт документа по умолчанию: от него зависит и кодировка.
    font: i32,
    fonts: HashMap<i32, Font>,
    colors: Vec<Option<u32>>,
    channels: [Option<u8>; 3],
    styles: BTreeMap<i32, Style>,
    lists: HashMap<i32, Vec<Level>>,
    list: Vec<Level>,
    list_id: i32,
    overrides: HashMap<i32, i32>,
    numbers: Numbers<i32>,
    /// Байты в кодировке шрифта: у восточных языков буква занимает два.
    bytes: Vec<u8>,
    /// Знаки замены, которые ещё надо пропустить.
    left: usize,
    /// Первая половина пары `\u`.
    high: Option<u16>,
    command: String,
    pieces: Vec<(String, Look, Option<String>)>,
    grid: Grid,
    row: Row,
    column: Column,
    left_edge: i32,
    edge: bool,
    draft: Draft,
}

pub fn read(bytes: &[u8]) -> Result<Vec<shelf::Imported<Text>>, String> {
    if !is(bytes) {
        return Err(tr!("The file isn’t an RTF document.").into());
    }
    let mut r = Reader {
        at: State { to: To::Body, look: Look::default(), color: 0, font: -1, spare: 1, link: None, deleted: false, entry: 0 },
        stack: Vec::new(),
        para: Para::default(),
        page: 1252,
        font: -1,
        fonts: HashMap::new(),
        colors: Vec::new(),
        channels: [None; 3],
        styles: BTreeMap::new(),
        lists: HashMap::new(),
        list: Vec::new(),
        list_id: 0,
        overrides: HashMap::new(),
        numbers: Numbers::default(),
        bytes: Vec::new(),
        left: 0,
        high: None,
        command: String::new(),
        pieces: Vec::new(),
        grid: Grid::default(),
        row: Row::default(),
        column: Column::default(),
        left_edge: 0,
        edge: false,
        draft: Draft::default(),
    };
    r.run(bytes.trim_ascii_start());
    r.flush();
    if !r.pieces.is_empty() {
        r.end_paragraph();
    }
    r.grid.finish(&mut r.draft);
    if r.grid.too_large {
        return Err(tr!("The file is too large.").into());
    }
    Ok(r.draft.trimmed().finish())
}

fn alignment(word: &str) -> Option<Align> {
    match word {
        "ql" => Some(Align::Start),
        "qr" => Some(Align::End),
        "qc" => Some(Align::Center),
        "qj" | "qd" => Some(Align::Justify),
        _ => None,
    }
}

fn size(n: i32) -> Option<u16> {
    u16::try_from(n).ok().filter(|n| (1..=3276).contains(n))
}

impl Reader {
    fn run(&mut self, src: &[u8]) {
        let mut i = 0;
        while let Some(b) = src.get(i) {
            if self.grid.too_large {
                return;
            }
            i += 1;
            match b {
                b'{' => {
                    self.flush();
                    if self.stack.len() >= DEEPEST {
                        return;
                    }
                    self.stack.push(self.at.clone());
                    self.left = 0;
                }
                b'}' => {
                    self.flush();
                    self.close();
                    match self.stack.pop() {
                        Some(s) => self.at = s,
                        None => return,
                    }
                    if self.stack.is_empty() {
                        return;
                    }
                    self.left = 0;
                }
                b'\r' | b'\n' => {}
                b'\\' => i = self.control(src, i),
                b => self.byte(*b),
            }
        }
    }

    /// Команда после `\`. Отдаёт место за ней.
    fn control(&mut self, src: &[u8], i: usize) -> usize {
        let Some(&first) = src.get(i) else { return i };
        if !first.is_ascii_alphabetic() {
            match first {
                b'\'' => {
                    let hex = src.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
                    if let Some(b) = hex {
                        self.byte(b);
                    }
                    return i + 3;
                }
                b'\\' | b'{' | b'}' => self.byte(first),
                b'~' => self.text("\u{a0}"),
                b'_' => self.text("\u{2011}"),
                b'-' => self.text("\u{ad}"),
                b'\r' | b'\n' => self.word("par", None),
                b'*' => {
                    // Незнакомое имя за звёздочкой значит, что группу пропускают.
                    const KNOWN: [&[u8]; 9] = [
                        b"\\fldinst",
                        b"\\listtable",
                        b"\\listoverridetable",
                        b"\\pn",
                        b"\\shppict",
                        b"\\annotation",
                        b"\\cs",
                        b"\\ts",
                        b"\\tx",
                    ];
                    let rest = src[i + 1..].trim_ascii_start();
                    let name = 1 + rest.iter().skip(1).take_while(|b| b.is_ascii_alphabetic()).count();
                    if !rest.get(..name).is_some_and(|n| KNOWN.contains(&n)) {
                        self.at.to = To::Skip;
                    }
                }
                _ => {}
            }
            return i + 1;
        }
        let end = i + src[i..].iter().take_while(|b| b.is_ascii_alphabetic()).count();
        let sign = usize::from(src.get(end) == Some(&b'-'));
        let digits = src[(end + sign).min(src.len())..].iter().take_while(|b| b.is_ascii_digit()).count();
        let mut to = end;
        let mut value = None;
        if digits > 0 {
            to = end + sign + digits;
            value = std::str::from_utf8(&src[end..to])
                .ok()
                .and_then(|n| n.parse::<i64>().ok())
                .map(|n| n.clamp(-(1 << 31), (1 << 31) - 1) as i32);
        }
        if src.get(to) == Some(&b' ') {
            to += 1;
        }
        let word = std::str::from_utf8(&src[i..end]).unwrap_or_default();
        if word == "bin" {
            return to.saturating_add(value.unwrap_or(0).max(0) as usize).min(src.len());
        }
        if self.left > 0 && word != "u" {
            // Знаком замены бывает и команда, например `\endash`.
            self.left -= 1;
            return to;
        }
        self.word(word, value);
        to
    }

    fn byte(&mut self, b: u8) {
        if self.left > 0 {
            self.left -= 1;
        } else {
            self.bytes.push(b);
        }
    }

    /// Отдаёт накопленные байты текстом. Перед любой сменой оформления.
    fn flush(&mut self) {
        if self.bytes.is_empty() {
            return;
        }
        let bytes = std::mem::take(&mut self.bytes);
        let page = self.fonts.get(&self.at.font).and_then(|f| f.page).unwrap_or(self.page);
        // Имена в таблицах записаны кодировкой своего шрифта, но при разборе его номер уже известен.
        let page = if self.at.to == To::Fonts { self.fonts.get(&self.at.entry).and_then(|f| f.page).unwrap_or(self.page) } else { page };
        let text = decode(page, &bytes);
        self.put(&text);
    }

    fn text(&mut self, s: &str) {
        if self.left > 0 {
            self.left -= 1;
            return;
        }
        self.flush();
        self.put(s);
    }

    fn put(&mut self, s: &str) {
        self.high = None;
        match self.at.to {
            To::Body => {
                if self.at.look.hidden == Some(true) || self.at.deleted {
                    return;
                }
                let mut look = self.at.look.clone();
                look.color = Some(self.color(self.at.color).and_then(text_color));
                match self.pieces.last_mut() {
                    Some((t, l, link)) if *l == look && *link == self.at.link => t.push_str(s),
                    _ => self.pieces.push((s.to_owned(), look, self.at.link.clone())),
                }
            }
            To::Fonts => {
                let f = self.fonts.entry(self.at.entry).or_default();
                f.name.push_str(s.trim_end_matches(';'));
            }
            To::Colors => {
                for _ in s.matches(';') {
                    let rgb = self.channels.iter().fold(0, |n, c| n << 8 | u32::from(c.unwrap_or(0)));
                    self.colors.push(self.channels.iter().any(Option::is_some).then_some(rgb));
                    self.channels = [None; 3];
                }
            }
            To::Styles => {
                let st = self.styles.entry(self.at.entry).or_default();
                st.name.push_str(s.split(';').next().unwrap_or_default());
            }
            To::Command => self.command.push_str(s),
            To::Edge => self.edge |= s.contains(char::is_alphanumeric),
            To::Skip | To::Lists | To::Overrides | To::Point => {}
        }
    }

    /// Группа закрылась: дописываем то, что в ней описали.
    fn close(&mut self) {
        let outer = self.stack.last().map(|s| s.to);
        match self.at.to {
            To::Fonts if outer != Some(To::Fonts) => {
                self.draft.styles.set(Block::Paragraph, self.font_name(self.font), None);
            }
            To::Styles if outer != Some(To::Styles) => {
                for (&id, style) in &self.styles {
                    let block = if id == 0 {
                        Block::Paragraph
                    } else if id > 0
                        && let Some(b) = block_of_style(&style.name)
                    {
                        b
                    } else {
                        continue;
                    };
                    let (look, _) = self.style(id);
                    self.draft.styles.set(block, look.font, look.size);
                }
            }
            To::Edge if outer != Some(To::Edge) && std::mem::take(&mut self.edge) => {
                self.draft.lost.add("header or footer was left out.", "headers or footers were left out.", 1);
            }
            To::Lists if self.list_id != 0 => {
                let levels = std::mem::take(&mut self.list);
                self.lists.insert(std::mem::take(&mut self.list_id), levels);
            }
            _ => {}
        }
    }

    fn word(&mut self, word: &str, value: Option<i32>) {
        self.flush();
        let on = value != Some(0);
        let n = value.unwrap_or(0);
        match self.at.to {
            To::Skip => {
                if word == "shptxt" {
                    self.draft.lost.add("text box was left out.", "text boxes were left out.", 1);
                }
                return;
            }
            To::Fonts => match word {
                "f" => self.at.entry = n,
                "fcharset" => self.fonts.entry(self.at.entry).or_default().page = page_of_charset(n),
                "cpg" => self.fonts.entry(self.at.entry).or_default().page = u16::try_from(n).ok(),
                "falt" | "panose" | "fname" | "fontemb" => self.at.to = To::Skip,
                _ => {}
            },
            To::Colors => {
                let i = ["red", "green", "blue"].iter().position(|c| *c == word);
                if let Some(i) = i {
                    self.channels[i] = Some(n.clamp(0, 255) as u8);
                }
            }
            To::Styles => match word {
                "s" => self.at.entry = n,
                // Стили букв и таблиц нумеруются отдельно.
                "cs" | "ds" | "ts" => self.at.entry = -1 - n,
                "outlinelevel" => self.styles.entry(self.at.entry).or_default().outline = u8::try_from(n).ok(),
                "f" => self.styles.entry(self.at.entry).or_default().font = Some(n),
                "fs" => self.styles.entry(self.at.entry).or_default().size = size(n),
                "ql" | "qr" | "qc" | "qj" | "qd" => self.styles.entry(self.at.entry).or_default().align = alignment(word),
                "sbasedon" => self.styles.entry(self.at.entry).or_default().base = Some(n),
                _ => {}
            },
            To::Lists => match word {
                "listlevel" => self.list.push(Some(Some(1))),
                "levelnfc" | "levelnfcn" => {
                    if let Some(l) = self.list.last_mut() {
                        *l = match n {
                            23 => Some(None),
                            255 => None,
                            _ => Some(Some(1)),
                        };
                    }
                }
                "levelstartat" => {
                    if let Some(Some(Some(start))) = self.list.last_mut() {
                        *start = n.max(0) as u32;
                    }
                }
                "listid" => self.list_id = n,
                "leveltext" | "levelnumbers" | "listname" => self.at.to = To::Skip,
                _ => {}
            },
            To::Overrides => match word {
                "listid" => self.list_id = n,
                "ls" => {
                    self.overrides.insert(n, std::mem::take(&mut self.list_id));
                }
                _ => {}
            },
            To::Point => match word {
                "pnlvlblt" => self.para.point = Some(Block::Bullet(0)),
                "pnlvlbody" | "pnlvl" => self.para.point = Some(Block::Numbered(0)),
                "pnlvlcont" => self.para.point = None,
                "pnstart" => self.para.start = n.max(0) as u32,
                "pntxta" | "pntxtb" => self.at.to = To::Skip,
                _ => {}
            },
            To::Body | To::Edge | To::Command => self.body(word, value, on, n),
        }
        if let Some(to) = destination(word) {
            self.enter(word, to);
        }
        if word == "u" {
            self.unicode(n);
        } else if let Some(c) = symbol(word) {
            self.put(c);
        }
    }

    fn enter(&mut self, word: &str, to: To) {
        // Внутри служебной группы своих целей не бывает, кроме пропуска.
        if self.at.to != To::Body && to != To::Skip && !(self.at.to == To::Edge && to == To::Command) {
            return;
        }
        if self.at.to == To::Body {
            let (one, many) = match word {
                "pict" | "object" | "do" => ("image or object was left out.", "images or objects were left out."),
                "footnote" => ("footnote was left out.", "footnotes were left out."),
                "annotation" => ("comment was left out.", "comments were left out."),
                _ => ("", ""),
            };
            if !one.is_empty() {
                self.draft.lost.add(one, many, 1);
            }
        }
        self.at.to = to;
        match to {
            To::Command => self.command.clear(),
            To::Lists | To::Overrides => (self.list_id, self.list) = (0, Vec::new()),
            _ => {}
        }
    }

    fn unicode(&mut self, n: i32) {
        // Коды больше 32767 пишут отрицательными числами.
        let unit = n as u16;
        let high = self.high.take();
        let text = match (high, unit) {
            (Some(h), 0xDC00..=0xDFFF) => String::from_utf16(&[h, unit]).ok(),
            (_, 0xD800..=0xDBFF) => None,
            // Так Word пишет знаки шрифта Symbol: на их месте лежат коды самого шрифта.
            (_, 0xF000..=0xF0FF) => None,
            _ => char::from_u32(u32::from(unit)).map(String::from),
        };
        match text {
            Some(t) => self.put(&t),
            None if (0xF000..=0xF0FF).contains(&unit) && self.at.to == To::Body => {
                self.draft.lost.add("symbol was left out.", "symbols were left out.", 1);
            }
            None => {}
        }
        if matches!(unit, 0xD800..=0xDBFF) {
            self.high = Some(unit);
        }
        self.left = self.at.spare;
    }

    fn body(&mut self, word: &str, value: Option<i32>, on: bool, n: i32) {
        let look = &mut self.at.look;
        match word {
            "ansicpg" => self.page = u16::try_from(n).ok().filter(|n| *n > 0).unwrap_or(1252),
            "deff" => (self.font, self.at.font) = (n, n),
            "mac" => self.page = 10_000,
            "uc" => self.at.spare = n.clamp(0, 32) as usize,
            "b" => look.bold = Some(on),
            "i" => look.italic = Some(on),
            "strike" | "striked" => look.strike = Some(on),
            "v" => look.hidden = Some(on),
            "ulnone" => look.underline = Some(false),
            "ul" | "uld" | "uldash" | "uldashd" | "uldashdd" | "uldb" | "ulth" | "ulw" | "ulwave" | "ulhwave" | "ululdbwave"
            | "ulldash" | "ulthd" | "ulthdash" => look.underline = Some(on),
            "cf" => self.at.color = n.max(0) as usize,
            "fs" => look.size = size(n),
            "cs" => {
                let (style, _) = self.style(-1 - n);
                self.at.look = style.over(&self.at.look);
            }
            "f" => {
                self.at.font = n;
                self.at.look.font = self.font_name(n);
            }
            "plain" => {
                (self.at.look, self.at.color, self.at.font) = (Look::default(), 0, self.font);
            }
            "deleted" => {
                self.at.deleted = on;
                if on {
                    self.draft.lost.add("tracked change was accepted.", "tracked changes were accepted.", 1);
                }
            }
            "fldrslt" => self.at.link = field_link(&std::mem::take(&mut self.command)).or(self.at.link.take()),
            _ => {}
        }
        if self.at.to != To::Body {
            return;
        }
        let p = &mut self.para;
        match word {
            "pard" => *p = Para::default(),
            "s" => p.style = n,
            "ls" => p.list = n,
            "ilvl" => p.level = n.clamp(0, 8) as u8,
            "outlinelevel" => p.outline = u8::try_from(n).ok(),
            "intbl" => p.in_table = on,
            "ql" | "qr" | "qc" | "qj" | "qd" => p.align = alignment(word),
            "brdrb" | "brdrt" | "brdrbtw" => p.border = true,
            "par" | "sect" => self.end_paragraph(),
            "line" => self.put("\n"),
            // Разрыв посреди абзаца начинает новую строку, а сам по себе ничего не значит.
            "page" | "column" if !self.pieces.is_empty() => self.put("\n"),
            "tab" => self.put("\t"),
            "trowd" => {
                self.row = Row::default();
                self.column = Column::default();
                self.left_edge = 0;
            }
            "trleft" => self.left_edge = n,
            "clcbpat" | "clcbpatraw" => self.column.fill = self.color(n.max(0) as usize),
            "clmrg" => self.column.from_left = true,
            "clvmgf" => self.column.down = true,
            "clvmrg" => self.column.from_above = true,
            "clbrdrt" | "clbrdrl" | "clbrdrb" | "clbrdrr" | "trbrdrh" | "trbrdrv" => self.row.lined = true,
            "cellx" => {
                if self.row.columns.len() >= crate::table::MOST {
                    self.grid.too_large = true;
                    return;
                }
                self.column.end = n.saturating_sub(self.left_edge);
                self.row.columns.push(std::mem::take(&mut self.column));
            }
            "nestcell" => self.put(" | "),
            "cell" => {
                self.para.in_table = true;
                self.end_paragraph();
                self.grid.end(&mut self.draft);
            }
            "row" => {
                self.grid.row(&mut self.draft, std::mem::take(&mut self.row));
                self.para.in_table = false;
            }
            "chftn" if value.is_none() => {}
            _ => {}
        }
    }

    fn color(&self, index: usize) -> Option<u32> {
        self.colors.get(index).copied().flatten()
    }

    fn font_name(&self, id: i32) -> Option<String> {
        let name = self.fonts.get(&id)?.name.trim();
        (!name.is_empty() && name.len() <= 256).then(|| name.to_owned())
    }

    fn style(&self, id: i32) -> (Look, Option<Align>) {
        let mut look = Look::default();
        let mut align = None;
        for s in std::iter::successors(self.styles.get(&id), |s| self.styles.get(&s.base?)).take(20) {
            look.font = look.font.or_else(|| self.font_name(s.font?));
            look.size = look.size.or(s.size);
            align = align.or(s.align);
        }
        (look, align)
    }

    fn end_paragraph(&mut self) {
        if self.para.in_table {
            self.grid.start(&mut self.draft);
        } else {
            self.grid.finish(&mut self.draft);
        }
        let pieces = std::mem::take(&mut self.pieces);
        if self.para.border && pieces.iter().all(|(t, _, _)| t.trim().is_empty()) {
            return self.draft.paragraph(Block::Rule, None, Face::default(), Vec::new());
        }
        let (block, number) = self.block();
        let (base, align) = self.style(self.para.style);
        let mut end = self.at.look.clone().over(&base).face(block, &self.draft.styles);
        end.align = self.para.align.or(align).unwrap_or_default();
        let pieces = pieces
            .into_iter()
            .map(|(text, look, link)| (text, look.over(&base).marks(link.as_deref(), block, &self.draft.styles)))
            .collect();
        self.draft.paragraph(block, number, end, pieces);
    }

    fn block(&mut self) -> (Block, Option<u32>) {
        let p = &self.para;
        let first = self.styles.get(&p.style);
        let chain: Vec<&Style> = std::iter::successors(first, |s| self.styles.get(&s.base?)).take(20).collect();
        let named = chain.iter().find_map(|s| block_of_style(&s.name));
        if let Some(b) = named.filter(|b| b.is_heading() || *b == Block::Code) {
            return (b, None);
        }
        let outline = p.outline.or_else(|| chain.iter().find_map(|s| s.outline)).filter(|l| *l < 9);
        if let Some(l) = outline {
            return (Block::Heading(l + 1).normalize(), None);
        }
        if p.list > 0 {
            let id = self.overrides.get(&p.list).copied().unwrap_or(p.list);
            let level = self.lists.get(&id).and_then(|l| l.get(usize::from(p.level))).copied().flatten();
            match level {
                Some(None) => return (Block::Bullet(p.level).normalize(), None),
                Some(Some(start)) => {
                    return (Block::Numbered(p.level).normalize(), Some(self.numbers.next(id, p.level, start)));
                }
                None => {}
            }
        } else if let Some(b) = p.point {
            return (b.with_level(p.level), None);
        }
        (named.unwrap_or(Block::Paragraph), None)
    }
}

/// Группа, которую начинает команда.
fn destination(word: &str) -> Option<To> {
    Some(match word {
        "fonttbl" => To::Fonts,
        "colortbl" => To::Colors,
        "stylesheet" => To::Styles,
        "listtable" => To::Lists,
        "listoverridetable" => To::Overrides,
        "fldinst" => To::Command,
        "pn" => To::Point,
        "header" | "headerl" | "headerr" | "headerf" | "footer" | "footerl" | "footerr" | "footerf" => To::Edge,
        "info" | "pict" | "object" | "do" | "footnote" | "annotation" | "listtext" | "pntext" | "nonshppict" | "private" | "xe" | "tc"
        | "txe" | "rxe" | "filetbl" | "revtbl" | "ftnsep" | "ftnsepc" | "ftncn" | "aftnsep" | "aftnsepc" | "aftncn" | "nonesttables"
        | "upr" => To::Skip,
        _ => return None,
    })
}

fn symbol(word: &str) -> Option<&'static str> {
    Some(match word {
        "emdash" => "—",
        "endash" => "–",
        "bullet" => "•",
        "lquote" => "‘",
        "rquote" => "’",
        "ldblquote" => "“",
        "rdblquote" => "”",
        "emspace" => "\u{2003}",
        "enspace" => "\u{2002}",
        "qmspace" => "\u{2005}",
        _ => return None,
    })
}

fn page_of_charset(n: i32) -> Option<u16> {
    Some(match n {
        0 => 1252,
        77 => 10_000,
        128 => 932,
        129 => 949,
        134 => 936,
        136 => 950,
        161 => 1253,
        162 => 1254,
        163 => 1258,
        177 => 1255,
        178 => 1256,
        186 => 1257,
        204 => 1251,
        222 => 874,
        238 => 1250,
        _ => return None,
    })
}
