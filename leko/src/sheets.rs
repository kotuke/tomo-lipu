//! Лист в Google Sheets: чтение, слияние с чужими правками и запись только изменённого.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rune::rune_json::{Value as Json, json};
use shelf::google::{Api, ApiError, Cloud, Edits, Opened, Pulled, Side, Tab, escape};
use shelf::tr;

use crate::charts::{Chart, other};
use crate::format::Format;
use crate::formula::{COLS, CalcError, Pos, ROWS, Range, Value, sheet_ref};
use crate::layout::{Layout, ROW};
use crate::lines::{Axis, Op, reline};
use crate::sheet::{Entry, Given, HAlign, Line, LineKind, Page, PageId, Patch, Sheet, Style, VAlign};
use crate::state::{Book, MIN_COL};
use crate::store::{load_layout, load_style, save_layout, save_style};

/// Ширина столбца в новой таблице Google.
const WIDTH: u32 = 100;
/// Размер листа, который Google создаёт сам.
const SIZE: (usize, usize) = (1000, 26);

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
    /// Вид листа. `None`, если прежняя версия его не читала.
    look: Option<Layout>,
    // Состояние связи передаётся между потоками, в отличие от рисунков редактора.
    charts: Vec<Json>,
}

// --- Ответ Google -------------------------------------------------------------------------------

pub(crate) fn at<'a>(v: &'a Json, path: &[&str]) -> Option<&'a Json> {
    path.iter().try_fold(v, |v, key| v.get(key))
}

pub(crate) fn list<'a>(v: &'a Json, key: &str) -> impl Iterator<Item = &'a Json> {
    v.get(key).and_then(Json::as_array).into_iter().flatten()
}

pub(crate) fn number(v: &Json, path: &[&str]) -> usize {
    at(v, path).and_then(Json::as_f64).unwrap_or(0.0) as usize
}

pub(crate) fn string(v: &Json, path: &[&str]) -> String {
    at(v, path).and_then(Json::as_str).unwrap_or_default().to_owned()
}

fn read_format(v: Option<&Json>) -> Format {
    let Some(v) = v else { return Format::General };
    let pattern = string(v, &["pattern"]);
    match v.get("type").and_then(Json::as_str) {
        Some("NUMBER") => Format::Number,
        // Незнакомую валюту всё равно покажет текст, полученный от Google.
        Some("CURRENCY") => crate::xlsx::currency(&pattern).map_or(Format::Number, Format::Currency),
        Some("PERCENT") => {
            let decimals = pattern.split_once('.').map_or(0, |(_, d)| d.bytes().take_while(|b| *b == b'0').count());
            Format::Percent(decimals.min(6) as u8)
        }
        Some("DATE") => Format::Date,
        Some("DATE_TIME") => Format::DateTime,
        Some("TIME") => Format::Time,
        _ => Format::General,
    }
}

fn write_format(f: Format) -> Option<Json> {
    let of = |kind: &str, pattern: &str| Some(json!({ "type": kind, "pattern": pattern }));
    match f {
        Format::General => None,
        Format::Number => of("NUMBER", "#,##0.00"),
        Format::Currency(c) => of("CURRENCY", &c.code()),
        Format::Percent(0) => of("PERCENT", "0%"),
        Format::Percent(d) => of("PERCENT", &format!("0.{}%", "0".repeat(usize::from(d)))),
        Format::Time => of("TIME", "h:mm:ss"),
        Format::DateTime => of("DATE_TIME", "mmm d, yyyy h:mm:ss"),
        Format::Date => of("DATE", "mmm d, yyyy"),
    }
}

pub(crate) fn read_color(v: Option<&Json>) -> Option<u32> {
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
    read_rgb(v.get("rgbColor")?)
}

fn read_rgb(rgb: &Json) -> Option<u32> {
    rgb.as_object()?;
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
        return Value::Num(if f.has_date() && n < 61.0 { n - 1.0 } else { n });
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
        Some("REF") => Value::Err(CalcError::Ref),
        Some("N_A") => Value::Err(CalcError::Na),
        Some("NAME") => Value::Err(CalcError::Name),
        Some("NUM") => Value::Err(CalcError::Num),
        Some("ERROR") => Value::Err(CalcError::Syntax),
        // Точное имя ошибки (`#N/A`, `#REF!`) покажет текст, полученный от Google.
        Some(_) => Value::Err(CalcError::Value),
    }
}

/// Имена сторон в запросах, в нашем порядке.
const SIDES: [(&str, &str); 4] = [
    ("top", "userEnteredFormat.borders.top"),
    ("right", "userEnteredFormat.borders.right"),
    ("bottom", "userEnteredFormat.borders.bottom"),
    ("left", "userEnteredFormat.borders.left"),
];

fn read_line(v: &Json) -> Option<Line> {
    let kind = match v.get("style")?.as_str()? {
        "DOTTED" => LineKind::Dotted,
        "DASHED" => LineKind::Dashed,
        "SOLID_MEDIUM" => LineKind::Medium,
        "SOLID_THICK" => LineKind::Thick,
        "DOUBLE" => LineKind::Double,
        "SOLID" => LineKind::Thin,
        _ => return None,
    };
    let color = read_color(v.get("colorStyle")).or_else(|| v.get("color").and_then(read_rgb));
    Some(Line { kind, color: color.filter(|c| *c != 0) })
}

fn write_line(l: Line) -> Json {
    let style = match l.kind {
        LineKind::Thin => "SOLID",
        LineKind::Medium => "SOLID_MEDIUM",
        LineKind::Thick => "SOLID_THICK",
        LineKind::Dashed => "DASHED",
        LineKind::Dotted => "DOTTED",
        LineKind::Double => "DOUBLE",
    };
    json!({ "style": style, "colorStyle": write_color(l.color.unwrap_or(0)) })
}

