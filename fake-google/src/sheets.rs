//! Таблицы: ячейки, их оформление и размеры.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use rune::rune_json::{Value, json};

use crate::{Refusal, apply, at, bad, int, nest, text};

const FORMATS: [&str; 12] = [
    "numberFormat",
    "textFormat.bold",
    "textFormat.italic",
    "textFormat.foregroundColorStyle",
    "backgroundColorStyle",
    "horizontalAlignment",
    "verticalAlignment",
    "wrapStrategy",
    "borders.top",
    "borders.right",
    "borders.bottom",
    "borders.left",
];

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Cell {
    /// `userEnteredValue` целиком.
    pub value: Option<Value>,
    pub format: BTreeMap<String, Value>,
}

/// Как GridRange: правая и нижняя границы не входят.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Merge {
    pub rows: Range<usize>,
    pub cols: Range<usize>,
}

impl Merge {
    fn json(&self, id: i64) -> Value {
        json!({
            "sheetId": id,
            "startRowIndex": self.rows.start as i64, "endRowIndex": self.rows.end as i64,
            "startColumnIndex": self.cols.start as i64, "endColumnIndex": self.cols.end as i64,
        })
    }

    fn crosses(&self, (rows, cols): (usize, usize)) -> bool {
        self.rows.start < rows && rows < self.rows.end || self.cols.start < cols && cols < self.cols.end
    }

    fn covers(&self, (r, c): (usize, usize)) -> bool {
        self.rows.contains(&r) && self.cols.contains(&c) && (r, c) != (self.rows.start, self.cols.start)
    }

    fn meets(&self, other: &Self) -> bool {
        self.rows.start < other.rows.end && other.rows.start < self.rows.end
            && self.cols.start < other.cols.end && other.cols.start < self.cols.end
    }

    fn single(&self) -> bool {
        self.rows.len() == 1 && self.cols.len() == 1
    }
}

#[derive(Clone)]
pub struct Tab {
    pub id: i64,
    pub title: String,
    pub rows: usize,
    pub cols: usize,
    pub cells: BTreeMap<(usize, usize), Cell>,
    pub charts: Vec<Value>,
    pub widths: BTreeMap<usize, usize>,
    pub heights: BTreeMap<usize, usize>,
    pub hidden: BTreeSet<usize>,
    pub frozen: (usize, usize),
    pub merges: Vec<Merge>,
}

pub struct Book {
    pub title: String,
    pub tabs: Vec<Tab>,
    /// Что «посчитал» Google: формула, значение и показанный текст.
    pub answers: BTreeMap<String, (Value, String)>,
}

impl Tab {
    pub fn new(id: i64, title: &str) -> Self {
        Self {
            id, title: title.into(), rows: 1000, cols: 26, charts: Vec::new(),
            cells: BTreeMap::new(), widths: BTreeMap::new(), heights: BTreeMap::new(),
            hidden: BTreeSet::new(), frozen: (0, 0), merges: Vec::new(),
        }
    }

    pub fn put(&mut self, row: usize, col: usize, value: Value) {
        self.cells.entry((row, col)).or_default().value = Some(value);
    }

