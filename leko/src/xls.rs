//! Чтение книг Excel до 2007 года (`.xls`) по открытому описанию [MS-XLS].
//!
//! Книга это поток записей: код, длина, данные. Формулы записаны не текстом, а знаками обратной польской
//! записи. Формула, которую не удалось прочитать, показывается своим значением.

use shelf::cfb::{Cfb, decode, u16_at, u32_at};

use super::*;

/// Книги Excel 5 и 95: строки в них однобайтные, а формулы устроены иначе и читаются значениями.
const OLD: u16 = 0x0500;

struct Record<'a> {
    kind: u16,
    data: &'a [u8],
}

/// Записи потока, начиная с места `at`.
fn records(b: &[u8], mut at: usize) -> impl Iterator<Item = Record<'_>> {
    std::iter::from_fn(move || {
        let data = b.get(at + 4..at + 4 + usize::from(u16_at(b, at + 2)))?;
        let kind = u16_at(b, at);
        at += 4 + data.len();
        Some(Record { kind, data })
    })
}

/// Лист книги, как его называет оглавление.
struct Bound {
    name: String,
    at: usize,
    hidden: bool,
    sheet: bool,
}

#[derive(Default)]
struct Book8 {
    old: bool,
    page: u16,
    since_1904: bool,
    bounds: Vec<Bound>,
    strings: Vec<String>,
    fonts: Vec<(bool, bool, u16)>,
    formats: HashMap<u16, Kind>,
    palette: Vec<u32>,
    styles: Vec<(Style, Kind)>,
    names: Vec<String>,
    /// Какие из перечисленных книг это она сама, и пары «книга, лист с, лист по».
    own: Vec<bool>,
    links: Vec<(u16, u16, u16)>,
    open: usize,
}

/// Куски строки, разорванной продолжениями: каждое начинается со своего признака ширины.
struct Text8<'a> {
    parts: Vec<&'a [u8]>,
    part: usize,
    at: usize,
}

impl Text8<'_> {
    fn byte(&mut self) -> Option<u8> {
        while self.at >= self.parts.get(self.part)?.len() {
            (self.part, self.at) = (self.part + 1, 0);
        }
        self.at += 1;
        Some(self.parts[self.part][self.at - 1])
    }

    fn number(&mut self, bytes: usize) -> Option<usize> {
        (0..bytes).try_fold(0, |n, i| Some(n | usize::from(self.byte()?) << (8 * i)))
    }

    fn string(&mut self) -> Option<String> {
        let len = self.number(2)?;
        let flags = self.byte()?;
        let runs = if flags & 8 != 0 { self.number(2)? } else { 0 };
        let extra = if flags & 4 != 0 { self.number(4)? } else { 0 };
        let mut wide = flags & 1 != 0;
        let mut units = Vec::with_capacity(len.min(32_768));
        while units.len() < len {
            if self.at >= self.parts.get(self.part)?.len() {
                (self.part, self.at) = (self.part + 1, 0);
                wide = self.byte()? & 1 != 0;
            }
            units.push(self.number(if wide { 2 } else { 1 })? as u16);
        }
        for _ in 0..(4 * runs).saturating_add(extra) {
            self.byte()?;
        }
        Some(String::from_utf16_lossy(&units))
    }
}

/// Строка внутри записи: `len` знаков, перед которыми стоит признак ширины. Отдаёт и её длину в байтах.
fn short(b: &[u8], len: usize) -> (String, usize) {
    let wide = b.first().is_some_and(|f| f & 1 != 0);
    let size = if wide { 2 * len } else { len };
    let raw = b.get(1..1 + size).unwrap_or_default();
    let units: Vec<u16> =
        if wide { raw.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect() } else { raw.iter().map(|b| u16::from(*b)).collect() };
    (String::from_utf16_lossy(&units), 1 + size)
}