fn read_cell(v: &Json) -> Option<Known> {
    let fmt = |path: &[&str]| at(v, &["userEnteredFormat"]).and_then(|f| at(f, path));
    let style = Style {
        format: read_format(fmt(&["numberFormat"])),
        bold: fmt(&["textFormat", "bold"]).and_then(Json::as_bool).unwrap_or(false),
        italic: fmt(&["textFormat", "italic"]).and_then(Json::as_bool).unwrap_or(false),
        color: read_color(fmt(&["textFormat", "foregroundColorStyle"])),
        fill: read_color(fmt(&["backgroundColorStyle"])),
        fill_alpha: None,
        align: match fmt(&["horizontalAlignment"]).and_then(Json::as_str) {
            Some("LEFT") => Some(HAlign::Left),
            Some("CENTER") => Some(HAlign::Center),
            Some("RIGHT") => Some(HAlign::Right),
            _ => None,
        },
        valign: match fmt(&["verticalAlignment"]).and_then(Json::as_str) {
            Some("TOP") => Some(VAlign::Top),
            Some("MIDDLE") => Some(VAlign::Middle),
            Some("BOTTOM") => Some(VAlign::Bottom),
            _ => None,
        },
        wrap: matches!(fmt(&["wrapStrategy"]).and_then(Json::as_str), Some("WRAP" | "LEGACY_WRAP")),
        borders: SIDES.map(|(side, _)| fmt(&["borders", side]).and_then(read_line)),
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

/// Наша строка выше, чем у Google: у них обычная 21 точка.
const TALLER: f32 = ROW - 21.0;

/// Google не отличает подобранную высоту от заданной вручную. Сохраняем и ту и другую,
/// иначе у строки с переносом текста после первого же обмена пропадёт заданная высота.
fn read_look(sheet: &Json) -> Layout {
    let mut look = Layout::default();
    let grid = |key: &str| number(sheet, &["properties", "gridProperties", key]);
    look.frozen = (grid("frozenRowCount").min(ROWS - 1), grid("frozenColumnCount").min(COLS - 1));
    for m in list(sheet, "merges") {
        let n = |key: &str| number(m, &[key]);
        let (lo, hi) = ((n("startRowIndex"), n("startColumnIndex")), (n("endRowIndex"), n("endColumnIndex")));
        if hi.0 > lo.0 && hi.1 > lo.1 && hi.0 <= ROWS && hi.1 <= COLS {
            let range = Range::new(Pos::new(lo.0, lo.1), Pos::new(hi.0 - 1, hi.1 - 1));
            if !range.is_single() {
                look.merges.push(range);
            }
        }
    }
    // Объединения в Google уже не пересекаются. Сортируем их один раз на весь лист.
    look.merges.sort_by_key(|m| m.lo);
    for data in list(sheet, "data") {
        let from = number(data, &["startRow"]);
        for (i, v) in list(data, "rowMetadata").enumerate().take_while(|(i, _)| from + i < ROWS) {
            let row = from + i;
            if v.get("hiddenByUser").and_then(Json::as_bool) == Some(true) {
                look.hidden.insert(row);
            }
            let px = v.get("pixelSize").and_then(Json::as_f64).unwrap_or(21.0) as f32;
            if px != 21.0 {
                look.resize(row, Some(px + TALLER));
            }
        }
    }
    look
}

fn write_range(id: i64, r: Range) -> Json {
    json!({
        "sheetId": id,
        "startRowIndex": r.lo.row as i64,
        "endRowIndex": (r.hi.row + 1) as i64,
        "startColumnIndex": r.lo.col as i64,
        "endColumnIndex": (r.hi.col + 1) as i64,
    })
}

fn row_range(id: i64, run: &[usize]) -> Json {
    json!({
        "sheetId": id, "dimension": "ROWS",
        "startIndex": run[0] as i64, "endIndex": (run[run.len() - 1] + 1) as i64,
    })
}

fn write_rows(id: i64, run: &[usize], field: &str, value: Json) -> Json {
    json!({ "updateDimensionProperties": {
        "range": row_range(id, run),
        "properties": Json::Object(vec![(field.to_owned(), value)]),
        "fields": field,
    } })
}

/// Google не даёт провести границу закрепления через объединение. Отступаем до его начала,
/// проверяя и те объединения, в которые могла попасть новая граница.
fn compatible(page: &Page, mut look: Layout) -> Layout {
    // Пока один объединял ячейки, другой мог вписать что-то в пустую ячейку под объединением.
    // Значения важнее оформления: нельзя ни закрыть их здесь, ни стереть запросом mergeCells.
    if !look.merges.is_empty() {
        let filled: Vec<Pos> = page.cells().filter(|(_, s, _)| !s.is_empty()).map(|(p, ..)| p).collect();
        look.merges.retain(|m| {
            let start = filled.partition_point(|p| *p <= m.lo);
            !filled[start..].iter().take_while(|p| **p <= m.hi).any(|p| m.contains(*p))
        });
    }
    let edge = |axis: Axis, count: usize| {
        let mut n = count.min(axis.count() - 1);
        while let Some(m) = look.merges.iter().find(|m| axis.of(m.lo) < n && n <= axis.of(m.hi)) {
            n = axis.of(m.lo);
        }
        n
    };
    look.frozen = (edge(Axis::Rows, look.frozen.0), edge(Axis::Cols, look.frozen.1));
    look
}

/// Снять старые объединения нужно до записи новых значений, а объединить — после неё.
/// Закрепление меняется между этими шагами, когда оно не пересекает ни старые, ни новые области.
struct Dressing {
    before: Vec<Json>,
    after: Vec<Json>,
    rows: usize,
    cols: usize,
}

fn dress(id: i64, old: &Layout, new: &Layout) -> Dressing {
    let mut before = Vec::new();
    let mut after = Vec::new();
    let (mut rows, mut cols) = (0, 0);
    let changed = old.merges != new.merges;
    for m in old.merges.iter().filter(|m| changed && !new.merges.contains(m)) {
        before.push(json!({ "unmergeCells": { "range": write_range(id, *m) } }));
    }
    // Сначала показать, затем скрыть: у листа должна оставаться хотя бы одна видимая строка.
    for hidden in [false, true] {
        let flips: Vec<usize> = if hidden { new.hidden.difference(&old.hidden) } else { old.hidden.difference(&new.hidden) }
            .copied().collect();
        for run in flips.chunk_by(|a, b| a + 1 == *b) {
            let out = if hidden { &mut after } else { &mut before };
            out.push(write_rows(id, run, "hiddenByUser", hidden.into()));
            rows = rows.max(run[run.len() - 1] + 1);
        }
    }
    if old.frozen != new.frozen {
        let fields = match (old.frozen.0 != new.frozen.0, old.frozen.1 != new.frozen.1) {
            (true, true) => "gridProperties.frozenRowCount,gridProperties.frozenColumnCount",
            (true, false) => "gridProperties.frozenRowCount",
            _ => "gridProperties.frozenColumnCount",
        };
        before.push(json!({ "updateSheetProperties": {
            "properties": { "sheetId": id, "gridProperties": {
                "frozenRowCount": new.frozen.0 as i64, "frozenColumnCount": new.frozen.1 as i64,
            } },
            "fields": fields,
        } }));
    }
    if old.frozen != new.frozen || old.hidden != new.hidden {
        let mut first = new.frozen.0;
        while new.hidden.contains(&first) {
            first += 1;
        }
        rows = rows.max(first + 1);
        cols = new.frozen.1 + 1;
    }
    for m in new.merges.iter().filter(|m| changed && !old.merges.contains(m)) {
        rows = rows.max(m.hi.row + 1);
        cols = cols.max(m.hi.col + 1);
        after.push(json!({ "mergeCells": { "range": write_range(id, *m), "mergeType": "MERGE_ALL" } }));
    }
    let keys: BTreeSet<usize> = old.heights.keys().chain(new.heights.keys()).copied().collect();
    let changed: Vec<usize> = keys.into_iter().filter(|r| old.heights.get(r) != new.heights.get(r)).collect();
    for run in changed.chunk_by(|a, b| a + 1 == *b && new.heights.get(a) == new.heights.get(b)) {
        after.push(match new.heights.get(&run[0]) {
            Some(h) => write_rows(id, run, "pixelSize", ((h - TALLER).max(2.0) as i64).into()),
            None => json!({ "autoResizeDimensions": { "dimensions": row_range(id, run) } }),
        });
        rows = rows.max(run[run.len() - 1] + 1);
    }
    Dressing { before, after, rows, cols }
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
    let look = Some(read_look(sheet));
    Grid { rows: size("rowCount"), cols: size("columnCount"), widths, cells, look, charts: Vec::new() }
}

// --- Запросы ------------------------------------------------------------------------------------

const CELL_MASK: &str = "userEnteredValue,effectiveValue,formattedValue,effectiveFormat.numberFormat,\
                         userEnteredFormat(numberFormat,textFormat(bold,italic,foregroundColorStyle),\
                         backgroundColorStyle,horizontalAlignment,verticalAlignment,wrapStrategy,\
                         borders(top(style,colorStyle,color),right(style,colorStyle,color),\
                         bottom(style,colorStyle,color),left(style,colorStyle,color)))";

fn book_url(api: &Api, file: &str) -> String {
    format!("{}/v4/spreadsheets/{}", api.hosts.sheets, escape(file))
}

/// Читает листы вместе с ячейками. Просим только то, что есть: за краем листа Google отвечает ошибкой.
fn fetch(api: &Api, file: &str, sheets: &[(i64, usize, usize)]) -> Result<Json, ApiError> {
    let mask = format!(
        "properties.title,sheets(properties(sheetId,\
         gridProperties(rowCount,columnCount,frozenRowCount,frozenColumnCount)),merges,\
         data(startRow,startColumn,rowData.values({CELL_MASK}),columnMetadata.pixelSize,\
         rowMetadata(pixelSize,hiddenByUser)))"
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
    filtered(api, file, filters, &mask)
}

fn filtered(api: &Api, file: &str, filters: Vec<Json>, mask: &str) -> Result<Json, ApiError> {
    let url = format!("{}:getByDataFilter?fields={}", book_url(api, file), escape(mask));
    // При наличии fields Google берёт состав сетки из маски, а не из includeGridData.
    api.post(&url, &json!({ "dataFilters": filters }))
}

/// Свойства листов без ячеек.
fn outline(api: &Api, file: &str) -> Result<Json, ApiError> {
    // Названия листов нужны здесь для ссылок диаграмм, название книги — только в fetch.
    // Размеры нужны дважды: сначала для фильтров, затем вместе с прочитанными ячейками.
    let mask = "sheets(properties(sheetId,title,sheetType,gridProperties(rowCount,columnCount)),\
                charts(chartId,position.overlayPosition,spec(title,altText,\
                basicChart(chartType,legendPosition,stackedType,headerCount,domains.domain.sourceRange.sources,\
                series(series.sourceRange.sources,colorStyle)),\
                pieChart(legendPosition,pieHole,domain.sourceRange.sources,series.sourceRange.sources))))";
    api.get(&format!("{}?fields={}", book_url(api, file), escape(mask)))
}

pub(crate) fn sheet_id(sheet: &Json) -> i64 {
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
        out.push(tr!("Only columns A–ZZ and the first 10,000 rows are shown. The rest stays in Google.").into());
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
        valign: (a.style.valign != b.style.valign).then_some(b.style.valign),
        wrap: (a.style.wrap != b.style.wrap).then_some(b.style.wrap),
        borders: std::array::from_fn(|i| (a.style.borders[i] != b.style.borders[i]).then_some(b.style.borders[i])),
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
        valign: free(theirs.valign, &ours.valign),
        wrap: free(theirs.wrap, &ours.wrap),
        borders: std::array::from_fn(|i| free(theirs.borders[i], &ours.borders[i])),
    }
}

/// Ячейка листа в том же виде, в каком её отдаёт Google.
fn local(sheet: &Page, p: Pos) -> Known {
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
            Entry::Formula(f) => Some(json!({ "formulaValue": crate::calc::unprefixed(f) })),
            Entry::Const(Value::Num(n)) => {
                let shift = if new.style.format.has_date() && *n < 60.0 { 1.0 } else { 0.0 };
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
    if patch.valign.is_some() {
        let v = new.style.valign.map(|a| match a {
            VAlign::Top => "TOP".into(),
            VAlign::Middle => "MIDDLE".into(),
            VAlign::Bottom => "BOTTOM".into(),
        });
        put(&mut format, "userEnteredFormat.verticalAlignment", "verticalAlignment", v);
    }
    if patch.wrap.is_some() {
        let v = new.style.wrap.then(|| "WRAP".into());
        put(&mut format, "userEnteredFormat.wrapStrategy", "wrapStrategy", v);
    }
    let mut lines: Vec<(String, Json)> = Vec::new();
    for (i, (side, name)) in SIDES.into_iter().enumerate().filter(|(i, _)| patch.borders[*i].is_some()) {
        put(&mut lines, name, side, new.style.borders[i].map(write_line));
    }
    if !lines.is_empty() {
        format.push(("borders".into(), Json::Object(lines)));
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
    /// Вставка или удаление, как их делает Google. `None`, если до этих строк лист не доходит.
    fn apply(&mut self, mut op: Op, name: &str) -> Option<Op> {
        let most = Pos::new(ROWS - 1, COLS - 1);
        let size = if op.axis == Axis::Rows { &mut self.rows } else { &mut self.cols };
        if op.at >= *size {
            return None;
        }
        if op.insert {
            *size += op.count;
        } else {
            op.count = op.count.min(*size - op.at);
            *size -= op.count;
        }
        // inheritFromBefore=false в начале листа означает наследование от следующей строки.
        let source = op.at.saturating_sub(1);
        if let Some(look) = &mut self.look {
            let height = look.heights.get(&source).copied();
            let hidden = look.hidden.contains(&source);
            look.apply(op);
            if op.insert && op.axis == Axis::Rows {
                for r in op.at..op.at + op.count {
                    look.resize(r, height);
                    if hidden {
                        look.hidden.insert(r);
                    }
                }
            }
        }
        let like: Vec<(Pos, Style)> = self
            .cells
            .iter()
            .filter(|(p, k)| op.insert && op.axis.of(**p) == source && k.style != Style::default())
            .map(|(p, k)| (*p, k.style))
            .collect();
        for (p, mut k) in std::mem::take(&mut self.cells) {
            let Some(p) = op.pos(p).filter(|p| p.row < ROWS && p.col < COLS) else { continue };
            if let Entry::Formula(f) = &mut k.entry {
                *f = reline(f, name, true, op, most);
            }
            self.cells.insert(p, k);
        }
        for (p, style) in like {
            for i in op.at..op.at + op.count {
                self.cells.insert(op.axis.with(p, i), Known { style, ..Known::default() });
            }
        }
        if op.axis == Axis::Cols {
            // Столбцам за краем ширину даём нашу: отправлять о них нечего.
            let old = std::mem::replace(&mut self.widths, vec![crate::sheet::WIDTH as u32; COLS]);
            let new = old[source];
            for (i, w) in old.iter().enumerate() {
                if let Some(i) = op.moved(i).filter(|i| *i < COLS) {
                    self.widths[i] = *w;
                }
            }
            if op.insert {
                self.widths.iter_mut().skip(op.at).take(op.count).for_each(|w| *w = new);
            }
        }
        Some(op)
    }

    /// Новый лист.
    fn blank() -> Self {
        Self { rows: SIZE.0, cols: SIZE.1, widths: vec![WIDTH; COLS], cells: BTreeMap::new(), charts: Vec::new(), look: Some(Layout::default()) }
    }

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

impl Grid {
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
        let last = self.widths.iter().rposition(|w| *w != WIDTH).map_or(0, |i| i + 1);
        let widths: Vec<Json> = self.widths[..last].iter().map(|w| i64::from(*w).into()).collect();
        let look = self.look.as_ref().map_or(Json::Null, |l| save_layout(l).unwrap_or(json!({})));
        json!({ "serials": true, "rows": self.rows as i64, "cols": self.cols as i64, "widths": widths, "cells": cells, "look": look, "charts": self.charts.clone() })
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
                    let known = [Syntax, Name, CalcError::Value, Div0, Num, Cycle, CalcError::Ref, CalcError::Na];
                    Value::Err(known.into_iter().find(|e| e.to_string() == text)?)
                }
                _ => return None,
            })
        };
        let mut cells = BTreeMap::new();
        let old = v.get("serials").is_none();
        for c in v.get("cells")?.as_array()? {
            let [p, entry, style, shown, text] = c.as_array()? else { return None };
            let style = load_style(style)?;
            let read = |v: &Json| match value(v)? {
                Value::Num(n) if old && style.format.has_date() => Some(Value::Num(crate::format::from_days(n))),
                v => Some(v),
            };
            let entry = match entry.get("f") {
                Some(f) => Entry::Formula(f.as_str()?.to_owned()),
                None => match read(entry)? {
                    Value::Empty => Entry::Empty,
                    v => Entry::Const(v),
                },
            };
            let p = Pos::parse(p.as_str()?)?;
            let known = Known { entry, style, value: read(shown)?, text: text.as_str()?.to_owned() };
            cells.insert(p, known);
        }
        let look = match v.get("look") {
            None | Some(Json::Null) => None,
            Some(v) => Some(load_layout(v)?),
        };
        let widths: Option<Vec<u32>> = v.get("widths")?.as_array()?.iter().map(|w| Some(w.as_f64()? as u32)).collect();
        // Прежние версии знали меньше столбцов.
        let mut widths = widths.filter(|w| w.len() <= COLS)?;
        widths.resize(COLS, WIDTH);
        Some(Self { rows: number(v, &["rows"]), cols: number(v, &["cols"]), widths, cells, look, charts: list(v, "charts").cloned().collect() })
    }

    fn page(&self, id: PageId, name: &str) -> Page {
        let mut page = Page::new(id, name);
        let cells = self.cells.iter().filter(|(_, c)| c.entry != Entry::Empty || c.style != Style::default());
        page.charts = self.charts.iter().filter_map(Chart::load).collect();
        page.fill(cells.map(|(p, c)| (*p, c.entry.input(c.style.format), c.style)));
        page.widths = std::array::from_fn(|c| self.width(c));
        page.layout = self.look.clone().unwrap_or_default();
        page
    }

    /// Чужие правки листа `at`: что принять и о чём спросить.
    fn news(&self, remote: &Self, sheet: &Sheet, at: usize, side: Option<Side>, clashes: &mut Vec<String>) -> Vec<(Pos, Patch)> {
        let page = &sheet.pages()[at];
        let name = if sheet.pages().len() > 1 { sheet_ref(&page.name) + "!" } else { String::new() };
        let mut patches = Vec::new();
        for p in self.cells.keys().chain(remote.cells.keys()).copied().collect::<BTreeSet<_>>() {
            let (base, theirs) = (self.known(p), remote.known(p));
            let mut patch = between(&base, &theirs);
            if patch == Patch::default() {
                continue;
            }
            let mine = local(page, p);
            let ours = between(&base, &mine);
            if patch.input.is_some() && ours.input.is_some() {
                if mine.entry == theirs.entry || side == Some(Side::Mine) {
                    patch.input = None;
                } else if side.is_none() {
                    let show = |k: &Known| match crate::format::shown(&k.entry.input(k.style.format)) {
                        s if s.is_empty() => "empty".to_owned(),
                        s => format!("“{s}”"),
                    };
                    clashes.push(tr!("{}: {} here, {} in Google", format!("{name}{p}"), show(&mine), show(&theirs)));
                }
            }
            let patch = keep_ours(patch, &ours);
            if patch != Patch::default() {
                patches.push((p, patch));
            }
        }
        patches
    }

    /// Принимает правки в открытый лист.
    fn accept(&self, remote: &Self, patches: &[(Pos, Patch)], sheet: &mut Sheet) {
        for c in 0..COLS {
            if self.widths[c] != remote.widths[c] && sheet.widths()[c].round() == self.width(c) {
                sheet.widths_mut()[c] = remote.width(c);
            }
        }
        sheet.adopt(patches, remote.given());
        // Как у ячеек, свои изменения важнее только в месте пересечения. Не откатываем
        // высоты и скрытие других строк, независимые объединения и другую ось закрепления.
        let empty = Layout::default();
        let base = self.look.as_ref().unwrap_or(&empty);
        let theirs = remote.look.as_ref().unwrap_or(&empty);
        let mut mine = sheet.layout().clone();
        for r in base.heights.keys().chain(theirs.heights.keys()) {
            if mine.heights.get(r) == base.heights.get(r) {
                mine.resize(*r, theirs.heights.get(r).copied());
            }
        }
        for r in base.hidden.symmetric_difference(&theirs.hidden) {
            if theirs.hidden.contains(r) {
                mine.hidden.insert(*r);
            } else {
                mine.hidden.remove(r);
            }
        }
        if mine.frozen.0 == base.frozen.0 {
            mine.frozen.0 = theirs.frozen.0;
        }
        if mine.frozen.1 == base.frozen.1 {
            mine.frozen.1 = theirs.frozen.1;
        }
        if mine.merges == base.merges {
            mine.merges.clone_from(&theirs.merges);
        } else if theirs.merges != base.merges {
            mine.merges.retain(|m| !base.merges.contains(m) || theirs.merges.contains(m));
            for m in &theirs.merges {
                if !base.merges.contains(m) && !mine.merges.iter().any(|own| own.meets(*m)) {
                    mine.merge(*m);
                }
            }
        }
        sheet.adopt_layout(compatible(&sheet.pages()[sheet.here()], mine));
    }

    /// Запросы, которые сделают лист `id` в Google таким же, как `page`, и каким он тогда станет.
    fn edits(&self, id: i64, page: &Page) -> (Vec<Json>, Self) {
        let mut after = self.clone();
        let mut cells = Vec::new();
        let used: BTreeSet<Pos> = self.cells.keys().copied().chain(page.cells().map(|(p, ..)| p)).collect();
        for p in used {
            let (old, new) = (self.known(p), local(page, p));
            let patch = between(&old, &new);
            if patch == Patch::default() {
                continue;
            }
            // До марта 1900 Google и Excel считают дни по-разному.
            let is_date = |k: &Known| k.style.format.has_date();
            let moved = is_date(&old) != is_date(&new) && matches!(new.entry, Entry::Const(Value::Num(n)) if n<61.0);
            let (mask, data) = cell_data(&patch, &new, moved);
            cells.push((p, mask, data));
            if new.entry == Entry::Empty && new.style == Style::default() {
                after.cells.remove(&p);
            } else {
                after.cells.insert(p, new);
            }
        }
        let empty = Layout::default();
        let old_look = self.look.as_ref().unwrap_or(&empty);
        let dressing = dress(id, old_look, &page.layout);
        let mut requests = Vec::new();
        let mut resized = Vec::new();
        for c in 0..COLS {
            let width = page.widths[c].round();
            if width != self.width(c) {
                after.widths[c] = width as u32;
                resized.push(c);
            }
        }
        let far = cells.iter().fold((0, 0), |(r, c), (p, ..)| (r.max(p.row + 1), c.max(p.col + 1)));
        let far = (far.0.max(dressing.rows), far.1.max(dressing.cols).max(resized.last().map_or(0, |c| c + 1)));
        if old_look != &page.layout {
            after.look = Some(page.layout.clone());
        }
        for (kind, need, have) in [("ROWS", far.0, &mut after.rows), ("COLUMNS", far.1, &mut after.cols)] {
            if need > *have {
                requests.push(json!({ "appendDimension": {
                    "sheetId": id, "dimension": kind, "length": (need - *have) as i64,
                } }));
                *have = need;
            }
        }
        requests.extend(dressing.before);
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
        requests.extend(dressing.after);
        for v in &mut after.charts {
            let Some(old) = Chart::load(v) else { continue };
            if let Some(c) = page.charts.iter().find(|c| c.key == old.key)
                && !c.place.is_near(&old.place) && let Some(request) = other::position(c, id) {
                requests.push(request);
                *v = c.save();
            }
        }
        (requests, after)
    }
}