    fn grid_properties(&self) -> Value {
        json!({
            "rowCount": self.rows as i64, "columnCount": self.cols as i64,
            "frozenRowCount": self.frozen.0 as i64, "frozenColumnCount": self.frozen.1 as i64,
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
        // Названия листов есть только в outline, название книги — только в read.
        let sheets: Vec<Value> = self.tabs.iter().map(|t| json!({
            "properties": {
                "sheetId": t.id, "title": t.title.clone(), "sheetType": "GRID",
                "gridProperties": { "rowCount": t.rows as i64, "columnCount": t.cols as i64 },
            },
            "charts": t.charts.clone(),
        })).collect();
        json!({ "sheets": sheets })
    }

    pub fn read(&mut self, body: &Value) -> Result<Value, Refusal> {
        // Несколько фильтров одного листа возвращаются как несколько GridData с отсчётом
        // от начала каждого диапазона, а не как несколько листов с одинаковым номером.
        let mut grids: BTreeMap<i64, Vec<Value>> = BTreeMap::new();
        for f in at(body, "dataFilters").and_then(Value::as_array).into_iter().flatten() {
            let range = f.get("gridRange").ok_or((400, "gridRange".to_owned()))?;
            let answers = self.answers.clone();
            let t = self.tab(range.get("sheetId").unwrap_or(&Value::Null))?;
            let (row, col) = (int(range, "startRowIndex"), int(range, "startColumnIndex"));
            let (rows, cols) = (int(range, "endRowIndex"), int(range, "endColumnIndex"));
            if row >= rows || col >= cols || rows > t.rows || cols > t.cols {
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
            let data: Vec<Value> = (row..last)
                .map(|r| json!({ "values": (col..cols).map(|c| cell(r, c)).collect::<Vec<_>>() }))
                .collect();
            let widths: Vec<Value> =
                (col..cols).map(|c| json!({ "pixelSize": *t.widths.get(&c).unwrap_or(&100) as i64 })).collect();
            let meta: Vec<Value> = (row..rows).map(|r| json!({
                "pixelSize": *t.heights.get(&r).unwrap_or(&21) as i64,
                "hiddenByUser": t.hidden.contains(&r),
            })).collect();
            grids.entry(t.id).or_default().push(json!({
                "startRow": row as i64, "startColumn": col as i64,
                "rowData": data, "columnMetadata": widths, "rowMetadata": meta,
            }));
        }
        let mut sheets = Vec::new();
        for t in &self.tabs {
            let Some(data) = grids.remove(&t.id) else { continue };
            sheets.push(json!({
                "properties": { "sheetId": t.id, "gridProperties": t.grid_properties() },
                "merges": t.merges.iter().map(|m| m.json(t.id)).collect::<Vec<_>>(),
                "data": data,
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
            "updateEmbeddedObjectPosition" => {
                let id = int(r, "objectId");
                let Some(chart) = self.tabs.iter_mut().flat_map(|t| &mut t.charts).find(|c| int(c, "chartId") == id) else { return bad("chartId") };
                let Some(fields) = chart.as_object_mut() else { return bad("chart") };
                fields.retain(|(k, _)| k != "position");
                fields.push(("position".into(), r.get("newPosition").cloned().unwrap_or(Value::Null)));
            }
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
                let rows = match text(r, "range.dimension").as_str() {
                    "ROWS" => true,
                    "COLUMNS" => false,
                    _ => return bad("dimension"),
                };
                let t = self.tab(at(r, "range.sheetId").unwrap_or(&Value::Null))?;
                let size = if rows { &mut t.rows } else { &mut t.cols };
                if from >= to || from >= *size || !insert && (to > *size || to - from == *size) {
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
                let like = match (insert, at(r, "inheritFromBefore").and_then(Value::as_bool)) {
                    (false, _) => None,
                    (true, Some(true)) if from == 0 => return bad("inheritFromBefore"),
                    (true, Some(true)) => Some(from - 1),
                    (true, _) => Some(from),
                };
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
                let sizes = if rows { &mut t.heights } else { &mut t.widths };
                let inherited = like.and_then(|i| sizes.get(&i).copied());
                let old = std::mem::take(sizes);
                sizes.extend(old.into_iter().filter_map(|(i, px)| Some((moved(i)?, px))));
                if let Some(px) = inherited {
                    sizes.extend((from..to).map(|i| (i, px)));
                }
                if rows {
                    let hidden = like.is_some_and(|i| t.hidden.contains(&i));
                    t.hidden = t.hidden.iter().filter_map(|i| moved(*i)).collect();
                    if hidden {
                        t.hidden.extend(from..to);
                    }
                }
                // При удалении границы внутри удалённого участка слипаются в его начале.
                // При вставке перед самой границей конец диапазона остаётся на месте.
                let edge = |i: usize| if insert && i == from { i } else { moved(i).unwrap_or(from) };
                let frozen = if rows { &mut t.frozen.0 } else { &mut t.frozen.1 };
                *frozen = edge(*frozen);
                if *frozen >= *size {
                    return bad("Cannot freeze the entire grid");
                }
                t.merges.retain_mut(|m| {
                    let span = if rows { &mut m.rows } else { &mut m.cols };
                    *span = moved(span.start).unwrap_or(from)..edge(span.end);
                    span.start < span.end && !m.single()
                });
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
                let rows = match text(r, "range.dimension").as_str() {
                    "ROWS" => true,
                    "COLUMNS" => false,
                    _ => return bad("dimension"),
                };
                if from >= to || to > if rows { t.rows } else { t.cols } {
                    return bad("updateDimensionProperties");
                }
                match text(r, "fields").as_str() {
                    "pixelSize" => {
                        let px = int(r, "properties.pixelSize");
                        if px == 0 {
                            return bad("pixelSize");
                        }
                        let sizes = if rows { &mut t.heights } else { &mut t.widths };
                        sizes.extend((from..to).map(|i| (i, px)));
                    }
                    "hiddenByUser" if rows => {
                        if at(r, "properties.hiddenByUser").and_then(Value::as_bool) == Some(true) {
                            t.hidden.extend(from..to);
                            if t.hidden.len() >= t.rows {
                                return bad("Cannot hide all rows");
                            }
                        } else {
                            t.hidden.retain(|i| !(from..to).contains(i));
                        }
                    }
                    _ => return bad("updateDimensionProperties.fields"),
                }
            }
            "autoResizeDimensions" => {
                let t = self.tab(at(r, "dimensions.sheetId").unwrap_or(&Value::Null))?;
                let (from, to) = (int(r, "dimensions.startIndex"), int(r, "dimensions.endIndex"));
                if text(r, "dimensions.dimension") != "ROWS" || from >= to || to > t.rows {
                    return bad("autoResizeDimensions");
                }
                t.heights.retain(|i, _| !(from..to).contains(i));
            }
            "mergeCells" | "unmergeCells" => {
                let t = self.tab(at(r, "range.sheetId").unwrap_or(&Value::Null))?;
                let range = Merge {
                    rows: int(r, "range.startRowIndex")..int(r, "range.endRowIndex"),
                    cols: int(r, "range.startColumnIndex")..int(r, "range.endColumnIndex"),
                };
                if range.rows.is_empty() || range.cols.is_empty() || range.rows.end > t.rows || range.cols.end > t.cols {
                    return bad("Invalid merge range");
                }
                if kind == "unmergeCells" {
                    for m in t.merges.iter().filter(|m| m.meets(&range)) {
                        if m.rows.start < range.rows.start || m.rows.end > range.rows.end
                            || m.cols.start < range.cols.start || m.cols.end > range.cols.end
                        {
                            return bad("Cannot partially unmerge cells");
                        }
                    }
                    t.merges.retain(|m| !m.meets(&range));
                } else {
                    if text(r, "mergeType") != "MERGE_ALL" || range.single() || range.crosses(t.frozen)
                        || t.merges.iter().any(|m| m.meets(&range))
                    {
                        return bad("Invalid merge");
                    }
                    for (p, cell) in &mut t.cells {
                        if range.covers(*p) {
                            cell.value = None;
                        }
                    }
                    t.merges.push(range);
                }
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
                        let pos = (row + i, col + j);
                        if value && v.get("userEnteredValue").is_some() && t.merges.iter().any(|m| m.covers(pos)) {
                            return bad("Attempting to write under a merge");
                        }
                        let cell = t.cells.entry(pos).or_default();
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
                    fields => {
                        let t = self.tab(&id)?;
                        for field in fields.split(',') {
                            match field {
                                "gridProperties.frozenRowCount" => t.frozen.0 = int(r, "properties.gridProperties.frozenRowCount"),
                                "gridProperties.frozenColumnCount" => t.frozen.1 = int(r, "properties.gridProperties.frozenColumnCount"),
                                _ => return bad(format!("Invalid field: {field}")),
                            }
                        }
                        if t.frozen.0 >= t.rows || t.frozen.1 >= t.cols || t.merges.iter().any(|m| m.crosses(t.frozen)) {
                            return bad("Invalid freeze");
                        }
                    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_freeze_rolls_back_the_whole_batch() {
        let mut book = Book::new("Grid");
        book.tabs[0].put(0, 1, json!({ "stringValue": "B1" }));
        let result = book.update(&json!({ "requests": [
            { "mergeCells": {
                "range": { "sheetId": 0, "endRowIndex": 1, "endColumnIndex": 2 }, "mergeType": "MERGE_ALL",
            } },
            { "updateSheetProperties": {
                "properties": { "sheetId": 0, "gridProperties": { "frozenColumnCount": 1 } },
                "fields": "gridProperties.frozenColumnCount",
            } },
        ] }));
        assert_eq!(result.unwrap_err(), (400, "Invalid freeze".into()));
        let t = &book.tabs[0];
        assert!(t.merges.is_empty());
        assert_eq!(t.frozen, (0, 0));
        assert_eq!(t.cells[&(0, 1)].value, Some(json!({ "stringValue": "B1" })));
    }
}
