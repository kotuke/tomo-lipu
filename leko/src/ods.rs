//! Чтение таблиц OpenDocument (`.ods`): так сохраняют LibreOffice и OpenOffice.

use super::*;

/// Пустые строки до конца листа записаны одной с огромным числом повторов. Оформление у них не нужно.
const FILLER: usize = 1000;

#[derive(Default)]
struct Looks {
    styles: HashMap<String, Look>,
    formats: HashMap<String, Kind>,
    widths: HashMap<String, f32>,
}

#[derive(Default)]
struct Look {
    parent: Option<String>,
    data: Option<String>,
    bold: Option<bool>,
    italic: Option<bool>,
    color: Option<Option<u32>>,
    fill: Option<Option<u32>>,
    align: Option<Option<HAlign>>,
}

pub fn read(mut pkg: Package) -> Result<Vec<Imported<Book>>, String> {
    if pkg.is_locked() {
        return Err(tr!("The file is password-protected.").into());
    }
    let bad = || tr!("The file isn’t an OpenDocument spreadsheet.").to_owned();
    let root = pkg.part("content.xml")?.ok_or_else(bad)?;
    let body = root.find(&["body", "spreadsheet"]).ok_or_else(bad)?;
    let mut looks = Looks::default();
    let mut hidden_tables = Vec::new();
    for part in pkg.part("styles.xml")?.iter().chain([&root]) {
        for group in ["styles", "automatic-styles"] {
            for s in part.child(group).iter().flat_map(|g| g.nodes()) {
                looks.add(s);
                if s.child("table-properties").and_then(|t| t.attr("display")) == Some("false") {
                    hidden_tables.extend(s.attr("name").map(ToOwned::to_owned));
                }
            }
        }
    }
    let mut notes = Losses::default();
    let all: Vec<&Node> = body.all("table").collect();
    let names = unique(all.iter().map(|t| t.attr("name").unwrap_or("Sheet")));
    let hidden = |t: &Node| t.attr("style-name").is_some_and(|s| hidden_tables.iter().any(|h| h == s));
    // Имя листа в формуле пишут таким, каким оно было в файле.
    let renamed: HashMap<String, String> =
        all.iter().zip(&names).filter_map(|(t, n)| Some((t.attr("name")?.to_lowercase(), n.clone()))).collect();
    let mut pages = Vec::new();
    for (i, t) in all.iter().enumerate() {
        if hidden(t) {
            notes.add("hidden sheet was left out.", "hidden sheets were left out.", 1);
        } else {
            pages.push(page(t, i as PageId + 1, names[i].clone(), &looks, &renamed, &mut notes));
        }
    }
    if pages.is_empty() {
        return Err(tr!("There are no sheets to open in this file.").into());
    }
    let cx = Context { strings: Vec::new(), styles: Styles::default(), since_1904: false, stale: false };
    let sheet = settle(pages, &cx, &mut notes);
    Ok(vec![Imported { name: None, place: String::new(), body: Book::new(sheet), notes }])
}

/// Длина вида `2.26cm` в точках экрана.
fn length(s: &str) -> Option<f32> {
    let at = s.find(|c: char| c.is_ascii_alphabetic())?;
    let n: f32 = s[..at].trim().parse().ok()?;
    Some(match &s[at..] {
        "cm" => n * 96.0 / 2.54,
        "mm" => n * 96.0 / 25.4,
        "in" => n * 96.0,
        "pt" => n * 96.0 / 72.0,
        "pc" => n * 16.0,
        "px" => n,
        _ => return None,
    })
}

