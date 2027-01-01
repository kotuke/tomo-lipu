//! Правки в чужой книге Excel: меняются только затронутые ячейки, остальной файл остаётся как был.
//! Графики, скрытые листы и некоторые свойства оформления приложение не показывает, поэтому потерять их молча
//! нельзя: правка, которой они мешают, возвращает ошибку.

use std::collections::{BTreeMap, BTreeSet};

use shelf::ooxml::{Splices, append, parse, retag};
use shelf::tr;

use super::*;

#[path = "xlsx_lines.rs"]
mod lines;
use crate::formula::{OLD_COLS, taller};
use crate::lines::{Axis, Op};
use crate::sheet::Entry;
use crate::state::GRADE;

fn unknown() -> String {
    tr!("This file is built in a way that can’t be changed safely.").to_owned()
}

/// Содержимое без разницы в записи: для Excel `sum(a1)` и `SUM(A1)` одно и то же.
pub(super) fn content_of(page: &Page, names: &Names, p: Pos) -> Entry {
    match page.entry(p) {
        Entry::Formula(s) => match foreign_formula(s.trim_start_matches('='), names) {
            Some(f) => Entry::Formula(f),
            // Такая формула уходит в файл текстом.
            None => Entry::Const(Value::Text(s)),
        },
        Entry::Const(Value::Text(t)) if t.trim().is_empty() => Entry::Empty,
        e => e,
    }
}

pub(super) fn near(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Num(a), Value::Num(b)) => (a - b).abs() <= 1e-12 * b.abs().max(1.0),
        _ => a == b,
    }
}

pub(super) fn same_content(a: &Entry, b: &Entry) -> bool {
    match (a, b) {
        (Entry::Const(a), Entry::Const(b)) => near(a, b),
        _ => a == b,
    }
}

/// Пометки «меньше нуля» и «больше единицы» живут в файле отдельно, правилами.
pub(super) fn look(page: &Page, p: Pos) -> Style {
    Style { alert: None, ..page.style(p) }
}

pub(super) fn positions(a: &Page, b: &Page) -> BTreeSet<Pos> {
    a.cells().chain(b.cells()).map(|(p, ..)| p).collect()
}

/// Прежде переносы в тексте заменялись пробелами, а пустая ячейка с одними границами
/// считалась пустой и не попадала в документ. Восстанавливаем и такие ячейки.
fn restore_layout(page: &mut Page, file: &Page) {
    page.layout = file.layout.clone();
    let extra: Vec<_> = file.cells().filter_map(|(p, input, st)| {
        let ours = page.style(p);
        let style = Style { valign: st.valign, wrap: st.wrap, borders: st.borders, ..ours };
        let text = page.input(p);
        let breaks = input.contains(['\n', '\r']) && !input.starts_with('=')
            && format::literal(&input.strip_prefix('\'').unwrap_or(input).replace("\r\n", " ").replace(['\n', '\r'], " ")) == text;
        (style != ours || breaks).then(|| (p, if breaks { input } else { text }.to_owned(), style))
    }).collect();
    page.fill(extra);
}

/// Локальная копия хранит готовые RGB. Когда в ней осталась правка до обновления,
/// не принимаем старое прочтение палитры за перекраску пользователем.
fn restore_colors(page: &mut Page, file: &Page) {
    for (&p, before) in &file.old_colors {
        let mut style = page.style(p);
        let from = file.style(p);
        if style.fill == before.fill {
            style.fill = from.fill;
            style.fill_alpha = from.fill_alpha;
        }
        if style.color == before.color {
            style.color = from.color;
        }
        for (i, line) in style.borders.iter_mut().enumerate() {
            if *line == before.borders[i] {
                *line = from.borders[i];
            }
        }
        if style != page.style(p) {
            page.fill([(p, page.input(p).to_owned(), style)]);
        }
    }
}

/// Лист прежней версии вместе с тем в файле, чего та не видела: ячейками за краем её листа и знаками
/// валют. Без них правка выглядела бы как их удаление. Формулу с другого листа та версия тоже не знала
/// и держала вместо неё число. `None`, если версия видела всё.
fn grown(book: &Book, all: &[Page], at: usize) -> Option<Book> {
    if book.whole {
        return None;
    }
    let now = book.sheet.pages().first()?;
    let file = all.get(at)?;
    let mut cells: BTreeMap<Pos, (String, Style)> = BTreeMap::new();
    let known = if book.grade == 0 { OLD_COLS } else { COLS };
    for (p, input, style) in file.cells().filter(|(p, ..)| p.row >= book.rows || p.col >= known) {
        cells.insert(p, (input.to_owned(), style));
    }
    for (p, input, mut style) in now.cells().filter(|(p, ..)| p.col < known) {
        let theirs = file.style(p).format;
        if !book.currencies && style.format == Format::Number && matches!(theirs, Format::Currency(_)) {
            style.format = theirs;
        }
        let formula = file.input(p);
        // Сумма всего столбца на коротком листе не сходилась с файлом, и чтение оставляло вместо неё число.
        let swapped = !input.starts_with('=') && near(&now.value(p), &file.value(p));
        let same = formula.starts_with('=') && (swapped || taller(input, book.rows) == formula);
        cells.insert(p, (if same { formula } else { input }.to_owned(), style));
    }
    let mut page = Page::new(file.id, file.name.clone());
    page.fill(cells.into_iter().map(|(p, (input, style))| (p, input, style)));
    if book.grade < 2 {
        restore_layout(&mut page, file);
    } else {
        page.layout = now.layout.clone();
    }
    if book.grade < 4 {
        restore_colors(&mut page, file);
    }
    page.widths = file.widths;
    page.widths[..known].copy_from_slice(&now.widths[..known]);
    let mut pages = all.to_vec();
    pages[at] = page;
    Some(Book::new(Sheet::from_pages(pages)))
}

/// Книга прежнего чтения вместе с тем, чего оно в файле `was` не видело: с оформлением, дальними
/// столбцами и формулами, вместо которых в ней стоят значения. `None`, если чтение то же.
pub(super) fn learned(now: &Book, was: &[Page]) -> Option<Book> {
    let old_numbers = was.iter().any(|p| p.numbers_background.is_some()) && now.sheet.pages().iter().any(|p| p.numbers_background.is_none());
    let current = now.grade >= GRADE || now.grade == 3 && was.iter().all(|p| p.old_colors.is_empty());
    if !now.whole || current && !old_numbers {
        return None;
    }
    let mut pages = now.sheet.pages().to_vec();
    for page in &mut pages {
        let Some(file) = was.iter().find(|p| p.id == page.id) else { continue };
        if now.grade < 2 {
            restore_layout(page, file);
        }
        if now.grade < 4 || page.numbers_background.is_none() && file.numbers_background.is_some() {
            restore_colors(page, file);
            page.numbers_background = file.numbers_background;
            page.paper.clone_from(&file.paper);
        }
        if now.grade >= 3 {
            continue;
        }
        // Удаление столбцов подвинуло неизвестное ближе.
        let gone: usize = page.ops().iter().filter(|op| op.axis == Axis::Cols && !op.insert).map(|op| op.count).sum();
        let known = if now.grade == 0 { OLD_COLS.saturating_sub(gone) } else { COLS };
        let theirs = file.cells().filter(|(p, input, _)| {
            let far = p.col >= known && page.input(*p).is_empty();
            let swapped = input.starts_with('=') && !page.input(*p).starts_with('=') && near(&page.value(*p), &file.value(*p));
            far || swapped
        });
        let theirs: Vec<_> = theirs.map(|(p, input, style)| (p, input.to_owned(), if p.col < known { page.style(p) } else { style })).collect();
        page.fill(theirs);
        for i in known..COLS {
            page.widths[i] = file.widths[i];
        }
    }
    let mut sheet = Sheet::from_pages(pages);
    sheet.open(now.sheet.here());
    Some(Book { currencies: now.currencies, rows: now.rows, ..Book::new(sheet) })
}

