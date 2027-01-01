//! Как лист записывается в файл.

use std::hash::{DefaultHasher, Hash, Hasher};

use rune::rune_json::{Value, json};
use shelf::{Body, Imported};

use crate::csv;
use crate::currency::Currency;
use crate::format::{Format, parse_input};
use crate::formula::{COLS, OLD_ROWS, Pos, ROWS, Range};
use crate::layout::Layout;
use crate::lines::Lines;
use crate::sheet::{Alert, Borders, HAlign, Line, LineKind, NumbersTable, Page, PageId, Sheet, Style, VAlign, WIDTH, first_name};
use crate::sheets::Grids;
use crate::state::{Book, GRADE, MIN_COL};
use crate::xlsx::{self, numbers};

impl NumbersTable {
    fn save(&self) -> Value {
        // Номера объектов iWork бывают шире целого числа JSON.
        json!({
            "sheetId": self.sheet_id.to_string(),
            "sheet": self.sheet_name.as_str(),
            "tableId": self.table_id.to_string(),
            "table": self.table_name.as_str(),
        })
    }

    fn load(v: &Value) -> Option<Self> {
        Some(Self {
            sheet_id: v.get("sheetId")?.as_str()?.parse().ok()?,
            sheet_name: v.get("sheet")?.as_str()?.to_owned(),
            table_id: v.get("tableId")?.as_str()?.parse().ok()?,
            table_name: v.get("table")?.as_str()?.to_owned(),
        })
    }
}

impl Book {
    /// Таблица ли это среди сохранённых документов. Прежние версии хранили один лист.
    pub fn is_saved(v: &Value) -> bool {
        v.get("sheets").is_some() || v.get("cells").is_some()
    }
}

impl Body for Book {
    type Cloud = Grids;

    fn revision(&self) -> u64 {
        let mut h = DefaultHasher::new();
        self.sheet.revision().hash(&mut h);
        for p in self.sheet.pages() {
            p.widths.map(f32::to_bits).hash(&mut h);
        }
        h.finish()
    }