impl Looks {
    fn add(&mut self, s: &Node) {
        let Some(name) = s.attr("name") else { return };
        let decimals = |s: &Node| s.child("number").and_then(|n| n.attr_as::<u8>("decimal-places")).unwrap_or(0).min(6);
        let grouped = |s: &Node| s.child("number").and_then(|n| n.attr("grouping")) == Some("true");
        let kind = match s.name.as_str() {
            "number-style" if decimals(s) > 0 || grouped(s) => {
                // Знак валюты бывает и простой подписью: `# ##0,00" руб."`.
                let label = s.all("text").map(Node::text).collect::<String>();
                Kind::Cell(Currency::from_label(&label).map_or(Format::Number, Format::Currency))
            }
            "number-style" | "text-style" | "boolean-style" => Kind::default(),
            "percentage-style" => Kind::Cell(Format::Percent(decimals(s))),
            "currency-style" => {
                let label = s.child("currency-symbol").map(Node::text).unwrap_or_default();
                Currency::from_label(&label).map_or(Kind::OtherCurrency, |c| Kind::Cell(Format::Currency(c)))
            }
            "date-style" | "time-style" => {
                let date = s.nodes().any(|n| matches!(n.name.as_str(), "day" | "month" | "year"));
                if s.child("hours").is_some() || s.child("minutes").is_some() {
                    Kind::Time { date, elapsed: s.attr("truncate-on-overflow") == Some("false") }
                } else {
                    Kind::Cell(Format::Date)
                }
            }
            "style" => {
                match s.attr("family") {
                    Some("table-cell") => {
                        self.styles.insert(name.to_owned(), look(s));
                    }
                    Some("table-column") => {
                        let width = s.child("table-column-properties").and_then(|p| length(p.attr("column-width")?));
                        self.widths.extend(width.map(|w| (name.to_owned(), w.round().clamp(MIN_COL, 1800.0))));
                    }
                    _ => {}
                }
                return;
            }
            _ => return,
        };
        self.formats.insert(name.to_owned(), kind);
    }

    fn of(&self, name: Option<&str>) -> (Style, Kind) {
        let first = name.and_then(|n| self.styles.get(n));
        let chain: Vec<&Look> = std::iter::successors(first, |l| self.styles.get(l.parent.as_deref()?)).take(20).collect();
        let kind = chain.iter().find_map(|l| self.formats.get(l.data.as_deref()?)).copied().unwrap_or_default();
        let style = Style {
            format: kind.format(),
            bold: chain.iter().find_map(|l| l.bold).unwrap_or(false),
            italic: chain.iter().find_map(|l| l.italic).unwrap_or(false),
            color: chain.iter().find_map(|l| l.color).flatten().filter(|c| *c != BLACK),
            fill: chain.iter().find_map(|l| l.fill).flatten().filter(|c| *c != 0xFF_FFFF),
            align: chain.iter().find_map(|l| l.align).flatten(),
            ..Style::default()
        };
        (style, kind)
    }
}

fn look(s: &Node) -> Look {
    let get = |group: &str, key: &str| s.child(group).and_then(|g| g.attr(key));
    let color = |v: &str| hex_color(v.trim_start_matches('#'));
    let own_align = get("table-cell-properties", "text-align-source") != Some("value-type");
    Look {
        parent: s.attr("parent-style-name").map(Into::into),
        data: s.attr("data-style-name").map(Into::into),
        bold: get("text-properties", "font-weight").map(|w| w == "bold" || w.parse::<u32>().is_ok_and(|w| w >= 600)),
        italic: get("text-properties", "font-style").map(|v| v != "normal"),
        color: get("text-properties", "color").map(color),
        fill: get("table-cell-properties", "background-color").map(color),
        align: get("paragraph-properties", "text-align").filter(|_| own_align).map(|a| match a {
            "start" | "left" => Some(HAlign::Left),
            "center" => Some(HAlign::Center),
            "end" | "right" => Some(HAlign::Right),
            _ => None,
        }),
    }
}

struct Page8<'a> {
    looks: &'a Looks,
    names: &'a HashMap<String, String>,
    cells: Cells,
    /// Оформление столбцов: у ячейки без своего берётся оно.
    columns: Vec<Option<&'a str>>,
    widths: [f32; COLS],
    column: usize,
    row: usize,
    outside: usize,
    breaks: usize,
    hidden: usize,
    merged: usize,
    links: usize,
    comments: usize,
}