pub fn read(bytes: &[u8]) -> Result<Vec<Imported<Book>>, String> {
    let cfb = Cfb::open(bytes)?;
    if cfb.stream("EncryptedPackage").is_some() {
        return Err(tr!("The file is password-protected.").into());
    }
    let stream = cfb.stream("Workbook").or_else(|| cfb.stream("Book"));
    let stream = stream.ok_or_else(|| tr!("The file isn’t an Excel workbook.").to_owned())?;
    let lock = records(&stream, 0).take_while(|r| r.kind != 0x000A).find(|r| r.kind == 0x002F);
    let stream = match lock {
        Some(l) => xls_lock::open(&stream, l.data).ok_or_else(|| tr!("The file is password-protected.").to_owned())?,
        None => stream,
    };
    let mut notes = Losses::default();
    let sheet = Book8::globals(&stream)?.sheets(&stream, &mut notes)?;
    Ok(vec![Imported { name: None, place: String::new(), body: Book::new(sheet), notes }])
}

impl Book8 {
    fn globals(stream: &[u8]) -> Result<Self, String> {
        let mut b = Self { page: 1252, palette: INDEXED.to_vec(), ..Self::default() };
        let mut looks = Vec::new();
        let mut table: Vec<&[u8]> = Vec::new();
        let mut last = 0;
        for r in records(stream, 0) {
            let d = r.data;
            match r.kind {
                0x0809 => b.old = u16_at(d, 0) <= OLD,
                0x000A => break,
                0x0042 => {
                    // У Mac и у новых книг здесь особые номера.
                    b.page = match u16_at(d, 0) {
                        0x8000 => 10_000,
                        0x8001 => 1252,
                        n => n,
                    }
                }
                0x0022 => b.since_1904 = u16_at(d, 0) == 1,
                0x003D => b.open = usize::from(u16_at(d, 10)),
                0x0085 => {
                    let len = d.get(6).map_or(0, |n| usize::from(*n));
                    let name = b.text(d.get(7..).unwrap_or_default(), len);
                    let hidden = d.get(4).is_some_and(|f| f & 3 != 0);
                    b.bounds.push(Bound { name, at: u32_at(d, 0) as usize, hidden, sheet: d.get(5) == Some(&0) });
                }
                0x0031 => b.fonts.push((u16_at(d, 6) >= 600, u16_at(d, 2) & 2 != 0, u16_at(d, 4))),
                0x041E => {
                    let code = if b.old {
                        b.text(d.get(3..).unwrap_or_default(), d.get(2).map_or(0, |n| usize::from(*n)))
                    } else {
                        short(d.get(4..).unwrap_or_default(), usize::from(u16_at(d, 2))).0
                    };
                    b.formats.insert(u16_at(d, 0), classify(&code));
                }
                0x0092 => {
                    for (i, c) in d.get(2..).unwrap_or_default().as_chunks::<4>().0.iter().enumerate().take(56) {
                        b.palette[i] = u32::from(c[0]) << 16 | u32::from(c[1]) << 8 | u32::from(c[2]);
                    }
                }
                0x00E0 => looks.push(d),
                0x00FC => table.push(d.get(8..).unwrap_or_default()),
                0x003C if last == 0x00FC => {
                    table.push(d);
                    // Продолжений бывает несколько подряд.
                    continue;
                }
                0x0018 => {
                    let len = d.get(3).map_or(0, |n| usize::from(*n));
                    b.names.push(short(d.get(14..).unwrap_or_default(), len).0);
                }
                0x01AE => b.own.push(u16_at(d, 2) == 0x0401),
                0x0017 if !b.old => {
                    b.links.extend(d.get(2..).unwrap_or_default().as_chunks::<6>().0.iter().map(|c| (u16_at(c, 0), u16_at(c, 2), u16_at(c, 4))));
                }
                _ => {}
            }
            last = r.kind;
        }
        let mut text = Text8 { parts: table, part: 0, at: 0 };
        while let Some(s) = text.string() {
            b.strings.push(s);
        }
        b.styles = looks.into_iter().map(|d| b.style(d)).collect();
        Ok(b)
    }