    fn save(&self) -> Value {
        let page = |p: &Page| {
            let last = p.widths.iter().rposition(|w| *w != WIDTH).map_or(0, |i| i + 1);
            let widths: Vec<Value> = p.widths[..last].iter().map(|w| f64::from(*w).into()).collect();
            let cells: Vec<Value> = p.cells().map(|(p, input, st)| json!([p.to_string(), input, save_style(st)])).collect();
            let mut page =
                vec![("id", i64::from(p.id).into()), ("name", p.name.as_str().into()), ("widths", widths.into()), ("cells", cells.into())];
            page.extend(p.numbers.as_ref().map(|t| ("numbers", t.save())));
            page.extend(p.numbers_background.map(|rgb| ("numbersBackground", format!("{rgb:06x}").into())));
            page.extend(save_layout(&p.layout).map(|v| ("look", v)));
            if !p.charts.is_empty() {
                page.push(("charts", p.charts.iter().map(crate::charts::Chart::save).collect::<Vec<_>>().into()));
            }
            // Вставленные и удалённые строки, о которых файл ещё не знает.
            if !p.ops().is_empty() {
                let (now, file) = p.lines();
                page.push(("lines", now.iter().chain(file).map(Lines::save).collect::<Vec<_>>().into()));
            }
            Value::Object(page.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
        };
        let pages: Vec<Value> = self.sheet.pages().iter().map(page).collect();
        let mut saved = json!({
            "rows": self.rows as i64,
            "charted": self.charted,
            "accents": self.accents.map(|n| Value::from(i64::from(n))).to_vec(),
            "grade": i64::from(self.grade),
            "serials": true,
            "currencies": self.currencies,
            "whole": self.whole,
            "open": self.sheet.here() as i64,
            "taken": i64::from(self.sheet.reserved()),
            "sheets": pages,
        });
        // Не размножаем фото по числу таблиц. Пустой список отличает прочитанный
        // белый лист от старой копии, где вместо картинки оставался белый цвет.
        if self.sheet.pages().iter().any(|p| p.numbers.is_some()) {
            let mut papers = std::collections::BTreeMap::new();
            for p in self.sheet.pages() {
                if let (Some(source), Some(paper)) = (&p.numbers, &p.paper) {
                    papers.entry(source.sheet_id.to_string()).or_insert_with(|| paper.save());
                }
            }
            if let Value::Object(fields) = &mut saved {
                fields.push(("numbersPapers".into(), Value::Object(papers.into_iter().collect())));
            }
        }
        saved
    }

    fn load(v: &Value) -> Option<Self> {
        // grade относится к чтению внешнего файла. Локальную книгу можно сохранить и снова
        // открыть до того, как станет доступен оригинал: не сдвигаем её даты второй раз.
        let old = v.get("serials").is_none();
        let currencies = v.get("currencies").and_then(Value::as_bool).unwrap_or(false);
        let mut papers = std::collections::HashMap::new();
        let modern = v.get("numbersPapers");
        if let Some(all) = modern {
            for (id, data) in all.as_object()? {
                papers.insert(id.parse::<u64>().ok()?, crate::paper::Paper::load(data)?);
            }
        }
        let page = |v: &Value, id: PageId, name: String| {
            let mut cells = Vec::new();
            for c in v.get("cells")?.as_array()? {
                let [at, input, style] = c.as_array()? else { return None };
                let p = Pos::parse(at.as_str()?).filter(|p| p.row < ROWS && p.col < COLS)?;
                let mut input = input.as_str()?.to_owned();
                // Для прежних версий «5 ₽» было текстом, текстом ему и оставаться.
                if !currencies && matches!(parse_input(&input).1, Format::Currency(_)) && !input.trim_start_matches('-').starts_with('$') {
                    input.insert(0, '\'');
                }
                let style = load_style(style)?;
                if old {
                    // Даты, записанные словами, уже читаются правильно. Меняем только прежний числовой
                    // ввод в формате даты. Время прежняя версия считала текстом.
                    match parse_input(&input) {
                        (crate::formula::Value::Num(_), Format::Time | Format::DateTime) | (crate::formula::Value::Err(_), _) => {
                            input.insert(0, '\'')
                        }
                        (crate::formula::Value::Num(n), f) if f != Format::Date && style.format == Format::Date => {
                            input = crate::format::exact(crate::format::from_days(n), Format::Date);
                        }
                        _ => {}
                    }
                }
                cells.push((p, input, style));
            }
            let mut page = Page::new(id, name);
            if let Some(source) = v.get("numbers") {
                let table = NumbersTable::load(source)?;
                page.paper = papers.get(&table.sheet_id).cloned();
                page.numbers = Some(table);
                if let Some(rgb) = v.get("numbersBackground") {
                    let hex = rgb.as_str()?;
                    if hex.len() != 6 { return None; }
                    let color = u32::from_str_radix(hex, 16).ok()?;
                    if modern.is_some() || color != 0xFFFFFF { page.numbers_background = Some(color); }
                }
            }
            page.fill(cells);
            if let Some(v) = v.get("charts") {
                page.charts = v.as_array()?.iter().map(crate::charts::Chart::load).collect::<Option<_>>()?;
            }
            for (w, v) in page.widths.iter_mut().zip(v.get("widths")?.as_array()?) {
                *w = (v.as_f64()? as f32).clamp(MIN_COL, 4000.0);
            }
            if let Some(v) = v.get("look") {
                page.layout = load_layout(v)?;
            }
            if let Some(v) = v.get("lines") {
                let [rows, cols, old_rows, old_cols] = v.as_array()? else { return None };
                let read = Lines::load;
                page.set_lines([read(rows)?, read(cols)?], [read(old_rows)?, read(old_cols)?]);
            }
            Some(page)
        };
        // Прежние версии держали в документе один лист и имени его не знали.
        let pages = match v.get("sheets") {
            None => vec![page(v, 1, first_name())?],
            Some(list) => {
                let read = |v: &Value| page(v, v.get("id")?.as_u64()?.try_into().ok()?, v.get("name")?.as_str()?.to_owned());
                list.as_array()?.iter().map(read).collect::<Option<_>>()?
            }
        };
        let mut book = Self::new(Sheet::from_pages(pages));
        book.whole = v.get("whole").and_then(Value::as_bool).unwrap_or(false);
        book.currencies = currencies;
        book.charted = v.get("charted").and_then(Value::as_bool).unwrap_or(false);
        if let Some(v) = v.get("accents") {
            for (a, c) in book.accents.iter_mut().zip(v.as_array()?) {
                *a = c.as_u64()?.try_into().ok()?;
            }
        }
        book.rows = match v.get("rows") {
            Some(n) => usize::try_from(n.as_i64()?).ok()?,
            None => OLD_ROWS,
        };
        book.grade = v.get("grade").and_then(Value::as_u64).and_then(|n| n.try_into().ok()).unwrap_or(0);
        book.sheet.open(v.get("open").and_then(Value::as_u64).unwrap_or(0) as usize);
        book.sheet.reserve(v.get("taken").and_then(Value::as_u64).and_then(|n| n.try_into().ok()).unwrap_or(0));
        Some(book)
    }

    fn shape(&self) -> Option<Value> {
        let page = |p: &Page| (p.id.to_string(), p.lines().0.iter().map(Lines::save).collect::<Vec<_>>().into());
        let all: Vec<(String, Value)> = self.sheet.pages().iter().filter(|p| !p.ops().is_empty()).map(page).collect();
        (!all.is_empty()).then(|| Value::Object(all.into_iter().collect()))
    }

    fn synced(&mut self, shape: &Value) {
        for (id, lines) in shape.as_object().unwrap_or_default() {
            let lines = lines.as_array().and_then(|l| Some([Lines::load(l.first()?)?, Lines::load(l.get(1)?)?]));
            if let (Ok(id), Some(lines)) = (id.parse(), lines) {
                self.sheet.settle(id, lines);
            }
        }
    }

    fn is_outdated(&self) -> bool {
        self.rows < ROWS || self.grade < GRADE || !self.charted || !self.currencies || !self.whole
            || self.sheet.pages().iter().any(|p| p.numbers.is_some() && p.numbers_background.is_none())
    }

    fn preview(&self) -> String {
        self.sheet.preview()
    }

    fn contains(&self, lower: &str) -> bool {
        self.sheet.contains_text(lower)
    }

    const EXT: &'static str = "xlsx";
    const ALSO: &'static [&'static str] = &["numbers"];
    const FORMAT: &'static str = "Excel Workbook";