/// Совпадает ли то, что попадает в файл.
pub fn is_same(a: &Book, b: &Book) -> bool {
    let single = !a.whole || !b.whole;
    let loose = a.loose || b.loose;
    let charted = a.charted;
    let old = a.grade == 0;
    let whole = grown(a, b.sheet.pages(), 0).or_else(|| learned(a, b.sheet.pages()));
    let a = whole.as_ref().unwrap_or(a);
    let (x, y) = (Names::of(&a.sheet), Names::of(&b.sheet));
    let (from, to) = (a.sheet.pages(), b.sheet.pages());
    if single {
        return from.first().zip(to.first()).is_some_and(|(p, q)| same_page(p, &x, q, &y, loose, old));
    }
    from.len() == to.len()
        && from.iter().zip(to).all(|(p, q)| p.name == q.name && (!charted || drawing::same(p, q)) && same_page(p, &x, q, &y, loose, old))
}

fn same_page(a: &Page, x: &Names, b: &Page, y: &Names, loose: bool, old: bool) -> bool {
    if a.layout != b.layout {
        return false;
    }
    positions(a, b).into_iter().all(|p| {
        let (x, y) = (content_of(a, x, p), content_of(b, y, p));
        // Формулу, которую Leko считает иначе, чтение заменяет её значением.
        let swapped = matches!((&x, &y), (Entry::Formula(_), Entry::Const(_)) | (Entry::Const(_), Entry::Formula(_)));
        let same_look = || {
            let (mut l, mut r) = (look(a, p), look(b, p));
            if loose {
                // В Numbers у ячейки всегда есть вертикальное выравнивание.
                l.valign.get_or_insert(VAlign::Middle);
                r.valign.get_or_insert(VAlign::Middle);
                if !matches!(a.value(p), Value::Num(_)) {
                    l.format = r.format;
                }
            }
            l == r
        };
        // Прежняя версия могла держать вместо формулы число, которое правка рядом уже изменила.
        let stale = old && matches!((&x, &y), (Entry::Const(_), Entry::Formula(_)));
        same_look() && (same_content(&x, &y) || stale || swapped && near(&a.value(p), &b.value(p)))
    })
}

/// Сдвигает ссылки формулы так, как это делает Excel. `None`, если ссылка ушла за край листа.
fn slide(src: &str, rows: isize, cols: isize) -> Option<String> {
    const WIDEST: usize = 16_384;
    const LONGEST: usize = 1 << 20;
    /// Столбец и строка ссылки вместе с её знаками `$`.
    fn split(w: &str) -> Option<(&str, &str)> {
        let letters = w.trim_start_matches('$').bytes().take_while(u8::is_ascii_alphabetic).count();
        let at = usize::from(w.starts_with('$')) + letters;
        let (c, r) = w.split_at(at);
        let digits = r.strip_prefix('$').unwrap_or(r);
        let good = (1..=3).contains(&letters) && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
        good.then_some((c, r))
    }
    let column = |c: &str| -> Option<String> {
        if c.starts_with('$') {
            return Some(c.to_owned());
        }
        let n = c.bytes().fold(0, |n, b| n * 26 + usize::from(b.to_ascii_uppercase() - b'A') + 1) - 1;
        let mut n = n.checked_add_signed(cols).filter(|n| *n < WIDEST)? + 1;
        let mut out = Vec::new();
        while n > 0 {
            out.insert(0, char::from(b'A' + ((n - 1) % 26) as u8));
            n = (n - 1) / 26;
        }
        Some(out.into_iter().collect())
    };
    let line = |r: &str| -> Option<String> {
        if r.starts_with('$') {
            return Some(r.to_owned());
        }
        let n = r.parse::<usize>().ok()?.checked_add_signed(rows).filter(|n| (1..=LONGEST).contains(n))?;
        Some(n.to_string())
    };
    let is_word = |c: char| c.is_alphanumeric() || matches!(c, '$' | '_' | '.' | '\\');
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    while let Some(c) = rest.chars().next() {
        // Строки, имена листов в кавычках и столбцы таблиц ссылками не бывают.
        let skip = match c {
            '"' | '\'' => rest[1..].find(c).map(|i| i + 2),
            '[' => {
                let mut deep = 0;
                rest.char_indices().find_map(|(i, c)| {
                    deep += i32::from(c == '[') - i32::from(c == ']');
                    (deep == 0).then_some(i + 1)
                })
            }
            c if !is_word(c) => Some(c.len_utf8()),
            _ => Some(0),
        }?;
        if skip > 0 {
            out += &rest[..skip];
            rest = &rest[skip..];
            continue;
        }
        let end = rest.find(|c| !is_word(c)).unwrap_or(rest.len());
        let (word, tail) = rest.split_at(end);
        let bare = word.strip_prefix('$').unwrap_or(word);
        let ranged = out.ends_with(':') || tail.starts_with(':');
        let named = tail.starts_with(['(', '!', '[']);
        if let Some((c, r)) = split(word).filter(|_| !named) {
            out += &column(c)?;
            out += &line(r)?;
        } else if ranged && !named && (1..=3).contains(&bare.len()) && bare.bytes().all(|b| b.is_ascii_alphabetic()) {
            out += &column(word)?;
        } else if ranged && !bare.is_empty() && bare.bytes().all(|b| b.is_ascii_digit()) {
            out += &line(word)?;
        } else {
            out += word;
        }
        rest = tail;
    }
    Some(out)
}

/// Таблица стилей, в которую дописываются недостающие: у ячейки меняется только то, что поменяли.
struct Looks {
    xml: String,
    root: Node,
    fonts: Vec<String>,
    fills: Vec<String>,
    borders: Vec<String>,
    numbers: Vec<(u32, String)>,
    xfs: Vec<String>,
}

impl Looks {
    fn group(&self, name: &str) -> Vec<&Node> {
        self.root.child(name).map(|g| g.nodes().collect()).unwrap_or_default()
    }

    fn raw(&self, n: &Node) -> &str {
        &self.xml[n.range.clone()]
    }

