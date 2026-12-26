//! Чтение и запись документов Word (`.docx`).
//!
//! Чтение переносит то, что умеет показать приложение: заголовки, списки, цитаты, код, ссылки и
//! начертания. Текст таблиц и формул остаётся текстом, об остальном сообщают замечания.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use rune::{Block, Mark, MarkRange, TextEdit};
use shelf::Imported;
use shelf::ooxml::{self, Child, Losses, Node, Package, Part, RELS, RelMap, esc, hex_color};
use shelf::tr;

use crate::text::Text;

#[path = "docx_patch.rs"]
mod patch;

pub use patch::{is_same, patch};
use patch::{Seg, Unit, is_plain_run};

const LEVELS: usize = rune::MAX_LIST_LEVEL as usize + 1;
const MONOSPACED: [&str; 8] =
    ["courier", "courier new", "consolas", "menlo", "monaco", "sf mono", "cascadia code", "cascadia mono"];

// ── Чтение: стили и списки ──────────────────────────────────────────────────────────────────────

/// Начертание. `None` значит, что его задаёт стиль уровнем выше.
#[derive(Clone, Debug, Default)]
struct Look {
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    strike: Option<bool>,
    code: Option<bool>,
    hidden: Option<bool>,
    /// Внутренний `None` это цвет «авто».
    color: Option<Option<u32>>,
}

impl Look {
    fn read(rpr: Option<&Node>) -> Self {
        let Some(n) = rpr else { return Self::default() };
        let font = n.child("rFonts").and_then(|f| f.attr("ascii").or_else(|| f.attr("hAnsi")));
        Self {
            bold: n.flag("b"),
            italic: n.flag("i"),
            underline: n.flag("u"),
            strike: n.flag("strike").or_else(|| n.flag("dstrike")),
            code: font.map(|f| MONOSPACED.contains(&f.to_lowercase().as_str())),
            hidden: n.flag("vanish"),
            // Почти белый текст стоял на тёмной заливке, а её у нас нет: на странице он бы пропал.
            color: n.val("color").map(|c| {
                hex_color(c).filter(|c| *c != 0 && ![16, 8, 0].iter().all(|s| c >> s & 0xFF > 0xE0))
            }),
        }
    }

    /// Дополняет незаданное из `under`.
    fn over(self, under: &Self) -> Self {
        Self {
            bold: self.bold.or(under.bold),
            italic: self.italic.or(under.italic),
            underline: self.underline.or(under.underline),
            strike: self.strike.or(under.strike),
            code: self.code.or(under.code),
            hidden: self.hidden.or(under.hidden),
            color: self.color.or(under.color),
        }
    }

    fn marks(&self, link: Option<&str>) -> Vec<Mark> {
        let on = |f: Option<bool>| f == Some(true);
        let mut out = Vec::new();
        out.extend(on(self.bold).then_some(Mark::Bold));
        out.extend(on(self.italic).then_some(Mark::Italic));
        out.extend(on(self.strike).then_some(Mark::Strike));
        out.extend(on(self.code).then_some(Mark::Code));
        match link {
            // Подчёркивание и цвет ссылки рисует само приложение.
            Some(url) => out.push(Mark::Link(url.into())),
            None => {
                out.extend(on(self.underline).then_some(Mark::Underline));
                out.extend(self.color.flatten().map(|c| Mark::Color(format!("#{c:06x}"))));
            }
        }
        out
    }
}

struct StyleDef {
    /// Встроенные стили называются по-английски в любой локализации Word, меняется только `id`.
    name: String,
    based_on: Option<String>,
    num: Option<String>,
    level: Option<u8>,
    outline: Option<u8>,
    look: Look,
}

fn plain_name(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_lowercase).collect()
}

/// Уровень списка: его вид и с какого числа он начинается.
#[derive(Clone, Copy, PartialEq)]
enum Bullet {
    None,
    Dot,
    Number(u32),
}

#[derive(Default)]
struct Lists {
    /// Общие описания: по ним Word ведёт счёт.
    abstracts: HashMap<String, Vec<(u8, Bullet)>>,
    /// Номер списка → общее описание и уровни, на которых счёт начинается заново.
    nums: HashMap<String, (String, Vec<(u8, u32)>)>,
}