    fn import(bytes: Vec<u8>) -> Result<Vec<Imported<Self>>, String> {
        if numbers::is(&bytes) { numbers::read(bytes) } else { xlsx::read(bytes) }
    }

    fn export(&self, _title: &str) -> Result<Vec<u8>, String> {
        xlsx::write(self)
    }

    const COPIES: &'static [(&'static str, &'static str)] = &[("csv", "CSV")];

    const OLD: &'static [(&'static str, &'static str)] = &[("xls", "Excel 97–2003"), ("ods", "OpenDocument")];

    fn import_copy(ext: &str, bytes: Vec<u8>) -> Result<Vec<Imported<Self>>, String> {
        if !ext.eq_ignore_ascii_case("csv") {
            return xlsx::read_old(bytes);
        }
        csv::read(&bytes)
    }

    fn export_copy(&self, _ext: &str) -> Result<Vec<u8>, String> {
        Ok(csv::write(self))
    }

    fn update(&self, original: Vec<u8>, place: &str) -> Result<Vec<u8>, String> {
        if numbers::is(&original) { numbers::patch(self, original) } else { xlsx::patch(self, original, place) }
    }

    fn part(mut self, place: &str) -> Self {
        if let Some(at) = self.sheet.pages().iter().position(|p| p.name == place) {
            self.sheet.move_page(at, 0);
        }
        Self { whole: false, ..self }
    }

    fn is_same(&self, other: &Self) -> bool {
        xlsx::is_same(self, other)
    }
}