    /// Имя из `len` знаков, как его пишет эта версия.
    fn text(&self, b: &[u8], len: usize) -> String {
        if self.old { decode(self.page, b.get(..len).unwrap_or_default()) } else { short(b, len).0 }
    }

    fn color(&self, i: u16) -> Option<u32> {
        match i {
            0..=7 => INDEXED.get(usize::from(i)).copied(),
            _ => self.palette.get(usize::from(i) - 8).copied(),
        }
    }

    fn style(&self, d: &[u8]) -> (Style, Kind) {
        let kind = u16_at(d, 2);
        let kind = self.formats.get(&kind).copied().unwrap_or_else(|| builtin(u32::from(kind)));
        // Четвёртого шрифта в этих файлах не бывает: его номер пропущен.
        let font = usize::from(u16_at(d, 0));
        let (bold, italic, color) = self.fonts.get(if font > 4 { font - 1 } else { font }).copied().unwrap_or_default();
        let (pattern, fore) = if self.old {
            let c = u32_at(d, 8);
            (c >> 16 & 0x3F, (c & 0x7F) as u16)
        } else {
            (u32_at(d, 14) >> 26, u16_at(d, 18) & 0x7F)
        };
        let style = Style {
            format: kind.format(),
            bold,
            italic,
            color: self.color(color).filter(|c| *c != BLACK),
            fill: (pattern == 1).then(|| self.color(fore)).flatten().filter(|c| *c != 0xFF_FFFF),
            align: match d.get(6).copied().unwrap_or(0) & 7 {
                1 => Some(HAlign::Left),
                2 | 6 => Some(HAlign::Center),
                3 => Some(HAlign::Right),
                _ => None,
            },
            ..Style::default()
        };
        (style, kind)
    }

    fn sheets(&self, stream: &[u8], lost: &mut Losses) -> Result<Sheet, String> {
        let names = unique(self.bounds.iter().map(|b| b.name.as_str()));
        let mut pages = Vec::new();
        let mut open = 0;
        // Если скрыты все листы, показать больше нечего.
        let any = self.bounds.iter().any(|b| b.sheet && !b.hidden);
        for (i, b) in self.bounds.iter().enumerate() {
            if !b.sheet {
                lost.add("chart sheet was left out.", "chart sheets were left out.", 1);
            } else if b.hidden && any {
                lost.add("hidden sheet was left out.", "hidden sheets were left out.", 1);
            } else {
                if i == self.open {
                    open = pages.len();
                }
                pages.push(self.page(i, &names, stream, lost));
            }
        }
        if pages.is_empty() {
            return Err(tr!("There are no sheets to open in this file.").into());
        }
        let cx = Context { strings: Vec::new(), styles: Styles::default(), since_1904: self.since_1904, stale: false };
        let mut sheet = settle(pages, &cx, lost);
        sheet.open(open);
        Ok(sheet)
    }

