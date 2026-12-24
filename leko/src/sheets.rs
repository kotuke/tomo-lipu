//! Лист в Google Sheets: чтение, слияние с чужими правками и запись только изменённого.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rune::rune_json::{Value as Json, json};
use shelf::google::{Api, ApiError, Cloud, Edits, Opened, Pulled, Side, Tab, escape};

use crate::format::Format;
use crate::formula::{COLS, CalcError, Pos, ROWS, Value};
use crate::sheet::{Entry, Given, HAlign, Patch, Sheet, Style};
use crate::state::{Book, MIN_COL};
use crate::store::{load_style, save_style};

/// Google считает дни от 1899-12-30, приложение от 1970-01-01.
const EPOCH: f64 = 25_569.0;
/// Ширина столбца в новой таблице Google.
const WIDTH: u32 = 100;

/// Ячейка, какой её видели в Google.
#[derive(Clone, Debug, Default, PartialEq)]
struct Known {
    entry: Entry,
    style: Style,
    value: Value,
    text: String,
}

/// Лист целиком, каким его видели в Google.
#[derive(Clone, Debug, PartialEq)]
pub struct Grid {
    rows: usize,
    cols: usize,
    widths: Vec<u32>,
    cells: BTreeMap<Pos, Known>,
}

// --- Ответ Google -------------------------------------------------------------------------------

fn at<'a>(v: &'a Json, path: &[&str]) -> Option<&'a Json> {
    path.iter().try_fold(v, |v, key| v.get(key))
}

fn list<'a>(v: &'a Json, key: &str) -> impl Iterator<Item = &'a Json> {
    v.get(key).and_then(Json::as_array).into_iter().flatten()
}

fn number(v: &Json, path: &[&str]) -> usize {
    at(v, path).and_then(Json::as_f64).unwrap_or(0.0) as usize
}

fn string(v: &Json, path: &[&str]) -> String {
    at(v, path).and_then(Json::as_str).unwrap_or_default().to_owned()
}

fn read_format(v: Option<&Json>) -> Format {
    let Some(v) = v else { return Format::General };
    let pattern = string(v, &["pattern"]);
    match v.get("type").and_then(Json::as_str) {
        Some("NUMBER") => Format::Number,
        // Здесь есть только доллары. Другую валюту всё равно покажет текст, полученный от Google.
        Some("CURRENCY") if pattern.contains('$') => Format::Currency,
        Some("CURRENCY") => Format::Number,
        Some("PERCENT") => {
            let decimals = pattern.split_once('.').map_or(0, |(_, d)| d.bytes().take_while(|b| *b == b'0').count());
            Format::Percent(decimals.min(6) as u8)
        }
        Some("DATE" | "DATE_TIME") => Format::Date,
        _ => Format::General,
    }
}

fn write_format(f: Format) -> Option<Json> {
    let of = |kind: &str, pattern: &str| Some(json!({ "type": kind, "pattern": pattern }));
    match f {
        Format::General => None,
        Format::Number => of("NUMBER", "#,##0.00"),
        Format::Currency => of("CURRENCY", "\"$\"#,##0.00"),
        Format::Percent(0) => of("PERCENT", "0%"),
        Format::Percent(d) => of("PERCENT", &format!("0.{}%", "0".repeat(usize::from(d)))),
        Format::Date => of("DATE", "mmm d, yyyy"),
    }
}

fn read_color(v: Option<&Json>) -> Option<u32> {
    let v = v?;
    if let Some(name) = v.get("themeColor").and_then(Json::as_str) {
        // Цвета темы, с которой Google создаёт таблицы.
        return Some(match name {
            "BACKGROUND" => 0xFF_FFFF,
            "ACCENT1" => 0x42_85F4,
            "ACCENT2" => 0xEA_4335,
            "ACCENT3" => 0xFB_BC04,
            "ACCENT4" => 0x34_A853,
            "ACCENT5" => 0xFF_6D01,
            "ACCENT6" => 0x46_BDC6,
            "LINK" => 0x11_55CC,
            _ => 0,
        });
    }
    let rgb = v.get("rgbColor")?;
    let part = |key: &str| (rgb.get(key).and_then(Json::as_f64).unwrap_or(0.0).clamp(0.0, 1.0) * 255.0).round() as u32;
    Some(part("red") << 16 | part("green") << 8 | part("blue"))
}

fn write_color(c: u32) -> Json {
    let part = |shift: u32| f64::from(c >> shift & 0xFF) / 255.0;
    json!({ "rgbColor": { "red": part(16), "green": part(8), "blue": part(0) } })
}

/// Значение из `ExtendedValue`. Дата приходит числом дней по счёту Google.
fn read_value(v: Option<&Json>, f: Format) -> Value {
    let Some(v) = v else { return Value::Empty };
    if let Some(n) = v.get("numberValue").and_then(Json::as_f64) {
        return Value::Num(if f == Format::Date { n - EPOCH } else { n });
    }
    if let Some(t) = v.get("stringValue").and_then(Json::as_str) {
        return Value::Text(t.to_owned());
    }
    if let Some(b) = v.get("boolValue").and_then(Json::as_bool) {
        return Value::Bool(b);
    }
    match at(v, &["errorValue", "type"]).and_then(Json::as_str) {
        None => Value::Empty,
        Some("DIVIDE_BY_ZERO") => Value::Err(CalcError::Div0),
        Some("NAME") => Value::Err(CalcError::Name),
        Some("NUM") => Value::Err(CalcError::Num),
        Some("ERROR") => Value::Err(CalcError::Syntax),
        // Точное имя ошибки (`#N/A`, `#REF!`) покажет текст, полученный от Google.
        Some(_) => Value::Err(CalcError::Value),
    }
}

