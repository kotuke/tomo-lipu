//! Чтение документов Word до 2007 года (`.doc`) по открытому описанию [MS-DOC].
//!
//! Текст лежит кусками в потоке `WordDocument`, а всё о нём в потоке таблиц. Свойства букв и абзацев
//! привязаны не к тексту, а к месту байтов в файле, поэтому каждому знаку сначала находим его байты.

use std::collections::HashMap;

use rune::Block;
use shelf::cfb::{Cfb, decode, page_of_language, u16_at, u32_at};
use shelf::{Imported, tr};

use crate::draft::{Draft, Look, Numbers, Piece, block_of_style, field_link, text_color};
use crate::face::{Align, Face};
use crate::old::{Column, Grid, Row};
use crate::text::Text;

/// Цвета из палитры прежних версий: сам цвет в файле мог и не записаться.
const PALETTE: [u32; 17] = [
    0, 0, 0x0000FF, 0x00FFFF, 0x00FF00, 0xFF00FF, 0xFF0000, 0xFFFF00, 0xFFFFFF, 0x000080, 0x008080, 0x008000, 0x800080, 0x800000, 0x808000,
    0x808080, 0xC0C0C0,
];

/// Места таблиц в заголовке файла, по порядку [MS-DOC].
mod part {
    pub const STYLES: usize = 1;
    pub const LETTERS: usize = 12;
    pub const PARAGRAPHS: usize = 13;
    pub const FONTS: usize = 15;
    pub const PIECES: usize = 33;
    pub const BOXES: usize = 56;
    pub const LISTS: usize = 73;
    pub const OVERRIDES: usize = 74;
}

/// Заголовок, сами данные таблиц и длины частей текста.
struct File {
    main: Vec<u8>,
    table: Vec<u8>,
    data: Vec<u8>,
}

impl File {
    /// Длинные свойства строки не помещаются на странице абзацев. Вместо них в ней
    /// лежит смещение в потоке Data (sprmPHugePapx или sprmPTableProps).
    fn extended(&self, own: &[u8]) -> &[u8] {
        let Some((_, d)) = sprms(own).find(|(code, _)| matches!(code, 0x6646 | 0x646B)) else { return &[] };
        let at = u32_at(d, 0) as usize;
        let len = usize::from(u16_at(&self.data, at));
        self.data.get(at + 2..at + 2 + len).unwrap_or_default()
    }

    fn part(&self, i: usize) -> &[u8] {
        let at = 0x9A + 8 * i;
        let known = usize::from(u16_at(&self.main, 0x98));
        let (from, len) = (u32_at(&self.main, at) as usize, u32_at(&self.main, at + 4) as usize);
        let to = from.saturating_add(len).min(self.table.len());
        if i < known && from < to { &self.table[from..to] } else { &[] }
    }
}

/// Кусок текста: с какого знака, где лежит и по сколько байтов на знак.
struct Run {
    from: usize,
    to: usize,
    at: usize,
    wide: bool,
    /// Свойства всего куска: появляются после быстрого сохранения.
    extra: Vec<u8>,
}

/// Свойство: код и данные.
fn sprms(mut b: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    std::iter::from_fn(move || {
        let code = u16_at(b, 0);
        if b.len() < 3 {
            return None;
        }
        b = &b[2..];
        let len = match code >> 13 {
            0 | 1 => 1,
            2 | 4 | 5 => 2,
            3 => 4,
            7 => 3,
            _ if code == 0xD608 => usize::from(u16_at(b, 0)) + 1,
            // Табуляции, которых больше, чем умещает один байт.
            _ if code == 0xC615 && b[0] == 255 => {
                let gone = usize::from(*b.get(1)?);
                gone * 4 + usize::from(*b.get(2 + gone * 4)?) * 3 + 3
            }
            _ => usize::from(b[0]) + 1,
        };
        let data = b.get(..len)?;
        b = &b[len..];
        Some((code, data))
    })
}

/// Одно свойство всего куска, записанное вместо ссылки на них двумя байтами.
fn small(prm: u16) -> Vec<u8> {
    let code: u16 = match prm >> 1 & 0x7F {
        0x55 => 0x0835,
        0x56 => 0x0836,
        0x57 => 0x0837,
        0x5C => 0x083C,
        0x5E => 0x2A3E,
        0x62 => 0x2A42,
        _ => return Vec::new(),
    };
    [&code.to_le_bytes()[..], &[(prm >> 8) as u8]].concat()
}