/// Вид листа. `None`, если он обычный.
pub fn save_layout(l: &Layout) -> Option<Value> {
    let mut out: Vec<(String, Value)> = Vec::new();
    let mut put = |key: &str, v: Value| out.push((key.to_owned(), v));
    if !l.merges.is_empty() {
        put("merges", l.merges.iter().map(|m| Value::from(m.to_string())).collect::<Vec<_>>().into());
    }
    if !l.heights.is_empty() {
        put("heights", l.heights.iter().map(|(r, h)| json!([*r as i64, f64::from(*h)])).collect::<Vec<_>>().into());
    }
    if !l.hidden.is_empty() {
        put("hidden", l.hidden.iter().map(|r| Value::from(*r as i64)).collect::<Vec<_>>().into());
    }
    if l.frozen != (0, 0) {
        put("frozen", json!([l.frozen.0 as i64, l.frozen.1 as i64]));
    }
    (!out.is_empty()).then(|| Value::Object(out.into_iter().collect()))
}

pub fn load_layout(v: &Value) -> Option<Layout> {
    let mut l = Layout::default();
    let line = |v: &Value, most: usize| usize::try_from(v.as_u64()?).ok().filter(|n| *n < most);
    for (key, v) in v.as_object()?.iter() {
        let list = v.as_array()?;
        match key.as_str() {
            "merges" => {
                for m in list {
                    let (a, b) = m.as_str()?.split_once(':')?;
                    l.merge(Range::new(Pos::parse(a)?, Pos::parse(b)?));
                }
            }
            "heights" => {
                for h in list {
                    let [r, h] = h.as_array()? else { return None };
                    l.resize(line(r, ROWS)?, Some(h.as_f64()? as f32));
                }
            }
            "hidden" => l.hidden = list.iter().map(|r| line(r, ROWS)).collect::<Option<_>>()?,
            "frozen" => l.frozen = (line(list.first()?, ROWS)?, line(list.get(1)?, COLS)?),
            _ => return None,
        }
    }
    Some(l)
}

const KINDS: [(LineKind, &str); 6] = [
    (LineKind::Thin, "thin"),
    (LineKind::Medium, "medium"),
    (LineKind::Thick, "thick"),
    (LineKind::Dashed, "dashed"),
    (LineKind::Dotted, "dotted"),
    (LineKind::Double, "double"),
];

/// Линия в виде `thin` или `thin-ff0000`.
fn save_line(l: Line) -> String {
    let kind = KINDS.iter().find(|(k, _)| *k == l.kind).map_or("thin", |(_, name)| name);
    l.color.map_or(kind.to_owned(), |c| format!("{kind}-{c:06x}"))
}

fn load_line(s: &str) -> Option<Line> {
    let (kind, color) = s.split_once('-').map_or((s, None), |(k, c)| (k, Some(c)));
    let kind = KINDS.iter().find(|(_, name)| *name == kind)?.0;
    let color = color.map(|c| u32::from_str_radix(c, 16)).transpose().ok()?;
    Some(Line { kind, color })
}

/// Только отличия от оформления по умолчанию.
pub fn save_style(st: Style) -> Value {
    let mut out: Vec<(String, Value)> = Vec::new();
    let mut put = |key: &str, v: Value| out.push((key.to_owned(), v));
    match st.format {
        Format::General => {}
        Format::Number => put("format", "number".into()),
        Format::Currency(Currency::Usd) => put("format", "currency".into()),
        Format::Currency(c) => put("format", format!("currency-{}", c.id()).into()),
        Format::Percent(d) => put("format", format!("percent{d}").into()),
        Format::Time => put("format", "time".into()),
        Format::DateTime => put("format", "datetime".into()),
        Format::Date => put("format", "date".into()),
    }
    if st.bold {
        put("bold", true.into());
    }
    if st.italic {
        put("italic", true.into());
    }
    if let Some(c) = st.color {
        put("color", format!("{c:06x}").into());
    }
    if let Some(c) = st.fill {
        put("fill", format!("{c:06x}").into());
        if let Some(a) = st.fill_alpha { put("fillAlpha", i64::from(a).into()); }
    }
    if let Some(a) = st.align {
        let name = match a {
            HAlign::Left => "left",
            HAlign::Center => "center",
            HAlign::Right => "right",
        };
        put("align", name.into());
    }
    if let Some(a) = st.valign {
        let name = match a {
            VAlign::Top => "top",
            VAlign::Middle => "middle",
            VAlign::Bottom => "bottom",
        };
        put("valign", name.into());
    }
    if st.wrap {
        put("wrap", true.into());
    }
    if st.borders != Borders::default() {
        put("borders", st.borders.iter().map(|b| b.map_or(Value::Null, |l| save_line(l).into())).collect::<Vec<_>>().into());
    }
    if let Some(a) = st.alert {
        let name = match a {
            Alert::Negative => "negative",
            Alert::OverOne => "over-one",
        };
        put("alert", name.into());
    }
    Value::Object(out)
}