impl Lists {
    fn read(root: &Node) -> Self {
        let mut out = Self::default();
        // Описание может отсылать к другому через имя стиля списка.
        let mut by_style: HashMap<&str, &str> = HashMap::new();
        let mut links: Vec<(&str, &str)> = Vec::new();
        for a in root.all("abstractNum") {
            let Some(id) = a.attr("abstractNumId") else { continue };
            if let Some(s) = a.val("styleLink") {
                by_style.insert(s, id);
            }
            if let Some(s) = a.val("numStyleLink") {
                links.push((id, s));
            }
            let levels = a.all("lvl").filter_map(|l| {
                let start = l.val("start").and_then(|s| s.parse().ok()).unwrap_or(1);
                let kind = match l.val("numFmt") {
                    Some("bullet") => Bullet::Dot,
                    Some("none") => Bullet::None,
                    _ => Bullet::Number(start),
                };
                Some((l.attr_as("ilvl")?, kind))
            });
            out.abstracts.insert(id.into(), levels.collect());
        }
        for (id, style) in links {
            if let Some(levels) = by_style.get(style).and_then(|a| out.abstracts.get(*a)).cloned() {
                out.abstracts.insert(id.into(), levels);
            }
        }
        for n in root.all("num") {
            let (Some(id), Some(a)) = (n.attr("numId"), n.val("abstractNumId")) else { continue };
            let restarts = n
                .all("lvlOverride")
                .filter_map(|o| Some((o.attr_as("ilvl")?, o.val("startOverride")?.parse().ok()?)))
                .collect();
            out.nums.insert(id.into(), (a.into(), restarts));
        }
        out
    }

    fn kind(&self, num: &str, level: u8) -> Option<Bullet> {
        let levels = self.abstracts.get(&self.nums.get(num)?.0)?;
        levels.iter().find(|(l, _)| *l == level).map(|(_, k)| *k)
    }
}

/// Сверяет номера пунктов: приложение ведёт счёт по-своему и после обычного абзаца начинает с 1.
#[derive(Default)]
struct Counting {
    word: HashMap<String, [Option<u32>; 10]>,
    seen: HashSet<String>,
    ours: [u32; LEVELS],
}

impl Counting {
    /// Учитывает абзац. `true`, если его номер в Word был другим.
    fn differs(&mut self, block: Block, source: Option<(&str, u8)>, lists: &Lists) -> bool {
        let Some(level) = block.list_level().map(usize::from) else {
            self.ours = [0; LEVELS];
            return false;
        };
        self.ours[level + 1..].fill(0);
        if !matches!(block, Block::Numbered(_)) {
            self.ours[level] = 0;
            return false;
        }
        self.ours[level] += 1;
        let Some((num, deep)) = source else { return false };
        let (Some((base, restarts)), Some(Bullet::Number(start))) = (lists.nums.get(num), lists.kind(num, deep)) else {
            return false;
        };
        let counts = self.word.entry(base.clone()).or_default();
        if self.seen.insert(num.into()) {
            for (l, start) in restarts {
                if let Some(c) = counts.get_mut(usize::from(*l)) {
                    *c = Some(start.saturating_sub(1));
                }
            }
        }
        let deep = usize::from(deep.min(8));
        counts[deep + 1..].fill(None);
        let n = counts[deep].map_or(start, |n| n.saturating_add(1));
        counts[deep] = Some(n);
        n != self.ours[level]
    }
}

// ── Чтение: текст ───────────────────────────────────────────────────────────────────────────────

/// Кусок текста с одним оформлением. Перевод строки внутри означает мягкий перенос.
type Piece = (String, Vec<Mark>);

/// Поле Word: команда, за ней видимый результат.
#[derive(Default)]
struct Field {
    command: String,
    result: bool,
    link: Option<String>,
}

struct Importer {
    styles: HashMap<String, StyleDef>,
    lists: Lists,
    rels: RelMap,
    fields: Vec<Field>,
    counting: Counting,
    /// В текущем абзаце встретилась горизонтальная линия.
    line: bool,
    lost: Losses,
    text: String,
    blocks: Vec<Block>,
    soft: Vec<u32>,
    marks: Vec<MarkRange>,
    /// Откуда взялся каждый абзац. Собираем, только когда файл собираются править.
    units: Option<Vec<Unit>>,
}

/// Открываем только обычные адреса: `file:` и подобные из чужого файла опасны.
fn safe_url(url: &str) -> Option<String> {
    let lower = url.trim().to_lowercase();
    ["https://", "http://", "mailto:"].iter().any(|p| lower.starts_with(p)).then(|| url.trim().to_owned())
}

/// Адрес из команды поля `HYPERLINK "https://…"`.
fn field_link(command: &str) -> Option<String> {
    let rest = command.trim().strip_prefix("HYPERLINK")?.trim_start();
    safe_url(rest.strip_prefix('"')?.split('"').next()?)
}

fn deep_text(n: &Node, out: &mut String) {
    for c in &n.children {
        match c {
            Child::Node(c) if c.name == "t" => out.push_str(&c.text()),
            Child::Node(c) => deep_text(c, out),
            Child::Text(_) => {}
        }
    }
}

impl Importer {
    /// Стиль и все, на которых он основан, от ближайшего.
    fn chain<'a>(&'a self, id: Option<&'a str>) -> impl Iterator<Item = &'a StyleDef> {
        let first = id.and_then(|id| self.styles.get(id));
        // Предел спасает от стилей, основанных друг на друге по кругу.
        std::iter::successors(first, |s| self.styles.get(s.based_on.as_deref()?)).take(20)
    }