fn number(d: &[u8]) -> u32 {
    d.iter().take(4).rev().fold(0, |n, b| n << 8 | u32::from(*b))
}

/// Начертание из свойств поверх `base`.
fn look_of(data: &[u8], base: &Look, fonts: &[String]) -> Look {
    let mut out = base.clone();
    for (code, d) in sprms(data) {
        // 128 значит «как в стиле», 129 «наоборот».
        let toggle = |under: Option<bool>| match d[0] {
            0x80 => under,
            0x81 => Some(under != Some(true)),
            n => Some(n != 0),
        };
        match code {
            0x0835 => out.bold = toggle(base.bold),
            0x0836 => out.italic = toggle(base.italic),
            0x0837 | 0x2A53 => out.strike = toggle(base.strike),
            0x083C => out.hidden = toggle(base.hidden),
            0x2A3E => out.underline = Some(d[0] != 0),
            0x2A42 => out.color = Some(PALETTE.get(usize::from(d[0])).copied().and_then(text_color)),
            0x6870 => {
                let auto = d[3] != 0;
                let rgb = u32::from(d[0]) << 16 | u32::from(d[1]) << 8 | u32::from(d[2]);
                out.color = Some((!auto).then_some(rgb).and_then(text_color));
            }
            0x4A4F => out.font = fonts.get(usize::from(u16_at(d, 0))).filter(|f| !f.is_empty()).cloned(),
            0x4A43 => out.size = Some(u16_at(d, 0)).filter(|s| (1..=3276).contains(s)),
            _ => {}
        }
    }
    out
}

/// Свойства абзаца, которые нам нужны.
#[derive(Clone, Default)]
struct Para {
    list: u16,
    level: u8,
    outline: Option<u8>,
    in_table: bool,
    row_end: bool,
    align: Align,
    border: bool,
}

impl Para {
    fn apply(&mut self, data: &[u8]) {
        for (code, d) in sprms(data) {
            match code {
                0x2403 | 0x2461 => {
                    self.align = match d[0] {
                        1 => Align::Center,
                        2 => Align::End,
                        3..=5 | 7..=9 => Align::Justify,
                        _ => Align::Start,
                    }
                }
                0x260A => self.level = d[0].min(8),
                0x460B => self.list = u16_at(d, 0),
                0x2640 => self.outline = Some(d[0]),
                0x2416 => self.in_table = d[0] != 0,
                0x6649 => self.in_table = number(d) > 0,
                0x2417 => self.row_end = d[0] != 0,
                // Линия сверху или снизу, старая и новая запись.
                0x6424 | 0x6426 => self.border |= d[1] != 0,
                0xC64E | 0xC650 => self.border |= d.get(6).is_some_and(|k| *k != 0 && *k != 0xFF),
                _ => {}
            }
        }
    }
}

/// На знаке конца строки хранятся границы и свойства всех её ячеек (TDefTable).
fn row(parts: [&[u8]; 3]) -> Row {
    let mut row = Row::default();
    for (code, d) in parts.into_iter().flat_map(sprms) {
        match code {
            0xD608 => {
                let Some(&count) = d.get(2) else { continue };
                let count = usize::from(count);
                let edge = |i| i32::from(u16_at(d, 3 + 2 * i) as i16);
                let mut columns = Vec::new();
                for i in 0..count {
                    let at = 5 + 2 * count + 20 * i;
                    let flags = u16_at(d, at);
                    let borders = d.get(at + 4..at + 20).unwrap_or_default();
                    row.lined |= borders.as_chunks::<4>().0.iter().any(|b| !matches!(b[1], 0 | 255));
                    columns.push(Column {
                        end: edge(i + 1) - edge(0),
                        from_left: flags & 3 == 2,
                        from_above: flags & 0x60 == 0x20,
                        down: flags & 0x40 != 0,
                        fill: None,
                    });
                }
                row.columns = columns;
            }
            // Заливка из старой палитры и из SHD (по 22 ячейки на свойство).
            0xD609 => {
                for (col, shd) in row.columns.iter_mut().zip(d[1..].as_chunks::<2>().0) {
                    let color = usize::from((u16_at(shd, 0) >> 5) & 31);
                    col.fill = PALETTE.get(color).copied().filter(|_| color != 0);
                }
            }
            0xD612 | 0xD616 | 0xD60C => {
                let start = match code {
                    0xD616 => 22,
                    0xD60C => 44,
                    _ => 0,
                };
                for (col, shd) in row.columns.iter_mut().skip(start).zip(d[1..].as_chunks::<10>().0) {
                    let color = if u16_at(shd, 8) == 1 { &shd[..4] } else { &shd[4..8] };
                    col.fill = (color[3] == 0).then(|| u32::from_be_bytes([0, color[0], color[1], color[2]]));
                }
            }
            _ => {}
        }
    }
    row
}