/// Лист файла Google: номер, имя и ячейки.
#[derive(Clone, Debug, PartialEq)]
struct Leaf {
    id: i64,
    title: String,
    grid: Grid,
}

/// Таблица Google со всеми листами. У документа прежней версии лист один, и его номер помнит связь.
#[derive(Clone, Debug, PartialEq)]
pub struct Grids {
    leaves: Vec<Leaf>,
    /// Номер листа, который прежняя версия держала отдельным документом. Не хранится: он нужен только
    /// один раз, чтобы такой документ стал всей таблицей.
    was: Option<i64>,
}

/// Номер листа из связи. `None`, если документ это вся таблица.
fn only(tab: &str) -> Option<i64> {
    tab.parse().ok()
}

fn page_id(id: i64) -> PageId {
    PageId::try_from(id).unwrap_or(PageId::MAX)
}

impl Grids {
    fn new(leaves: Vec<Leaf>) -> Self {
        Self { leaves, was: None }
    }

    fn leaf(&self, id: i64) -> Option<&Leaf> {
        self.leaves.iter().find(|l| l.id == id)
    }

    fn order(&self) -> Vec<i64> {
        self.leaves.iter().map(|l| l.id).collect()
    }
}

impl Grids {
    /// То же состояние после вставок и удалений строк, о которых Google ещё не знает, и запросы для них.
    /// Правки сравниваются уже по новым местам. `tab` это номер единственного листа прежней версии.
    fn relined(&self, sheet: &Sheet, tab: Option<i64>) -> (Self, Vec<Json>) {
        let mut out = self.clone();
        let mut requests = Vec::new();
        let most = Pos::new(ROWS - 1, COLS - 1);
        for (i, page) in sheet.pages().iter().enumerate() {
            let ours = |l: &Leaf| if l.id < 0 { i == 0 } else { page_id(l.id) == page.id };
            let Some(at) = out.leaves.iter().position(ours) else { continue };
            let name = out.leaves[at].title.to_lowercase();
            for op in page.ops() {
                let Some(op) = out.leaves[at].grid.apply(op, &name) else { continue };
                for (_, l) in out.leaves.iter_mut().enumerate().filter(|(i, _)| *i != at) {
                    for k in l.grid.cells.values_mut() {
                        if let Entry::Formula(f) = &mut k.entry {
                            *f = reline(f, &name, false, op, most);
                        }
                    }
                }
                let id = tab.unwrap_or(out.leaves[at].id);
                let dimension = if op.axis == Axis::Rows { "ROWS" } else { "COLUMNS" };
                if !op.insert {
                    // Нельзя удалить последнюю незакреплённую строку или столбец.
                    let grid = &mut out.leaves[at].grid;
                    let frozen = grid.look.as_ref().map_or((0, 0), |l| l.frozen);
                    let (size, locked) = match op.axis {
                        Axis::Rows => (&mut grid.rows, frozen.0),
                        Axis::Cols => (&mut grid.cols, frozen.1),
                    };
                    if *size == locked {
                        requests.push(json!({ "appendDimension": { "sheetId": id, "dimension": dimension, "length": 1 } }));
                        *size += 1;
                    }
                }
                let range = json!({
                    "sheetId": id,
                    "dimension": dimension,
                    "startIndex": op.at as i64,
                    "endIndex": (op.at + op.count) as i64,
                });
                requests.push(if op.insert {
                    json!({ "insertDimension": { "range": range, "inheritFromBefore": op.at > 0 } })
                } else {
                    json!({ "deleteDimension": { "range": range } })
                });
            }
        }
        (out, requests)
    }
}