    fn style_look(&self, id: Option<&str>) -> Look {
        let mut look = Look::default();
        for s in self.chain(id) {
            look = look.over(&s.look);
            let code = ["code", "inlinecode", "htmlcode", "verbatimchar", "sourcetext"];
            if look.code.is_none() && code.contains(&s.name.as_str()) {
                look.code = Some(true);
            }
        }
        look
    }

    /// Вид абзаца и, для списков, номер списка с уровнем.
    fn block(&self, ppr: Option<&Node>) -> (Block, Option<(String, u8)>) {
        let id = ppr.and_then(|p| p.val("pStyle"));
        let mut names: Vec<String> = self.chain(id).map(|s| s.name.clone()).collect();
        // Стиль без описания: Word узнаёт встроенные стили и так.
        if names.is_empty() {
            names.extend(id.map(plain_name));
        }
        for name in &names {
            let heading = name.strip_prefix("heading").and_then(|n| n.parse::<u8>().ok());
            match (name.as_str(), heading) {
                (_, Some(l)) => return (Block::Heading(l).normalize(), None),
                ("title", _) => return (Block::Heading(1), None),
                ("code" | "sourcecode" | "htmlpreformatted", _) => return (Block::Code, None),
                _ => {}
            }
        }
        let outline = ppr.and_then(|p| p.val("outlineLvl")?.parse().ok());
        if let Some(l) = outline.or_else(|| self.chain(id).find_map(|s| s.outline)).filter(|l| *l < 9) {
            return (Block::Heading(l + 1).normalize(), None);
        }
        let direct = ppr.and_then(|p| p.child("numPr"));
        let num = direct
            .and_then(|n| n.val("numId").map(ToOwned::to_owned))
            .or_else(|| self.chain(id).find_map(|s| s.num.clone()));
        // «List Bullet 2» это второй уровень, хотя в самом списке он записан первым.
        let named = names.iter().find_map(|n| {
            let (kind, rest) = n.strip_prefix("listbullet").map(|r| (Block::Bullet(0), r)).or_else(|| {
                n.strip_prefix("listnumber").map(|r| (Block::Numbered(0), r))
            })?;
            let level = if rest.is_empty() { 1 } else { rest.parse::<u8>().ok()? };
            Some((kind, level.saturating_sub(1)))
        });
        let level = direct.and_then(|n| n.val("ilvl")?.parse::<u8>().ok());
        let level = level.or_else(|| self.chain(id).find_map(|s| s.level)).unwrap_or(0);
        if let Some(num) = num {
            let shown = level.max(named.map_or(0, |(_, l)| l));
            let source = Some((num.clone(), level));
            match self.lists.kind(&num, level) {
                Some(Bullet::Dot) => return (Block::Bullet(shown).normalize(), source),
                Some(Bullet::Number(_)) => return (Block::Numbered(shown).normalize(), source),
                _ => {}
            }
        } else if let Some((kind, level)) = named {
            return (kind.with_level(level), None);
        }
        let quote = names.iter().any(|n| matches!(n.as_str(), "quote" | "intensequote" | "blocktext"));
        (if quote { Block::Quote } else { Block::Paragraph }, None)
    }

    fn body(&mut self, n: &Node) {
        for c in n.nodes() {
            match c.name.as_str() {
                "p" => self.paragraph(c),
                "tbl" => {
                    self.lost.add("table became lines of text.", "tables became lines of text.", 1);
                    let first = self.units.as_ref().map_or(0, Vec::len);
                    self.table(c);
                    for u in self.units.iter_mut().flat_map(|u| &mut u[first..]) {
                        u.outer = c.range.clone();
                    }
                }
                "sdt" | "sdtContent" | "customXml" | "ins" | "moveTo" => self.body(c),
                "AlternateContent" => self.object(c),
                "oMathPara" | "oMath" => {
                    let mut out = Vec::new();
                    self.equation(c, &mut out);
                    self.note(Block::Paragraph, c, &out, None);
                    self.push(Block::Paragraph, out);
                }
                _ => {}
            }
        }
    }