fn read_cell(v: &Json) -> Option<Known> {
    let fmt = |path: &[&str]| at(v, &["userEnteredFormat"]).and_then(|f| at(f, path));
    let style = Style {
        format: read_format(fmt(&["numberFormat"])),
        bold: fmt(&["textFormat", "bold"]).and_then(Json::as_bool).unwrap_or(false),
        italic: fmt(&["textFormat", "italic"]).and_then(Json::as_bool).unwrap_or(false),
        color: read_color(fmt(&["textFormat", "foregroundColorStyle"])),
        fill: read_color(fmt(&["backgroundColorStyle"])),
        align: match fmt(&["horizontalAlignment"]).and_then(Json::as_str) {
            Some("LEFT") => Some(HAlign::Left),
            Some("CENTER") => Some(HAlign::Center),
            Some("RIGHT") => Some(HAlign::Right),
            _ => None,
        },
        alert: None,
    };
    let entered = v.get("userEnteredValue");
    let entry = match entered.and_then(|e| e.get("formulaValue")?.as_str()) {
        Some(f) => Entry::Formula(f.to_owned()),
        None => match read_value(entered, style.format) {
            Value::Empty => Entry::Empty,
            // Пустая строка и пустая ячейка здесь выглядят и вводятся одинаково.
            Value::Text(t) if t.is_empty() => Entry::Empty,
            v => Entry::Const(v),
        },
    };
    // Формула без своего формата наследует его: `=A1` от даты это тоже дата.
    let shown = match style.format {
        Format::General => read_format(at(v, &["effectiveFormat", "numberFormat"])),
        f => f,
    };
    let known = Known { entry, style, value: read_value(v.get("effectiveValue"), shown), text: string(v, &["formattedValue"]) };
    (known != Known::default()).then_some(known)
}

fn read_grid(sheet: &Json) -> Grid {
    let mut widths = vec![WIDTH; COLS];
    let mut cells = BTreeMap::new();
    for data in list(sheet, "data") {
        let (row, col) = (number(data, &["startRow"]), number(data, &["startColumn"]));
        for (r, v) in list(data, "rowData").enumerate() {
            for (c, v) in list(v, "values").enumerate() {
                let p = Pos::new(row + r, col + c);
                if p.row < ROWS
                    && p.col < COLS
                    && let Some(cell) = read_cell(v)
                {
                    cells.insert(p, cell);
                }
            }
        }
        for (c, v) in list(data, "columnMetadata").enumerate() {
            if let (Some(w), Some(px)) = (widths.get_mut(col + c), v.get("pixelSize").and_then(Json::as_f64)) {
                *w = px as u32;
            }
        }
    }
    let size = |key: &str| number(sheet, &["properties", "gridProperties", key]);
    Grid { rows: size("rowCount"), cols: size("columnCount"), widths, cells }
}

// --- Запросы ------------------------------------------------------------------------------------

const CELL_MASK: &str = "userEnteredValue,effectiveValue,formattedValue,effectiveFormat.numberFormat,\
                         userEnteredFormat(numberFormat,textFormat(bold,italic,foregroundColorStyle),\
                         backgroundColorStyle,horizontalAlignment)";

fn book_url(api: &Api, file: &str) -> String {
    format!("{}/v4/spreadsheets/{}", api.hosts.sheets, escape(file))
}

/// Читает листы вместе с ячейками. Просим только то, что есть: за краем листа Google отвечает ошибкой.
fn fetch(api: &Api, file: &str, sheets: &[(i64, usize, usize)]) -> Result<Json, ApiError> {
    let mask = format!(
        "properties.title,sheets(properties(sheetId,title,gridProperties(rowCount,columnCount)),\
         data(startRow,startColumn,rowData.values({CELL_MASK}),columnMetadata.pixelSize))"
    );
    let filters: Vec<Json> = sheets
        .iter()
        .map(|(id, rows, cols)| {
            json!({ "gridRange": {
                "sheetId": *id,
                "startRowIndex": 0,
                "endRowIndex": (*rows).clamp(1, ROWS) as i64,
                "startColumnIndex": 0,
                "endColumnIndex": (*cols).clamp(1, COLS) as i64,
            } })
        })
        .collect();
    let url = format!("{}:getByDataFilter?fields={}", book_url(api, file), escape(&mask));
    api.post(&url, &json!({ "dataFilters": filters, "includeGridData": true }))
}

/// Свойства листов без ячеек.
fn outline(api: &Api, file: &str) -> Result<Json, ApiError> {
    let mask = "properties.title,sheets(properties(sheetId,title,sheetType,gridProperties(rowCount,columnCount)),\
                charts.chartId,merges)";
    api.get(&format!("{}?fields={}", book_url(api, file), escape(mask)))
}