#[derive(Default)]
struct Style {
    name: String,
    base: usize,
    letters: Vec<u8>,
    paragraph: Vec<u8>,
}

/// Уровень списка: `None` без знака, `Some(None)` точка, `Some(Some(n))` счёт с `n`.
type Level = Option<Option<u32>>;

struct Reader {
    file: File,
    runs: Vec<Run>,
    /// Места байтов, с которых начинаются новые свойства, и сами свойства.
    letters: Vec<(usize, Vec<u8>)>,
    paragraphs: Vec<(usize, u16, Vec<u8>)>,
    styles: Vec<Style>,
    fonts: Vec<String>,
    lists: HashMap<u32, Vec<Level>>,
    /// Номер списка у абзаца → сам список и уровни, где счёт начинается заново.
    overrides: Vec<(u32, Vec<(u8, u32)>)>,
}

pub fn read(bytes: &[u8]) -> Result<Vec<Imported<Text>>, String> {
    let cfb = Cfb::open(bytes)?;
    if cfb.stream("EncryptedPackage").is_some() {
        return Err(tr!("The file is password-protected.").into());
    }
    let main = cfb.stream("WordDocument").ok_or_else(|| tr!("The file isn’t a Word document.").to_owned())?;
    let flags = u16_at(&main, 0x0A);
    if flags & 0x0100 != 0 {
        return Err(tr!("The file is password-protected.").into());
    }
    match u16_at(&main, 0) {
        0xA5EC => {}
        0xA5DC => return Ok(ancient(&main)),
        _ => return Err(tr!("The file isn’t a Word document.").into()),
    }
    if u16_at(&main, 2) < 0xC0 {
        return Ok(ancient(&main));
    }
    let table = cfb.stream(if flags & 0x0200 != 0 { "1Table" } else { "0Table" }).unwrap_or_default();
    let mut r = Reader {
        file: File { main, table, data: Vec::new() },
        runs: Vec::new(),
        letters: Vec::new(),
        paragraphs: Vec::new(),
        styles: Vec::new(),
        fonts: Vec::new(),
        lists: HashMap::new(),
        overrides: Vec::new(),
    };
    r.runs = r.pieces();
    r.letters = r.pages(part::LETTERS).map(|(at, page, i, count)| (at, letters_of(page, i, count))).collect();
    r.paragraphs = r
        .pages(part::PARAGRAPHS)
        .map(|(at, page, i, count)| {
            let (style, data) = paragraph_of(page, i, count);
            (at, style, data)
        })
        .collect();
    if r.paragraphs.iter().any(|(_, _, own)| sprms(own).any(|(code, _)| matches!(code, 0x6646 | 0x646B))) {
        r.file.data = cfb.stream("Data").unwrap_or_default();
    }
    r.letters.sort_by_key(|l| l.0);
    r.paragraphs.sort_by_key(|p| p.0);
    r.fonts = fonts(r.file.part(part::FONTS));
    r.styles = styles(r.file.part(part::STYLES));
    (r.lists, r.overrides) = (r.read_lists(), r.read_overrides());
    let draft = r.document()?;
    if draft.text.trim().is_empty() && draft.lost.clone().into_notes().is_empty() && r.runs.is_empty() {
        return Err(tr!("The document has no text.").into());
    }
    Ok(draft.trimmed().finish())
}