    fn paragraph(&mut self, p: &Node) {
        let ppr = p.child("pPr");
        let (mut block, source) = self.block(ppr);
        // Начертание заголовков, цитат и кода приложение задаёт само.
        let look = match block {
            Block::Paragraph | Block::Bullet(_) | Block::Numbered(_) => {
                self.style_look(ppr.and_then(|p| p.val("pStyle")))
            }
            _ => Look::default(),
        };
        let mut out = Vec::new();
        self.line = false;
        let mut segs = Vec::new();
        self.segments(p, &look, &mut out, &mut segs);
        let edge = ppr.and_then(|p| p.child("pBdr")).is_some_and(|b| {
            b.nodes().any(|n| {
                matches!(n.name.as_str(), "top" | "bottom" | "between") && !matches!(n.attr("val"), Some("nil" | "none"))
            })
        });
        if (edge || self.line) && out.iter().all(|(t, _)| t.trim().is_empty()) {
            block = Block::Rule;
            out.clear();
        }
        self.note(block, p, &out, (block != Block::Rule).then_some(segs));
        let source = source.as_ref().map(|(n, l)| (n.as_str(), *l));
        if self.counting.differs(block, source, &self.lists) {
            self.lost.add("list number changed.", "list numbers changed.", 1);
        }
        self.push(block, out);
    }

    /// Строка таблицы становится абзацем, ячейки разделяет черта.
    fn table(&mut self, t: &Node) {
        for r in t.nodes() {
            match r.name.as_str() {
                "tr" => {
                    let mut out: Vec<Piece> = Vec::new();
                    self.cells(r, &mut out, &mut true);
                    for (t, _) in &mut out {
                        *t = t.replace('\n', " ");
                    }
                    self.counting.ours = [0; LEVELS];
                    self.note(Block::Paragraph, r, &out, None);
                    self.push(Block::Paragraph, out);
                }
                "sdt" | "sdtContent" | "customXml" | "ins" => self.table(r),
                _ => {}
            }
        }
    }

    fn cells(&mut self, r: &Node, out: &mut Vec<Piece>, first: &mut bool) {
        for c in r.nodes() {
            match c.name.as_str() {
                "tc" => {
                    if !std::mem::take(first) {
                        out.push((" | ".into(), Vec::new()));
                    }
                    let from = out.len();
                    self.cell(c, out, from);
                }
                "sdt" | "sdtContent" | "customXml" => self.cells(c, out, first),
                _ => {}
            }
        }
    }

    fn cell(&mut self, n: &Node, out: &mut Vec<Piece>, from: usize) {
        for c in n.nodes() {
            match c.name.as_str() {
                "p" => {
                    if out.len() > from {
                        out.push((" ".into(), Vec::new()));
                    }
                    let look = self.style_look(c.find(&["pPr"]).and_then(|p| p.val("pStyle")));
                    self.inline(c, &look, None, out);
                }
                "tbl" | "tr" | "tc" | "sdt" | "sdtContent" | "customXml" | "ins" => self.cell(c, out, from),
                _ => {}
            }
        }
    }

    fn note(&mut self, block: Block, n: &Node, out: &[Piece], segs: Option<Vec<Seg>>) {
        if let Some(units) = &mut self.units {
            units.push(Unit::new(block, n, out, segs));
        }
    }

    /// Содержимое абзаца. `segs` запоминает, какой кусок XML дал какой текст.
    fn segments(&mut self, p: &Node, look: &Look, out: &mut Vec<Piece>, segs: &mut Vec<Seg>) {
        if self.units.is_none() {
            return self.inline(p, look, None, out);
        }
        for c in p.nodes().filter(|c| c.name != "pPr") {
            if c.name == "hyperlink" && c.nodes().all(is_plain_run) {
                let url = self.link(c);
                for r in c.nodes() {
                    let from = out.len();
                    self.run(r, look, url.as_deref(), out);
                    segs.push(Seg::new(r, &out[from..], Some(c.range.start..c.inner.start)));
                }
            } else {
                let from = out.len();
                self.inline_one(c, look, None, out);
                segs.push(Seg::new(c, &out[from..], None));
            }
        }
    }

    /// Адрес ссылки. `None`, если открывать такой не стоит.
    fn link(&mut self, c: &Node) -> Option<String> {
        let rel = c.attr("id").and_then(|id| self.rels.get(id));
        let url = rel.and_then(|r| safe_url(&r.target)).map(|u| match c.attr("anchor") {
            Some(a) if !u.contains('#') => format!("{u}#{a}"),
            _ => u,
        });
        if rel.is_some() && url.is_none() {
            self.lost.add("link became plain text.", "links became plain text.", 1);
        }
        url
    }

    fn inline(&mut self, n: &Node, look: &Look, link: Option<&str>, out: &mut Vec<Piece>) {
        for c in n.nodes() {
            self.inline_one(c, look, link, out);
        }
    }

    fn inline_one(&mut self, c: &Node, look: &Look, link: Option<&str>, out: &mut Vec<Piece>) {
        match c.name.as_str() {
            "r" => self.run(c, look, link, out),
            "hyperlink" => {
                let url = self.link(c);
                self.inline(c, look, url.as_deref().or(link), out);
            }
            "ins" | "moveTo" => {
                self.tracked();
                self.inline(c, look, link, out);
            }
            "del" | "moveFrom" => self.tracked(),
            "smartTag" | "customXml" | "sdt" | "sdtContent" | "fldSimple" | "dir" | "bdo" => {
                self.inline(c, look, link, out);
            }
            "oMath" | "oMathPara" => self.equation(c, out),
            "AlternateContent" => self.object(c),
            _ => {}
        }
    }