fn sheet_id(sheet: &Json) -> i64 {
    // Ноль Google может не прислать вовсе: это значение по умолчанию.
    at(sheet, &["properties", "sheetId"]).and_then(Json::as_f64).unwrap_or(0.0) as i64
}

fn size_of(sheet: &Json) -> (i64, usize, usize) {
    let size = |key: &str| number(sheet, &["properties", "gridProperties", key]);
    (sheet_id(sheet), size("rowCount"), size("columnCount"))
}

fn find(book: &Json, id: i64) -> Option<&Json> {
    list(book, "sheets").find(|s| sheet_id(s) == id)
}

fn notes(sheet: &Json) -> Vec<String> {
    let (_, rows, cols) = size_of(sheet);
    let mut out = Vec::new();
    if rows > ROWS || cols > COLS {
        out.push("Only columns A–Z and the first 10,000 rows are shown. The rest stays in Google.".into());
    }
    if list(sheet, "charts").next().is_some() {
        out.push("Charts aren’t shown here. They stay in Google.".into());
    }
    if list(sheet, "merges").next().is_some() {
        out.push("Merged cells look separate here. They stay merged in Google.".into());
    }
    out
}

// --- Различия -----------------------------------------------------------------------------------

/// Что изменилось между двумя состояниями ячейки, если смотреть глазами Google.
fn between(a: &Known, b: &Known) -> Patch {
    let f = b.style.format;
    Patch {
        input: (a.entry != b.entry).then(|| b.entry.input(f)),
        format: (a.style.format != f).then_some(f),
        bold: (a.style.bold != b.style.bold).then_some(b.style.bold),
        italic: (a.style.italic != b.style.italic).then_some(b.style.italic),
        color: (a.style.color != b.style.color).then_some(b.style.color),
        fill: (a.style.fill != b.style.fill).then_some(b.style.fill),
        align: (a.style.align != b.style.align).then_some(b.style.align),
    }
}

/// Оформление, поменянное с обеих сторон, остаётся здешним: спрашивать о полужирном не стоит.
fn keep_ours(theirs: Patch, ours: &Patch) -> Patch {
    fn free<T>(theirs: Option<T>, ours: &Option<T>) -> Option<T> {
        if ours.is_some() { None } else { theirs }
    }
    Patch {
        input: theirs.input,
        format: free(theirs.format, &ours.format),
        bold: free(theirs.bold, &ours.bold),
        italic: free(theirs.italic, &ours.italic),
        color: free(theirs.color, &ours.color),
        fill: free(theirs.fill, &ours.fill),
        align: free(theirs.align, &ours.align),
    }
}

/// Ячейка листа в том же виде, в каком её отдаёт Google.
fn local(sheet: &Sheet, p: Pos) -> Known {
    let style = Style { alert: None, ..sheet.style(p) };
    let entry = match sheet.entry(p) {
        Entry::Const(Value::Text(t)) if t.is_empty() => Entry::Empty,
        e => e,
    };
    Known { entry, style, value: sheet.value(p), text: sheet.display(p) }
}

/// Поля маски и данные ячейки для `updateCells`.
fn cell_data(patch: &Patch, new: &Known, moved: bool) -> (Vec<&'static str>, Json) {
    let mut mask = Vec::new();
    let mut cell: Vec<(String, Json)> = Vec::new();
    let mut format: Vec<(String, Json)> = Vec::new();
    let mut font: Vec<(String, Json)> = Vec::new();
    let mut put = |to: &mut Vec<(String, Json)>, name: &'static str, key: &str, v: Option<Json>| {
        mask.push(name);
        // Поле из маски, которого нет в данных, Google сбрасывает.
        to.extend(v.map(|v| (key.to_owned(), v)));
    };
    if patch.input.is_some() || moved {
        let v = match &new.entry {
            Entry::Empty => None,
            Entry::Formula(f) => Some(json!({ "formulaValue": f.clone() })),
            Entry::Const(Value::Num(n)) => {
                let shift = if new.style.format == Format::Date { EPOCH } else { 0.0 };
                Some(json!({ "numberValue": *n + shift }))
            }
            Entry::Const(Value::Bool(b)) => Some(json!({ "boolValue": *b })),
            Entry::Const(Value::Text(t)) => Some(json!({ "stringValue": t.clone() })),
            Entry::Const(_) => None,
        };
        put(&mut cell, "userEnteredValue", "userEnteredValue", v);
    }
    if patch.format.is_some() {
        put(&mut format, "userEnteredFormat.numberFormat", "numberFormat", write_format(new.style.format));
    }
    if patch.bold.is_some() {
        put(&mut font, "userEnteredFormat.textFormat.bold", "bold", Some(new.style.bold.into()));
    }
    if patch.italic.is_some() {
        put(&mut font, "userEnteredFormat.textFormat.italic", "italic", Some(new.style.italic.into()));
    }
    if patch.color.is_some() {
        let name = "userEnteredFormat.textFormat.foregroundColorStyle";
        put(&mut font, name, "foregroundColorStyle", new.style.color.map(write_color));
    }
    if patch.fill.is_some() {
        let name = "userEnteredFormat.backgroundColorStyle";
        put(&mut format, name, "backgroundColorStyle", new.style.fill.map(write_color));
    }
    if patch.align.is_some() {
        let v = new.style.align.map(|a| match a {
            HAlign::Left => "LEFT".into(),
            HAlign::Center => "CENTER".into(),
            HAlign::Right => "RIGHT".into(),
        });
        put(&mut format, "userEnteredFormat.horizontalAlignment", "horizontalAlignment", v);
    }
    if !font.is_empty() {
        format.push(("textFormat".into(), Json::Object(font)));
    }
    if !format.is_empty() {
        cell.push(("userEnteredFormat".into(), Json::Object(format)));
    }
    (mask, Json::Object(cell))
}

