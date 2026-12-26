//! Таблицы: ячейки, их оформление и размеры.

use std::collections::BTreeMap;

use rune::rune_json::{Value, json};

use crate::{Refusal, apply, at, bad, int, nest, text};

const FORMATS: [&str; 6] = [
    "numberFormat",
    "textFormat.bold",
    "textFormat.italic",
    "textFormat.foregroundColorStyle",
    "backgroundColorStyle",
    "horizontalAlignment",
];

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Cell {
    /// `userEnteredValue` целиком.
    pub value: Option<Value>,
    pub format: BTreeMap<String, Value>,
}

#[derive(Clone)]
pub struct Tab {
    pub id: i64,
    pub title: String,
    pub rows: usize,
    pub cols: usize,
    pub cells: BTreeMap<(usize, usize), Cell>,
    pub widths: BTreeMap<usize, usize>,
}

pub struct Book {
    pub title: String,
    pub tabs: Vec<Tab>,
    /// Что «посчитал» Google: формула, значение и показанный текст.
    pub answers: BTreeMap<String, (Value, String)>,
}

impl Tab {
    pub fn new(id: i64, title: &str) -> Self {
        Self { id, title: title.into(), rows: 1000, cols: 26, cells: BTreeMap::new(), widths: BTreeMap::new() }
    }

    pub fn put(&mut self, row: usize, col: usize, value: Value) {
        self.cells.entry((row, col)).or_default().value = Some(value);
    }

    fn head(&self) -> Value {
        json!({
            "sheetId": self.id,
            "title": self.title.clone(),
            "sheetType": "GRID",
            "gridProperties": { "rowCount": self.rows as i64, "columnCount": self.cols as i64 },
        })
    }
}

fn shown(v: &Value) -> String {
    if let Some(n) = v.get("numberValue").and_then(Value::as_f64) {
        return n.to_string();
    }
    match v.get("boolValue").and_then(Value::as_bool) {
        Some(b) => b.to_string().to_uppercase(),
        None => text(v, "stringValue"),
    }
}

impl Book {
    pub fn new(title: &str) -> Self {
        Self { title: title.into(), tabs: vec![Tab::new(0, "Sheet1")], answers: BTreeMap::new() }
    }

    pub fn sample() -> Self {
        let mut book = Self::new("Studio budget");
        let t = &mut book.tabs[0];
        for (r, (name, sum)) in [("Rent", 1200.0), ("Paint", 85.5), ("Lights", 240.0)].into_iter().enumerate() {
            t.put(r + 1, 0, json!({ "stringValue": name }));
            t.put(r + 1, 1, json!({ "numberValue": sum }));
        }
        for (c, head) in ["Item", "Cost", "Share"].into_iter().enumerate() {
            t.put(0, c, json!({ "stringValue": head }));
            t.cells.entry((0, c)).or_default().format.insert("textFormat.bold".into(), true.into());
        }
        t.put(4, 0, json!({ "stringValue": "Total" }));
        t.put(4, 1, json!({ "formulaValue": "=SUM(B2:B4)" }));
        t.put(6, 0, json!({ "formulaValue": "=VLOOKUP(\"Paint\",A2:B4,2,FALSE)" }));
        book.answers.insert("=SUM(B2:B4)".into(), (json!({ "numberValue": 1525.5 }), "1525.5".into()));
        let lookup = "=VLOOKUP(\"Paint\",A2:B4,2,FALSE)".to_owned();
        book.answers.insert(lookup, (json!({ "numberValue": 85.5 }), "85,50 €".into()));
        book
    }

    fn tab(&mut self, id: &Value) -> Result<&mut Tab, Refusal> {
        let id = id.as_f64().unwrap_or(0.0) as i64;
        self.tabs.iter_mut().find(|t| t.id == id).ok_or((400, format!("No grid with id: {id}")))
    }

    pub fn outline(&self) -> Value {
        let sheets: Vec<Value> = self.tabs.iter().map(|t| json!({ "properties": t.head() })).collect();
        json!({ "properties": { "title": self.title.clone() }, "sheets": sheets })
    }