    fn page<'a>(&'a self, i: usize, names: &'a [String], stream: &'a [u8], lost: &mut Losses) -> Raw {
        let mut s = SheetReader {
            book: self,
            names,
            cells: BTreeMap::new(),
            formulas: Vec::new(),
            shared: HashMap::new(),
            waiting: None,
            last: Pos::default(),
            outside: 0,
            breaks: 0,
            valued: 0,
        };
        let mut widths = [WIDTH; COLS];
        let (mut hidden, mut merged, mut links, mut notes, mut objects, mut rules, mut checks) = (0, 0, 0, 0, 0, 0, 0);
        let mut depth = 0;
        for r in records(stream, self.bounds[i].at) {
            let d = r.data;
            match r.kind {
                0x0809 => depth += 1,
                0x000A => {
                    depth -= 1;
                    if depth <= 0 {
                        break;
                    }
                }
                // Внутри листа лежат ещё и книги диаграмм.
                _ if depth > 1 => {}
                0x007D => {
                    let (from, to) = (usize::from(u16_at(d, 0)), usize::from(u16_at(d, 2)));
                    if u16_at(d, 8) & 1 != 0 {
                        hidden += usize::from(from < COLS);
                    } else {
                        let width = (f32::from(u16_at(d, 4)) / 256.0 * DIGIT).round().clamp(MIN_COL, 255.0 * DIGIT);
                        for w in widths.iter_mut().take(to.saturating_add(1)).skip(from) {
                            *w = width;
                        }
                    }
                }
                0x0208 => hidden += usize::from(u16_at(d, 12) & 0x20 != 0),
                0x00E5 => merged += usize::from(u16_at(d, 0)),
                0x01B8 => links += 1,
                0x001C => notes += 1,
                0x005D => objects += usize::from(!matches!(u16_at(d, 4), 0x19)),
                0x01B1 => rules += 1,
                0x01BE => checks += 1,
                _ => s.record(r.kind, d),
            }
        }
        s.finish();
        lost.add(OUTSIDE.0, OUTSIDE.1, s.outside);
        lost.add("formula was replaced with its value.", "formulas were replaced with their values.", s.valued);
        lost.add("cell had line breaks, now spaces.", "cells had line breaks, now spaces.", s.breaks);
        lost.add("hidden row or column is now visible.", "hidden rows or columns are now visible.", hidden);
        lost.add("merged area was split into cells.", "merged areas were split into cells.", merged);
        lost.add("link became plain text.", "links became plain text.", links);
        lost.add("input rule was left out.", "input rules were left out.", checks);
        lost.add("chart or image was left out.", "charts or images were left out.", objects);
        lost.add("comment was left out.", "comments were left out.", notes);
        lost.add("conditional formatting rule was left out.", "conditional formatting rules were left out.", rules);
        Raw { id: i as PageId + 1, name: names[i].clone(), widths, cells: s.cells }
    }
}

struct SheetReader<'a> {
    book: &'a Book8,
    names: &'a [String],
    cells: BTreeMap<Pos, Cell>,
    /// Формулы разбираются в конце: общая для нескольких ячеек записана отдельно.
    formulas: Vec<(Pos, &'a [u8])>,
    shared: HashMap<Pos, &'a [u8]>,
    /// Формула, текст которой придёт следующей записью.
    waiting: Option<Pos>,
    /// Последняя ячейка с формулой: к ней относится общая формула за ней.
    last: Pos,
    outside: usize,
    breaks: usize,
    valued: usize,
}

impl<'a> SheetReader<'a> {
    fn put(&mut self, p: Pos, look: u16, saved: Saved) {
        let (style, kind) = self.book.styles.get(usize::from(look)).copied().unwrap_or_default();
        if !on_sheet(p) {
            self.outside += usize::from(saved != Saved::Nothing);
            return;
        }
        let saved = match saved {
            Saved::Text(t) if t.contains(['\n', '\r']) => {
                self.breaks += 1;
                Saved::Text(t.replace("\r\n", " ").replace(['\n', '\r'], " "))
            }
            s => s,
        };
        if saved != Saved::Nothing || style != Style::default() {
            self.cells.insert(p, Cell { style, kind, formula: None, saved });
        }
    }