/// Word 6 и 95 хранили текст подряд, а устройство остального было другим.
fn ancient(main: &[u8]) -> Vec<Imported<Text>> {
    let (from, len) = (u32_at(main, 0x18) as usize, u32_at(main, 0x34) as usize);
    let to = from.saturating_add(len).min(main.len());
    let text = decode(page_of_language(u16_at(main, 6)), main.get(from..to).unwrap_or_default());
    let mut draft = Draft::default();
    let mut fields = 0;
    let mut hidden = 0;
    let mut line = String::new();
    for c in text.chars() {
        match c {
            '\u{13}' => (fields, hidden) = (fields + 1, hidden + 1),
            '\u{14}' => hidden -= i32::from(hidden > 0),
            '\u{15}' => {
                hidden = hidden.min(fields - 1).max(0);
                fields -= i32::from(fields > 0);
            }
            _ if hidden > 0 => {}
            '\r' => draft.paragraph(Block::Paragraph, None, Face::default(), vec![(std::mem::take(&mut line), Vec::new())]),
            '\u{7}' => line += " | ",
            '\u{b}' => line.push('\n'),
            '\t' => line.push('\t'),
            c if c.is_control() => {}
            c => line.push(c),
        }
    }
    draft.paragraph(Block::Paragraph, None, Face::default(), vec![(line, Vec::new())]);
    draft.lost.say(tr!("The file is from Word 95 or older, so only its text was read.").into());
    draft.trimmed().finish()
}

/// Свойства букв `i`-го отрезка страницы.
fn letters_of(page: &[u8], i: usize, count: usize) -> Vec<u8> {
    let at = 2 * usize::from(page[4 * (count + 1) + i]);
    let len = page.get(at).map_or(0, |n| usize::from(*n));
    if at == 0 { Vec::new() } else { page.get(at + 1..at + 1 + len).unwrap_or_default().to_vec() }
}

/// Стиль и свойства `i`-го абзаца страницы.
fn paragraph_of(page: &[u8], i: usize, count: usize) -> (u16, Vec<u8>) {
    let at = page.get(4 * (count + 1) + 13 * i).map_or(0, |n| 2 * usize::from(*n));
    if at == 0 {
        return (0, Vec::new());
    }
    let half = page.get(at).map_or(0, |n| usize::from(*n));
    let (from, len) = if half == 0 { (at + 2, page.get(at + 1).map_or(0, |n| 2 * usize::from(*n))) } else { (at + 1, 2 * half - 1) };
    let data = page.get(from..(from + len).min(page.len())).unwrap_or_default();
    (u16_at(data, 0), data.get(2..).unwrap_or_default().to_vec())
}

fn fonts(b: &[u8]) -> Vec<String> {
    let mut at = 4;
    let mut out = Vec::new();
    for _ in 0..u16_at(b, 0) {
        let len = b.get(at).map_or(0, |n| usize::from(*n));
        let Some(f) = b.get(at + 1..at + 1 + len) else { break };
        out.push(wide(f.get(39..).unwrap_or_default()));
        at += 1 + len;
    }
    out
}

/// Строка UTF-16 до нуля.
fn wide(b: &[u8]) -> String {
    let units: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
    String::from_utf16_lossy(&units)
}

fn styles(b: &[u8]) -> Vec<Style> {
    let head = usize::from(u16_at(b, 0));
    let (count, base) = (u16_at(b, 2), usize::from(u16_at(b, 4)));
    let mut at = 2 + head;
    let mut out = Vec::new();
    for _ in 0..count {
        let len = usize::from(u16_at(b, at));
        let Some(s) = b.get(at + 2..at + 2 + len) else { break };
        at += 2 + len;
        out.push(style(s, base));
    }
    out
}