/// Где пакет может изменить значения. При сдвиге строк или столбцов адреса в пакете уже новые,
/// а в Google ещё прежние: сверяем весь видимый лист до сдвига. Оформление само не меняет ввод.
fn affected(requests: &[Json]) -> BTreeMap<i64, Vec<Range>> {
    let mut ranges = BTreeMap::<i64, Vec<Range>>::new();
    for request in requests {
        let (target, range) = if let Some(cells) = request.get("updateCells") {
            if !string(cells, &["fields"]).split(',').any(|field| field == "userEnteredValue") {
                continue;
            }
            let Some(start) = cells.get("start") else { continue };
            let lo = Pos::new(number(start, &["rowIndex"]), number(start, &["columnIndex"]));
            // `blocks` всегда даёт заполненный прямоугольник с одной маской.
            let mut rows = list(cells, "rows");
            let Some(first) = rows.next() else { continue };
            let hi = Pos::new(lo.row + rows.count(), lo.col + list(first, "values").count().saturating_sub(1));
            (start, Range::new(lo, hi))
        } else if let Some(r) = at(request, &["mergeCells", "range"]) {
            // При объединении пропадает ввод во всех ячейках, кроме первой.
            let lo = Pos::new(number(r, &["startRowIndex"]), number(r, &["startColumnIndex"]));
            let hi = Pos::new(number(r, &["endRowIndex"]) - 1, number(r, &["endColumnIndex"]) - 1);
            (r, Range::new(lo, hi))
        } else if let Some(r) = at(request, &["insertDimension", "range"])
            .or_else(|| at(request, &["deleteDimension", "range"]))
            .or_else(|| request.get("deleteSheet"))
        {
            (r, Range::new(Pos::default(), Pos::new(ROWS - 1, COLS - 1)))
        } else {
            continue;
        };
        let id = number(target, &["sheetId"]) as i64;
        ranges.entry(id).or_default().push(range);
    }
    ranges
}

impl Grid {
    fn inputs(&self, range: Range) -> impl Iterator<Item = (&Pos, &Entry)> {
        self.cells.range(range.lo..=range.hi).filter_map(move |(p, k)| {
            (range.contains(*p) && k.entry != Entry::Empty).then_some((p, &k.entry))
        })
    }
}

impl Grids {
    /// У spreadsheets.batchUpdate нет writeControl. Повторное чтение непосредственно перед
    /// отправкой сокращает окно гонки, но не защищает от записи между двумя HTTP-запросами.
    fn check_values(&self, api: &Api, file: &str, requests: &[Json]) -> Result<(), ApiError> {
        let mut filters = Vec::new();
        let mut checks = Vec::new();
        for (id, ranges) in affected(requests) {
            // В старой связи номер единственного листа был только в адресе вкладки. У нового
            // листа прежних значений нет: если номер уже занят, Google отклонит весь пакет.
            let Some(leaf) = self.leaf(id).or_else(|| self.leaves.first().filter(|l| l.id < 0)) else { continue };
            let grid = &leaf.grid;
            let last = Pos::new(grid.rows.saturating_sub(1), grid.cols.saturating_sub(1));
            let whole = Range::new(Pos::default(), Pos::new(last.row.min(ROWS - 1), last.col.min(COLS - 1)));
            let mut clipped = Vec::new();
            for r in ranges {
                // Размер мог измениться даже при записи за прежним краем. Проверим последнюю
                // доступную ячейку, чтобы получить gridProperties и в этом случае.
                let clip = |p: Pos| Pos::new(p.row.min(last.row), p.col.min(last.col));
                let r = Range::new(clip(r.lo), clip(r.hi));
                if r == whole {
                    clipped = vec![whole];
                    break;
                }
                clipped.push(r);
            }
            filters.extend(clipped.iter().map(|r| json!({ "gridRange": write_range(id, *r) })));
            checks.push((id, grid, clipped));
        }
        if filters.is_empty() {
            return Ok(());
        }
        // Один запрос на весь пакет. Сравниваем ввод, а не вычисленные значения и текст:
        // пересчёт NOW() или изменение соседней ячейки не должны мешать записи.
        let mask = "sheets(properties(sheetId,gridProperties(rowCount,columnCount)),\
                    data(startRow,startColumn,rowData.values(userEnteredValue,userEnteredFormat.numberFormat)))";
        let current = filtered(api, file, filters, mask)?;
        for (id, base, ranges) in checks {
            let now = read_grid(find(&current, id).ok_or(ApiError::Busy)?);
            if (now.rows, now.cols) != (base.rows, base.cols) {
                return Err(ApiError::Busy);
            }
            for r in ranges {
                if !base.inputs(r).eq(now.inputs(r)) {
                    // Busy оставляет базу прежней; полка повторит pull и покажет конфликт
                    // в обычном слиянии, даже если это уже не первая попытка записи.
                    return Err(ApiError::Busy);
                }
            }
        }
        Ok(())
    }
}

impl Cloud<Book> for Grids {
    const MIME: &'static str = "application/vnd.google-apps.spreadsheet";
    const PRODUCT: &'static str = "Google Sheets";

    fn save(&self) -> Json {
        let leaf = |l: &Leaf| json!({ "id": l.id, "title": l.title.as_str(), "grid": l.grid.save() });
        json!({ "sheets": self.leaves.iter().map(leaf).collect::<Vec<_>>() })
    }

    fn load(v: &Json) -> Option<Self> {
        let Some(list) = v.get("sheets") else {
            return Some(Self::new(vec![Leaf { id: -1, title: String::new(), grid: Grid::load(v)? }]));
        };
        let leaf = |v: &Json| {
            Some(Leaf { id: v.get("id")?.as_i64()?, title: v.get("title")?.as_str()?.to_owned(), grid: Grid::load(v.get("grid")?)? })
        };
        list.as_array()?.iter().map(leaf).collect::<Option<_>>().map(Self::new)
    }

    fn url(file: &str, tab: &str) -> String {
        let place = if tab.is_empty() { String::new() } else { format!("#gid={}", escape(tab)) };
        format!("https://docs.google.com/spreadsheets/d/{}/edit{place}", escape(file))
    }

    fn create(api: &Api, title: &str) -> Result<String, ApiError> {
        let url = format!("{}/v4/spreadsheets?fields=spreadsheetId", api.hosts.sheets);
        let made = api.post(&url, &json!({ "properties": { "title": title } }))?;
        Ok(string(&made, &["spreadsheetId"]))
    }

    fn open(api: &Api, file: &str) -> Result<Opened<Self>, ApiError> {
        let (title, state, notes) = read_all(api, file)?;
        Ok(Opened { title, tabs: vec![Tab { id: String::new(), title: String::new(), state, notes }] })
    }

    fn pull(api: &Api, file: &str, tab: &str, have: &Self) -> Result<Pulled<Self>, ApiError> {
        let (title, mut state, _) = read_all(api, file)?;
        state.was = only(tab);
        if state.was.is_some_and(|id| state.leaf(id).is_none()) {
            return Err(ApiError::Missing);
        }
        let name = state.was.and_then(|id| state.leaf(id)).map(|l| l.title.clone()).unwrap_or_default();
        Ok(Pulled { title, tab: name, state: Some(state).filter(|s| s != have) })
    }