    fn font(&mut self, base: usize, from: Style, to: Style) -> Result<usize, String> {
        let old = self.group("fonts");
        let n = old.get(base).ok_or_else(unknown)?;
        let changed = |name: &str| match name {
            "b" => from.bold != to.bold,
            "i" => from.italic != to.italic,
            "color" => from.color != to.color,
            _ => false,
        };
        let mut inside = String::new();
        for (name, on) in [("b", to.bold), ("i", to.italic)] {
            if changed(name) && on {
                let _ = write!(inside, "<{name}/>");
            }
        }
        let color = to.color.filter(|_| changed("color")).map(|c| format!(r#"<color rgb="FF{c:06X}"/>"#));
        let mut color = color.as_deref();
        for c in n.nodes().filter(|c| !changed(&c.name)) {
            // Цвет стоит после начертаний и размера, перед названием шрифта.
            if matches!(c.name.as_str(), "name" | "family" | "charset" | "scheme") {
                inside += color.take().unwrap_or_default();
            }
            inside += self.raw(c);
        }
        inside += color.unwrap_or_default();
        let font = format!("<font>{inside}</font>");
        let count = old.len();
        Ok(count + place(&mut self.fonts, font))
    }

    fn fill(&mut self, c: u32) -> usize {
        let fill = format!(r#"<fill><patternFill patternType="solid"><fgColor rgb="FF{c:06X}"/><bgColor indexed="64"/></patternFill></fill>"#);
        self.group("fills").len() + place(&mut self.fills, fill)
    }

    /// При одной лишь перекраске сохраняем исходный пунктир, при смене штриха — цвет темы.
    fn side(&self, n: &Node, from: Option<Line>, to: Option<Line>) -> String {
        let (Some(a), Some(b)) = (from, to) else { return side_xml(&n.name, to) };
        let tag = &self.xml[n.range.start..n.inner.start];
        let open = if a.kind == b.kind { tag.to_owned() } else { retag(tag, &[("style", Some(line_style(b.kind)))]) };
        if a.color == b.color {
            return open + &self.xml[n.inner.start..n.range.end];
        }
        let color = line_color(b);
        if n.inner.start == n.range.end {
            return format!("{}>{color}</{}>", open.trim_end_matches("/>"), n.name);
        }
        let old = n.child("color").map_or(n.inner.start..n.inner.start, |c| c.range.clone());
        open + &self.xml[n.inner.start..old.start] + &color + &self.xml[old.end..n.range.end]
    }

    /// Не меняем общий образец: копируем его с диагоналями и нетронутыми сторонами.
    fn border(&mut self, base: usize, from: Borders, to: Borders) -> Result<usize, String> {
        let group = self.group("borders");
        let count = group.len();
        let new = match group.get(base) {
            Some(n) if n.inner.start != n.range.end => {
                let mut edits = Splices::default();
                let offset = n.range.start;
                for (index, (i, name)) in SIDES.into_iter().enumerate() {
                    if from[i] == to[i] {
                        continue;
                    }
                    if let Some(old) = n.child(name) {
                        edits.replace(old.range.start - offset..old.range.end - offset, self.side(old, from[i], to[i]));
                    } else {
                        let after = |c: &&Node| matches!(c.name.as_str(), "diagonal" | "vertical" | "horizontal" | "extLst")
                            || SIDES[index + 1..].iter().any(|(_, side)| c.name == *side);
                        let start = n.nodes().find(after).map_or(n.inner.end, |c| c.range.start);
                        edits.insert(start - offset, side_xml(name, to[i]));
                    }
                }
                edits.apply(self.raw(n))?
            }
            Some(n) => {
                let tag = self.raw(n).trim_end_matches("/>");
                let sides: String = SIDES.iter().map(|(i, name)| side_xml(name, to[*i])).collect();
                format!("{tag}>{sides}</border>")
            }
            None => border_xml(to),
        };
        if count == 0 && self.borders.is_empty() {
            // Образец номер ноль используется всеми ячейками без явных границ.
            self.borders.push(border_xml(Borders::default()));
        }
        Ok(count + place(&mut self.borders, new))
    }

    fn number(&mut self, f: Format) -> u32 {
        let (id, Some(code)) = number_format(f) else { return number_format(f).0 };
        let known = self.group("numFmts").into_iter().find(|n| n.attr("formatCode") == Some(&code));
        if let Some(id) = known.and_then(|n| n.attr_as("numFmtId")) {
            return id;
        }
        if let Some((id, _)) = self.numbers.iter().find(|(_, c)| *c == code) {
            return *id;
        }
        let taken: Vec<u32> = self.group("numFmts").iter().filter_map(|n| n.attr_as("numFmtId")).collect();
        let taken = taken.into_iter().chain(self.numbers.iter().map(|(id, _)| *id)).max();
        let id = taken.map_or(id, |t| id.max(t + 1));
        self.numbers.push((id, code));
        id
    }

    /// Стиль, который отличается от `base` тем же, чем `to` от `from`.
    fn cell(&mut self, base: usize, from: Style, to: Style, reformat: bool) -> Result<usize, String> {
        if from == to && !reformat {
            return Ok(base);
        }
        let xf = self.group("cellXfs").get(base).copied().ok_or_else(unknown)?;
        let id = |name: &str| xf.attr_as::<usize>(name).unwrap_or(0);
        let (font, border, inner) = (id("fontId"), id("borderId"), xf.inner.clone());
        let mut tag = self.xml[xf.range.start..xf.inner.start].trim_end_matches('>').trim_end_matches('/').to_owned() + ">";
        let align = xf.child("alignment").map(|a| a.range.start..a.inner.start);
        let mut inside = self.xml[inner.clone()].to_owned();
        let mut set = |name: &str, apply: &str, id: usize| {
            tag = retag(&tag, &[(name, Some(&id.to_string())), (apply, Some("1"))]);
        };
        if (from.bold, from.italic, from.color) != (to.bold, to.italic, to.color) {
            set("fontId", "applyFont", self.font(font, from, to)?);
        }
        if from.fill != to.fill {
            set("fillId", "applyFill", to.fill.map_or(0, |c| self.fill(c)));
        }
        if from.format != to.format || reformat {
            set("numFmtId", "applyNumberFormat", self.number(to.format) as usize);
        }
        if from.borders != to.borders {
            set("borderId", "applyBorder", self.border(border, from.borders, to.borders)?);
        }
        let attrs = alignment(from, to);
        if !attrs.is_empty() {
            match align {
                Some(a) => {
                    let new = retag(&self.xml[a.clone()], &attrs);
                    inside.replace_range(a.start - inner.start..a.end - inner.start, &new);
                }
                None => inside.insert_str(0, &retag("<alignment/>", &attrs)),
            }
            tag = retag(&tag, &[("applyAlignment", Some("1"))]);
        }
        let count = self.group("cellXfs").len();
        Ok(count + place(&mut self.xfs, format!("{tag}{inside}</xf>")))
    }

    fn finish(self) -> Result<Option<String>, String> {
        let mut e = Splices::default();
        let numbers: Vec<String> = self
            .numbers
            .iter()
            .map(|(id, code)| format!(r#"<numFmt numFmtId="{id}" formatCode="{}"/>"#, esc(code)))
            .collect();
        for (name, new) in [("numFmts", &numbers), ("fonts", &self.fonts), ("fills", &self.fills), ("borders", &self.borders), ("cellXfs", &self.xfs)] {
            if new.is_empty() {
                continue;
            }
            let Some(g) = self.root.child(name) else {
                // Порядок групп в таблице стилей определён схемой Excel.
                let groups = ["numFmts", "fonts", "fills", "borders", "cellStyleXfs", "cellXfs"];
                let later = |n: &&Node| !groups.iter().take_while(|g| **g != name).any(|g| *g == n.name);
                let at = self.root.nodes().find(later).map_or(self.root.inner.end, |n| n.range.start);
                e.insert(at, format!(r#"<{name} count="{}">{}</{name}>"#, new.len(), new.concat()));
                continue;
            };
            let count = (g.nodes().count() + new.len()).to_string();
            let open = g.range.start..g.inner.start;
            let tag = retag(&self.xml[open.clone()], &[("count", Some(&count))]);
            if g.inner.start == g.range.end {
                e.replace(open, format!("{}>{}</{name}>", tag.trim_end_matches("/>"), new.concat()));
                continue;
            }
            e.replace(open, tag);
            e.insert(g.inner.end, new.concat());
        }
        if e.is_empty() { Ok(None) } else { e.apply(&self.xml).map(Some) }
    }
}

fn place(list: &mut Vec<String>, new: String) -> usize {
    list.iter().position(|x| *x == new).unwrap_or_else(|| {
        list.push(new);
        list.len() - 1
    })
}

struct Row<'a> {
    number: usize,
    node: &'a Node,
    cells: Vec<(Pos, &'a Node)>,
}

fn rows(root: &Node) -> Vec<Row<'_>> {
    let mut out = Vec::new();
    let mut number = 0;
    for r in root.child("sheetData").iter().flat_map(|d| d.all("row")) {
        number = r.attr_as::<usize>("r").unwrap_or(number + 1);
        let mut col = 0;
        let cells = r.all("c").map(|c| {
            let p = c.attr("r").and_then(address).unwrap_or(Pos::new(number.saturating_sub(1), col));
            col = p.col + 1;
            (p, c)
        });
        out.push(Row { number, node: r, cells: cells.collect() });
    }
    out
}

/// Места, где менять содержимое нельзя, и почему.
fn locked(pkg: &mut Package, path: &str, root: &Node, merging: &[Range]) -> Result<Vec<(Range, &'static str)>, String> {
    let mut out = Vec::new();
    for r in pkg.rels(path)? {
        let Some(n) = (if r.kind == "table" || r.kind == "pivotTable" { pkg.part(&r.target)? } else { None }) else { continue };
        if r.kind == "pivotTable" {
            let area = n.child("location").and_then(|l| l.attr("ref")).unwrap_or("");
            out.extend(areas(area).map(|a| (a, tr!("This cell belongs to a pivot table."))));
            continue;
        }
        let header = tr!("Headers and totals of an Excel table can only be changed in Excel.");
        let whole = n.attr("ref").unwrap_or("");
        let count = |name: &str, usual: usize| n.attr_as::<usize>(name).unwrap_or(usual);
        for a in areas(whole) {
            // Внутри таблицы можно менять значения, но Excel не разрешает объединять ячейки.
            if merging.iter().any(|m| m.meets(a)) {
                return Err(unknown());
            }
            if count("headerRowCount", 1) > 0 {
                out.push((Range::new(a.lo, Pos::new(a.lo.row, a.hi.col)), header));
            }
            if count("totalsRowCount", 0) > 0 {
                out.push((Range::new(Pos::new(a.hi.row, a.lo.col), a.hi), header));
            }
        }
    }
    for f in rows(root).iter().flat_map(|r| &r.cells).filter_map(|(_, c)| c.child("f")) {
        if matches!(f.attr("t"), Some("array" | "dataTable")) {
            let area = f.attr("ref").unwrap_or("");
            out.extend(areas(area).map(|a| (a, tr!("This cell belongs to an array formula, which can only be changed in Excel."))));
        }
    }
    Ok(out)
}

pub fn patch(now: &Book, original: Vec<u8>, place: &str) -> Result<Vec<u8>, String> {
    let mut file = Opened::new(original.clone())?;
    if file.pkg.is_signed() {
        return Err(tr!("The file is digitally signed, and any change would break the signature.").into());
    }
    let was = file.read(&mut Losses::default())?;
    if !now.whole {
        // Документ прежней версии: в нём один лист из файла.
        if now.sheet.pages().iter().any(|p| !p.ops().is_empty()) {
            return Err(unknown());
        }
        let at = was.pages().iter().position(|p| p.name == place);
        let at = at.ok_or_else(|| tr!("The sheet “{}” is no longer in the file.", place))?;
        let old = &was.pages()[at];
        let whole = grown(now, was.pages(), at).ok_or_else(unknown)?;
        return patch_page(&whole.sheet.pages()[at], old, &Names::of(&was), Opened::new(claim(original)?)?);
    }
    let known: Vec<PageId> = was.pages().iter().map(|p| p.id).collect();
    let (mut bytes, was) = match reshape(now, &mut file)? {
        None => (original.clone(), was),
        Some(changes) => {
            let bytes = claim(file.pkg.rebuild(changes)?)?;
            let was = Opened::new(bytes.clone())?.read(&mut Losses::default())?;
            (bytes, was)
        }
    };
    // Потом строки и столбцы: дальше ячейки сверяются уже по новым местам.
    let mut was = was;
    // Посчитанное в файле осталось прежним, хотя формулы уже смотрят на другие строки.
    let mut counted: Vec<(PageId, Pos, Value)> = Vec::new();
    if now.sheet.pages().iter().any(|p| known.contains(&p.id) && !p.ops().is_empty()) {
        let all = |p: &Page| p.cells().filter(|c| c.1.starts_with('=')).map(|(at, _, _)| (p.id, at, p.value(at))).collect::<Vec<_>>();
        counted = was.pages().iter().flat_map(all).collect();
    }
    for page in now.sheet.pages() {
        let ops = page.ops();
        let old = was.pages().iter().find(|p| p.id == page.id).ok_or_else(unknown)?;
        // У листа, которого в файле ещё не было, сдвигать нечего.
        if ops.is_empty() || !known.contains(&page.id) {
            continue;
        }
        if bytes == original {
            bytes = claim(bytes)?;
        }
        bytes = lines::apply(bytes, page, old, &ops, now.grade < 4)?;
        was = Opened::new(bytes.clone())?.read(&mut Losses::default())?;
        let old = was.pages().iter().find(|p| p.id == page.id).ok_or_else(unknown)?;
        // Удаление подтягивает сюда то, что было за краем листа и о чём здесь не знали.
        if let Some(op) = ops.iter().find(|op| !op.insert && revealed(page, old, **op)) {
            return Err(match op.axis {
                Axis::Rows => tr!("There is data below row {}, which isn’t shown here. Delete the rows in Excel.", ROWS),
                Axis::Cols => tr!("There is data beyond column ZZ, which isn’t shown here. Delete the columns in Excel.").into(),
            });
        }
        let ours = |c: (PageId, Pos, Value)| if c.0 == page.id { Some((c.0, ops.iter().try_fold(c.1, |p, op| op.pos(p))?, c.2)) } else { Some(c) };
        counted = counted.into_iter().filter_map(ours).collect();
    }
    for (id, p, v) in counted {
        was.recount(id, p, v);
    }
    let charted = now.charted;
    let full = learned(now, was.pages());
    let now = full.as_ref().unwrap_or(now);
    let (names, old_names) = (Names::of(&now.sheet), Names::of(&was));
    for page in now.sheet.pages() {
        let old = was.pages().iter().find(|p| p.id == page.id).ok_or_else(unknown)?;
        let still = |a: &f32, b: &f32| (a - b).abs() < 0.5;
        let values = |p: Pos| !matches!(page.entry(p), Entry::Formula(_)) || near(&page.value(p), &old.value(p));
        let same = positions(page, old).into_iter().all(|p| {
            look(page, p) == look(old, p) && values(p) && same_content(&content_of(page, &names, p), &content_of(old, &old_names, p))
        });
        if !(same && page.layout == old.layout && page.widths.iter().zip(&old.widths).all(|(a, b)| still(a, b))) {
            if bytes == original {
                bytes = claim(bytes)?;
            }
            bytes = patch_page(page, old, &names, Opened::new(bytes)?)?;
        }
        // Якоря считаются по уже записанным размерам строк и столбцов.
        if charted && !drawing::same(page, old) {
            bytes = drawing::patch(page, old, &now.sheet, &names, Opened::new(bytes)?)?;
        }
    }
    drawing::refresh(bytes, &now.sheet, &was)
}

/// Показались ли на листе `old` ячейки, которых на листе `now` нет.
fn revealed(now: &Page, old: &Page, op: Op) -> bool {
    let edge = op.axis.count() - op.count;
    old.cells().any(|(p, input, _)| op.axis.of(p) >= edge && !input.is_empty() && now.input(p).is_empty())
}

/// Вносит правки одного листа.
fn patch_page(now: &Page, was: &Page, names: &Names, mut file: Opened) -> Result<Vec<u8>, String> {
    let at = file.sheets(&mut Losses::default()).into_iter().find(|s| s.id == was.id).ok_or_else(unknown)?;
    let xml = file.pkg.text(&at.path)?.ok_or_else(unknown)?;
    let root = parse(&xml)?;
    // Префиксы имён встречаются у редких программ, а новые элементы мы пишем без них.
    if !xml[root.range.clone()].starts_with("<worksheet") {
        return Err(unknown());
    }
    let mut changes = BTreeMap::new();
    let mut edits = Splices::default();
    let mut formulas = false;
    let touched = cells(now, was, names, &mut file, &at.path, &xml, &root, &mut edits, &mut formulas, &mut changes)?;
    if now.layout.frozen != was.layout.frozen {
        layout::freeze(now.layout.frozen, &xml, &root, &mut edits);
    }
    widths(now, was, &xml, &root, &mut edits);
    if now.layout.merges != was.layout.merges {
        layout::merge_changes(&now.layout.merges, &xml, &root, &mut edits);
    }
    if edits.is_empty() {
        return file.pkg.rebuild(changes);
    }
    if root.child("sheetProtection").is_some_and(|p| is_on(p, "sheet")) {
        return Err(tr!("The sheet is protected from changes in Excel.").into());
    }
    let text = edits.apply(&xml)?;
    parse(&text)?;
    changes.insert(at.path, Some(text));
    if touched {
        recalculate(&mut file, formulas, &mut changes)?;
    }
    file.pkg.rebuild(changes)
}

// ── Состав листов ───────────────────────────────────────────────────────────────────────────────

/// Элементы, в которых Excel держит формулы и ссылки на ячейки.
const FORMULAS: [&str; 7] = ["f", "formula", "formula1", "formula2", "definedName", "calculatedColumnFormula", "totalsRowFormula"];

/// Переписывает имена листов во всём, что на них ссылается: в формулах, правилах, именах, графиках,
/// сводных таблицах и ссылках.
fn rename_refs(xml: &str, new: &HashMap<String, Option<String>>) -> Result<Option<String>, String> {
    fn walk(n: &Node, xml: &str, new: &HashMap<String, Option<String>>, e: &mut Splices) {
        let target = |name: &str| Some(new.get(&name.to_lowercase())?.as_ref().map_or("#REF!".into(), |n| sheet_ref(n) + "!"));
        if FORMULAS.contains(&n.name.as_str()) && n.nodes().next().is_none() {
            let old = n.text();
            let text = map_sheets(&old, target);
            if text != old {
                e.replace(n.inner.clone(), esc(&text));
            }
        }
        let mut set = |key: &str, value: String| {
            let tag = n.range.start..n.inner.start;
            e.replace(tag.clone(), retag(&xml[tag], &[(key, Some(&value))]));
        };
        if n.name == "worksheetSource"
            && let Some(Some(name)) = n.attr("sheet").and_then(|s| new.get(&s.to_lowercase()))
        {
            set("sheet", name.clone());
        }
        if n.name == "hyperlink"
            && let Some(old) = n.attr("location")
        {
            let text = map_sheets(old, target);
            if text != old {
                set("location", text);
            }
        }
        n.nodes().for_each(|c| walk(c, xml, new, e));
    }
    let mut e = Splices::default();
    walk(&parse(xml)?, xml, new, &mut e);
    if e.is_empty() { Ok(None) } else { e.apply(xml).map(Some) }
}

/// Приводит список листов файла к здешнему: имена, порядок, новые и удалённые. `None`, если он такой же.
fn reshape(now: &Book, file: &mut Opened) -> Result<Option<Changes>, String> {
    let known = file.sheets(&mut Losses::default());
    let pages = now.sheet.pages();
    if known.len() == pages.len() && known.iter().zip(pages).all(|(s, p)| s.id == p.id && s.name == p.name) {
        return Ok(None);
    }
    let main = file.main.clone();
    let xml = file.pkg.text(&main)?.ok_or_else(unknown)?;
    if !xml[file.book.range.clone()].starts_with("<workbook") {
        return Err(unknown());
    }
    if file.book.child("workbookProtection").is_some_and(|p| is_on(p, "lockStructure")) {
        return Err(tr!("The list of sheets is protected from changes in Excel.").into());
    }
    let mut changes: Changes = BTreeMap::new();
    let page = |id: PageId| pages.iter().find(|p| p.id == id);

    // Сначала ссылки: старое имя ещё говорит, о каком листе речь.
    let renamed: HashMap<String, Option<String>> = known
        .iter()
        .filter(|s| page(s.id).is_none_or(|p| p.name != s.name))
        .map(|s| (s.name.to_lowercase(), page(s.id).map(|p| p.name.clone())))
        .collect();
    if !renamed.is_empty() {
        for path in file.pkg.paths() {
            let folder = path.strip_prefix("xl/").and_then(|p| p.split('/').next()).unwrap_or_default();
            let ours = ["worksheets", "charts", "chartsheets", "drawings", "pivotCache", "tables"].contains(&folder);
            if !(ours && path.ends_with(".xml") && !path.contains("/_rels/")) {
                continue;
            }
            let Some(text) = file.pkg.text(&path)? else { continue };
            if let Some(new) = rename_refs(&text, &renamed)? {
                changes.insert(path, Some(new));
            }
        }
    }
    let xml = rename_refs(&xml, &renamed)?.unwrap_or(xml);
    let root = parse(&xml)?;
    let sheets = root.child("sheets").ok_or_else(unknown)?;
    let nodes: Vec<&Node> = sheets.all("sheet").collect();
    let raw = |n: &Node| xml[n.range.clone()].to_owned();
    let visible = |n: &&Node| n.attr("name").and_then(|name| known.iter().find(|s| s.name == name));

    let folder = main.rsplit_once('/').map_or("", |(f, _)| f);
    let rels_path = format!("{folder}/_rels/{}.rels", main.rsplit('/').next().unwrap_or_default()).trim_start_matches('/').to_owned();
    let types_path = "[Content_Types].xml";
    let rels_xml = file.pkg.text(&rels_path)?.ok_or_else(unknown)?;
    let types_xml = file.pkg.text(types_path)?.ok_or_else(unknown)?;
    let (rels_root, types_root) = (parse(&rels_xml)?, parse(&types_xml)?);
    let (mut rels, mut types) = (Splices::default(), Splices::default());
    let paths = file.pkg.paths();
    let mut drop_part = |target: &str, changes: &mut Changes| {
        let part = format!("/{target}");
        for n in types_root.all("Override").filter(|n| n.attr("PartName") == Some(&part)) {
            types.replace(n.range.clone(), "");
        }
        changes.insert(target.to_owned(), None);
    };
    for s in known.iter().filter(|s| page(s.id).is_none()) {
        for rel in file.rels.iter().filter(|r| r.target == s.path) {
            rels_root.all("Relationship").filter(|n| n.attr("Id") == Some(&rel.id)).for_each(|n| rels.replace(n.range.clone(), ""));
        }
        drop_part(&s.path, &mut changes);
        let (dir, name) = s.path.rsplit_once('/').unwrap_or(("", &s.path));
        let own = format!("{dir}/_rels/{name}.rels");
        if paths.contains(&own) {
            changes.insert(own, None);
        }
    }
    // Порядок расчёта называет листы по номерам, и теперь они другие.
    if let Some(chain) = file.rels.iter().find(|r| r.kind == "calcChain" && !r.external) {
        rels_root.all("Relationship").filter(|n| n.attr("Id") == Some(&chain.id)).for_each(|n| rels.replace(n.range.clone(), ""));
        drop_part(&chain.target, &mut changes);
    }

    // Новые листы пока пустые: ячейки впишет обычная правка.
    let id_attr = nodes.first().and_then(|n| {
        let tag = &xml[n.range.start..n.inner.start];
        let end = tag.find(":id=")?;
        Some(tag[..end].rsplit(' ').next()?.to_owned() + ":id")
    });
    let mut fresh: HashMap<PageId, String> = HashMap::new();
    for (n, p) in pages.iter().filter(|p| known.iter().all(|s| s.id != p.id)).enumerate() {
        let free = (1..).map(|i| format!("xl/worksheets/sheet{i}.xml")).find(|path| {
            !paths.contains(path) && !changes.contains_key(path)
        });
        let path = free.ok_or_else(unknown)?;
        let rel = format!("rIdNew{}x{n}", p.id);
        let target = path.strip_prefix("xl/").filter(|_| folder == "xl").map_or(format!("/{path}"), str::to_owned);
        append(&rels_xml, &rels_root, &format!(r#"<Relationship Id="{rel}" Type="{RELS}/worksheet" Target="{target}"/>"#), &mut rels);
        let kind = "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml";
        append(&types_xml, &types_root, &format!(r#"<Override PartName="/{path}" ContentType="{kind}"/>"#), &mut types);
        changes.insert(path, Some(format!(r#"<worksheet xmlns="{NS}"><sheetFormatPr defaultRowHeight="15"/><sheetData></sheetData></worksheet>"#)));
        let attr = id_attr.as_ref().ok_or_else(unknown)?;
        fresh.insert(p.id, format!(r#"<sheet name="{}" sheetId="{}" {attr}="{rel}"/>"#, esc(&p.name), p.id));
    }

    // Скрытые листы и листы диаграмм остаются на своих местах между видимыми.
    let entry = |p: &Page| match fresh.get(&p.id) {
        Some(new) => new.clone(),
        None => {
            let old = known.iter().find(|s| s.id == p.id).and_then(|s| nodes.iter().find(|n| n.attr("name") == Some(&s.name)));
            old.map_or(String::new(), |n| retag(&raw(n), &[("name", Some(&p.name))]))
        }
    };
    let mut queue = pages.iter();
    let last = nodes.iter().rposition(|n| visible(n).is_some()).unwrap_or(0);
    let mut list: Vec<(String, Option<usize>)> = Vec::new();
    for (i, n) in nodes.iter().enumerate() {
        if visible(n).is_none() {
            list.push((raw(n), Some(i)));
        } else if let Some(p) = queue.next() {
            let old = known.iter().find(|s| s.id == p.id).and_then(|s| nodes.iter().position(|n| n.attr("name") == Some(&s.name)));
            list.push((entry(p), old));
        }
        if i == last {
            list.extend(queue.by_ref().map(|p| {
                let old = known.iter().find(|s| s.id == p.id).and_then(|s| nodes.iter().position(|n| n.attr("name") == Some(&s.name)));
                (entry(p), old)
            }));
        }
    }
    let place = |old: usize| list.iter().position(|(_, from)| *from == Some(old));
    let mut e = Splices::default();
    e.replace(sheets.inner.clone(), list.iter().map(|(x, _)| x.as_str()).collect::<String>());
    for n in root.child("definedNames").iter().flat_map(|d| d.all("definedName")) {
        let Some(old) = n.attr_as::<usize>("localSheetId") else { continue };
        match place(old) {
            Some(new) if new == old => {}
            Some(new) => {
                let tag = n.range.start..n.inner.start;
                e.replace(tag.clone(), retag(&xml[tag], &[("localSheetId", Some(&new.to_string()))]));
            }
            None => e.replace(n.range.clone(), ""),
        }
    }
    for n in root.child("bookViews").iter().flat_map(|v| v.all("workbookView")) {
        let open = n.attr_as::<usize>("activeTab").and_then(place).unwrap_or(0).to_string();
        let tag = n.range.start..n.inner.start;
        e.replace(tag.clone(), retag(&xml[tag], &[("activeTab", Some(&open)), ("firstSheet", None)]));
    }
    let text = e.apply(&xml)?;
    parse(&text)?;
    changes.insert(main, Some(text));
    for (path, xml, e) in [(rels_path.as_str(), &rels_xml, rels), (types_path, &types_xml, types)] {
        if !e.is_empty() {
            changes.insert(path.to_owned(), Some(e.apply(xml)?));
        }
    }
    Ok(Some(changes))
}

type Changes = BTreeMap<String, Option<String>>;

/// Ставит на файле наше имя: оно означает, что значениям в нём можно верить, хотя мы и просим Excel о
/// пересчёте. Чужой просьбе о пересчёте имя не ответ, поэтому такой файл остаётся как был.
fn claim(bytes: Vec<u8>) -> Result<Vec<u8>, String> {
    const PROPS: &str = "docProps/app.xml";
    const OF: &str = "http://schemas.openxmlformats.org/officeDocument/2006";
    let mut file = Opened::new(bytes.clone())?;
    if file.cx.stale {
        return Ok(bytes);
    }
    let line = format!("<Application>{APP}</Application>");
    let mut changes = Changes::new();
    if let Some((path, xml, _)) = saved_by(&mut file.pkg)? {
        let root = parse(&xml)?;
        let mut e = Splices::default();
        match root.child("Application") {
            Some(a) if xml[a.range.clone()].starts_with("<Application") => e.replace(a.range.clone(), line),
            None if xml[root.range.clone()].starts_with("<Properties") => append(&xml, &root, &line, &mut e),
            _ => {}
        }
        changes.insert(path, Some(e.apply(&xml)?));
    } else if !file.pkg.paths().iter().any(|p| p == PROPS) {
        let rel = format!(r#"<Relationship Id="rIdLekoApp" Type="{OF}/relationships/extended-properties" Target="{PROPS}"/>"#);
        let kind = "application/vnd.openxmlformats-officedocument.extended-properties+xml";
        let part = format!(r#"<Override PartName="/{PROPS}" ContentType="{kind}"/>"#);
        for (path, what) in [("_rels/.rels", rel), ("[Content_Types].xml", part)] {
            let xml = file.pkg.text(path)?.ok_or_else(unknown)?;
            let mut e = Splices::default();
            append(&xml, &parse(&xml)?, &what, &mut e);
            changes.insert(path.to_owned(), Some(e.apply(&xml)?));
        }
        changes.insert(PROPS.to_owned(), Some(format!(r#"<Properties xmlns="{OF}/extended-properties">{line}</Properties>"#)));
    }
    file.pkg.rebuild(changes)
}

/// Правит ячейки. `true`, если изменилось содержимое хотя бы одной.
#[allow(clippy::too_many_arguments)]
fn cells(
    now: &Page,
    was: &Page,
    names: &Names,
    file: &mut Opened,
    path: &str,
    xml: &str,
    root: &Node,
    edits: &mut Splices,
    formulas: &mut bool,
    changes: &mut Changes,
) -> Result<bool, String> {
    let styles = file.rels.iter().find(|r| r.kind == "styles" && !r.external).map(|r| r.target.clone());
    let styles_xml = styles.as_ref().map(|s| file.pkg.text(s)).transpose()?.flatten().unwrap_or("<styleSheet/>".into());
    let styles_root = parse(&styles_xml)?;
    let plain = styles_xml[styles_root.range.clone()].starts_with("<styleSheet");
    let mut looks = Looks {
        root: styles_root,
        xml: styles_xml,
        fonts: Vec::new(),
        fills: Vec::new(),
        borders: Vec::new(),
        numbers: Vec::new(),
        xfs: Vec::new(),
    };
    let mut merging = Vec::new();
    if now.layout.merges != was.layout.merges {
        let previous: BTreeSet<_> = was.layout.merges.iter().map(|m| (m.lo, m.hi)).collect();
        merging.extend(now.layout.merges.iter().copied().filter(|m| !previous.contains(&(m.lo, m.hi))));
    }
    let locked = locked(&mut file.pkg, path, root, &merging)?;
    // Области, выходящие за лист, не видны в модели, но Excel всё равно скрывает их ячейки.
    let outside: Vec<_> = root.child("mergeCells").iter().flat_map(|g| g.all("mergeCell"))
        .filter_map(layout::merge_range).filter(|m| on_sheet(m.lo) && !on_sheet(m.hi)).collect();
    for m in merging {
        if outside.iter().any(|r| r.meets(m)) {
            return Err(unknown());
        }
        if let Some((_, why)) = locked.iter().find(|(r, _)| r.meets(m)) {
            return Err(format!("{m}: {why}"));
        }
    }
    let rows = rows(root);
    let raw: HashMap<Pos, (&Row, &Node)> = rows.iter().flat_map(|r| r.cells.iter().map(move |(p, c)| (*p, (r, *c)))).collect();
    let since_1904 = file.cx.since_1904;

    let mut touched = false;
    // Общие формулы, у которых меняется первая ячейка: остальным нужен свой текст.
    let mut orphans: HashMap<&str, (Pos, String)> = HashMap::new();
    let mut ready: BTreeMap<Pos, String> = BTreeMap::new();
    let mut fresh: Vec<Pos> = Vec::new();
    let all = positions(now, was);
    // В книгах со старым календарём Mac с форматом даты меняется и запись.
    let redated = |p: Pos| {
        let date = |b: &Page| look(b, p).format.has_date();
        let formula = raw.get(&p).is_some_and(|(_, c)| c.child("f").is_some());
        since_1904 && date(now) != date(was) && !formula && matches!(now.value(p), Value::Num(_))
    };
    let moved: BTreeSet<Pos> = all
        .iter()
        .copied()
        .filter(|p| !same_content(&content_of(now, names, *p), &content_of(was, names, *p)) || redated(*p))
        .collect();
    for p in &moved {
        if let Some((_, why)) = locked.iter().find(|(a, _)| a.contains(*p)) {
            return Err(format!("{p}: {why}"));
        }
        let hidden = now.layout.is_covered(*p) || outside.iter().any(|m| m.contains(*p) && m.lo != *p);
        if hidden && content_of(now, names, *p) != Entry::Empty {
            return Err(tr!("{}: Excel hides this cell, because it is part of a merged area.", p));
        }
        let Some((_, c)) = raw.get(p) else { continue };
        if c.attr("cm").is_some() || c.attr("vm").is_some() {
            return Err(tr!("{}: this kind of cell can only be changed in Excel.", p));
        }
        if let Some(f) = c.child("f") {
            *formulas = true;
            if let Some(id) = f.attr("si").filter(|_| f.attr("t") == Some("shared") && !f.text().is_empty()) {
                orphans.insert(id, (*p, f.text()));
            }
        }
    }
    for p in all.iter().copied() {
        let node = raw.get(&p).copied();
        let (style, from) = match node {
            Some((_, c)) => (c.attr_as::<usize>("s").unwrap_or(0), look(was, p)),
            None => {
                // Пустая ячейка берёт вид у своей строки или столбца, даже если её самой в файле нет.
                let row = rows.iter().find(|r| r.number == p.row + 1 && is_on(r.node, "customFormat"));
                let col = root.child("cols").and_then(|c| {
                    c.all("col").find(|c| {
                        let (a, b) = (c.attr_as("min").unwrap_or(0), c.attr_as("max").unwrap_or(0));
                        (a..=b).contains(&(p.col + 1))
                    })
                });
                let id = row.and_then(|r| r.node.attr_as("s")).or_else(|| col?.attr_as("style")).unwrap_or(0);
                (id, file.cx.styles.cells.get(id).map(|(s, _)| *s).unwrap_or_default())
            }
        };
        let to = look(now, p);
        let content_changed = moved.contains(&p);
        let known = matches!(now.entry(p), Entry::Formula(_));
        let has_formula = node.is_some_and(|(_, c)| c.child("f").is_some());
        let value = now.value(p);
        // У файла, который просит пересчёта, прежние значения могут быть пустыми или неверными.
        let redone = file.cx.stale || !near(&value, &was.value(p)) || since_1904 && to.format.has_date() != from.format.has_date();
        let recount = known && has_formula && !content_changed && redone;
        let restyled = look(was, p) != to;
        if !(content_changed || recount || restyled) {
            continue;
        }
        let time = file.cx.styles.cells.get(style).is_some_and(|(_, k)| matches!(k, Kind::Time { .. }));
        // Стили дописываются, только если файл устроен привычно.
        let reformat = time && content_changed && content_of(now, names, p) != Entry::Empty;
        if (from != to || reformat) && !plain {
            return Err(unknown());
        }
        let style = looks.cell(style, from, to, reformat)?;
        touched |= content_changed || recount;
        let text = if content_changed {
            *formulas |= known;
            let (kind, inside) = content(p, &value, now.input(p), to.format, since_1904, names);
            cell_xml(p, style, kind, &inside)
        } else if let Some((_, c)) = node {
            let tag = &xml[c.range.start..c.inner.start];
            let id = style.to_string();
            let orphan = c.child("f").and_then(|f| f.attr("si")).and_then(|id| orphans.get(id));
            if !recount && orphan.is_none() {
                retag(tag, &[("s", Some(&id))]) + &xml[c.inner.start..c.range.end]
            } else {
                let f = c.child("f").ok_or_else(unknown)?;
                let source = match orphan {
                    Some(from) => own_formula(from, p)?,
                    None => xml[f.range.clone()].to_owned(),
                };
                if recount {
                    let (kind, v) = result(&value, to.format, since_1904);
                    cell_xml(p, style, kind, &(source + &v))
                } else {
                    let after = &xml[f.range.end..c.range.end];
                    retag(tag, &[("s", Some(&id))]) + &xml[c.inner.start..f.range.start] + &source + after
                }
            }
        } else {
            // У новой пустой ячейки изменилось оформление. Даже s="0" может отличаться от отсутствия ячейки.
            cell_xml(p, style, "", "")
        };
        if node.is_none() {
            fresh.push(p);
        }
        ready.insert(p, text);
    }
    for (p, (_, c)) in &raw {
        let orphan = c.child("f").and_then(|f| Some((f, orphans.get(f.attr("si")?)?)));
        if let Some((f, from)) = orphan.filter(|_| !ready.contains_key(p)) {
            edits.replace(f.range.clone(), own_formula(from, *p)?);
        }
    }

    // Новые ячейки: в своей строке по порядку столбцов, а новые строки по порядку номеров.
    let mut lines: BTreeMap<usize, Vec<Pos>> = BTreeMap::new();
    for p in fresh {
        lines.entry(p.row).or_default().push(p);
    }
    let new_cells = !lines.is_empty();
    for i in layout::rows(&now.layout).chain(layout::rows(&was.layout)) {
        if now.layout.heights.get(&i) != was.layout.heights.get(&i) || now.layout.hidden.contains(&i) != was.layout.hidden.contains(&i) {
            lines.entry(i).or_default();
        }
    }
    let data = root.child("sheetData").ok_or_else(unknown)?;
    let mut last_rows = String::new();
    for (line, list) in &lines {
        let next = rows.get(rows.partition_point(|r| r.number < line + 1));
        let Some(r) = next.filter(|r| r.number == line + 1) else {
            let cells: String = list.iter().map(|p| ready[p].as_str()).collect();
            let new = format!("{}{cells}</row>", layout::new_row(&now.layout, *line));
            match next {
                Some(next) => edits.insert(next.node.range.start, new),
                None => last_rows += &new,
            }
            continue;
        };
        let open = r.node.range.start..r.node.inner.start;
        let tag = layout::row_tag(&xml[open.clone()], *line, &now.layout, &was.layout, !list.is_empty());
        if list.is_empty() {
            edits.replace(open, tag);
            continue;
        }
        if r.node.inner.start == r.node.range.end {
            let new: String = list.iter().map(|p| ready[p].as_str()).collect();
            let tag = tag.trim_end_matches("/>");
            edits.replace(r.node.range.clone(), format!("{tag}>{new}</row>"));
            continue;
        }
        edits.replace(r.node.range.start..r.node.inner.start, tag);
        for p in list {
            let next = r.cells.iter().find(|(q, _)| q.col > p.col);
            edits.insert(next.map_or(r.node.inner.end, |(_, c)| c.range.start), ready[p].clone());
        }
    }
    if !last_rows.is_empty() {
        append(xml, data, &last_rows, edits);
    }
    if let Some(d) = root.child("dimension").filter(|_| new_cells) {
        edits.replace(d.range.clone(), "");
    }
    for (p, text) in ready {
        if let Some((_, c)) = raw.get(&p) {
            edits.replace(c.range.clone(), text);
        }
    }
    if let (Some(path), Some(text)) = (styles, looks.finish()?) {
        parse(&text)?;
        changes.insert(path, Some(text));
    }
    Ok(touched)
}

/// Собственный текст формулы, которую ячейка `p` раньше делила с ячейкой `from`.
fn own_formula((from, src): &(Pos, String), p: Pos) -> Result<String, String> {
    let own = slide(src, p.row as isize - from.row as isize, p.col as isize - from.col as isize);
    Ok(format!("<f>{}</f>", esc(&own.ok_or_else(unknown)?)))
}

/// Ширина столбцов. Столбцы с одной шириной записаны вместе, поэтому группу приходится делить.
fn widths(now: &Page, was: &Page, xml: &str, root: &Node, edits: &mut Splices) {
    let changed: Vec<usize> = (0..COLS).filter(|i| (now.widths[*i] - was.widths[*i]).abs() >= 0.5).collect();
    if changed.is_empty() {
        return;
    }
    let mut list: Vec<(usize, String)> = Vec::new();
    let cols = root.child("cols");
    let mut covered = BTreeSet::new();
    for c in cols.iter().flat_map(|c| c.all("col")) {
        let (min, max) = (c.attr_as::<usize>("min").unwrap_or(1), c.attr_as::<usize>("max").unwrap_or(1));
        let raw = &xml[c.range.clone()];
        let mut piece = |a: usize, b: usize, width: Option<f32>| {
            if a > b {
                return;
            }
            let (a_text, b_text) = (a.to_string(), b.to_string());
            let mut set = vec![("min", Some(a_text.as_str())), ("max", Some(b_text.as_str()))];
            let width = width.map(|w| (w / DIGIT).to_string());
            if let Some(w) = &width {
                set.extend([("width", Some(w.as_str())), ("customWidth", Some("1")), ("hidden", None), ("bestFit", None)]);
            }
            list.push((a, retag(raw, &set)));
        };
        let mut from = min;
        for i in changed.iter().copied().filter(|i| (min..=max).contains(&(i + 1))) {
            piece(from, i, None);
            piece(i + 1, i + 1, Some(now.widths[i]));
            covered.insert(i);
            from = i + 2;
        }
        piece(from, max, None);
    }
    for i in changed.into_iter().filter(|i| !covered.contains(i)) {
        list.push((i + 1, format!(r#"<col min="{0}" max="{0}" width="{1}" customWidth="1"/>"#, i + 1, now.widths[i] / DIGIT)));
    }
    list.sort_by_key(|(at, _)| *at);
    let list: String = list.into_iter().map(|(_, x)| x).collect();
    let new = format!("<cols>{list}</cols>");
    match (cols, root.child("sheetData")) {
        (Some(c), _) => edits.replace(c.range.clone(), new),
        (None, Some(d)) => edits.insert(d.range.start, new),
        _ => {}
    }
}

/// Значения на других листах и в формулах, которых Leko не знает, пересчитает Excel, когда откроет файл.
fn recalculate(file: &mut Opened, formulas: bool, changes: &mut Changes) -> Result<(), String> {
    let main = file.main.clone();
    let xml = file.pkg.text(&main)?.ok_or_else(unknown)?;
    if !xml[file.book.range.clone()].starts_with("<workbook") {
        return Err(unknown());
    }
    let mut e = Splices::default();
    match file.book.child("calcPr") {
        Some(c) => {
            let tag = retag(&xml[c.range.start..c.inner.start], &[("fullCalcOnLoad", Some("1"))]);
            e.replace(c.range.start..c.inner.start, tag);
        }
        None => {
            let before = ["sheets", "functionGroups", "externalReferences", "definedNames"];
            let last = file.book.nodes().filter(|n| before.contains(&n.name.as_str())).last().ok_or_else(unknown)?;
            e.insert(last.range.end, r#"<calcPr fullCalcOnLoad="1"/>"#);
        }
    }
    changes.insert(main.clone(), Some(e.apply(&xml)?));
    // Порядок расчёта называет ячейки с формулами поимённо. Без него Excel составит новый.
    let chain = file.rels.iter().find(|r| r.kind == "calcChain" && !r.external).cloned();
    if let Some(chain) = chain.filter(|_| formulas) {
        let (folder, name) = main.rsplit_once('/').unwrap_or(("", &main));
        let rels = format!("{folder}/_rels/{name}.rels").trim_start_matches('/').to_owned();
        let part = format!("/{}", chain.target);
        for (path, tag, key, value) in
            [(rels.as_str(), "Relationship", "Id", chain.id.as_str()), ("[Content_Types].xml", "Override", "PartName", &part)]
        {
            let xml = file.pkg.text(path)?.ok_or_else(unknown)?;
            let mut e = Splices::default();
            for n in parse(&xml)?.all(tag).filter(|n| n.attr(key) == Some(value)) {
                e.replace(n.range.clone(), "");
            }
            changes.insert(path.to_owned(), Some(e.apply(&xml)?));
        }
        changes.insert(chain.target, None);
    }
    Ok(())
}

#[cfg(test)]
#[path = "xlsx_patch_tests.rs"]
mod tests;
