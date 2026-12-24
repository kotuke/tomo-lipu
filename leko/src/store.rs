//! Как лист записывается в файл.

use std::hash::{DefaultHasher, Hash, Hasher};

use rune::rune_json::{Value, json};
use shelf::{Body, Foreign, Imported};

use crate::csv;
use crate::currency::Currency;
use crate::format::{Format, parse_input};
use crate::formula::{COLS, OLD_ROWS, Pos, ROWS};
use crate::sheets::Grid;
use crate::sheet::{Alert, HAlign, Sheet, Style};
use crate::state::{Book, MIN_COL};
use crate::xlsx;

impl Body for Book {
    type Cloud = Grid;

    fn revision(&self) -> u64 {
        let mut h = DefaultHasher::new();
        self.sheet.revision().hash(&mut h);
        self.widths.map(f32::to_bits).hash(&mut h);
        h.finish()
    }

    fn save(&self) -> Value {
        let widths: Vec<Value> = self.widths.iter().map(|w| f64::from(*w).into()).collect();
        let cells: Vec<Value> =
            self.sheet.cells().map(|(p, input, st)| json!([p.to_string(), input, save_style(st)])).collect();
        json!({ "rows": self.rows as i64, "currencies": self.currencies, "widths": widths, "cells": cells })
    }

    fn load(v: &Value) -> Option<Self> {
        let currencies = v.get("currencies").and_then(Value::as_bool).unwrap_or(false);
        let mut cells = Vec::new();
        for c in v.get("cells")?.as_array()? {
            let [at, input, style] = c.as_array()? else { return None };
            let p = Pos::parse(at.as_str()?).filter(|p| p.row < ROWS && p.col < COLS)?;
            let mut input = input.as_str()?.to_owned();
            // Для прежних версий «5 ₽» было текстом, текстом ему и оставаться.
            if !currencies && matches!(parse_input(&input).1, Format::Currency(_)) && !input.trim_start_matches('-').starts_with('$') {
                input.insert(0, '\'');
            }
            cells.push((p, input, load_style(style)?));
        }
        let mut book = Self::new(Sheet::from_cells(cells));
        book.currencies = currencies;
        for (w, v) in book.widths.iter_mut().zip(v.get("widths")?.as_array()?) {
            *w = (v.as_f64()? as f32).clamp(MIN_COL, 4000.0);
        }
        book.rows = match v.get("rows") {
            Some(n) => usize::try_from(n.as_i64()?).ok()?,
            None => OLD_ROWS,
        };
        Some(book)
    }

    fn is_outdated(&self) -> bool {
        self.rows < ROWS || !self.currencies
    }

    fn preview(&self) -> String {
        self.sheet.preview()
    }

    fn contains(&self, lower: &str) -> bool {
        self.sheet.contains_text(lower)
    }

    const EXT: &'static str = "xlsx";
    const FORMAT: &'static str = "Excel Workbook";

    fn import(bytes: Vec<u8>) -> Result<Vec<Imported<Self>>, String> {
        xlsx::read(bytes)
    }

    fn export(&self, title: &str) -> Result<Vec<u8>, String> {
        xlsx::write(self, title)
    }

    const COPIES: &'static [(&'static str, &'static str)] = &[("csv", "CSV")];

    fn import_copy(_ext: &str, bytes: Vec<u8>) -> Result<Vec<Imported<Self>>, String> {
        csv::read(&bytes)
    }

    fn export_copy(&self, _ext: &str) -> Result<Vec<u8>, String> {
        Ok(csv::write(self))
    }

    const FOREIGN: Option<Foreign> = Some(Foreign {
        ext: "numbers",
        app: "Numbers",
        bundle: "com.apple.Numbers",
        format: "Microsoft Excel",
    });

    fn update(&self, original: Vec<u8>, place: &str) -> Result<Vec<u8>, String> {
        xlsx::patch(self, original, place)
    }

    fn is_same(&self, other: &Self) -> bool {
        xlsx::is_same(self, other)
    }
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
    }
    if let Some(a) = st.align {
        let name = match a {
            HAlign::Left => "left",
            HAlign::Center => "center",
            HAlign::Right => "right",
        };
        put("align", name.into());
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
                    "date" => Format::Date,
                    s if s.starts_with("currency-") => Format::Currency(Currency::from_id(&s["currency-".len()..])?),
                    s => Format::Percent(s.strip_prefix("percent")?.parse().ok()?),
                }
            }
            "bold" => st.bold = v.as_bool()?,
            "italic" => st.italic = v.as_bool()?,
            "color" => st.color = Some(color(v)?),
            "fill" => st.fill = Some(color(v)?),
            "align" => {
                st.align = Some(match v.as_str()? {
                    "left" => HAlign::Left,
                    "center" => HAlign::Center,
                    "right" => HAlign::Right,
                    _ => return None,
                })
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
    fn every_sample_reads_back_the_same() {
        for d in crate::samples::all(0) {
            let back = reload(&d);
            assert_eq!(back.widths, d.widths);
            let cells = |b: &Book| -> Vec<_> {
                b.sheet.cells().map(|(p, i, st)| (p, i.to_owned(), st, b.sheet.display(p))).collect()
            };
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
        b.widths[3] = 50.0;
        next(&b);
    }
}