/// Прямоугольник ячеек с одной маской: одним запросом вместо запроса на каждую ячейку.
struct Block {
    at: Pos,
    mask: Vec<&'static str>,
    rows: Vec<Vec<Json>>,
}

fn blocks(cells: Vec<(Pos, Vec<&'static str>, Json)>) -> Vec<Block> {
    let mut runs: Vec<Block> = Vec::new();
    for (p, mask, data) in cells {
        match runs.last_mut() {
            Some(b) if b.at.row == p.row && b.at.col + b.rows[0].len() == p.col && b.mask == mask => b.rows[0].push(data),
            _ => runs.push(Block { at: p, mask, rows: vec![vec![data]] }),
        }
    }
    let mut out: Vec<Block> = Vec::new();
    for run in runs {
        let above = |b: &&mut Block| {
            b.at.col == run.at.col
                && b.at.row + b.rows.len() == run.at.row
                && b.rows[0].len() == run.rows[0].len()
                && b.mask == run.mask
        };
        // Блок над этой строкой не дальше чем в строке-другой от конца списка.
        match out.iter_mut().rev().take(2 * COLS).find(above) {
            Some(b) => b.rows.extend(run.rows),
            None => out.push(run),
        }
    }
    out
}

impl Grid {
    fn given(&self) -> HashMap<Pos, Given> {
        let give = |c: &Known| Given {
            entry: c.entry.clone(),
            format: c.style.format,
            value: c.value.clone(),
            text: c.text.clone(),
        };
        // Ячейка, где есть только оформление, ничего не показывает.
        let filled = self.cells.iter().filter(|(_, c)| c.entry != Entry::Empty || c.value != Value::Empty);
        filled.map(|(p, c)| (*p, give(c))).collect()
    }

    fn known(&self, p: Pos) -> Known {
        self.cells.get(&p).cloned().unwrap_or_default()
    }

    fn width(&self, col: usize) -> f32 {
        (self.widths[col] as f32).clamp(MIN_COL, 4000.0)
    }
}

impl Cloud<Book> for Grid {
    const MIME: &'static str = "application/vnd.google-apps.spreadsheet";
    const SCOPE: &'static str = "https://www.googleapis.com/auth/spreadsheets";
    const PRODUCT: &'static str = "Google Sheets";

    fn save(&self) -> Json {
        let value = |v: &Value| match v {
            Value::Empty => Json::Null,
            Value::Num(n) => json!({ "n": *n }),
            Value::Text(t) => json!({ "t": t.clone() }),
            Value::Bool(b) => json!({ "b": *b }),
            Value::Err(e) => json!({ "e": e.to_string() }),
        };
        let cells: Vec<Json> = self
            .cells
            .iter()
            .map(|(p, c)| {
                let entry = match &c.entry {
                    Entry::Empty => Json::Null,
                    Entry::Const(v) => value(v),
                    Entry::Formula(f) => json!({ "f": f.clone() }),
                };
                json!([p.to_string(), entry, save_style(c.style), value(&c.value), c.text.clone()])
            })
            .collect();
        let widths: Vec<Json> = self.widths.iter().map(|w| i64::from(*w).into()).collect();
        json!({ "rows": self.rows as i64, "cols": self.cols as i64, "widths": widths, "cells": cells })
    }

    fn load(v: &Json) -> Option<Self> {
        let value = |v: &Json| -> Option<Value> {
            if v.is_null() {
                return Some(Value::Empty);
            }
            let [(key, v)] = v.as_object()? else { return None };
            Some(match key.as_str() {
                "n" => Value::Num(v.as_f64()?),
                "t" => Value::Text(v.as_str()?.to_owned()),
                "b" => Value::Bool(v.as_bool()?),
                "e" => {
                    use CalcError::{Cycle, Div0, Name, Num, Syntax};
                    let text = v.as_str()?;
                    let known = [Syntax, Name, CalcError::Value, Div0, Num, Cycle];
                    Value::Err(known.into_iter().find(|e| e.to_string() == text)?)
                }
                _ => return None,
            })
        };
        let mut cells = BTreeMap::new();
        for c in v.get("cells")?.as_array()? {
            let [p, entry, style, shown, text] = c.as_array()? else { return None };
            let entry = match entry.get("f") {
                Some(f) => Entry::Formula(f.as_str()?.to_owned()),
                None => match value(entry)? {
                    Value::Empty => Entry::Empty,
                    v => Entry::Const(v),
                },
            };
            let p = Pos::parse(p.as_str()?)?;
            let known = Known { entry, style: load_style(style)?, value: value(shown)?, text: text.as_str()?.to_owned() };
            cells.insert(p, known);
        }
        let widths: Option<Vec<u32>> = v.get("widths")?.as_array()?.iter().map(|w| Some(w.as_f64()? as u32)).collect();
        let widths = widths.filter(|w| w.len() == COLS)?;
        Some(Self { rows: number(v, &["rows"]), cols: number(v, &["cols"]), widths, cells })
    }

    fn url(file: &str, tab: &str) -> String {
        format!("https://docs.google.com/spreadsheets/d/{}/edit#gid={}", escape(file), escape(tab))
    }

    fn create(api: &Api, title: &str) -> Result<String, ApiError> {
        let url = format!("{}/v4/spreadsheets?fields=spreadsheetId", api.hosts.sheets);
        let made = api.post(&url, &json!({ "properties": { "title": title } }))?;
        Ok(string(&made, &["spreadsheetId"]))
    }

    fn open(api: &Api, file: &str) -> Result<Opened<Self>, ApiError> {
        let book = outline(api, file)?;
        // Лист, занятый одной диаграммой, ячеек не содержит.
        let is_grid = |s: &&Json| at(s, &["properties", "sheetType"]).is_none_or(|t| t.as_str() == Some("GRID"));
        let sheets: Vec<&Json> = list(&book, "sheets").filter(is_grid).collect();
        let sizes: Vec<_> = sheets.iter().map(|s| size_of(s)).collect();
        let full = fetch(api, file, &sizes)?;
        let tabs = sheets
            .iter()
            .filter_map(|s| {
                let id = sheet_id(s);
                Some(Tab {
                    id: id.to_string(),
                    title: string(s, &["properties", "title"]),
                    state: read_grid(find(&full, id)?),
                    notes: notes(s),
                })
            })
            .collect();
        Ok(Opened { title: string(&full, &["properties", "title"]), tabs })
    }

    fn pull(api: &Api, file: &str, tab: &str, have: &Self) -> Result<Pulled<Self>, ApiError> {
        let id: i64 = tab.parse().map_err(|_| ApiError::Missing)?;
        let shape = |rows: usize, cols: usize| (rows.clamp(1, ROWS), cols.clamp(1, COLS));
        let first = fetch(api, file, &[(id, have.rows, have.cols)]);
        // Лист мог вырасти или уменьшиться с прошлого раза: тогда читаем его по новым размерам.
        let resized = match &first {
            Ok(book) => match find(book, id).map(size_of) {
                Some((_, rows, cols)) if shape(rows, cols) != shape(have.rows, have.cols) => Some((id, rows, cols)),
                Some(_) => None,
                None => return Err(ApiError::Missing),
            },
            Err(ApiError::Refused(_)) => {
                Some(find(&outline(api, file)?, id).map(size_of).ok_or(ApiError::Missing)?)
            }
            Err(_) => None,
        };
        let book = match resized {
            Some(size) => fetch(api, file, &[size])?,
            None => first?,
        };
        let sheet = find(&book, id).ok_or(ApiError::Missing)?;
        let state = Some(read_grid(sheet)).filter(|s| s != have);
        Ok(Pulled {
            title: string(&book, &["properties", "title"]),
            tab: string(sheet, &["properties", "title"]),
            state,
        })
    }

    fn push(&self, api: &Api, file: &str, requests: Vec<Json>) -> Result<(), ApiError> {
        let url = format!("{}:batchUpdate?fields=spreadsheetId", book_url(api, file));
        api.post(&url, &json!({ "requests": requests })).map(|_| ())
    }

    fn body(&self) -> Book {
        let cells = self.cells.iter().filter(|(_, c)| c.entry != Entry::Empty || c.style != Style::default());
        let mut book = Book::new(Sheet::from_cells(cells.map(|(p, c)| (*p, c.entry.input(c.style.format), c.style))));
        book.widths = std::array::from_fn(|c| self.width(c));
        self.attach(&mut book);
        book
    }

    fn attach(&self, body: &mut Book) {
        body.sheet.adopt(&[], self.given());
    }

    fn merge(&self, remote: &Self, body: &mut Book, side: Option<Side>) -> Result<(), Vec<String>> {
        let mut patches = Vec::new();
        let mut clashes = Vec::new();
        for p in self.cells.keys().chain(remote.cells.keys()).copied().collect::<BTreeSet<_>>() {
            let (base, theirs) = (self.known(p), remote.known(p));
            let mut patch = between(&base, &theirs);
            if patch == Patch::default() {
                continue;
            }
            let mine = local(&body.sheet, p);
            let ours = between(&base, &mine);
            if patch.input.is_some() && ours.input.is_some() {
                if mine.entry == theirs.entry || side == Some(Side::Mine) {
                    patch.input = None;
                } else if side.is_none() {
                    let show = |k: &Known| match k.entry.input(k.style.format) {
                        s if s.is_empty() => "empty".to_owned(),
                        s => format!("“{s}”"),
                    };
                    clashes.push(format!("{p}: {} here, {} in Google", show(&mine), show(&theirs)));
                }
            }
            let patch = keep_ours(patch, &ours);
            if patch != Patch::default() {
                patches.push((p, patch));
            }
        }
        if !clashes.is_empty() {
            return Err(clashes);
        }
        for c in 0..COLS {
            if self.widths[c] != remote.widths[c] && body.widths[c].round() == self.width(c) {
                body.widths[c] = remote.width(c);
            }
        }
        body.sheet.adopt(&patches, remote.given());
        Ok(())
    }

    fn edits(&self, tab: &str, body: &mut Book, _: &mut bool) -> Option<Edits<Self>> {
        let id: i64 = tab.parse().ok()?;
        let mut after = self.clone();
        let mut cells = Vec::new();
        let used: BTreeSet<Pos> = self.cells.keys().copied().chain(body.sheet.cells().map(|(p, ..)| p)).collect();
        for p in used {
            let (old, new) = (self.known(p), local(&body.sheet, p));
            let patch = between(&old, &new);
            if patch == Patch::default() {
                continue;
            }
            // Дата в Google это другое число, поэтому вместе с форматом меняется и значение.
            let is_date = |k: &Known| k.style.format == Format::Date;
            let moved = is_date(&old) != is_date(&new) && matches!(new.entry, Entry::Const(Value::Num(_)));
            let (mask, data) = cell_data(&patch, &new, moved);
            cells.push((p, mask, data));
            if new.entry == Entry::Empty && new.style == Style::default() {
                after.cells.remove(&p);
            } else {
                after.cells.insert(p, new);
            }
        }
        let mut requests = Vec::new();
        let mut resized = Vec::new();
        for c in 0..COLS {
            let width = body.widths[c].round();
            if width != self.width(c) {
                after.widths[c] = width as u32;
                resized.push(c);
            }
        }
        let far = cells.iter().fold((0, 0), |(r, c), (p, ..)| (r.max(p.row + 1), c.max(p.col + 1)));
        let far = (far.0, far.1.max(resized.last().map_or(0, |c| c + 1)));
        for (kind, need, have) in [("ROWS", far.0, &mut after.rows), ("COLUMNS", far.1, &mut after.cols)] {
            if need > *have {
                requests.push(json!({ "appendDimension": {
                    "sheetId": id, "dimension": kind, "length": (need - *have) as i64,
                } }));
                *have = need;
            }
        }
        for run in resized.chunk_by(|a, b| a + 1 == *b && after.widths[*a] == after.widths[*b]) {
            requests.push(json!({ "updateDimensionProperties": {
                "range": {
                    "sheetId": id,
                    "dimension": "COLUMNS",
                    "startIndex": run[0] as i64,
                    "endIndex": (run[run.len() - 1] + 1) as i64,
                },
                "properties": { "pixelSize": i64::from(after.widths[run[0]]) },
                "fields": "pixelSize",
            } }));
        }
        for b in blocks(cells) {
            let rows: Vec<Json> = b.rows.into_iter().map(|values| json!({ "values": values })).collect();
            requests.push(json!({ "updateCells": {
                "start": { "sheetId": id, "rowIndex": b.at.row as i64, "columnIndex": b.at.col as i64 },
                "rows": rows,
                "fields": b.mask.join(","),
            } }));
        }
        (!requests.is_empty()).then_some(Edits { requests, after })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formula::Range;
    use fake_google::sheets::Tab as Page;
    use rune::rune_json::parse_owned;

    fn p(s: &str) -> Pos {
        Pos::parse(s).unwrap()
    }

    /// Связь одного документа с одним листом: то, что полка делает между паузами.
    struct Sync {
        api: Api,
        file: String,
        tab: String,
        base: Grid,
        book: Book,
    }

    impl Sync {
        fn open(port: u16, file: &str) -> Self {
            let api = Api::local(port);
            let tab = Grid::open(&api, file).unwrap().tabs.remove(0);
            Self { api, file: file.into(), tab: tab.id, book: tab.state.body(), base: tab.state }
        }

        fn pull(&mut self, side: Option<Side>) -> Result<bool, Vec<String>> {
            let got = Grid::pull(&self.api, &self.file, &self.tab, &self.base).unwrap();
            let Some(state) = got.state else { return Ok(false) };
            self.base.merge(&state, &mut self.book, side)?;
            self.base = state;
            Ok(true)
        }

        /// Отдаёт число отправленных запросов.
        fn push(&mut self) -> usize {
            let Some(e) = self.base.edits(&self.tab, &mut self.book, &mut false) else { return 0 };
            let n = e.requests.len();
            self.base.push(&self.api, &self.file, e.requests).unwrap();
            self.base = e.after;
            n
        }

        fn round(&mut self) {
            self.pull(Some(Side::Mine)).unwrap();
            self.push();
            self.pull(None).unwrap();
            assert_eq!(self.push(), 0, "после обмена отправлять нечего");
            assert!(!self.pull(None).unwrap(), "и принимать тоже");
        }

        fn see(&self, cell: &str) -> String {
            self.book.sheet.display(p(cell))
        }
    }

    fn cells(b: &Book) -> Vec<(Pos, Entry, Style)> {
        let all = b.sheet.cells().map(|(p, _, st)| (p, b.sheet.entry(p), Style { alert: None, ..st }));
        all.filter(|(_, e, st)| *e != Entry::Empty || *st != Style::default()).collect()
    }

    #[test]
    fn a_google_sheet_looks_the_way_google_shows_it() {
        let google = fake_google::start(0);
        google.lock(fake_google::Google::fill_with_samples);
        let mut s = Sync::open(google.port, "budget");
        assert_eq!((s.see("A2"), s.see("B5")), ("Rent".into(), "1525.5".into()));
        assert!(s.book.sheet.style(p("A1")).bold);
        // Такой функции здесь нет, но результат и его запись известны от Google.
        assert_eq!(s.see("A7"), "85,50 €");
        s.book.sheet.set(p("B3"), "100");
        assert_eq!(s.see("B5"), "1540", "своё считаем сразу");
        assert_eq!(s.see("A7"), "85,50 €", "чужое ждёт ответа Google");
        assert_eq!(s.push(), 1);
        google.lock(|g| {
            let g = g.sheets.get_mut("budget").unwrap();
            assert_eq!(g.tabs[0].cells[&(2, 1)].value, Some(json!({ "numberValue": 100.0 })));
            let lookup = g.answers.keys().find(|k| k.contains("VLOOKUP")).unwrap().clone();
            g.answers.insert(lookup, (json!({ "numberValue": 100 }), "100,00 €".into()));
            g.answers.insert("=SUM(B2:B4)".into(), (json!({ "numberValue": 1540 }), "1540".into()));
        });
        let before = shelf::Body::revision(&s.book);
        assert!(s.pull(None).unwrap());
        assert_eq!(s.see("A7"), "100,00 €");
        assert_eq!(shelf::Body::revision(&s.book), before, "пересчёт это не правка документа");
    }

    /// Прежняя версия читала только первую тысячу строк. Остальные приходят как чужие правки.
    #[test]
    fn rows_an_older_version_never_saw_arrive_from_google() {
        let google = fake_google::start(0);
        google.lock(|g| {
            let mut b = fake_google::sheets::Book::new("Long");
            b.tabs[0].rows = 1500;
            (0..1500).for_each(|r| b.tabs[0].put(r, 0, json!({ "numberValue": 1.0 })));
            g.sheets.insert("long".into(), b);
        });
        let mut s = Sync::open(google.port, "long");
        s.base.cells.retain(|p, _| p.row < crate::formula::OLD_ROWS);
        s.book = s.base.body();
        s.book.sheet.set(p("A2"), "5");
        assert_eq!(s.see("A1500"), "");
        s.round();
        assert_eq!((s.see("A1500"), s.see("A2")), ("1".into(), "5".into()));
        google.lock(|g| assert_eq!(g.sheets["long"].tabs[0].cells.len(), 1500, "в Google ничего не стёрто"));
    }

    #[test]
    fn dates_and_formats_survive_the_trip() {
        let google = fake_google::start(0);
        google.lock(|g| {
            let mut b = fake_google::sheets::Book::new("Dates");
            b.tabs[0].put(0, 0, json!({ "numberValue": 46122.0 }));
            let cell = b.tabs[0].cells.get_mut(&(0, 0)).unwrap();
            cell.format.insert("numberFormat".into(), json!({ "type": "DATE", "pattern": "dd.mm.yyyy" }));
            g.sheets.insert("dates".into(), b);
        });
        let mut s = Sync::open(google.port, "dates");
        assert_eq!(s.book.sheet.input(p("A1")), "Apr 10, 2026");
        for (cell, input) in [("A2", "Apr 11, 2026"), ("A3", "$5"), ("A4", "12.5%"), ("A5", "'=x"), ("A6", "TRUE")] {
            s.book.sheet.set(p(cell), input);
        }
        s.book.sheet.set(p("A1"), "Apr 12, 2026");
        s.round();
        google.lock(|g| {
            let cells = &g.sheets["dates"].tabs[0].cells;
            let value = |r: usize| cells[&(r, 0)].value.clone().unwrap().to_string();
            assert_eq!(value(0), json!({ "numberValue": 46124.0 }).to_string());
            assert_eq!(value(1), json!({ "numberValue": 46123.0 }).to_string());
            assert_eq!(value(4), r#"{"stringValue":"=x"}"#);
            // Формат, которого не трогали, остаётся таким, каким его выбрали в Google.
            assert!(cells[&(0, 0)].format["numberFormat"].to_string().contains("dd.mm.yyyy"));
        });
        // Число, ставшее датой, в Google должно стать той же датой.
        s.book.sheet.set(p("B1"), "20000");
        s.round();
        s.book.sheet.restyle(Range::new(p("B1"), p("B1")), |st| st.format = Format::Date);
        s.round();
        let sent = google.lock(|g| g.sheets["dates"].tabs[0].cells[&(0, 1)].value.clone().unwrap());
        assert_eq!(sent.get("numberValue").and_then(Json::as_f64), Some(20_000.0 + EPOCH));
    }

    #[test]
    fn clashes_are_named_and_resolved_either_way() {
        let google = fake_google::start(0);
        google.lock(fake_google::Google::fill_with_samples);
        for (side, want) in [(Side::Mine, "1300"), (Side::Google, "1250")] {
            let mut s = Sync::open(google.port, "budget");
            s.book.sheet.set(p("B2"), "1300");
            s.book.sheet.set(p("A2"), "Rent, May");
            let theirs = |v: f64| {
                google.lock(|g| g.sheets.get_mut("budget").unwrap().tabs[0].put(1, 1, json!({ "numberValue": v })));
            };
            theirs(1250.0);
            assert_eq!(s.pull(None).unwrap_err(), ["B2: “1300” here, “1250” in Google"]);
            assert_eq!(s.see("B2"), "1300", "до ответа документ прежний");
            s.pull(Some(side)).unwrap();
            s.push();
            assert_eq!((s.see("B2"), s.see("A2")), (want.to_owned(), "Rent, May".to_owned()));
            // Та же правка с обеих сторон это не столкновение.
            s.book.sheet.set(p("B2"), "7");
            theirs(7.0);
            s.pull(None).unwrap();
            theirs(1200.0);
        }
    }

    #[test]
    fn undo_keeps_what_others_wrote() {
        let google = fake_google::start(0);
        google.lock(fake_google::Google::fill_with_samples);
        let mut s = Sync::open(google.port, "budget");
        s.book.sheet.set(p("B2"), "1");
        google.lock(|g| g.sheets.get_mut("budget").unwrap().tabs[0].put(2, 0, json!({ "stringValue": "Theirs" })));
        s.pull(None).unwrap();
        assert!(s.book.sheet.undo());
        assert_eq!((s.see("B2"), s.see("A3")), ("1200".into(), "Theirs".into()));
    }

    #[test]
    fn small_sheets_grow_and_gone_ones_are_reported() {
        let google = fake_google::start(0);
        google.lock(|g| {
            let mut b = fake_google::sheets::Book::new("Small");
            (b.tabs[0].rows, b.tabs[0].cols) = (3, 2);
            b.tabs.push(Page::new(7, "Second"));
            g.sheets.insert("small".into(), b);
        });
        let mut s = Sync::open(google.port, "small");
        s.book.sheet.set(p("D9"), "far");
        s.book.widths[5] = 200.0;
        s.round();
        google.lock(|g| {
            let t = &mut g.sheets.get_mut("small").unwrap().tabs[0];
            assert_eq!((t.rows, t.cols, t.widths[&5]), (9, 6, 200));
            // Кто-то удалил строки: прежний диапазон теперь за краем.
            t.rows = 4;
            t.cells.clear();
        });
        s.pull(None).unwrap();
        assert_eq!(s.see("D9"), "");
        google.lock(|g| g.sheets.get_mut("small").unwrap().tabs.remove(0));
        assert_eq!(Grid::pull(&s.api, "small", "0", &s.base).err(), Some(ApiError::Missing));
        let tabs = Grid::open(&s.api, "small").unwrap().tabs;
        assert_eq!((tabs[0].id.as_str(), tabs[0].title.as_str()), ("7", "Second"));
    }

    #[test]
    fn the_saved_state_reads_back_and_samples_upload_whole() {
        let google = fake_google::start(0);
        let api = Api::local(google.port);
        for d in crate::samples::all(0) {
            let file = Grid::create(&api, &d.title).unwrap();
            let mut s = Sync::open(google.port, &file);
            let copy = Book::from_text(&d);
            let want = cells(&copy);
            s.book = copy;
            let sent = s.push();
            assert!(sent < 80, "{}: {sent} запросов", d.title);
            s.pull(None).unwrap();
            assert_eq!(cells(&s.book), want, "{}", d.title);
            let again = Grid::load(&parse_owned(&s.base.save().to_string()).unwrap()).unwrap();
            assert!(again == s.base);
            let fresh = Sync::open(google.port, &file);
            assert_eq!(cells(&fresh.book), want, "{}", d.title);
        }
    }

    impl Book {
        fn from_text(b: &Self) -> Self {
            <Self as shelf::Body>::load(&<Self as shelf::Body>::save(b)).unwrap()
        }
    }

    /// Двое правят лист наугад. После обмена у обоих и в Google должно быть одно и то же.
    #[test]
    fn two_people_end_up_with_the_same_sheet() {
        let google = fake_google::start(0);
        google.lock(fake_google::Google::fill_with_samples);
        let mut a = Sync::open(google.port, "budget");
        let mut b = Sync::open(google.port, "budget");
        let mut seed = 11_u32;
        let mut next = |n: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) % n
        };
        for _ in 0..60 {
            for s in [&mut a, &mut b] {
                for _ in 0..next(5) {
                    let at = Pos::new(next(8) as usize, next(5) as usize);
                    let to = Pos::new(at.row + next(3) as usize, at.col + next(2) as usize);
                    let n = next(100);
                    let sheet = &mut s.book.sheet;
                    match next(8) {
                        0 => sheet.set(at, format!("${n}")),
                        1 => sheet.set(at, format!("=B2+{n}")),
                        2 => sheet.set(at, format!("word {n}")),
                        3 => sheet.clear(Range::new(at, to)),
                        4 => sheet.restyle(Range::new(at, to), |st| st.bold = !st.bold),
                        5 => sheet.restyle(Range::new(at, to), |st| st.fill = (n > 50).then_some(n * 1000)),
                        6 => sheet.restyle(Range::new(at, to), |st| st.format = Format::MENU[n as usize % 5]),
                        _ => {
                            sheet.undo();
                        }
                    }
                }
            }
            a.round();
            b.round();
            a.round();
            assert_eq!(cells(&a.book), cells(&b.book));
        }
        let fresh = Sync::open(google.port, "budget");
        assert_eq!(cells(&fresh.book), cells(&a.book));
    }
}