fn style(s: &[u8], base: usize) -> Style {
    if s.is_empty() {
        return Style { base: 0xFFF, ..Style::default() };
    }
    let kind = u16_at(s, 2) & 0xF;
    let mut out = Style { base: usize::from(u16_at(s, 2) >> 4), ..Style::default() };
    let len = usize::from(u16_at(s, base));
    out.name = wide(s.get(base + 2..base + 2 + 2 * len).unwrap_or_default());
    // Через запятую идут другие имена того же стиля.
    out.name.truncate(out.name.find(',').unwrap_or(out.name.len()));
    // Встроенные стили узнаём по номеру: их имена переведены на язык программы.
    match u16_at(s, 0) & 0xFFF {
        n @ 1..=9 => out.name = format!("heading {n}"),
        62 => out.name = "title".into(),
        _ => {}
    }
    let mut at = base + 2 + 2 * (len + 1);
    let mut next = || {
        at += at % 2;
        let len = usize::from(u16_at(s, at));
        let data = s.get(at + 2..at + 2 + len).unwrap_or_default().to_vec();
        at += 2 + len;
        data
    };
    match kind {
        1 => {
            out.paragraph = next().get(2..).unwrap_or_default().to_vec();
            out.letters = next();
        }
        2 => out.letters = next(),
        _ => {}
    }
    out
}

impl Reader {
    fn pieces(&self) -> Vec<Run> {
        let b = self.file.part(part::PIECES);
        let mut at = 0;
        let mut extras: Vec<&[u8]> = Vec::new();
        while b.get(at) == Some(&1) {
            let len = usize::from(u16_at(b, at + 1));
            extras.push(b.get(at + 3..at + 3 + len).unwrap_or_default());
            at += 3 + len;
        }
        if b.get(at) != Some(&2) {
            return Vec::new();
        }
        let len = u32_at(b, at + 1) as usize;
        let t = &b[(at + 5).min(b.len())..(at + 5).saturating_add(len).min(b.len())];
        let count = t.len().saturating_sub(4) / 12;
        (0..count)
            .map(|i| {
                let d = 4 * (count + 1) + 8 * i;
                let place = u32_at(t, d + 2);
                let wide = place & 0x4000_0000 == 0;
                let place = (place & 0x3FFF_FFFF) as usize;
                let extra = u16_at(t, d + 6);
                let extra =
                    if extra & 1 != 0 { extras.get(usize::from(extra >> 1)).copied().unwrap_or_default().to_vec() } else { small(extra) };
                let (from, to) = (u32_at(t, 4 * i) as usize, u32_at(t, 4 * i + 4) as usize);
                Run { from, to: to.max(from), at: if wide { place } else { place / 2 }, wide, extra }
            })
            .collect()
    }

    /// Отрезки всех страниц свойств: место байта, страница, номер отрезка и сколько их на странице.
    fn pages(&self, part: usize) -> impl Iterator<Item = (usize, &[u8], usize, usize)> {
        let b = self.file.part(part);
        let count = b.len().saturating_sub(4) / 8;
        let pages = (0..count).filter_map(move |i| {
            let at = 512 * (u32_at(b, 4 * (count + 1) + 4 * i) & 0x3F_FFFF) as usize;
            self.file.main.get(at..at + 512)
        });
        pages.flat_map(|page| {
            let count = usize::from(page[511]).min(101);
            (0..count).map(move |i| (u32_at(page, 4 * i) as usize, page, i, count))
        })
    }

    fn read_lists(&self) -> HashMap<u32, Vec<Level>> {
        let b = self.file.part(part::LISTS);
        // Уровни лежат сразу за таблицей, и её длина их не считает.
        let start = u32_at(&self.file.main, 0x9A + 8 * part::LISTS) as usize;
        let all = self.file.table.get(start..).unwrap_or_default();
        let count = usize::from(u16_at(b, 0));
        let mut at = 2 + 28 * count;
        let mut out = HashMap::new();
        for i in 0..count {
            let head = 2 + 28 * i;
            let Some(flags) = b.get(head + 26) else { break };
            let mut levels = Vec::new();
            for _ in 0..if flags & 1 != 0 { 1 } else { 9 } {
                let Some((level, len)) = level(all.get(at..).unwrap_or_default()) else { return out };
                levels.push(level);
                at += len;
            }
            out.insert(u32_at(b, head), levels);
        }
        out
    }