/// `None` на незнакомом значении: лучше не открыть файл, чем молча потерять оформление.
pub fn load_style(v: &Value) -> Option<Style> {
    let mut st = Style::default();
    let color = |v: &Value| u32::from_str_radix(v.as_str()?, 16).ok();
    for (key, v) in v.as_object()?.iter() {
        match key.as_str() {
            "format" => {
                st.format = match v.as_str()? {
                    "number" => Format::Number,
                    // Так доллар записан с тех времён, когда других валют не было.
                    "currency" => Format::Currency(Currency::Usd),
                    "time" => Format::Time,
                    "datetime" => Format::DateTime,
                    "date" => Format::Date,
                    s if s.starts_with("currency-") => Format::Currency(Currency::from_id(&s["currency-".len()..])?),
                    s => Format::Percent(s.strip_prefix("percent")?.parse().ok()?),
                }
            }
            "bold" => st.bold = v.as_bool()?,
            "italic" => st.italic = v.as_bool()?,
            "color" => st.color = Some(color(v)?),
            "fill" => st.fill = Some(color(v)?),
            "fillAlpha" => st.fill_alpha = Some(v.as_u64()?.try_into().ok()?),
            "align" => {
                st.align = Some(match v.as_str()? {
                    "left" => HAlign::Left,
                    "center" => HAlign::Center,
                    "right" => HAlign::Right,
                    _ => return None,
                })
            }
            "valign" => {
                st.valign = Some(match v.as_str()? {
                    "top" => VAlign::Top,
                    "middle" => VAlign::Middle,
                    "bottom" => VAlign::Bottom,
                    _ => return None,
                })
            }
            "wrap" => st.wrap = v.as_bool()?,
            "borders" => {
                let line = |v: &Value| if v.is_null() { Some(None) } else { load_line(v.as_str()?).map(Some) };
                st.borders = v.as_array()?.iter().map(line).collect::<Option<Vec<_>>>()?.try_into().ok()?;
            }
            "alert" => {
                st.alert = Some(match v.as_str()? {
                    "negative" => Alert::Negative,
                    "over-one" => Alert::OverOne,
                    _ => return None,
                })
            }
            _ => return None,
        }
    }
    Some(st)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formula::Range;
    use rune::rune_json::parse_owned;

    fn reload(b: &Book) -> Book {
        Book::load(&parse_owned(&b.save().to_string()).unwrap()).unwrap()
    }

    #[test]
    fn layout_and_cell_style_travel_together() {
        let mut b = Book::default();
        let r = Range::new(Pos::parse("AZ3").unwrap(), Pos::parse("BA4").unwrap());
        let s = &mut b.sheet;
        s.set(r.hi, "Hello");
        let start = s.depth();
        assert_eq!(s.merge(r), 0);
        s.restyle(r, |st| {
            st.wrap = true;
            st.valign = Some(VAlign::Bottom);
            st.borders = [Some(Line { kind: LineKind::Dashed, color: Some(0x1200ff) }), None, None, None];
        });
        s.lay(|l| {
            l.resize(3, Some(72.0));
            l.hidden.insert(6);
            l.frozen = (2, 1);
        });
        s.join(start);
        let expected = (s.layout().clone(), s.style(r.lo));
        assert!(s.undo());
        assert_eq!((s.input(r.hi), s.layout(), s.style(r.lo)), ("Hello", &Layout::default(), Style::default()));
        assert!(s.redo());
        let back = reload(&b);
        assert_eq!((back.sheet.layout().clone(), back.sheet.style(r.lo)), expected);
        assert_eq!(back.sheet.input(r.lo), "Hello");
        assert_eq!(back.sheet.input(r.hi), "");
    }

    #[test]
    fn every_sample_reads_back_the_same() {
        for d in crate::samples::all(0) {
            let back = reload(&d);
            assert_eq!(back.widths(), d.widths());
            let cells = |b: &Book| -> Vec<_> { b.sheet.cells().map(|(p, i, st)| (p, i.to_owned(), st, b.sheet.display(p))).collect() };
            assert_eq!(cells(&back), cells(&d), "{}", d.title);
        }
    }

    #[test]
    fn a_removed_format_does_not_come_back() {
        let mut b = Book::default();
        let p = Pos::new(0, 0);
        b.sheet.set(p, "$5");
        b.sheet.restyle(Range::new(p, p), |st| st.format = Format::General);
        assert_eq!(reload(&b).sheet.display(p), "5");
    }

    #[test]
    fn currencies_are_kept_and_old_texts_stay_texts() {
        let mut b = Book::default();
        for (i, input) in ["5 ₽", "€7", "$9", "'5 ₽"].into_iter().enumerate() {
            b.sheet.set(Pos::new(i, 0), input);
        }
        let shown = |b: &Book| [0, 1, 2, 3].map(|i| b.sheet.display(Pos::new(i, 0)));
        assert_eq!(shown(&reload(&b)), ["5.00\u{A0}₽", "€7.00", "$9.00", "5 ₽"]);
        assert!(!reload(&b).is_outdated());
        // Прежняя версия считала текстом всё, кроме долларов.
        let old = r#"{"rows":10000,"widths":[],"cells":[["A1","5 ₽",{}],["A2","$9",{"format":"currency"}]]}"#;
        let old = Book::load(&parse_owned(old).unwrap()).unwrap();
        assert!(old.is_outdated());
        assert_eq!(shown(&old)[..2], ["5 ₽", "$9.00"]);
        assert_eq!(old.sheet.value(Pos::new(0, 0)), crate::formula::Value::Text("5 ₽".into()));
    }

    #[test]
    fn old_numeric_dates_keep_the_day_and_old_clocks_stay_text() {
        let v = r#"{"widths":[],"cells":[["A1","0",{"format":"date"}],["A2","Jan 1, 1970",{"format":"date"}],["A3","12:30",{}],["A4","=A1=A2",{}]]}"#;
        let b = Book::load(&parse_owned(v).unwrap()).unwrap();
        let p = |i| Pos::new(i, 0);
        assert_eq!(b.sheet.display(p(0)), "Jan 1, 1970");
        assert_eq!(b.sheet.display(p(3)), "TRUE");
        assert_eq!(b.sheet.value(p(2)), crate::formula::Value::Text("12:30".into()));
        assert_eq!(reload(&b).sheet.value(p(0)), crate::formula::Value::Num(25569.0));
    }

    #[test]
    fn unknown_or_broken_data_is_refused() {
        for bad in [
            r#"{"widths":[]}"#,
            r#"{"widths":[],"cells":[["A1","x"]]}"#,
            r#"{"widths":[],"cells":[["A10001","x",{}]]}"#,
            r#"{"widths":[],"cells":[["A1","x",{"format":"roman"}]]}"#,
            r#"{"widths":[],"cells":[["A1","x",{"format":"currency-xyz"}]]}"#,
            r#"{"widths":[],"cells":[["A1","x",{"blink":true}]]}"#,
        ] {
            assert!(Book::load(&parse_owned(bad).unwrap()).is_none(), "{bad}");
        }
    }

    #[test]
    fn revision_follows_edits_undo_and_widths() {
        let mut b = Book::default();
        let mut seen = vec![b.revision()];
        let mut next = |b: &Book| {
            let r = b.revision();
            assert!(!seen.contains(&r));
            seen.push(r);
        };
        b.sheet.set(Pos::new(0, 0), "1");
        next(&b);
        b.sheet.undo();
        next(&b);
        b.widths_mut()[3] = 50.0;
        next(&b);
    }
}