fn page(t: &Node, id: PageId, name: String, looks: &Looks, names: &HashMap<String, String>, lost: &mut Losses) -> Raw {
    let mut p = Page8 {
        looks,
        names,
        cells: BTreeMap::new(),
        columns: vec![None; COLS],
        widths: [WIDTH; COLS],
        column: 0,
        row: 0,
        outside: 0,
        breaks: 0,
        hidden: 0,
        merged: 0,
        links: 0,
        comments: 0,
    };
    p.walk(t);
    lost.add(OUTSIDE.0, OUTSIDE.1, p.outside);
    lost.add("cell had line breaks, now spaces.", "cells had line breaks, now spaces.", p.breaks);
    lost.add("hidden row or column is now visible.", "hidden rows or columns are now visible.", p.hidden);
    lost.add("merged area was split into cells.", "merged areas were split into cells.", p.merged);
    lost.add("link became plain text.", "links became plain text.", p.links);
    lost.add("comment was left out.", "comments were left out.", p.comments);
    let objects = t.child("shapes").map_or(0, |s| s.nodes().count());
    lost.add("chart or image was left out.", "charts or images were left out.", objects);
    let rules = t.child("conditional-formats").map_or(0, |c| c.nodes().map(|f| f.nodes().count()).sum());
    lost.add("conditional formatting rule was left out.", "conditional formatting rules were left out.", rules);
    Raw { id, name, widths: p.widths, cells: p.cells }
}

fn repeat(n: &Node, key: &str) -> usize {
    n.attr_as(key).unwrap_or(1).max(1)
}

impl<'a> Page8<'a> {
    fn walk(&mut self, t: &'a Node) {
        for n in t.nodes() {
            match n.name.as_str() {
                "table-column" => {
                    let count = repeat(n, "number-columns-repeated");
                    let hidden = n.attr("visibility").is_some_and(|v| v != "visible");
                    let width = n.attr("style-name").and_then(|s| self.looks.widths.get(s));
                    let to = self.column.saturating_add(count);
                    for c in self.column..to.min(COLS) {
                        self.columns[c] = n.attr("default-cell-style-name");
                        self.hidden += usize::from(hidden);
                        if let Some(w) = width.filter(|_| !hidden) {
                            self.widths[c] = *w;
                        }
                    }
                    self.column = to;
                }
                "table-row" => self.line(n),
                "table-columns" | "table-header-columns" | "table-column-group" | "table-rows" | "table-header-rows"
                | "table-row-group" => self.walk(n),
                _ => {}
            }
        }
    }

    fn line(&mut self, r: &'a Node) {
        let rows = repeat(r, "number-rows-repeated");
        let from = self.row;
        self.row = from.saturating_add(rows);
        if r.attr("visibility").is_some_and(|v| v != "visible") && from < ROWS && rows < FILLER {
            self.hidden += rows;
        }
        let mut col = 0_usize;
        for c in r.nodes().filter(|c| matches!(c.name.as_str(), "table-cell" | "covered-table-cell")) {
            let count = repeat(c, "number-columns-repeated");
            let at = col;
            col = col.saturating_add(count);
            let spanned = ["number-columns-spanned", "number-rows-spanned"].iter().any(|k| repeat(c, k) > 1);
            self.merged += usize::from(spanned && c.name == "table-cell");
            self.comments += c.all("annotation").count();
            let (saved, breaks) = value(c);
            let formula = c.attr("formula").map(|f| self.formula(f)).filter(|f| !matches!(f.as_str(), "TRUE" | "FALSE"));
            let filled = saved != Saved::Nothing || formula.is_some();
            if !filled && (rows >= FILLER || at >= COLS) {
                continue;
            }
            if filled && c.all("p").any(|p| p.contains("a")) {
                self.links += 1;
            }
            let own = c.attr("style-name");
            // Повторы с содержимым это обычный способ записать одинаковые соседние ячейки.
            for row in from..self.row.min(from.saturating_add(ROWS)) {
                for col in at..col.min(at + FILLER) {
                    let p = Pos::new(row, col);
                    if !on_sheet(p) {
                        self.outside += usize::from(filled);
                        continue;
                    }
                    let (style, kind) = self.looks.of(own.or(self.columns[col]));
                    if filled || style != Style::default() {
                        self.breaks += usize::from(breaks);
                        // Относительные ссылки у повторов сдвигаются вместе с ячейкой.
                        let formula = formula.as_ref().map(|f| shift(f, (row - from) as isize, (col - at) as isize));
                        self.cells.insert(p, Cell { style, kind: self.kind(c, kind), formula, saved: saved.clone() });
                    }
                }
            }
        }
    }