    fn read_overrides(&self) -> Vec<(u32, Vec<(u8, u32)>)> {
        let b = self.file.part(part::OVERRIDES);
        let count = (u32_at(b, 0) as usize).min(b.len() / 16);
        let mut at = 4 + 16 * count;
        let mut out = Vec::new();
        for i in 0..count {
            let head = 4 + 16 * i;
            at += 4;
            let mut starts = Vec::new();
            for _ in 0..b.get(head + 12).copied().unwrap_or(0) {
                let (start, flags) = (u32_at(b, at), u32_at(b, at + 4));
                at += 8;
                let own = if flags & 0x20 != 0 { level(b.get(at..).unwrap_or_default()) } else { None };
                at += own.map_or(0, |(_, len)| len);
                if flags & 0x10 != 0 {
                    let start = own.and_then(|(l, _)| l.flatten()).unwrap_or(start);
                    starts.push(((flags & 0xF) as u8, start));
                }
            }
            out.push((u32_at(b, head), starts));
        }
        out
    }

    /// Место байта для каждого знака с `from` по `to`.
    fn letters_in(&self, from: usize, to: usize) -> Vec<(char, usize, &[u8])> {
        let mut out = Vec::new();
        for r in self.runs.iter().filter(|r| r.from < to && r.to > from) {
            let (a, b) = (r.from.max(from), r.to.min(to));
            let main = &self.file.main;
            if r.wide {
                let at = |i: usize| r.at + 2 * (i - r.from);
                let units: Vec<u16> = (a..b.min(a + main.len())).map(|i| u16_at(main, at(i))).collect();
                let mut i = a;
                for c in char::decode_utf16(units) {
                    let c = c.unwrap_or('\u{FFFD}');
                    out.push((c, at(i), &r.extra[..]));
                    i += c.len_utf16();
                }
            } else {
                let at = r.at + (a - r.from);
                let bytes = main.get(at..(at + b - a).min(main.len())).unwrap_or_default();
                // Сжатый текст всегда западный: русский Word пишет по два байта.
                out.extend(bytes.iter().enumerate().map(|(i, b)| {
                    let c = if b.is_ascii() { char::from(*b) } else { decode(1252, &[*b]).chars().next().unwrap_or(' ') };
                    (c, at + i, &r.extra[..])
                }));
            }
        }
        out
    }

    fn chain(&self, id: usize) -> Vec<&Style> {
        std::iter::successors(self.styles.get(id), |s| self.styles.get(s.base)).take(20).collect()
    }

    fn style_look(&self, id: usize, under: &Look) -> Look {
        self.chain(id).iter().rev().fold(under.clone(), |look, s| look_of(&s.letters, &look, &self.fonts))
    }

    fn document(&self) -> Result<Draft, String> {
        let len = |i: usize| u32_at(&self.file.main, 0x4C + 4 * i) as usize;
        let mut d = Walk::new(self);
        let main = self.letters_in(0, len(0));
        d.walk(&main);
        if d.grid.too_large {
            return Err(tr!("The file is too large.").into());
        }
        let mut draft = d.draft;
        let headers = len(0) + len(1);
        let text: String = self.letters_in(headers, headers + len(2)).into_iter().map(|c| c.0).collect();
        // Рядом с колонтитулами лежат черты над сносками, букв в них нет.
        let full = text.split('\r').filter(|l| l.contains(char::is_alphanumeric)).count();
        draft.lost.add("header or footer was left out.", "headers or footers were left out.", full.min(1));
        let boxes = self.file.part(part::BOXES).len().saturating_sub(4) / 26;
        draft.lost.add("text box was left out.", "text boxes were left out.", if len(6) > 0 { boxes.max(2) - 1 } else { 0 });
        Ok(draft)
    }
}

/// Уровень списка и сколько байтов он занял.
fn level(b: &[u8]) -> Option<(Level, usize)> {
    let head = b.get(..28)?;
    let start = u32_at(head, 0);
    let kind = match head[4] {
        23 => Some(None),
        255 => None,
        // Старые маркеры записаны как номера, в тексте которых самого номера нет.
        _ if head[6..15].iter().all(|b| *b == 0) => Some(None),
        _ => Some(Some(start)),
    };
    let at = 28 + usize::from(head[24]) + usize::from(head[25]);
    let text = usize::from(u16_at(b, at));
    // Обычный отступ это уровень с пустым текстом.
    let kind = kind.filter(|k| k.is_none() || text > 0);
    Some((kind, at + 2 + 2 * text))
}