    fn tracked(&mut self) {
        self.lost.add("tracked change was accepted.", "tracked changes were accepted.", 1);
    }

    fn equation(&mut self, n: &Node, out: &mut Vec<Piece>) {
        let mut text = String::new();
        deep_text(n, &mut text);
        out.push((text, Vec::new()));
        self.lost.add("equation became plain text.", "equations became plain text.", 1);
    }

    fn object(&mut self, n: &Node) {
        fn is_line(n: &Node) -> bool {
            matches!(n.attr("hr"), Some("t" | "true" | "1")) || n.nodes().any(is_line)
        }
        if is_line(n) {
            self.line = true;
        } else if n.contains("txbxContent") {
            self.lost.add("text box was left out.", "text boxes were left out.", 1);
        } else {
            self.lost.add("image or object was left out.", "images or objects were left out.", 1);
        }
    }

    fn run(&mut self, r: &Node, look: &Look, link: Option<&str>, out: &mut Vec<Piece>) {
        let rpr = r.child("rPr");
        let look = Look::read(rpr).over(&self.style_look(rpr.and_then(|p| p.val("rStyle")))).over(look);
        let mut text = String::new();
        for c in r.nodes() {
            match c.name.as_str() {
                "fldChar" => {
                    // Текст до границы поля ещё без ссылки, после неё уже со ссылкой.
                    self.emit(&mut text, &look, link, out);
                    match c.attr("fldCharType") {
                        Some("begin") => self.fields.push(Field::default()),
                        Some("separate") => {
                            if let Some(f) = self.fields.last_mut() {
                                f.result = true;
                                f.link = field_link(&f.command);
                            }
                        }
                        Some("end") => {
                            self.fields.pop();
                        }
                        _ => {}
                    }
                }
                "instrText" => {
                    if let Some(f) = self.fields.last_mut() {
                        f.command += &c.text();
                    }
                }
                "t" => {
                    let t = c.text().replace(['\n', '\r', '\t'], " ");
                    // Крайние пробелы Word считает оформлением XML, пока не сказано иное.
                    text += if c.attr("space") == Some("preserve") { &t } else { t.trim() };
                }
                "tab" | "ptab" => text.push('\t'),
                "br" if matches!(c.attr("type"), Some("page" | "column")) => {}
                "br" | "cr" => text.push('\n'),
                "noBreakHyphen" => text.push('\u{2011}'),
                "softHyphen" => text.push('\u{ad}'),
                "sym" => {
                    // Знаки из шрифтов вроде Wingdings без своего шрифта прочесть нельзя.
                    let ch = c.attr("char").and_then(|h| char::from_u32(u32::from_str_radix(h, 16).ok()?));
                    match ch.filter(|c| !('\u{e000}'..='\u{f8ff}').contains(c) && !c.is_control()) {
                        Some(c) => text.push(c),
                        None => self.lost.add("symbol was left out.", "symbols were left out.", 1),
                    }
                }
                "drawing" | "pict" | "object" | "AlternateContent" => self.object(c),
                "footnoteReference" | "endnoteReference" => {
                    self.lost.add("footnote was left out.", "footnotes were left out.", 1);
                }
                "commentReference" => self.lost.add("comment was left out.", "comments were left out.", 1),
                _ => {}
            }
        }
        self.emit(&mut text, &look, link, out);
    }

    fn emit(&self, text: &mut String, look: &Look, link: Option<&str>, out: &mut Vec<Piece>) {
        let text = std::mem::take(text);
        if text.is_empty() || look.hidden == Some(true) || self.fields.iter().any(|f| !f.result) {
            return;
        }
        let link = link.or_else(|| self.fields.iter().rev().find_map(|f| f.link.as_deref()));
        out.push((text, look.marks(link)));
    }

    fn push(&mut self, block: Block, pieces: Vec<Piece>) {
        if !self.blocks.is_empty() {
            self.text.push('\n');
        }
        self.blocks.push(block);
        for (text, marks) in pieces {
            for (i, line) in text.split('\n').enumerate() {
                if i > 0 {
                    self.text.push('\n');
                    self.soft.push(self.blocks.len() as u32);
                    self.blocks.push(block);
                }
                let from = self.text.len();
                self.text += line;
                if !line.is_empty() && block != Block::Code {
                    let to = self.text.len();
                    self.marks.extend(marks.iter().map(|m| MarkRange::new(from..to, m.clone())));
                }
            }
        }
    }
}