    /// Вид числа. Сама ячейка говорит о себе точнее, чем её формат.
    fn kind(&self, c: &Node, kind: Kind) -> Kind {
        match (c.attr("value-type"), kind) {
            (Some("date"), Kind::Cell(f)) if f != Format::Date => {
                let time = c.attr("date-value").is_some_and(|v| v.contains('T') && !v.contains("T00:00:00"));
                if time { Kind::Time { date: true, elapsed: false } } else { Kind::Cell(Format::Date) }
            }
            (Some("time"), Kind::Cell(_)) => Kind::Time { date: false, elapsed: true },
            _ => kind,
        }
    }

    /// `of:=SUM([.A1:.B2];[$Лист2.C1])` нашей записью.
    fn formula(&self, src: &str) -> String {
        let src = src.split_once(":=").filter(|(p, _)| p.bytes().all(|b| b.is_ascii_alphabetic())).map_or(src, |(_, f)| f);
        let mut out = String::new();
        let mut rest = src.trim_start_matches('=');
        while let Some(c) = rest.chars().next() {
            // Логические значения LibreOffice пишет функциями.
            if let Some(v) = ["TRUE()", "FALSE()"].into_iter().find(|v| rest.starts_with(v)) {
                out += v.trim_end_matches("()");
                rest = &rest[v.len()..];
                continue;
            }
            match c {
                '"' => {
                    let end = rest[1..].find('"').map_or(rest.len(), |i| i + 2);
                    out += &rest[..end];
                    rest = &rest[end..];
                    continue;
                }
                '[' => {
                    let end = closing(rest).unwrap_or(rest.len());
                    out += &self.reference(rest[1..end].trim_end_matches(']'));
                    rest = rest.get(end + 1..).unwrap_or_default();
                    continue;
                }
                ';' => out.push(','),
                '|' => out.push(';'),
                c => out.push(c),
            }
            rest = &rest[c.len_utf8()..];
        }
        crate::calc::map_calls(&whole_columns(&out), |name| {
            let upper = name.to_ascii_uppercase();
            let bare = upper.strip_prefix("COM.MICROSOFT.").or_else(|| upper.strip_prefix("ORG.OPENOFFICE."))?;
            crate::calc::find(bare).map(|f| f.name.to_owned())
        })
    }

    fn reference(&self, r: &str) -> String {
        let (first, second) = split(r);
        let (sheet, from) = place(first);
        let prefix = match sheet {
            Some(s) => sheet_ref(self.names.get(&s.to_lowercase()).map_or(s.as_str(), String::as_str)) + "!",
            None => String::new(),
        };
        let Some(second) = second else { return prefix + from };
        let to = place(second).1;
        // Столбец целиком LibreOffice пишет с первой строки до последней.
        let bare = |a: &str| a.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end_matches('$').to_owned();
        if to.ends_with("1048576") && bare(from).len() + 1 >= from.trim_end_matches('1').trim_end_matches('$').len() && from.ends_with('1') {
            return format!("{prefix}{}:{}", bare(from), bare(to));
        }
        format!("{prefix}{from}:{to}")
    }
}

/// Скобка, которая закрывает ссылку: в имени листа в кавычках тоже бывают скобки.
fn closing(s: &str) -> Option<usize> {
    let mut quoted = false;
    s.char_indices().find_map(|(i, c)| {
        quoted ^= c == '\'';
        (c == ']' && !quoted).then_some(i)
    })
}

/// Делит ссылку на начало и конец диапазона по двоеточию вне кавычек.
fn split(r: &str) -> (&str, Option<&str>) {
    let mut quoted = false;
    let at = r.char_indices().find_map(|(i, c)| {
        quoted ^= c == '\'';
        (c == ':' && !quoted).then_some(i)
    });
    at.map_or((r, None), |i| (&r[..i], Some(&r[i + 1..])))
}