#[derive(Default)]
struct Field {
    command: String,
    result: bool,
    link: Option<String>,
}

/// Проход по тексту документа.
struct Walk<'a> {
    r: &'a Reader,
    draft: Draft,
    numbers: Numbers<u32>,
    seen: Vec<u16>,
    fields: Vec<Field>,
    pieces: Vec<Piece>,
    grid: Grid,
}

impl<'a> Walk<'a> {
    fn new(r: &'a Reader) -> Self {
        let mut draft = Draft::default();
        for (id, style) in r.styles.iter().enumerate() {
            let block = if id == 0 {
                Block::Paragraph
            } else if let Some(b) = block_of_style(&style.name) {
                b
            } else {
                continue;
            };
            let look = r.style_look(id, &Look::default());
            draft.styles.set(block, look.font, look.size);
        }
        Self { r, draft, numbers: Numbers::default(), seen: Vec::new(), fields: Vec::new(), pieces: Vec::new(), grid: Grid::default() }
    }

    fn walk(&mut self, text: &[(char, usize, &[u8])]) {
        let mut from = 0;
        while from < text.len() && !self.grid.too_large {
            // Свойства абзаца держит его последний знак.
            let end = text[from..].iter().position(|c| matches!(c.0, '\r' | '\u{7}' | '\u{c}')).map_or(text.len() - 1, |i| from + i);
            self.paragraph(&text[from..=end]);
            from = end + 1;
        }
        self.grid.finish(&mut self.draft);
    }

    fn paragraph(&mut self, text: &[(char, usize, &[u8])]) {
        let r = self.r;
        let Some(&(last, at, extra)) = text.last() else { return };
        let i = r.paragraphs.partition_point(|p| p.0 <= at);
        let (style, own) = i.checked_sub(1).map_or((0, &[][..]), |i| (usize::from(r.paragraphs[i].1), &r.paragraphs[i].2[..]));
        // После быстрого сохранения новый стиль записан свойством, а не номером.
        let parts = [own, r.file.extended(own), extra];
        let restyled = parts.into_iter().flat_map(sprms).filter(|(c, _)| *c == 0x4600).last();
        let style = restyled.map_or(style, |(_, d)| usize::from(u16_at(d, 0)));
        let mut p = Para::default();
        for s in r.chain(style).iter().rev() {
            p.apply(&s.paragraph);
        }
        for data in parts {
            p.apply(data);
        }
        if p.row_end {
            return self.grid.row(&mut self.draft, row(parts));
        }
        if p.in_table {
            self.grid.start(&mut self.draft);
        } else {
            self.grid.finish(&mut self.draft);
        }
        let (block, number) = self.block(style, &p);
        let look = r.style_look(style, &Look::default());
        let run = r.letters.partition_point(|l| l.0 <= at);
        let last_style = run.checked_sub(1).map_or(&[][..], |i| &r.letters[i].1[..]);
        let mut end = look_of(last_style, &look, &r.fonts).face(block, &self.draft.styles);
        end.align = p.align;

        let text = if matches!(last, '\r' | '\u{7}' | '\u{c}') { &text[..text.len() - 1] } else { text };
        let mut now: Option<(usize, *const u8, Look)> = None;
        for &(c, at, extra) in text {
            let run = r.letters.partition_point(|l| l.0 <= at);
            if now.as_ref().is_none_or(|n| (n.0, n.1) != (run, extra.as_ptr())) {
                let own = run.checked_sub(1).map_or(&[][..], |i| &r.letters[i].1[..]);
                now = Some((run, extra.as_ptr(), self.look(own, extra, &look)));
            }
            if let Some((_, _, look)) = &now {
                self.letter(c, look, block);
            }
        }

        let pieces = std::mem::take(&mut self.pieces);
        let blank = pieces.iter().all(|(t, _)| t.trim().is_empty());
        // Разрыв страницы сам по себе пустым абзацем не выглядит.
        if last == '\u{c}' && blank {
            return;
        }
        if p.border && blank {
            self.draft.paragraph(Block::Rule, None, Face::default(), Vec::new());
        } else {
            self.draft.paragraph(block, number, end, pieces);
        }
        if p.in_table && last == '\u{7}' {
            self.grid.end(&mut self.draft);
        }
    }