    fn record(&mut self, kind: u16, d: &'a [u8]) {
        let p = Pos::new(usize::from(u16_at(d, 0)), usize::from(u16_at(d, 2)));
        let look = u16_at(d, 4);
        let float = |at: usize| d.get(at..at + 8).and_then(|b| b.try_into().ok()).map_or(0.0, f64::from_le_bytes);
        match kind {
            0x0203 => self.put(p, look, Saved::Num(float(6))),
            0x027E => self.put(p, look, Saved::Num(packed(u32_at(d, 6)))),
            0x00BD => {
                for (i, c) in d.get(4..d.len().saturating_sub(2)).unwrap_or_default().as_chunks::<6>().0.iter().enumerate() {
                    self.put(Pos::new(p.row, p.col + i), u16_at(c, 0), Saved::Num(packed(u32_at(c, 2))));
                }
            }
            0x00FD => {
                let text = self.book.strings.get(u32_at(d, 6) as usize).cloned().unwrap_or_default();
                self.put(p, look, Saved::Text(text));
            }
            0x0204 | 0x00D6 => {
                let len = usize::from(u16_at(d, 6));
                let text = self.book.text(d.get(8..).unwrap_or_default(), len);
                self.put(p, look, Saved::Text(text));
            }
            0x0205 => {
                let v = d.get(6).copied().unwrap_or(0);
                self.put(p, look, if d.get(7) == Some(&1) { Saved::Err(fault(v).into()) } else { Saved::Bool(v != 0) });
            }
            0x0201 => self.put(p, look, Saved::Nothing),
            0x00BE => {
                for (i, c) in d.get(4..d.len().saturating_sub(2)).unwrap_or_default().as_chunks::<2>().0.iter().enumerate() {
                    self.put(Pos::new(p.row, p.col + i), u16_at(c, 0), Saved::Nothing);
                }
            }
            0x0006 | 0x0206 | 0x0406 => {
                let (tag, special) = (d.get(6).copied().unwrap_or(0), u16_at(d, 12) == 0xFFFF);
                let v = d.get(8).copied().unwrap_or(0);
                let saved = match tag {
                    _ if !special => Saved::Num(float(6)),
                    0 | 3 => Saved::Text(String::new()),
                    1 => Saved::Bool(v != 0),
                    2 => Saved::Err(fault(v).into()),
                    _ => Saved::Nothing,
                };
                self.put(p, look, saved);
                self.waiting = (special && tag == 0).then_some(p);
                self.last = p;
                if on_sheet(p) {
                    let len = usize::from(u16_at(d, 20));
                    self.formulas.push((p, d.get(22..22 + len).unwrap_or_default()));
                }
            }
            0x04BC => {
                let len = usize::from(u16_at(d, 8));
                self.shared.insert(self.last, d.get(10..10 + len).unwrap_or_default());
            }
            0x0207 => {
                if let Some(p) = self.waiting.take() {
                    let len = usize::from(u16_at(d, 0));
                    let text = self.book.text(d.get(2..).unwrap_or_default(), len);
                    if let Some(c) = self.cells.get_mut(&p) {
                        c.saved = Saved::Text(text.replace("\r\n", " ").replace(['\n', '\r'], " "));
                    }
                }
            }
            _ => {}
        }
    }

    fn finish(&mut self) {
        for (p, src) in std::mem::take(&mut self.formulas) {
            // Знак 1 отсылает к общей формуле, записанной у первой ячейки.
            let shared = src.first() == Some(&1);
            let from = Pos::new(usize::from(u16_at(src, 1)), usize::from(u16_at(src, 3)));
            let code = if shared { self.shared.get(&from).copied() } else { Some(src) };
            let text = code.and_then(|c| self.formula(c, p));
            let Some(c) = self.cells.get_mut(&p) else { continue };
            // Вместо незнакомой формулы остаётся её значение.
            self.valued += usize::from(text.is_none());
            c.formula = text.map(|t| whole_columns(&t));
        }
    }