    pub fn read(&mut self, body: &Value) -> Result<Value, Refusal> {
        let mut sheets = Vec::new();
        for f in at(body, "dataFilters").and_then(Value::as_array).into_iter().flatten() {
            let range = f.get("gridRange").ok_or((400, "gridRange".to_owned()))?;
            let answers = self.answers.clone();
            let t = self.tab(range.get("sheetId").unwrap_or(&Value::Null))?;
            let (rows, cols) = (int(range, "endRowIndex"), int(range, "endColumnIndex"));
            if rows > t.rows || cols > t.cols {
                return bad("Range exceeds grid limits.");
            }
            let last = t.cells.keys().map(|(r, _)| r + 1).max().unwrap_or(0).min(rows);
            let cell = |r: usize, c: usize| {
                let Some(cell) = t.cells.get(&(r, c)) else { return json!({}) };
                let mut out = Vec::new();
                if let Some(v) = &cell.value {
                    let zero = (json!({ "numberValue": 0 }), "0".to_owned());
                    let (value, seen) = match v.get("formulaValue").and_then(Value::as_str) {
                        Some(f) => answers.get(f).cloned().unwrap_or(zero),
                        None => (v.clone(), shown(v)),
                    };
                    out.push(("userEnteredValue".to_owned(), v.clone()));
                    out.push(("effectiveValue".to_owned(), value));
                    out.push(("formattedValue".to_owned(), seen.into()));
                }
                if !cell.format.is_empty() {
                    out.push(("userEnteredFormat".to_owned(), nest(&cell.format)));
                }
                Value::Object(out)
            };
            let data: Vec<Value> = (0..last)
                .map(|r| json!({ "values": (0..cols).map(|c| cell(r, c)).collect::<Vec<_>>() }))
                .collect();
            let widths: Vec<Value> =
                (0..cols).map(|c| json!({ "pixelSize": *t.widths.get(&c).unwrap_or(&100) as i64 })).collect();
            sheets.push(json!({
                "properties": t.head(),
                "data": [{ "rowData": data, "columnMetadata": widths }],
            }));
        }
        Ok(json!({ "properties": { "title": self.title.clone() }, "sheets": sheets }))
    }

    pub fn update(&mut self, body: &Value) -> Result<Value, Refusal> {
        // Либо выполняются все запросы, либо ни одного.
        let before = self.tabs.clone();
        for r in at(body, "requests").and_then(Value::as_array).into_iter().flatten() {
            if let Err(e) = self.request(r) {
                self.tabs = before;
                return Err(e);
            }
        }
        Ok(json!({}))
    }