    fn look(&mut self, own: &[u8], extra: &[u8], paragraph: &Look) -> Look {
        let mut base = paragraph.clone();
        for (code, d) in sprms(own).chain(sprms(extra)) {
            match code {
                0x4A30 => base = self.r.style_look(usize::from(u16_at(d, 0)), &base),
                0x0800 if d[0] != 0 => {
                    self.draft.lost.add("tracked change was accepted.", "tracked changes were accepted.", 1);
                    return Look { hidden: Some(true), ..Look::default() };
                }
                0x0801 if d[0] != 0 => {
                    self.draft.lost.add("tracked change was accepted.", "tracked changes were accepted.", 1);
                }
                0x6A09 => {
                    self.draft.lost.add("symbol was left out.", "symbols were left out.", 1);
                    return Look { hidden: Some(true), ..Look::default() };
                }
                _ => {}
            }
        }
        look_of(extra, &look_of(own, &base, &self.r.fonts), &self.r.fonts)
    }

    fn letter(&mut self, c: char, look: &Look, block: Block) {
        let mut lose = |one, many| self.draft.lost.add(one, many, 1);
        let c = match c {
            '\u{13}' => return self.fields.push(Field::default()),
            '\u{14}' => {
                if let Some(f) = self.fields.last_mut() {
                    f.result = true;
                    f.link = field_link(&f.command);
                }
                return;
            }
            '\u{15}' => return drop(self.fields.pop()),
            '\u{1}' | '\u{8}' => {
                // Внутри команды поля эти знаки служебные.
                if self.fields.iter().all(|f| f.result) {
                    lose("image or object was left out.", "images or objects were left out.");
                }
                return;
            }
            '\u{2}' => return lose("footnote was left out.", "footnotes were left out."),
            '\u{5}' => return lose("comment was left out.", "comments were left out."),
            '\u{b}' => '\n',
            '\u{1e}' => '\u{2011}',
            '\u{1f}' => '\u{ad}',
            '\u{f000}'..='\u{f0ff}' => return lose("symbol was left out.", "symbols were left out."),
            '\t' => '\t',
            c if c.is_control() => return,
            c => c,
        };
        if let Some(f) = self.fields.iter_mut().rev().find(|f| !f.result) {
            f.command.push(c);
            return;
        }
        if look.hidden == Some(true) {
            return;
        }
        let link = self.fields.iter().rev().find_map(|f| f.link.as_deref());
        let marks = look.marks(link, block, &self.draft.styles);
        match self.pieces.last_mut() {
            Some((t, m)) if *m == marks => t.push(c),
            _ => self.pieces.push((c.into(), marks)),
        }
    }

    fn block(&mut self, style: usize, p: &Para) -> (Block, Option<u32>) {
        let chain = self.r.chain(style);
        let named = chain.iter().find_map(|s| block_of_style(&s.name));
        if let Some(b) = named.filter(|b| b.is_heading() || *b == Block::Code) {
            return (b, None);
        }
        if let Some(l) = p.outline.filter(|l| *l < 9) {
            return (Block::Heading(l + 1).normalize(), None);
        }
        let found = usize::from(p.list).checked_sub(1).and_then(|i| self.r.overrides.get(i));
        if let Some((id, starts)) = found {
            let level = self.r.lists.get(id).and_then(|l| l.get(usize::from(p.level)).or(l.first())).copied().flatten();
            match level {
                Some(None) => return (Block::Bullet(p.level).normalize(), None),
                Some(Some(start)) => {
                    let first = !self.seen.contains(&p.list);
                    if first {
                        self.seen.push(p.list);
                    }
                    let restart = starts.iter().find(|(l, _)| *l == p.level).map(|(_, n)| *n).filter(|_| first);
                    let n = match restart {
                        Some(n) => self.numbers.restart(*id, p.level, n),
                        None => self.numbers.next(*id, p.level, start),
                    };
                    return (Block::Numbered(p.level).normalize(), Some(n));
                }
                None => {}
            }
        }
        (named.unwrap_or(Block::Paragraph), None)
    }
}