pub fn read(bytes: Vec<u8>) -> Result<Vec<Imported<Text>>, String> {
    let im = import(&mut Package::open(bytes)?, false)?;
    let mut edit = Text::new(TextEdit::new(im.text)).edit;
    edit.set_blocks(im.blocks);
    edit.set_marks(im.marks);
    edit.set_soft_breaks(im.soft);
    edit.clear_history();
    Ok(vec![Imported { name: None, place: String::new(), body: Text { edit, lit: Default::default() }, notes: im.lost }])
}

fn import(pkg: &mut Package, units: bool) -> Result<Importer, String> {
    let main = pkg.main()?;
    let root = pkg.part(&main)?.filter(|n| n.name == "document").ok_or(tr!("The file isn’t a Word document."))?;
    let rels = pkg.rels(&main)?;
    let mut part = |kind: &str| match rels.iter().find(|r| r.kind == kind && !r.external) {
        Some(r) => pkg.part(&r.target),
        None => Ok(None),
    };
    let styles = part("styles")?.map(|s| read_styles(&s)).unwrap_or_default();
    let lists = part("numbering")?.map(|n| Lists::read(&n)).unwrap_or_default();
    let mut lost = Losses::default();
    for r in rels.iter().filter(|r| matches!(r.kind.as_str(), "header" | "footer")) {
        let mut text = String::new();
        if let Some(n) = pkg.part(&r.target)? {
            deep_text(&n, &mut text);
        }
        let n = usize::from(!text.trim().is_empty());
        lost.add("header or footer was left out.", "headers or footers were left out.", n);
    }
    let mut im = Importer {
        styles,
        lists,
        rels: ooxml::by_id(rels),
        fields: Vec::new(),
        counting: Counting::default(),
        line: false,
        lost,
        text: String::new(),
        blocks: Vec::new(),
        soft: Vec::new(),
        marks: Vec::new(),
        units: units.then(Vec::new),
    };
    im.body(root.child("body").ok_or(tr!("The document has no text."))?);
    Ok(im)
}

fn read_styles(root: &Node) -> HashMap<String, StyleDef> {
    let read = |s: &Node| {
        let ppr = s.child("pPr");
        let num = ppr.and_then(|p| p.child("numPr"));
        let def = StyleDef {
            name: plain_name(s.val("name")?),
            based_on: s.val("basedOn").map(Into::into),
            num: num.and_then(|n| n.val("numId")).map(Into::into),
            level: num.and_then(|n| n.val("ilvl")?.parse().ok()),
            outline: ppr.and_then(|p| p.val("outlineLvl")?.parse().ok()),
            // Базовый стиль абзаца это и есть обычный текст, его вид задаёт приложение.
            look: if s.attr("default").is_some() { Look::default() } else { Look::read(s.child("rPr")) },
        };
        Some((s.attr("styleId")?.to_owned(), def))
    };
    root.all("style").filter_map(read).collect()
}

// ── Запись ──────────────────────────────────────────────────────────────────────────────────────

const BULLETS: i32 = 1;

#[derive(Default)]
struct Exporter {
    body: String,
    links: Vec<String>,
    /// Уровни, для которых заведены нумерованные списки: каждый начинает счёт заново.
    restarts: Vec<usize>,
    /// Текущий нумерованный список на каждом уровне.
    running: [Option<usize>; LEVELS],
}

impl Exporter {
    fn list(&mut self, block: Block) -> Option<(u8, i32)> {
        let level = block.list_level()?.min(rune::MAX_LIST_LEVEL);
        let l = usize::from(level);
        self.running[l + 1..].fill(None);
        if let Block::Bullet(_) = block {
            self.running[l] = None;
            return Some((level, BULLETS));
        }
        let n = *self.running[l].get_or_insert_with(|| {
            self.restarts.push(l);
            self.restarts.len()
        });
        Some((level, BULLETS + n as i32))
    }