    fn push(&self, api: &Api, file: &str, requests: Vec<Json>) -> Result<(), ApiError> {
        let url = format!("{}:batchUpdate?fields=spreadsheetId", book_url(api, file));
        self.check_values(api, file, &requests)?;
        api.post(&url, &json!({ "requests": requests })).map(|_| ())
    }

    fn is_whole(&self) -> bool {
        self.was.is_some()
    }

    fn body(&self) -> Book {
        let pages = self.leaves.iter().map(|l| l.grid.page(page_id(l.id), &l.title)).collect();
        let mut book = Book::new(Sheet::from_pages(pages));
        self.attach(&mut book);
        book
    }

    fn attach(&self, body: &mut Book) {
        for l in &self.leaves {
            // У листа без номера он в документе единственный.
            let at = if l.id < 0 { Some(0) } else { body.sheet.place_of(page_id(l.id)) };
            if let Some(at) = at {
                body.sheet.on(at, |s| s.adopt(&[], l.grid.given()));
            }
        }
    }

    fn merge(&self, remote: &Self, body: &mut Book, side: Option<Side>) -> Result<(), Vec<String>> {
        let sheet = &mut body.sheet;
        // Документ прежней версии это один лист таблицы. Теперь к нему приходят остальные.
        let grown = remote.was.zip(self.leaves.first()).map(|(id, l)| {
            sheet.number(0, page_id(id));
            let title = sheet.pages()[0].name.clone();
            Self::new(vec![Leaf { id, title, grid: l.grid.clone() }])
        });
        let (base, _) = grown.as_ref().unwrap_or(self).relined(sheet, None);
        let (base, (remote, _)) = (&base, remote.relined(sheet, None));
        let remote = &remote;
        // Тот же номер мог достаться и чужому новому листу.
        for at in 0..sheet.pages().len() {
            let id = i64::from(sheet.pages()[at].id);
            if base.leaf(id).is_none() && remote.leaf(id).is_some() {
                sheet.yield_number(at);
            }
        }
        let mut clashes = Vec::new();
        let mut news = Vec::new();
        for theirs in &remote.leaves {
            let (Some(ours), Some(at)) = (base.leaf(theirs.id), sheet.place_of(page_id(theirs.id))) else { continue };
            news.push((ours, theirs, ours.grid.news(&theirs.grid, sheet, at, side, &mut clashes)));
        }
        if !clashes.is_empty() {
            return Err(clashes);
        }
        let before: Vec<(PageId, String)> = sheet.pages().iter().map(|p| (p.id, p.name.clone())).collect();
        let mut after: Vec<(PageId, String)> = Vec::new();
        for (id, name) in &before {
            let id = i64::from(*id);
            match (base.leaf(id), remote.leaf(id)) {
                // Лист, удалённый в Google, уходит и здесь.
                (Some(_), None) => {}
                (Some(ours), Some(theirs)) if ours.title == *name => after.push((page_id(id), theirs.title.clone())),
                _ => after.push((page_id(id), name.clone())),
            }
        }
        let added: Vec<&Leaf> = remote.leaves.iter().filter(|l| base.leaf(l.id).is_none()).collect();
        after.extend(added.iter().map(|l| (page_id(l.id), l.title.clone())));
        if base.order() != remote.order() {
            // Порядок из Google, а свои новые листы остаются в конце.
            let place = |id: PageId| remote.leaves.iter().position(|l| page_id(l.id) == id).unwrap_or(usize::MAX);
            after.sort_by_key(|(id, _)| place(*id));
        }
        if after != before {
            sheet.adopt_pages(after);
        }
        for l in added {
            if let Some(at) = sheet.place_of(page_id(l.id)) {
                sheet.adopt_charts(at, l.grid.charts.iter().filter_map(Chart::load).collect());
                let empty = Grid { cells: BTreeMap::new(), widths: vec![WIDTH; COLS], ..l.grid.clone() };
                let patches = empty.news(&l.grid, sheet, at, Some(Side::Google), &mut Vec::new());
                sheet.on(at, |s| {
                    *s.widths_mut() = std::array::from_fn(|c| l.grid.width(c));
                    s.adopt(&patches, l.grid.given());
                    s.adopt_layout(l.grid.look.clone().unwrap_or_default());
                });
            }
        }
        for (ours, theirs, patches) in news {
            if let Some(at) = sheet.place_of(page_id(theirs.id)) {
                if ours.grid.charts != theirs.grid.charts || !body.charted {
                    let charts = theirs.grid.charts.iter().filter_map(Chart::load).collect();
                    sheet.adopt_charts(at, charts);
                }
                sheet.on(at, |s| ours.grid.accept(&theirs.grid, &patches, s));
            }
        }
        body.charted = true;
        Ok(())
    }

    fn edits(&self, tab: &str, body: &mut Book, _: &mut bool) -> Option<Edits<Self>> {
        for i in 0..body.sheet.pages().len() {
            let page = &body.sheet.pages()[i];
            let look = compatible(page, page.layout.clone());
            if look != page.layout {
                body.sheet.on(i, |s| s.adopt_layout(look));
            }
        }
        let shape = shelf::Body::shape(body);
        if let Some(id) = only(tab) {
            // Остальные листы придут со следующим взглядом, а пока отправляем только этот.
            let (moved, mut requests) = self.relined(&body.sheet, Some(id));
            let base = moved.leaves.first()?;
            let (own, grid) = base.grid.edits(id, body.sheet.pages().first()?);
            requests.extend(own);
            let after = Self::new(vec![Leaf { grid, ..base.clone() }]);
            return (!requests.is_empty()).then_some(Edits { requests, after, shape });
        }
        if let [only] = self.leaves.as_slice()
            && body.sheet.pages().iter().all(|p| i64::from(p.id) != only.id)
        {
            // Таблицу только что создали: её единственный лист становится нашим первым.
            body.sheet.number(0, page_id(only.id));
        }
        let pages = body.sheet.pages();
        let mut requests = Vec::new();
        let mut after = Vec::new();
        // Новые листы раньше ячеек: формулы на них уже ссылаются. И раньше удалённых: пустой таблица не
        // бывает.
        let mut order = self.order();
        let named = |id: i64, title: &str| json!({ "updateSheetProperties": { "properties": { "sheetId": id, "title": title }, "fields": "title" } });
        let mut titles: BTreeMap<i64, String> = self.leaves.iter().map(|l| (l.id, l.title.clone())).collect();
        for p in pages {
            // Имя могло достаться другому листу, пока прежний хозяин его ещё не отдал.
            let id = i64::from(p.id);
            let other = titles.iter().find(|(x, t)| **x != id && t.to_lowercase() == p.name.to_lowercase()).map(|(x, _)| *x);
            if let Some(x) = other {
                let spare = format!("{} {x}~", p.name);
                requests.push(named(x, &spare));
                titles.insert(x, spare);
            }
        }
        for (i, p) in pages.iter().enumerate() {
            let id = i64::from(p.id);
            match titles.get(&id) {
                None => {
                    requests.push(json!({ "addSheet": { "properties": { "sheetId": id, "title": p.name.as_str(), "index": i as i64 } } }));
                    order.insert(i.min(order.len()), id);
                }
                Some(t) if *t != p.name => requests.push(named(id, &p.name)),
                Some(_) => {}
            }
        }
        let gone: Vec<i64> = self.order().into_iter().filter(|id| pages.iter().all(|p| i64::from(p.id) != *id)).collect();
        order.retain(|id| !gone.contains(id));
        requests.extend(gone.iter().map(|id| json!({ "deleteSheet": { "sheetId": *id } })));
        for (i, p) in pages.iter().enumerate() {
            let id = i64::from(p.id);
            if order.get(i) != Some(&id) {
                // Всё, что левее, уже на месте, поэтому лист всегда сдвигается влево.
                requests.push(json!({ "updateSheetProperties": { "properties": { "sheetId": id, "index": i as i64 }, "fields": "index" } }));
                order.retain(|x| *x != id);
                order.insert(i, id);
            }
        }
        let (moved, own) = self.relined(&body.sheet, None);
        requests.extend(own);
        for p in pages {
            let id = i64::from(p.id);
            let base = moved.leaf(id).map_or_else(Grid::blank, |l| l.grid.clone());
            let (own, grid) = base.edits(id, p);
            requests.extend(own);
            after.push(Leaf { id, title: p.name.clone(), grid });
        }
        (!requests.is_empty()).then_some(Edits { requests, after: Self::new(after), shape })
    }
}

fn read_chart(chart: &Json, sheets: &[&Json]) -> Option<Chart> {
    // Для неизвестной диаграммы без подписей в spec может не остаться ни одного
    // запрошенного поля. Даже если Google опустит сам spec, сохраняем рамку.
    if chart.get("spec").is_none() {
        let mut fields = chart.as_object()?.to_vec();
        fields.push(("spec".into(), json!({})));
        return other::google(&Json::Object(fields), sheets);
    }
    other::google(chart, sheets)
}