/// Имя листа и адрес: `$'Мой лист'.$A$1`.
fn place(r: &str) -> (Option<String>, &str) {
    let Some(at) = r.rfind('.') else { return (None, r) };
    let name = r[..at].trim_start_matches('$');
    let name = match name.strip_prefix('\'').and_then(|n| n.strip_suffix('\'')) {
        Some(n) => n.replace("''", "'"),
        None => name.to_owned(),
    };
    (Some(name).filter(|n| !n.is_empty()), &r[at + 1..])
}

/// Значение ячейки и были ли в нём переводы строк.
fn value(c: &Node) -> (Saved, bool) {
    let number = |key: &str| c.attr_as::<f64>(key).filter(|n| n.is_finite());
    let lines: Vec<String> = c.all("p").map(words).collect();
    let shown = lines.join(" ");
    let error = shown.starts_with('#') && shown.ends_with(['!', '?', 'A']) || shown.starts_with("Err:");
    if c.attr("formula").is_some() && error {
        return (Saved::Err(shown), false);
    }
    let saved = match c.attr("value-type") {
        Some("float" | "percentage" | "currency") => number("value").map_or(Saved::Nothing, Saved::Num),
        Some("boolean") => Saved::Bool(c.attr("boolean-value") == Some("true")),
        Some("date") => c.attr("date-value").and_then(serial).map_or_else(|| Saved::Text(shown), Saved::Num),
        Some("time") => c.attr("time-value").and_then(duration).map_or_else(|| Saved::Text(shown), Saved::Num),
        Some("string") => {
            let text = c.attr("string-value").map_or(shown, ToOwned::to_owned);
            return (Saved::Text(text.replace('\n', " ")), lines.len() > 1);
        }
        _ => Saved::Nothing,
    };
    (saved, false)
}

/// Текст абзаца: подряд идущие пробелы записаны отдельным элементом.
fn words(n: &Node) -> String {
    let mut out = String::new();
    for c in &n.children {
        match c {
            ooxml::Child::Text(t) => {
                for w in t.chars().map(|c| if c.is_whitespace() { ' ' } else { c }) {
                    if w != ' ' || !out.ends_with(' ') {
                        out.push(w);
                    }
                }
            }
            ooxml::Child::Node(c) if c.name == "s" => out += &" ".repeat(c.attr_as::<usize>("c").unwrap_or(1).min(1000)),
            ooxml::Child::Node(c) if matches!(c.name.as_str(), "line-break" | "tab") => out.push(' '),
            ooxml::Child::Node(c) if matches!(c.name.as_str(), "annotation" | "ruby-text") => {}
            ooxml::Child::Node(c) => out += &words(c),
        }
    }
    out
}

/// `2026-12-26T12:30:00` порядковым номером Excel.
fn serial(s: &str) -> Option<f64> {
    let (date, time) = s.split_once('T').map_or((s, None), |(d, t)| (d, Some(t)));
    let (sign, date) = date.strip_prefix('-').map_or((1, date), |d| (-1, d));
    let mut parts = date.splitn(3, '-').map(|p| p.parse::<i64>().ok());
    let (y, m, d) = (parts.next()??, parts.next()??, parts.next()??);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || y > 9999 {
        return None;
    }
    let mut clock = time.unwrap_or_default().trim_end_matches('Z').split(':').map(|p| p.parse::<f64>().unwrap_or(0.0));
    let mut next = || clock.next().unwrap_or(0.0);
    let secs = next() * 3600.0 + next() * 60.0 + next();
    Some(format::serial_of(sign * y, m, d) as f64 + secs / 86_400.0)
}

/// `PT12H30M00S` долей суток.
fn duration(s: &str) -> Option<f64> {
    let (sign, s) = s.strip_prefix('-').map_or((1.0, s), |s| (-1.0, s));
    let mut out = 0.0;
    let mut number = String::new();
    for c in s.strip_prefix('P')?.chars() {
        let size = match c {
            'T' => continue,
            'D' => 86_400.0,
            'H' => 3600.0,
            'M' => 60.0,
            'S' => 1.0,
            c => {
                number.push(if c == ',' { '.' } else { c });
                continue;
            }
        };
        out += std::mem::take(&mut number).parse::<f64>().ok()? * size;
    }
    Some(sign * out / 86_400.0)
}