    fn paragraph(&mut self, block: Block) {
        let list = self.list(block);
        if list.is_none() {
            self.running = [None; LEVELS];
        }
        self.body += "<w:p>";
        let _ = match (block, list) {
            (_, Some((level, num))) => write!(
                self.body,
                r#"<w:pPr><w:pStyle w:val="ListParagraph"/><w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="{num}"/></w:numPr></w:pPr>"#
            ),
            (Block::Heading(l), _) => write!(self.body, r#"<w:pPr><w:pStyle w:val="Heading{l}"/></w:pPr>"#),
            (Block::Quote, _) => write!(self.body, r#"<w:pPr><w:pStyle w:val="Quote"/></w:pPr>"#),
            (Block::Code, _) => write!(self.body, r#"<w:pPr><w:pStyle w:val="Code"/></w:pPr>"#),
            (Block::Rule, _) => write!(
                self.body,
                r#"<w:pPr><w:pBdr><w:bottom w:val="single" w:sz="6" w:space="1" w:color="D0D0D5"/></w:pBdr></w:pPr>"#
            ),
            _ => Ok(()),
        };
    }

    fn run(&mut self, text: &str, marks: &[&Mark]) {
        let mut link = None;
        let mut color = None;
        let has = |m: &Mark| marks.contains(&m);
        for m in marks {
            match m {
                Mark::Link(url) => link = Some(url.to_string()),
                Mark::Color(hex) => color = hex_color(hex.trim_start_matches('#')),
                _ => {}
            }
        }
        // Порядок свойств задан схемой, другой Word считает повреждением.
        let mut look = String::new();
        match (link.is_some(), has(&Mark::Code)) {
            (true, false) => look += r#"<w:rStyle w:val="Hyperlink"/>"#,
            (true, true) => {
                look += r#"<w:rStyle w:val="Hyperlink"/><w:rFonts w:ascii="Courier New" w:hAnsi="Courier New" w:cs="Courier New"/>"#;
            }
            (false, true) => look += r#"<w:rStyle w:val="InlineCode"/>"#,
            (false, false) => {}
        }
        for (mark, tag) in [(Mark::Bold, "<w:b/>"), (Mark::Italic, "<w:i/>"), (Mark::Strike, "<w:strike/>")] {
            if has(&mark) {
                look += tag;
            }
        }
        if let Some(c) = color {
            let _ = write!(look, r#"<w:color w:val="{c:06X}"/>"#);
        }
        if has(&Mark::Underline) {
            look += r#"<w:u w:val="single"/>"#;
        }
        if !look.is_empty() {
            look = format!("<w:rPr>{look}</w:rPr>");
        }
        let text: Vec<String> = text
            .split('\t')
            .map(|t| if t.is_empty() { String::new() } else { format!(r#"<w:t xml:space="preserve">{}</w:t>"#, esc(t)) })
            .collect();
        let run = format!("<w:r>{look}{}</w:r>", text.join("<w:tab/>"));
        match link {
            Some(url) => {
                let i = self.links.iter().position(|l| *l == url).unwrap_or_else(|| {
                    self.links.push(url);
                    self.links.len() - 1
                });
                let _ = write!(self.body, r#"<w:hyperlink r:id="link{i}" w:history="1">{run}</w:hyperlink>"#);
            }
            None => self.body += &run,
        }
    }
}

pub fn write(text: &Text) -> Result<Vec<u8>, String> {
    let edit = &text.edit;
    let mut ex = Exporter::default();
    for (i, p) in edit.paragraphs().into_iter().enumerate() {
        if i > 0 && p.soft_break {
            ex.body += "<w:r><w:br/></w:r>";
        } else {
            if i > 0 {
                ex.body += "</w:p>";
            }
            ex.paragraph(p.block);
        }
        let here: Vec<&MarkRange> =
            edit.marks().iter().filter(|m| m.start < p.range.end && m.end > p.range.start).collect();
        let mut cuts = vec![p.range.start, p.range.end];
        cuts.extend(here.iter().flat_map(|m| [m.start, m.end]).filter(|c| p.range.contains(c)));
        cuts.sort_unstable();
        cuts.dedup();
        for w in cuts.windows(2) {
            let marks: Vec<&Mark> = here.iter().filter(|m| m.start <= w[0] && m.end >= w[1]).map(|m| &m.mark).collect();
            ex.run(&edit.text[w[0]..w[1]], &marks);
        }
    }
    ex.body += "</w:p>";

    const NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    let kind = |s: &str| format!("application/vnd.openxmlformats-officedocument.wordprocessingml.{s}+xml");
    let kinds = [kind("document.main"), kind("styles"), kind("numbering")];
    let mut rels = format!(
        r#"<Relationship Id="rId1" Type="{RELS}/styles" Target="styles.xml"/><Relationship Id="rId2" Type="{RELS}/numbering" Target="numbering.xml"/>"#
    );
    for (i, url) in ex.links.iter().enumerate() {
        let _ = write!(
            rels,
            r#"<Relationship Id="link{i}" Type="{RELS}/hyperlink" Target="{}" TargetMode="External"/>"#,
            esc(url)
        );
    }
    let parts = [
        Part {
            path: "word/document.xml",
            content_type: &kinds[0],
            // Лист A4 с полями в 2,5 см.
            xml: format!(
                r#"<w:document xmlns:w="{NS}" xmlns:r="{RELS}"><w:body>{}<w:sectPr><w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="1418" w:right="1418" w:bottom="1418" w:left="1418" w:header="709" w:footer="709" w:gutter="0"/></w:sectPr></w:body></w:document>"#,
                ex.body
            ),
        },
        Part { path: "word/styles.xml", content_type: &kinds[1], xml: format!(r#"<w:styles xmlns:w="{NS}">{}</w:styles>"#, styles_xml()) },
        Part {
            path: "word/numbering.xml",
            content_type: &kinds[2],
            xml: format!(r#"<w:numbering xmlns:w="{NS}">{}</w:numbering>"#, numbering_xml(&ex.restarts)),
        },
    ];
    ooxml::build(&parts, &rels)
}

fn styles_xml() -> String {
    let mut out = String::from(concat!(
        r#"<w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Arial" w:hAnsi="Arial" w:eastAsia="Arial" w:cs="Arial"/><w:sz w:val="22"/><w:szCs w:val="22"/></w:rPr></w:rPrDefault>"#,
        r#"<w:pPrDefault><w:pPr><w:spacing w:after="120" w:line="276" w:lineRule="auto"/></w:pPr></w:pPrDefault></w:docDefaults>"#,
        r#"<w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:qFormat/><w:rPr><w:rFonts w:ascii="Arial" w:hAnsi="Arial" w:eastAsia="Arial" w:cs="Arial"/></w:rPr></w:style>"#,
        r#"<w:style w:type="character" w:default="1" w:styleId="DefaultParagraphFont"><w:name w:val="Default Paragraph Font"/></w:style>"#,
        r#"<w:style w:type="paragraph" w:styleId="ListParagraph"><w:name w:val="List Paragraph"/><w:basedOn w:val="Normal"/><w:qFormat/><w:pPr><w:spacing w:after="60"/><w:ind w:left="720"/></w:pPr></w:style>"#,
        r#"<w:style w:type="paragraph" w:styleId="Quote"><w:name w:val="Quote"/><w:basedOn w:val="Normal"/><w:qFormat/><w:pPr><w:pBdr><w:left w:val="single" w:sz="18" w:space="10" w:color="D0D0D5"/></w:pBdr><w:ind w:left="360"/></w:pPr><w:rPr><w:color w:val="48484A"/></w:rPr></w:style>"#,
        r#"<w:style w:type="paragraph" w:customStyle="1" w:styleId="Code"><w:name w:val="Code"/><w:basedOn w:val="Normal"/><w:qFormat/><w:pPr><w:shd w:val="clear" w:color="auto" w:fill="F4F4F6"/><w:spacing w:after="0"/></w:pPr><w:rPr><w:rFonts w:ascii="Courier New" w:hAnsi="Courier New" w:cs="Courier New"/><w:sz w:val="20"/></w:rPr></w:style>"#,
        r#"<w:style w:type="character" w:customStyle="1" w:styleId="InlineCode"><w:name w:val="Inline Code"/><w:rPr><w:rFonts w:ascii="Courier New" w:hAnsi="Courier New" w:cs="Courier New"/><w:shd w:val="clear" w:color="auto" w:fill="F4F4F6"/></w:rPr></w:style>"#,
        r#"<w:style w:type="character" w:styleId="Hyperlink"><w:name w:val="Hyperlink"/><w:rPr><w:color w:val="2F7DE1"/><w:u w:val="single"/></w:rPr></w:style>"#,
    ));
    for (i, size) in [40, 28, 24, 22, 22, 22].iter().enumerate() {
        let _ = write!(
            out,
            r#"<w:style w:type="paragraph" w:styleId="Heading{0}"><w:name w:val="heading {0}"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:keepNext/><w:spacing w:before="240" w:after="80"/><w:outlineLvl w:val="{i}"/></w:pPr><w:rPr><w:b/><w:sz w:val="{size}"/></w:rPr></w:style>"#,
            i + 1
        );
    }
    out
}

fn numbering_xml(restarts: &[usize]) -> String {
    let levels = |number: bool| -> String {
        (0..LEVELS)
            .map(|l| {
                let (format, text) =
                    if number { ("decimal", format!("%{}.", l + 1)) } else { ("bullet", ["•", "◦", "▪", "•"][l].into()) };
                format!(
                    r#"<w:lvl w:ilvl="{l}"><w:start w:val="1"/><w:numFmt w:val="{format}"/><w:lvlText w:val="{text}"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="{}" w:hanging="360"/></w:pPr></w:lvl>"#,
                    720 * (l + 1)
                )
            })
            .collect()
    };
    let mut out = String::new();
    for (id, number) in [(0, false), (1, true)] {
        let _ = write!(
            out,
            r#"<w:abstractNum w:abstractNumId="{id}"><w:multiLevelType w:val="hybridMultilevel"/>{}</w:abstractNum>"#,
            levels(number)
        );
    }
    let _ = write!(out, r#"<w:num w:numId="{BULLETS}"><w:abstractNumId w:val="0"/></w:num>"#);
    for (i, level) in restarts.iter().enumerate() {
        let _ = write!(
            out,
            r#"<w:num w:numId="{}"><w:abstractNumId w:val="1"/><w:lvlOverride w:ilvl="{level}"><w:startOverride w:val="1"/></w:lvlOverride></w:num>"#,
            BULLETS + 1 + i as i32
        );
    }
    out
}

#[cfg(test)]
#[path = "docx_tests.rs"]
mod tests;