/// Название файла, его листы и то, чего здесь не видно.
fn read_all(api: &Api, file: &str) -> Result<(String, Grids, Vec<String>), ApiError> {
    let book = outline(api, file)?;
    // Лист, занятый одной диаграммой, ячеек не содержит.
    let is_grid = |s: &&Json| at(s, &["properties", "sheetType"]).is_none_or(|t| t.as_str() == Some("GRID"));
    let sheets: Vec<&Json> = list(&book, "sheets").filter(is_grid).collect();
    if sheets.is_empty() {
        return Err(ApiError::Missing);
    }
    let sizes: Vec<_> = sheets.iter().map(|s| size_of(s)).collect();
    let full = fetch(api, file, &sizes)?;
    let leaf = |s: &&Json| {
        let id = sheet_id(s);
        let mut grid = read_grid(find(&full, id)?);
        grid.charts = list(s, "charts").filter_map(|c| read_chart(c, &sheets)).map(|c| c.save()).collect();
        Some(Leaf { id, title: string(s, &["properties", "title"]), grid })
    };
    let mut seen = Vec::new();
    for n in sheets.iter().flat_map(|s| notes(s)) {
        if !seen.contains(&n) {
            seen.push(n);
        }
    }
    // Если между двумя запросами изменился состав книги, повторим чтение. Пропуск листа
    // в неполном ответе нельзя принимать за его удаление.
    let leaves = sheets.iter().map(leaf).collect::<Option<_>>().ok_or(ApiError::Busy)?;
    Ok((string(&full, &["properties", "title"]), Grids::new(leaves), seen))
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
        base: Grids,
        book: Book,
    }

    impl Sync {
        fn open(port: u16, file: &str) -> Self {
            let api = Api::local(port);
            let tab = Grids::open(&api, file).unwrap().tabs.remove(0);
            Self { api, file: file.into(), tab: tab.id, book: tab.state.body(), base: tab.state }
        }

        fn pull(&mut self, side: Option<Side>) -> Result<bool, Vec<String>> {
            let got = Grids::pull(&self.api, &self.file, &self.tab, &self.base).unwrap();
            let Some(state) = got.state else { return Ok(false) };
            self.base.merge(&state, &mut self.book, side)?;
            self.base = state;
            Ok(true)
        }

        /// Отдаёт число отправленных запросов.
        fn push(&mut self) -> usize {
            self.try_push().unwrap()
        }

        fn try_push(&mut self) -> Result<usize, ApiError> {
            let Some(e) = self.base.edits(&self.tab, &mut self.book, &mut false) else { return Ok(0) };
            let n = e.requests.len();
            self.base.push(&self.api, &self.file, e.requests)?;
            self.base = e.after;
            Ok(n)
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
    fn grids_saved_before_layout_and_charts_still_load() {
        let old = json!({"rows":1000, "cols":26, "widths":[], "cells":[]});
        let grid = Grid::load(&old).unwrap();
        assert!(grid.look.is_none() && grid.charts.is_empty());
        assert!(grid == Grid::load(&grid.save()).unwrap());
    }

    #[test]
    fn each_title_is_requested_once_and_charts_survive_an_omitted_spec() {
        let google = fake_google::start(0);
        google.lock(|g| {
            g.fill_with_samples();
            let sheet = &mut g.sheets.get_mut("budget").unwrap().tabs[0];
            sheet.charts.push(json!({
                "chartId": 9,
                "position": { "overlayPosition": { "anchorCell": { "rowIndex": 3, "columnIndex": 2 } } }
            }));
        });
        let opened = Grids::open(&Api::local(google.port), "budget").unwrap();
        let masks = google.lock(|g| g.read_fields.clone());
        assert_eq!(
            masks["spreadsheets.get"],
            "sheets(properties(sheetId,title,sheetType,gridProperties(rowCount,columnCount)),\
             charts(chartId,position.overlayPosition,spec(title,altText,\
             basicChart(chartType,legendPosition,stackedType,headerCount,domains.domain.sourceRange.sources,\
             series(series.sourceRange.sources,colorStyle)),\
             pieChart(legendPosition,pieHole,domain.sourceRange.sources,series.sourceRange.sources))))"
        );
        assert_eq!(
            masks["spreadsheets.getByDataFilter"],
            format!("properties.title,sheets(properties(sheetId,gridProperties(rowCount,columnCount,frozenRowCount,\
                     frozenColumnCount)),merges,data(startRow,startColumn,rowData.values({CELL_MASK}),\
                     columnMetadata.pixelSize,rowMetadata(pixelSize,hiddenByUser)))")
        );
        assert_eq!(opened.title, "Studio budget");
        let book = opened.tabs[0].state.body();
        assert_eq!(book.sheet.pages()[0].name, "Sheet1");
        let chart = &book.sheet.charts()[0];
        assert_eq!(chart.key, "google:9");
        assert_eq!(chart.place.from.at, p("C4"));
        assert!(chart.spec().other.is_some());
    }

    #[test]
    fn embedded_charts_read_live_cells_and_move_in_google() {
        let google = fake_google::start(0);
        google.lock(|g| {
            g.fill_with_samples();
            let t = &mut g.sheets.get_mut("budget").unwrap().tabs[0];
            let range = |col: i64, start: i64| json!({"sourceRange":{"sources":[{"sheetId":t.id,"startRowIndex":start,"endRowIndex":4,"startColumnIndex":col,"endColumnIndex":col+1}]}});
            let pos = json!({"overlayPosition":{"anchorCell":{"sheetId":t.id,"columnIndex":3},"widthPixels":450,"heightPixels":280}});
            t.charts.push(json!({"chartId":12,"position":pos.clone(),"spec":{"title":"Costs","basicChart":{"chartType":"COLUMN","headerCount":1,"domains":[{"domain":range(0,0)}],"series":[{"series":range(1,0)}]}}}));
            t.charts.push(json!({"chartId":15,"position":pos,"spec":{"pieChart":{"domain":range(0,1),"series":range(1,1)}}}));
        });
        let mut sync = Sync::open(google.port, "budget");
        let sheet = &mut sync.book.sheet;
        let mut charts = sheet.charts().to_vec();
        assert_eq!(charts.len(), 2);
        sheet.set(p("B2"), "123");
        for c in &charts {
            let d = crate::charts::Data::of(c, sheet);
            assert_eq!(d.plots[0][0].vals.nums[0], Some(123.));
            assert_eq!(d.plots[0][0].cats.texts[0], "Rent");
        }
        charts[0].place.from.at = p("G8");
        sheet.set_charts(charts);
        assert_eq!(sync.push(), 2);
        let other = Sync::open(google.port, "budget");
        assert_eq!(other.book.sheet.charts()[0].place.from.at, p("G8"));
        assert!(sync.book.sheet.undo());
        sync.round();
        assert_eq!(Sync::open(google.port, "budget").book.sheet.charts()[0].place.from.at, p("D1"));
    }

    #[test]
    fn a_google_sheet_looks_the_way_google_shows_it() {
        let google = fake_google::start(0);
        google.lock(fake_google::Google::fill_with_samples);
        let mut s = Sync::open(google.port, "budget");
        assert_eq!((s.see("A2"), s.see("B5")), ("Rent".into(), "1525.5".into()));
        assert!(s.book.sheet.style(p("A1")).bold);
        // Пока данные не менялись, видна запись Google, затем свой результат.
        assert_eq!(s.see("A7"), "85,50 €");
        s.book.sheet.set(p("B3"), "100");
        assert_eq!(s.see("B5"), "1540", "своё считаем сразу");
        assert_eq!(s.see("A7"), "100", "VLOOKUP пересчитывается сразу");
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
        s.base.leaves[0].grid.cells.retain(|p, _| p.row < crate::formula::OLD_ROWS);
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
        assert_eq!(sent.get("numberValue").and_then(Json::as_f64), Some(20_000.0));
    }

    fn range(a: &str, b: &str) -> Range {
        Range::new(p(a), p(b))
    }

    #[test]
    fn grid_offsets_and_legacy_styles_are_preserved() {
        let grid = read_grid(&json!({
            "properties": { "gridProperties": { "rowCount": 12, "columnCount": 10 } },
            "data": [{
                "startRow": 5, "startColumn": 2,
                "rowMetadata": [{ "hiddenByFilter": true }, { "hiddenByUser": true, "pixelSize": 60 }],
                "rowData": [{ "values": [{ "userEnteredFormat": {
                    "verticalAlignment": "BOTTOM", "wrapStrategy": "LEGACY_WRAP",
                    "borders": { "left": { "style": "SOLID", "color": { "blue": 1.0 } } },
                } }] }],
            }],
        }));
        let page = grid.page(0, "Offsets");
        assert_eq!(page.layout.hidden, BTreeSet::from([6]));
        assert_eq!(page.layout.heights, BTreeMap::from([(6, 65.0)]));
        let style = page.style(p("C6"));
        assert!(style.wrap && style.valign == Some(VAlign::Bottom));
        assert_eq!(style.borders[3], Some(Line { kind: LineKind::Thin, color: Some(0xFF) }));
        assert!(grid.edits(0, &page).0.is_empty());
    }

    #[test]
    fn layout_and_borders_survive_reopening_and_can_be_cleared() {
        let google = fake_google::start(0);
        google.lock(|g| {
            let mut b = fake_google::sheets::Book::new("Layout");
            (b.tabs[0].rows, b.tabs[0].cols) = (2, 2);
            g.sheets.insert("layout".into(), b);
        });
        let mut s = Sync::open(google.port, "layout");
        let sheet = &mut s.book.sheet;
        sheet.set(p("D4"), "Header");
        sheet.merge(range("C3", "F4"));
        sheet.lay(|l| {
            l.frozen = (2, 1);
            l.hidden.extend([6, 7]);
            l.resize(2, Some(55.0));
            l.resize(3, Some(55.0));
        });
        sheet.restyle(range("C3", "C3"), |st| {
            st.wrap = true;
            st.valign = Some(VAlign::Middle);
            st.borders = [LineKind::Double, LineKind::Medium, LineKind::Dashed, LineKind::Dotted]
                .map(|kind| Some(Line { kind, color: Some(0xAB_230F) }));
        });
        let (look, style) = (sheet.layout().clone(), sheet.style(p("C3")));
        s.round();
        google.lock(|g| {
            let t = &g.sheets["layout"].tabs[0];
            assert_eq!((t.rows, t.cols, t.frozen), (8, 6, (2, 1)));
            assert_eq!(t.heights, BTreeMap::from([(2, 50), (3, 50)]));
            assert_eq!(t.hidden, BTreeSet::from([6, 7]));
            assert_eq!(t.merges, [fake_google::sheets::Merge { rows: 2..4, cols: 2..6 }]);
            let f = &t.cells[&(2, 2)].format;
            assert_eq!(string(&f["borders.right"], &["style"]), "SOLID_MEDIUM");
            assert_eq!(f["wrapStrategy"].as_str(), Some("WRAP"));
        });
        assert_eq!(Grids::load(&parse_owned(&s.base.save().to_string()).unwrap()).unwrap(), s.base);
        let mut other = Sync::open(google.port, "layout");
        assert_eq!(other.see("C3"), "Header");
        assert_eq!(*other.book.sheet.layout(), look);
        assert_eq!(other.book.sheet.style(p("C3")), style);
        other.book.sheet.lay(|l| *l = Layout::default());
        other.book.sheet.set(p("D4"), "Visible again");
        other.book.sheet.restyle(range("C3", "C3"), |st| *st = Style::default());
        other.round();
        s.round();
        assert_eq!(s.see("D4"), "Visible again");
        assert_eq!(*s.book.sheet.layout(), Layout::default());
        assert_eq!(s.book.sheet.style(p("C3")), Style::default());
        google.lock(|g| {
            let t = &g.sheets["layout"].tabs[0];
            assert!(t.merges.is_empty() && t.heights.is_empty() && t.hidden.is_empty());
            assert_eq!(t.frozen, (0, 0));
            assert!(t.cells[&(2, 2)].format.is_empty());
        });
    }

    #[test]
    fn layout_edits_combine_by_row_axis_merge_and_border_side() {
        let google = fake_google::start(0);
        google.lock(fake_google::Google::fill_with_samples);
        let mut a = Sync::open(google.port, "budget");
        let mut b = Sync::open(google.port, "budget");
        let thin = Some(Line { kind: LineKind::Thin, color: None });
        let thick = Some(Line { kind: LineKind::Thick, color: Some(0x12_3456) });
        a.book.sheet.lay(|l| {
            l.frozen.0 = 1;
            l.hidden.insert(3);
            l.resize(1, Some(45.0));
            l.resize(2, Some(42.0));
            l.merge(range("D2", "E2"));
        });
        b.book.sheet.lay(|l| {
            l.frozen.1 = 2;
            l.hidden.insert(4);
            l.resize(2, Some(66.0));
            l.resize(3, Some(48.0));
            l.merge(range("D3", "E4"));
        });
        a.book.sheet.restyle(range("A1", "A1"), |st| {
            st.borders[0] = thin;
            st.valign = Some(VAlign::Top);
        });
        b.book.sheet.restyle(range("A1", "A1"), |st| {
            st.borders[1] = thick;
            st.wrap = true;
        });
        a.round();
        b.round();
        a.round();
        let fresh = Sync::open(google.port, "budget");
        for s in [&a, &b, &fresh] {
            let l = s.book.sheet.layout();
            assert_eq!(l.frozen, (1, 2));
            assert_eq!(l.hidden, BTreeSet::from([3, 4]));
            assert_eq!(l.heights, BTreeMap::from([(1, 45.0), (2, 66.0), (3, 48.0)]));
            assert_eq!(l.merges, [range("D2", "E2"), range("D3", "E4")]);
            let st = s.book.sheet.style(p("A1"));
            assert!(st.bold && st.wrap && st.valign == Some(VAlign::Top));
            assert_eq!(st.borders, [thin, thick, None, None]);
        }
        a.book.sheet.restyle(range("A1", "A1"), |st| st.borders[0] = None);
        a.round();
        b.round();
        assert_eq!(b.book.sheet.style(p("A1")).borders, [None, thick, None, None]);
    }

    #[test]
    fn a_merge_never_discards_a_concurrent_value() {
        let google = fake_google::start(0);
        google.lock(fake_google::Google::fill_with_samples);
        let mut a = Sync::open(google.port, "budget");
        let mut b = Sync::open(google.port, "budget");
        a.book.sheet.merge(range("D1", "E2"));
        b.book.sheet.set(p("E2"), "new");
        b.book.sheet.merge(range("D3", "F3"));
        a.book.sheet.set(p("E3"), "also new");
        a.round();
        b.round();
        a.round();
        let fresh = Sync::open(google.port, "budget");
        for s in [&a, &b, &fresh] {
            assert!(s.book.sheet.layout().merges.is_empty());
            assert_eq!([s.see("E2"), s.see("E3")], ["new", "also new"]);
        }
    }

    #[test]
    fn freeze_does_not_cut_merges_or_block_other_changes() {
        let google = fake_google::start(0);
        google.lock(fake_google::Google::fill_with_samples);
        let mut s = Sync::open(google.port, "budget");
        s.book.sheet.lay(|l| l.frozen = (3, 4));
        s.round();
        s.book.sheet.merge(range("D3", "F4"));
        s.book.sheet.set(p("D3"), "title");
        s.round();
        assert_eq!(s.book.sheet.layout().frozen, (2, 3));
        s.book.sheet.lay(|l| l.frozen = (3, 6));
        s.round();
        let fresh = Sync::open(google.port, "budget");
        assert_eq!(fresh.book.sheet.layout().frozen, (2, 6));
        assert_eq!(fresh.book.sheet.layout().merges, [range("D3", "F4")]);
        assert_eq!(fresh.see("D3"), "title");
    }

    #[test]
    fn layout_moves_with_inserted_and_deleted_dimensions() {
        let google = fake_google::start(0);
        google.lock(fake_google::Google::fill_with_samples);
        let mut s = Sync::open(google.port, "budget");
        s.book.sheet.lay(|l| {
            l.merge(range("D4", "F6"));
            l.hidden.insert(1);
            l.resize(1, Some(39.0));
            l.frozen = (3, 2);
        });
        s.round();
        s.book.sheet.insert(Axis::Rows, 2, 2, Some(1)).unwrap();
        s.book.sheet.insert(Axis::Cols, 0, 1, None).unwrap();
        let shape = shelf::Body::shape(&s.book).unwrap();
        s.push();
        shelf::Body::synced(&mut s.book, &shape);
        s.round();
        let fresh = Sync::open(google.port, "budget");
        let look = fresh.book.sheet.layout();
        assert_eq!(look.merges, [range("E6", "G8")]);
        assert_eq!(look.frozen, (5, 3));
        assert_eq!(look.hidden, BTreeSet::from([1]));
        assert_eq!(look.heights, BTreeMap::from([(1, 39.0), (2, 39.0), (3, 39.0)]));
        s.book.sheet.delete(Axis::Rows, 1, 1);
        s.book.sheet.delete(Axis::Cols, 5, 1);
        let shape = shelf::Body::shape(&s.book).unwrap();
        s.push();
        shelf::Body::synced(&mut s.book, &shape);
        s.round();
        let fresh = Sync::open(google.port, "budget");
        let look = fresh.book.sheet.layout();
        assert_eq!(look.merges, [range("E5", "F7")]);
        assert_eq!(look.frozen, (4, 3));
        assert!(look.hidden.is_empty());
        assert_eq!(look.heights, BTreeMap::from([(1, 39.0), (2, 39.0)]));
    }

    #[test]
    fn an_old_link_learns_layout_without_overwriting_google() {
        let google = fake_google::start(0);
        google.lock(|g| {
            g.fill_with_samples();
            let t = &mut g.sheets.get_mut("budget").unwrap().tabs[0];
            t.hidden.insert(5);
            t.heights.insert(4, 30);
            t.frozen = (1, 0);
            t.merges.push(fake_google::sheets::Merge { rows: 1..3, cols: 4..6 });
        });
        let mut s = Sync::open(google.port, "budget");
        let want = s.book.sheet.layout().clone();
        let mut saved = s.base.leaves[0].grid.save();
        let Json::Object(fields) = &mut saved else { unreachable!() };
        fields.retain(|(k, _)| k != "look");
        s.base.leaves[0].grid = Grid::load(&saved).unwrap();
        s.book = s.base.body();
        assert_eq!(s.push(), 0);
        assert!(s.pull(None).unwrap());
        assert_eq!(*s.book.sheet.layout(), want);
        assert_eq!(s.push(), 0);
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
    fn a_late_edit_is_not_overwritten_between_pull_and_push() {
        let google = fake_google::start(0);
        google.lock(fake_google::Google::fill_with_samples);
        let mut a = Sync::open(google.port, "budget");
        let mut b = Sync::open(google.port, "budget");
        a.book.sheet.set(p("B2"), "1300");
        a.book.sheet.set(p("A2"), "May");
        b.book.sheet.set(p("B2"), "1250");
        a.pull(None).unwrap();
        b.pull(None).unwrap();
        b.push();
        let sent = google.lock(|g| g.calls["batchUpdate"]);
        let attempt = a.try_push();
        let fresh = Sync::open(google.port, "budget");
        assert_eq!([fresh.see("B2"), fresh.see("A2")], ["1250", "Rent"]);
        assert_eq!(google.lock(|g| g.calls["batchUpdate"]), sent, "весь пакет ждёт слияния");
        assert_eq!(attempt, Err(ApiError::Busy));
        assert_eq!(a.pull(None).unwrap_err(), ["B2: “1300” here, “1250” in Google"]);
        assert_eq!(a.see("B2"), "1300");
        a.pull(Some(Side::Google)).unwrap();
        a.push();
        let fresh = Sync::open(google.port, "budget");
        assert_eq!([fresh.see("B2"), fresh.see("A2")], ["1250", "May"]);
    }

    #[test]
    fn a_second_race_after_choosing_mine_asks_again() {
        let google = fake_google::start(0);
        google.lock(fake_google::Google::fill_with_samples);
        let mut a = Sync::open(google.port, "budget");
        let mut b = Sync::open(google.port, "budget");
        a.book.sheet.clear(range("B2", "B2"));
        for value in ["1250", "1270"] {
            b.book.sheet.set(p("B2"), value);
            b.push();
            assert_eq!(a.try_push(), Err(ApiError::Busy));
            assert_eq!(Sync::open(google.port, "budget").see("B2"), value);
            assert!(a.pull(None).unwrap_err()[0].starts_with("B2:"));
            a.pull(Some(Side::Mine)).unwrap();
        }
        a.push();
        assert_eq!(Sync::open(google.port, "budget").see("B2"), "");
    }

    #[test]
    fn one_check_covers_sparse_writes_but_ignores_other_cells_and_recalculation() {
        let google = fake_google::start(0);
        google.lock(fake_google::Google::fill_with_samples);
        let mut a = Sync::open(google.port, "budget");
        let mut b = Sync::open(google.port, "budget");
        a.book.sheet.set(p("B2"), "1300");
        a.book.sheet.set(p("B5"), "=SUM(B2:B3)");
        a.book.sheet.set(p("D9"), "note");
        b.book.sheet.set(p("B3"), "100");
        b.push();
        google.lock(|g| {
            g.sheets.get_mut("budget").unwrap().answers.insert("=SUM(B2:B4)".into(), (json!({ "numberValue": 1540 }), "1540".into()));
        });
        let reads = google.lock(|g| g.calls["getByDataFilter"]);
        a.push();
        assert_eq!(google.lock(|g| g.calls["getByDataFilter"]), reads + 1);
        let fresh = Sync::open(google.port, "budget");
        assert_eq!([fresh.see("B2"), fresh.see("B3"), fresh.see("D9")], ["1300", "100", "note"]);
        assert_eq!(fresh.book.sheet.input(p("B5")), "=SUM(B2:B3)");
    }

    #[test]
    fn a_late_edit_is_checked_before_the_local_row_shift() {
        let google = fake_google::start(0);
        google.lock(fake_google::Google::fill_with_samples);
        let mut a = Sync::open(google.port, "budget");
        let mut b = Sync::open(google.port, "budget");
        a.book.sheet.insert(Axis::Rows, 1, 1, Some(0)).unwrap();
        a.book.sheet.set(p("B3"), "1300");
        b.book.sheet.set(p("B2"), "1250");
        b.push();
        assert_eq!(a.try_push(), Err(ApiError::Busy));
        assert_eq!(Sync::open(google.port, "budget").see("B2"), "1250");
        assert_eq!(a.pull(None).unwrap_err(), ["B3: “1300” here, “1250” in Google"]);
    }

    #[test]
    fn a_late_value_in_an_empty_cell_stops_a_merge() {
        let google = fake_google::start(0);
        google.lock(fake_google::Google::fill_with_samples);
        let mut a = Sync::open(google.port, "budget");
        let mut b = Sync::open(google.port, "budget");
        a.book.sheet.merge(range("D8", "E9"));
        b.book.sheet.set(p("E9"), "late");
        b.push();
        assert_eq!(a.try_push(), Err(ApiError::Busy));
        a.round();
        assert!(a.book.sheet.layout().merges.is_empty());
        assert_eq!(Sync::open(google.port, "budget").see("E9"), "late");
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
        s.book.widths_mut()[5] = 200.0;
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
        s.pull(None).unwrap();
        assert_eq!(names(&s.book), ["Second"], "лист, удалённый в Google, уходит и здесь");
        google.lock(|g| g.sheets.remove("small"));
        assert_eq!(Grids::pull(&s.api, "small", "", &s.base).err(), Some(ApiError::Missing));
    }

    fn names(b: &Book) -> Vec<&str> {
        b.sheet.pages().iter().map(|p| p.name.as_str()).collect()
    }

    /// Таблица с листами `A`, `B` и `C`.
    fn three(g: &mut fake_google::Google) {
        let mut b = fake_google::sheets::Book::new("Three");
        b.tabs = [(0, "A"), (5, "B"), (9, "C")].map(|(id, name)| Page::new(id, name)).into();
        for (i, t) in b.tabs.iter_mut().enumerate() {
            t.put(0, 0, json!({ "numberValue": (i + 1) as f64 }));
        }
        g.sheets.insert("three".into(), b);
    }

    fn answer(google: &fake_google::Server, formula: &str, n: f64) {
        let answer = (json!({ "numberValue": n }), n.to_string());
        google.lock(|g| g.sheets.get_mut("three").unwrap().answers.insert(formula.into(), answer));
    }

    fn at_google(google: &fake_google::Server) -> Vec<String> {
        google.lock(|g| g.sheets["three"].tabs.iter().map(|t| t.title.clone()).collect())
    }

    #[test]
    fn sheets_travel_both_ways() {
        let google = fake_google::start(0);
        google.lock(three);
        let mut a = Sync::open(google.port, "three");
        let mut b = Sync::open(google.port, "three");
        assert_eq!(names(&a.book), ["A", "B", "C"]);
        // Имя удалённого листа сразу берёт новый, а ещё двое меняются именами.
        let sheet = &mut a.book.sheet;
        sheet.remove_page(1);
        sheet.open(0);
        sheet.add_page("B".into());
        sheet.set(p("A1"), "=C!A1*2");
        sheet.move_page(2, 0);
        sheet.rename_page(1, "tmp").unwrap();
        sheet.rename_page(0, "A").unwrap();
        sheet.rename_page(1, "C").unwrap();
        answer(&google, "=A!A1*2", 6.0);
        a.round();
        assert_eq!((names(&a.book), at_google(&google)), (vec!["A", "C", "B"], vec!["A".into(), "C".into(), "B".into()]));
        // Второй в это время тоже добавил лист: номер у него тот же, что у первого.
        b.book.sheet.add_page("Mine".into());
        b.book.sheet.set(p("A1"), "7");
        b.round();
        a.round();
        assert_eq!((names(&a.book), names(&b.book)), (vec!["A", "C", "B", "Mine"], vec!["A", "C", "B", "Mine"]));
        for (i, want) in ["3", "1", "6", "7"].into_iter().enumerate() {
            assert_eq!((a.book.sheet.pages()[i].display(p("A1")), b.book.sheet.pages()[i].display(p("A1"))), (want.into(), want.into()));
        }
    }

    /// Строка, вставленная здесь, вставляется и в Google, а не переписывает там всё, что ниже.
    #[test]
    fn inserted_rows_stay_rows_in_google() {
        let google = fake_google::start(0);
        google.lock(|g| {
            three(g);
            let b = g.sheets.get_mut("three").unwrap();
            for r in 1..30 {
                b.tabs[0].put(r, 0, json!({ "numberValue": r as f64 }));
            }
            b.tabs[0].put(30, 1, json!({ "formulaValue": "=SUM(A2:A30)" }));
            b.tabs[1].put(1, 0, json!({ "formulaValue": "=A!B31+1" }));
            // Вставка строк не должна менять ширину столбца.
            b.tabs[0].widths.insert(0, 170);
            b.answers.insert("=SUM(A2:A30)".into(), (json!({ "numberValue": 435.0 }), "435".into()));
            b.answers.insert("=A!B31+1".into(), (json!({ "numberValue": 436.0 }), "436".into()));
            b.answers.insert("=SUM(A2:A32)".into(), (json!({ "numberValue": 535.0 }), "535".into()));
            b.answers.insert("=A!B33+1".into(), (json!({ "numberValue": 536.0 }), "536".into()));
        });
        let mut s = Sync::open(google.port, "three");
        s.book.sheet.insert(Axis::Rows, 5, 2, Some(4)).unwrap();
        s.book.sheet.set(p("A6"), "100");
        // Пока правка здесь не отправлена, чужая приходит на прежнее место и встаёт на новое.
        google.lock(|g| g.sheets.get_mut("three").unwrap().tabs[0].put(9, 0, json!({ "numberValue": 90.0 })));
        s.pull(None).unwrap();
        assert_eq!((s.see("A12"), s.see("A10")), ("90".into(), "7".into()));
        let shape = shelf::Body::shape(&s.book).unwrap();
        assert_eq!(s.push(), 2, "вставка и одна ячейка");
        shelf::Body::synced(&mut s.book, &shape);
        google.lock(|g| {
            let b = &g.sheets["three"];
            let value = |t: usize, r: usize, c: usize| b.tabs[t].cells.get(&(r, c)).and_then(|c| c.value.clone()).map(|v| v.to_string());
            assert_eq!(value(0, 5, 0), Some(json!({ "numberValue": 100.0 }).to_string()));
            assert_eq!((value(0, 6, 0), value(0, 11, 0)), (None, Some(json!({ "numberValue": 90.0 }).to_string())));
            assert_eq!(value(0, 32, 1), Some(json!({ "formulaValue": "=SUM(A2:A32)" }).to_string()));
            assert_eq!(value(1, 1, 0), Some(json!({ "formulaValue": "=A!B33+1" }).to_string()));
        });
        s.pull(None).unwrap();
        assert_eq!(s.push(), 0);
        s.book.sheet.delete(Axis::Cols, 0, 1);
        let shape = shelf::Body::shape(&s.book).unwrap();
        assert_eq!(s.push(), 1);
        shelf::Body::synced(&mut s.book, &shape);
        google.lock(|g| assert_eq!(g.sheets["three"].tabs[0].cols, 25));
        s.pull(None).unwrap();
        assert_eq!(s.push(), 0);
    }

    /// Прежняя версия держала каждый лист отдельным документом.
    #[test]
    fn a_single_sheet_becomes_the_whole_spreadsheet() {
        let google = fake_google::start(0);
        google.lock(three);
        let mut s = Sync::open(google.port, "three");
        let one = s.base.leaves[1].grid.save();
        s.base = Grids::load(&one).unwrap();
        s.tab = "5".into();
        s.book = s.base.body();
        s.book.sheet.set(p("B1"), "mine");
        s.push();
        google.lock(|g| assert_eq!(g.sheets["three"].tabs[1].cells.len(), 2));
        s.book.sheet.set(p("B2"), "more");
        s.pull(None).unwrap();
        s.tab = String::new();
        assert_eq!(names(&s.book), ["A", "B", "C"]);
        let page = &s.book.sheet.pages()[1];
        assert_eq!(["A1", "B1", "B2"].map(|c| page.display(p(c))), ["2", "mine", "more"]);
        s.round();
        google.lock(|g| assert_eq!(g.sheets["three"].tabs[1].cells.len(), 3));
    }

    #[test]
    fn the_saved_state_reads_back_and_samples_upload_whole() {
        let google = fake_google::start(0);
        let api = Api::local(google.port);
        for d in crate::samples::all(0) {
            let file = Grids::create(&api, &d.title).unwrap();
            let mut s = Sync::open(google.port, &file);
            let copy = Book::from_text(&d);
            let want = cells(&copy);
            s.book = copy;
            let sent = s.push();
            assert!(sent < 80, "{}: {sent} запросов", d.title);
            s.pull(None).unwrap();
            assert_eq!(cells(&s.book), want, "{}", d.title);
            let again = Grids::load(&parse_owned(&s.base.save().to_string()).unwrap()).unwrap();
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
                        6 => sheet.restyle(Range::new(at, to), |st| st.format = Format::MENU[n as usize % Format::MENU.len()]),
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