    fn request(&mut self, r: &Value) -> Result<(), Refusal> {
        let [(kind, r)] = r.as_object().unwrap_or_default() else { return bad("one request at a time") };
        match kind.as_str() {
            "appendDimension" => {
                let t = self.tab(r.get("sheetId").unwrap_or(&Value::Null))?;
                match text(r, "dimension").as_str() {
                    "ROWS" => t.rows += int(r, "length"),
                    "COLUMNS" => t.cols += int(r, "length"),
                    _ => return bad("dimension"),
                }
            }
            "insertDimension" | "deleteDimension" => {
                let insert = kind == "insertDimension";
                let id = at(r, "range.sheetId").and_then(Value::as_f64).unwrap_or(-1.0) as i64;
                let (from, to) = (int(r, "range.startIndex"), int(r, "range.endIndex"));
                let rows = text(r, "range.dimension") == "ROWS";
                let t = self.tab(at(r, "range.sheetId").unwrap_or(&Value::Null))?;
                let size = if rows { &mut t.rows } else { &mut t.cols };
                if from >= to || from >= *size || !insert && to > *size {
                    return bad("Invalid dimension range.");
                }
                let n = to - from;
                *size = if insert { *size + n } else { *size - n };
                let moved = |i: usize| match (insert, i >= from) {
                    (_, false) => Some(i),
                    (true, true) => Some(i + n),
                    (false, true) => i.checked_sub(n).filter(|i| *i >= from),
                };
                let place = |(r, c): (usize, usize)| if rows { Some((moved(r)?, c)) } else { Some((r, moved(c)?)) };
                let like = from.checked_sub(1).filter(|_| insert && at(r, "inheritFromBefore").and_then(Value::as_bool) == Some(true));
                let old = std::mem::take(&mut t.cells);
                for ((r, c), cell) in &old {
                    if like == Some(if rows { *r } else { *c }) {
                        for i in from..to {
                            let key = if rows { (i, *c) } else { (*r, i) };
                            t.cells.insert(key, Cell { value: None, format: cell.format.clone() });
                        }
                    }
                }
                t.cells.extend(old.into_iter().filter_map(|(p, c)| Some((place(p)?, c))));
                if !rows {
                    let old = std::mem::take(&mut t.widths);
                    let new = like.and_then(|i| old.get(&i).copied());
                    t.widths = old.into_iter().filter_map(|(c, w)| Some((moved(c)?, w))).collect();
                    t.widths.extend(new.into_iter().flat_map(|w| (from..to).map(move |c| (c, w))));
                }
                // Формулы на этом листе и на других Google переписывает сам.
                for t in &mut self.tabs {
                    for c in t.cells.values_mut() {
                        let Some(f) = c.value.as_ref().and_then(|v| v.get("formulaValue")).and_then(Value::as_str) else { continue };
                        c.value = Some(json!({ "formulaValue": follow(f, t.id == id, rows, &moved) }));
                    }
                }
            }
            "updateDimensionProperties" => {
                let t = self.tab(at(r, "range.sheetId").unwrap_or(&Value::Null))?;
                let (from, to) = (int(r, "range.startIndex"), int(r, "range.endIndex"));
                if text(r, "fields") != "pixelSize" || from >= to || to > t.cols {
                    return bad("updateDimensionProperties");
                }
                t.widths.extend((from..to).map(|c| (c, int(r, "properties.pixelSize"))));
            }
            "updateCells" => {
                let t = self.tab(at(r, "start.sheetId").unwrap_or(&Value::Null))?;
                let (row, col) = (int(r, "start.rowIndex"), int(r, "start.columnIndex"));
                let fields = text(r, "fields");
                let mask: Vec<&str> = fields.split(',').collect();
                let formats: Vec<&str> = mask.iter().filter_map(|f| f.strip_prefix("userEnteredFormat.")).collect();
                let value = mask.contains(&"userEnteredValue");
                if formats.len() + usize::from(value) != mask.len() {
                    return bad(format!("Invalid field: {fields}"));
                }
                for (i, line) in at(r, "rows").and_then(Value::as_array).into_iter().flatten().enumerate() {
                    for (j, v) in at(line, "values").and_then(Value::as_array).into_iter().flatten().enumerate() {
                        if row + i >= t.rows || col + j >= t.cols {
                            return bad("Attempting to write outside the grid");
                        }
                        let cell = t.cells.entry((row + i, col + j)).or_default();
                        if value {
                            cell.value = v.get("userEnteredValue").cloned();
                        }
                        let empty = json!({});
                        apply(&mut cell.format, v.get("userEnteredFormat").unwrap_or(&empty), &formats, &FORMATS)?;
                    }
                }
            }
            "addSheet" => {
                let (id, title) = (int(r, "properties.sheetId") as i64, text(r, "properties.title"));
                if self.tabs.iter().any(|t| t.id == id || t.title == title) {
                    return bad(format!("A sheet with the name \"{title}\" or this id already exists."));
                }
                let at = int(r, "properties.index").min(self.tabs.len());
                self.tabs.insert(at, Tab::new(id, &title));
            }
            "deleteSheet" => {
                let id = int(r, "sheetId") as i64;
                if self.tabs.len() == 1 {
                    return bad("You can't remove all the sheets in a document.");
                }
                self.tab(r.get("sheetId").unwrap_or(&Value::Null))?;
                self.tabs.retain(|t| t.id != id);
            }
            "updateSheetProperties" => {
                let id = at(r, "properties.sheetId").cloned().unwrap_or(Value::Null);
                match text(r, "fields").as_str() {
                    "title" => {
                        let title = text(r, "properties.title");
                        if self.tabs.iter().any(|t| t.title == title) {
                            return bad(format!("A sheet with the name \"{title}\" already exists."));
                        }
                        self.tab(&id)?.title = title;
                    }
                    // Место считается до перестановки, поэтому сдвиг вправо стоит на один дальше.
                    "index" => {
                        self.tab(&id)?;
                        let id = id.as_f64().unwrap_or(0.0) as i64;
                        let from = self.tabs.iter().position(|t| t.id == id).unwrap_or(0);
                        let to = int(r, "properties.index");
                        let t = self.tabs.remove(from);
                        self.tabs.insert(if to > from { to - 1 } else { to }.min(self.tabs.len()), t);
                    }
                    f => return bad(format!("Invalid field: {f}")),
                }
            }
            _ => return bad(format!("Unknown request {kind}")),
        }
        Ok(())
    }
}

/// Формула после сдвига. Хватает простых ссылок вида `B12` и `Лист!B12`: других проверки не пишут.
fn follow(src: &str, here: bool, rows: bool, moved: &dyn Fn(usize) -> Option<usize>) -> String {
    let mut out = String::new();
    let mut rest = src;
    while let Some(c) = rest.chars().next() {
        let digits = rest[c.len_utf8()..].bytes().take_while(u8::is_ascii_digit).count();
        let far = out.ends_with('!') || out.rsplit_once(':').is_some_and(|(a, b)| b.is_empty() && a.rsplit(['(', ',']).next().is_some_and(|a| a.contains('!')));
        if c.is_ascii_uppercase() && digits > 0 && !out.ends_with(|c: char| c.is_alphanumeric()) && here != far {
            let row: usize = rest[1..=digits].parse().unwrap_or(1);
            let col = usize::from(c as u8 - b'A');
            let new = if rows { moved(row - 1).map(|r| (r, col)) } else { moved(col).map(|c| (row - 1, c)) };
            out += &new.map_or("#REF!".to_owned(), |(r, c)| format!("{}{}", char::from(b'A' + c as u8), r + 1));
            rest = &rest[1 + digits..];
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}