    /// Формула обычной записью. `None`, если в ней есть то, чего мы не знаем.
    fn formula(&self, b: &[u8], p: Pos) -> Option<String> {
        const SIGNS: [&str; 12] = ["+", "-", "*", "/", "^", "&", "<", "<=", "=", ">=", ">", "<>"];
        let mut stack: Vec<String> = Vec::new();
        let mut at = 0;
        while let Some(&code) = b.get(at) {
            let d = &b[at + 1..];
            // Три вида одного знака различаются тем, что формула ждёт: ссылку, число или массив.
            let kind = if code >= 0x20 { code & 0x1F | 0x20 } else { code };
            let old = self.book.old;
            let len = match kind {
                // До Excel 97 столбец занимал один байт, а строка с признаками два.
                0x17 if old => 1 + usize::from(*d.first()?),
                0x24 | 0x2A | 0x2C if old => 3,
                0x25 | 0x2B | 0x2D if old => 6,
                0x23 | 0x39..=0x3D if old => return None,
                0x03..=0x16 => 0,
                0x17 => 1 + short(d.get(1..)?, usize::from(*d.first()?)).1,
                0x19 if d.first()? & 4 != 0 => 3 + 2 * (usize::from(u16_at(d, 1)) + 1),
                0x19 => 3,
                0x1C | 0x1D => 1,
                0x1E | 0x21 => 2,
                0x1F | 0x25 | 0x2B | 0x2D => 8,
                0x22 => 3,
                0x23 | 0x24 | 0x2A | 0x2C => 4,
                0x26..=0x28 | 0x39 | 0x3A | 0x3C => 6,
                0x29 => 2,
                0x3B | 0x3D => 10,
                _ => return None,
            };
            let d = d.get(..len)?;
            at += 1 + len;
            let mut take = |n: usize| stack.len().checked_sub(n).map(|from| stack.split_off(from));
            let text = match kind {
                0x03..=0x0E => take(2)?.join(SIGNS[usize::from(kind) - 3]),
                0x11 => take(2)?.join(":"),
                0x12 => format!("+{}", take(1)?[0]),
                0x13 => format!("-{}", take(1)?[0]),
                0x14 => format!("{}%", take(1)?[0]),
                0x15 => format!("({})", take(1)?[0]),
                0x16 => String::new(),
                0x17 => format!("\"{}\"", self.book.text(&d[1..], usize::from(d[0])).replace('"', "\"\"")),
                0x19 if d[0] & 0x10 != 0 => format!("SUM({})", take(1)?[0]),
                0x19 | 0x26..=0x29 => continue,
                0x1C => fault(d[0]).to_owned(),
                0x1D => if d[0] != 0 { "TRUE" } else { "FALSE" }.to_owned(),
                0x1E => u16_at(d, 0).to_string(),
                0x1F => format::exact(f64::from_le_bytes(d.try_into().ok()?), Format::General),
                0x21 if matches!(u16_at(d, 0), 34 | 35) => if u16_at(d, 0) == 34 { "TRUE" } else { "FALSE" }.to_owned(),
                0x21 => {
                    let (name, count) = FIXED.iter().find(|(id, ..)| *id == u16_at(d, 0)).map(|(_, name, n)| (*name, *n))?;
                    format!("{name}({})", take(count)?.join(","))
                }
                0x22 => {
                    let mut args = take(usize::from(d[0] & 0x7F))?;
                    let id = u16_at(d, 1) & 0x7FFF;
                    // 255 это функция, которой в той версии ещё не было: её имя лежит первым.
                    let name = if id == 255 { args.drain(..1).next()? } else { VARIED.iter().find(|(n, _)| *n == id)?.1.to_owned() };
                    format!("{name}({})", args.join(","))
                }
                0x23 => {
                    let name = self.book.names.get(usize::from(u16_at(d, 0)).checked_sub(1)?)?;
                    name.strip_prefix("_xlfn.")?.to_owned()
                }
                0x24 | 0x2C if old => place(&wide(d), 0, 2, (kind == 0x2C).then_some(p))?,
                0x25 | 0x2D if old => area(&wide(d), (kind == 0x2D).then_some(p))?,
                0x24 => place(d, 0, 2, None)?,
                0x25 => area(d, None)?,
                0x2A | 0x2B | 0x3C | 0x3D => "#REF!".to_owned(),
                0x2C => place(d, 0, 2, Some(p))?,
                0x2D => area(d, Some(p))?,
                0x3A => self.sheet(u16_at(d, 0))? + &place(&d[2..], 0, 2, None)?,
                0x3B => self.sheet(u16_at(d, 0))? + &area(&d[2..], None)?,
                _ => return None,
            };
            stack.push(text);
        }
        stack.pop().filter(|_| stack.is_empty())
    }

    /// Имя листа для ссылки на него.
    fn sheet(&self, link: u16) -> Option<String> {
        let (book, first, last) = *self.book.links.get(usize::from(link))?;
        let own = *self.book.own.get(usize::from(book))? && first == last;
        own.then(|| self.names.get(usize::from(first)).map(|n| sheet_ref(n) + "!")).flatten()
    }
}

/// Адрес прежней записи в новом виде: признаки переезжают из номера строки в номер столбца.
fn wide(d: &[u8]) -> Vec<u8> {
    let rows = d.len() / 3;
    let row = |i: usize| u16_at(d, 2 * i);
    // Столбец до самого низа листа, где было 16 384 строки.
    let whole = rows == 2 && row(0) & 0x3FFF == 0 && row(1) & 0x3FFF == 0x3FFF;
    let line = |i: usize| if whole && i == 1 { 0xFFFF } else { row(i) & 0x3FFF };
    let column = |i: usize| u16::from(d[2 * rows + i]) | row(i) & 0xC000;
    (0..rows).map(line).chain((0..rows).map(column)).flat_map(u16::to_le_bytes).collect()
}

/// Адрес из двух чисел. В общей формуле `from` это её ячейка, а сами числа сдвиги от неё.
fn place(d: &[u8], row: usize, col: usize, from: Option<Pos>) -> Option<String> {
    let (r, c) = (u16_at(d, row), u16_at(d, col));
    let (free_row, free_col) = (c & 0x8000 != 0, c & 0x4000 != 0);
    let mut r = usize::from(r);
    let mut c = usize::from(c & 0xFF);
    if let Some(p) = from {
        // Сдвиги считаются по кругу листа из 65 536 строк и 256 столбцов.
        r = if free_row { (r + p.row) & 0xFFFF } else { r };
        c = if free_col { (c + p.col) & 0xFF } else { c };
    }
    let name = column(c);
    Some(format!("{}{name}{}{}", if free_col { "" } else { "$" }, if free_row { "" } else { "$" }, r + 1))
}

fn area(d: &[u8], from: Option<Pos>) -> Option<String> {
    // Столбец целиком.
    if from.is_none() && u16_at(d, 0) == 0 && u16_at(d, 2) == 0xFFFF {
        return Some(format!("{}:{}", column(usize::from(d[4])), column(usize::from(d[6]))));
    }
    Some(format!("{}:{}", place(d, 0, 4, from)?, place(d, 2, 6, from)?))
}

fn column(mut c: usize) -> String {
    let mut out = String::new();
    loop {
        out.insert(0, char::from(b'A' + (c % 26) as u8));
        if c < 26 {
            return out;
        }
        c = c / 26 - 1;
    }
}

/// Функции с постоянным числом аргументов: номер, имя и сколько их.
const FIXED: [(u16, &str, usize); 5] = [(24, "ABS", 1), (27, "ROUND", 2), (38, "NOT", 1), (346, "COUNTIF", 2), (480, "IFERROR", 2)];
const VARIED: [(u16, &str); 11] = [
    (0, "COUNT"),
    (1, "IF"),
    (4, "SUM"),
    (5, "AVERAGE"),
    (6, "MIN"),
    (7, "MAX"),
    (36, "AND"),
    (37, "OR"),
    (59, "PMT"),
    (169, "COUNTA"),
    (345, "SUMIF"),
];

/// Число в четырёх байтах: целое или верхняя половина обычного, иногда в сто раз больше.
fn packed(n: u32) -> f64 {
    let v = if n & 2 != 0 { f64::from(n as i32 >> 2) } else { f64::from_bits(u64::from(n & !3) << 32) };
    if n & 1 != 0 { v / 100.0 } else { v }
}

fn fault(code: u8) -> &'static str {
    match code {
        0x00 => "#NULL!",
        0x07 => "#DIV/0!",
        0x0F => "#VALUE!",
        0x17 => "#REF!",
        0x1D => "#NAME?",
        0x24 => "#NUM!",
        _ => "#N/A",
    }
}

#[cfg(test)]
#[path = "old_tests.rs"]
mod tests;
