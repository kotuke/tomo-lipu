//! Команды помощника для таблицы.
//!
//! Ввод и формулы всегда в английской записи, как в файле: `=IF(A1>0.5,1,2)`. Как это показано
//! человеку, команда `read` сообщает отдельно.

use rune::rune_json::{Value as Json, json};
use shelf::commands::{Args, Command, Commands, FIND, Kind, Lit, Param};

use crate::formula::{COLS, Pos, ROWS, Range, Value, col_index, sheet_ref};
use crate::lines::Axis;
use crate::sheet::{Page, PageId, Sheet, Style};
use crate::state::Book;
use crate::store::save_style;

#[path = "commands_format.rs"]
mod looks;

/// Столько ячеек команда читает или пишет за раз.
const MOST: usize = 2000;

const RANGE: &str = "Cells such as B2, B2:D10, whole columns B:C or rows 2:5.";

const SHEET: &str = "The name of the sheet. The one that is open if omitted.";

static ALL: [Command; 9] = [
    Command {
        name: "read",
        about: "Read filled cells, even in hidden rows. Give a range to include formatted blanks. `sheets` lists all sheets. Formulas reach another sheet as =Budget!B2 or ='Next year'!B2. Plain cells are just input. Others include `shown` if it differs, the number `format` and styles; `borders` lists top, right, bottom, left (e.g. thin-ff0000). `layout` gives merges, row heights and hidden row ranges (1-based), and counts of frozen rows and columns. `next` is the row to continue from.",
        params: &[Param::may("range", Kind::Text, "Cells such as B2:D10, B:C or 2:5. The whole sheet if omitted."), Param::may("sheet", Kind::Text, SHEET)],
        edits: false,
    },
    FIND,
    Command {
        name: "write",
        about: "Write a block of cells, as if typed. For merged cells write only to the top left. Formulas start with = and use English function names, commas between arguments and a point in decimals. Examples: =XLOOKUP(A2,D2:D9,E2:E9), =SUMIFS(B2:B9,A2:A9,\">0\"), =TODAY(), =TEXT(C1,\"yyyy-mm-dd\"). Strings such as $5, 10% or 2027-04-10 become amounts, percents and dates; a leading ' keeps text as it is.",
        params: &[
            Param::must("at", Kind::Text, "The top left cell, such as B2."),
            Param::must("rows", Kind::Cells, "Rows of cells. null leaves a cell as it is, an empty string clears it."),
            Param::may("sheet", Kind::Text, SHEET),
        ],
        edits: true,
    },
    Command {
        name: "fill",
        about: "Copy cells over a larger block the way dragging the fill handle does: references in formulas move along, number series continue.",
        params: &[
            Param::must("from", Kind::Text, "The cells to copy, such as D2."),
            Param::must("to", Kind::Text, "The block to fill, `from` included, such as D2:D20."),
            Param::may("sheet", Kind::Text, SHEET),
        ],
        edits: true,
    },
    Command {
        name: "clear",
        about: "Clear the contents of cells and keep their formatting.",
        params: &[Param::must("range", Kind::Text, RANGE), Param::may("sheet", Kind::Text, SHEET)],
        edits: true,
    },
    looks::FORMAT,
    Command {
        name: "insert",
        about: "Insert empty rows or columns and move the rest of the sheet. Formulas keep pointing at the same cells, and ranges that contain the place grow. New rows look like the row above. Use it whenever something has to go between filled rows or columns.",
        params: &[Param::must("place", Kind::Text, "Where the new rows or columns will be: 5:5 adds one before the current row 5, 5:7 adds three, C:C adds one before column C."), Param::may("sheet", Kind::Text, SHEET)],
        edits: true,
    },
    Command {
        name: "remove",
        about: "Delete whole rows or columns with everything in them and close the gap. Formulas that point at a deleted cell become #REF!. To only empty cells use clear.",
        params: &[Param::must("place", Kind::Text, "Whole rows such as 5:7 or whole columns such as C:C."), Param::may("sheet", Kind::Text, SHEET)],
        edits: true,
    },
    Command {
        name: "sheet",
        about: "Manage sheets (renaming updates formulas), freeze panes, sort visible rows or filter rows. Headers and totals are detected automatically. Read again after sorting before editing moved rows. Filtering hides whole rows without deleting them. Use unfilter to show all rows.",
        params: &[
            Param::must("action", Kind::OneOf(&["add", "rename", "remove", "freeze", "sort", "filter", "unfilter"]), "What to do."),
            Param::must("name", Kind::Text, "Name of the target sheet, or the new sheet for add."),
            Param::may("to", Kind::Text, "The new name when renaming."),
            Param::may("rows", Kind::Whole, "Freeze this many top rows. 0 unfreezes them. Omit to leave unchanged."),
            Param::may("columns", Kind::Whole, "Freeze this many left columns. 0 unfreezes them. Omit to leave unchanged."),
            Param::may("range", Kind::Text, "Required for sort and filter. A rectangle like A1:D20 limits sorting to these cells. One cell or whole columns expand to the surrounding table."),
            Param::may("column", Kind::Text, "Required for sort and filter. Column letter on the sheet, e.g. C."),
            Param::may("descending", Kind::Flag, "Sort largest first. Defaults to false."),
            Param::may("keep", Kind::Text, "Required for filter. Exact displayed text to keep, or an empty string for blanks."),
        ],
        edits: true,
    },
];

/// Понимает `B2`, `B2:D10`, `B:C` и `2:5`.
fn range(s: &str) -> Result<Range, String> {
    let bad = || format!("“{s}” is not a range. Rows go from 1 to {ROWS}, columns from A to {}.", crate::formula::col_name(COLS - 1));
    let (a, b) = s.trim().split_once(':').unwrap_or((s.trim(), s.trim()));
    if let (Some(a), Some(b)) = (Pos::parse(a), Pos::parse(b)) {
        return Some(Range::new(a, b)).filter(|r| r.hi.col < COLS).ok_or_else(bad);
    }
    if !s.contains(':') {
        return Err(bad());
    }
    if let (Some(a), Some(b)) = (col_index(a), col_index(b)) {
        return Ok(Range::new(Pos::new(0, a), Pos::new(ROWS - 1, b)));
    }
    let row = |s: &str| s.parse::<usize>().ok().filter(|n| (1..=ROWS).contains(n)).map(|n| n - 1);
    match (row(a), row(b)) {
        (Some(a), Some(b)) => Ok(Range::new(Pos::new(a, 0), Pos::new(b, COLS - 1))),
        _ => Err(bad()),
    }
}

fn cell(sheet: &Page, p: Pos) -> Json {
    let (input, shown) = (sheet.input(p), sheet.display(p));
    // Оформление нужно, чтобы новые ячейки сделать такими же, как соседние.
    let looks = save_style(sheet.style(p));
    let named = |(k, v): &(String, Json)| {
        // Цвет называем так же, как его ждёт команда `format`.
        let v = v.as_str().filter(|_| k == "color" || k == "fill").map_or(v.clone(), |hex| format!("#{hex}").into());
        (k.clone(), v)
    };
    let looks: Vec<_> = looks.as_object().into_iter().flat_map(|o| o.iter()).map(named).collect();
    if input == shown && looks.is_empty() {
        return input.into();
    }
    let differs = input != shown;
    let mut out = vec![("input".to_owned(), Json::from(input))];
    out.extend(differs.then(|| ("shown".to_owned(), shown.into())));
    out.extend(looks);
    Json::Object(out.into_iter().collect())
}

fn read(sheet: &Page, args: &Args) -> Result<Json, String> {
    let r = match args.text("range") {
        Some(s) => range(s)?,
        None => Range::new(Pos::default(), Pos::new(ROWS - 1, COLS - 1)),
    };
    let blanks = args.text("range").is_some();
    let mut cells: Vec<(String, Json)> = Vec::new();
    let mut row = 0;
    let mut next = None;
    for (p, _, _) in sheet.cells().filter(|(p, input, st)| r.contains(*p) && (!input.is_empty() || blanks && *st != Style::default())) {
        // Строку не режем: половина строки только сбила бы с толку.
        if cells.len() >= MOST && p.row != row {
            next = Some(p.row + 1);
            break;
        }
        row = p.row;
        cells.push((p.to_string(), cell(sheet, p)));
    }
    let used = Range::new(Pos::default(), sheet.last_used()).to_string();
    let mut out = vec![("used".to_owned(), Json::from(used)), ("cells".to_owned(), Json::Object(cells.into_iter().collect()))];
    if let Some(layout) = looks::layout(&sheet.layout, r) {
        out.push(("layout".to_owned(), layout));
    }
    out.extend(next.map(|n| ("next".to_owned(), (n as i64).into())));
    Ok(Json::Object(out.into_iter().collect()))
}

fn write(sheet: &mut Sheet, args: &Args) -> Result<Json, String> {
    let at = Pos::parse(args.text("at").unwrap_or_default()).filter(|p| p.col < COLS).ok_or("“at” must be one cell, such as B2.")?;
    let mut edits = Vec::new();
    for (r, row) in args.rows("rows").enumerate() {
        for (c, v) in row.iter().enumerate() {
            let p = Pos::new(at.row + r, at.col + c);
            let input = match v {
                Json::Null => continue,
                Json::String(s) => s.trim_end().to_owned(),
                Json::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_owned(),
                n => n.to_string(),
            };
            if p.row >= ROWS || p.col >= COLS {
                return Err(format!("The block does not fit: the sheet has {ROWS} rows and {COLS} columns."));
            }
            if !input.is_empty() && sheet.layout().is_covered(p) {
                return Err(format!("{p} is part of a merged cell. Write to {} instead.", sheet.layout().home(p)));
            }
            edits.push((p, input));
        }
    }
    if edits.is_empty() || edits.len() > MOST {
        return Err(format!("Write from 1 to {MOST} cells at a time."));
    }
    let places: Vec<Pos> = edits.iter().map(|(p, _)| *p).collect();
    sheet.set_many(edits);
    Ok(broken(&sheet.pages()[sheet.here()], places))
}

/// Ячейки с ошибкой: по ним модель поправит формулу сама.
fn broken(sheet: &Page, places: impl IntoIterator<Item = Pos>) -> Json {
    let bad = places.into_iter().filter(|p| matches!(sheet.value(*p), Value::Err(_)));
    let bad: Vec<(String, Json)> = bad.take(50).map(|p| (p.to_string(), sheet.display(p).into())).collect();
    json!({ "errors": Json::Object(bad.into_iter().collect()) })
}

fn fill(sheet: &mut Sheet, args: &Args) -> Result<Json, String> {
    let (from, to) = (range(args.text("from").unwrap_or_default())?, range(args.text("to").unwrap_or_default())?);
    if !to.contains(from.lo) || !to.contains(from.hi) || to == from {
        return Err("“to” must be larger than “from” and include it.".into());
    }
    let size = (to.hi.row - to.lo.row + 1) * (to.hi.col - to.lo.col + 1);
    if size > ROWS {
        return Err(format!("Fill at most {ROWS} cells at a time."));
    }
    if sheet.layout().merges.iter().any(|m| m.meets(to)) {
        return Err("Unmerge the cells in the block before filling it.".into());
    }
    sheet.fill(from, to);
    Ok(broken(&sheet.pages()[sheet.here()], to.cells()))
}

/// Вставляет или удаляет строки и столбцы целиком.
fn lines(sheet: &mut Sheet, args: &Args, insert: bool) -> Result<Json, String> {
    let place = args.text("place").unwrap_or_default();
    let r = range(place)?;
    let (axis, count) = match (r.picked(Axis::Rows), r.picked(Axis::Cols)) {
        (Some(n), None) => (Axis::Rows, n),
        (None, Some(n)) => (Axis::Cols, n),
        _ => return Err(format!("“{place}” must be whole rows such as 5:7 or whole columns such as C:C.")),
    };
    let at = axis.of(r.lo);
    if insert {
        sheet.insert(axis, at, count, Some(Sheet::like(at)))?;
    } else {
        sheet.delete(axis, at, count);
    }
    Ok(moved(sheet))
}

/// После сдвига `used` подсказывает вызывающему коду, что прежним адресам доверять нельзя.
fn moved(sheet: &Sheet) -> Json {
    let page = &sheet.pages()[sheet.here()];
    let used = Range::new(Pos::default(), page.last_used()).to_string();
    let formulas = page.cells().filter(|(_, input, _)| input.starts_with('=')).map(|(p, _, _)| p);
    let mut answer = broken(page, formulas);
    if let Some(o) = answer.as_object_mut() {
        o.insert(0, ("used".to_owned(), used.into()));
    }
    answer
}

/// Ищет на всех листах. У ячеек с других листов в адресе стоит имя листа.
fn find(sheet: &Sheet, args: &Args) -> Result<Json, String> {
    let what = args.text("text").unwrap_or_default().to_lowercase();
    if what.is_empty() {
        return Err("“text” is empty.".into());
    }
    let has = |page: &Page, p: Pos, input: &str| input.to_lowercase().contains(&what) || page.display(p).to_lowercase().contains(&what);
    let mut found = sheet.pages().iter().enumerate().flat_map(|(i, page)| {
        let name = if i == sheet.here() { String::new() } else { sheet_ref(&page.name) + "!" };
        page.cells().filter(move |(p, input, _)| has(page, *p, input)).map(move |(p, _, _)| (format!("{name}{p}"), cell(page, p)))
    });
    let cells: Vec<_> = found.by_ref().take(50).collect();
    Ok(json!({ "cells": Json::Object(cells.into_iter().collect()), "more": found.next().is_some() }))
}

/// Лист с таким именем.
fn page_at(sheet: &Sheet, name: &str) -> Result<usize, String> {
    let lower = name.trim().to_lowercase();
    let all = || sheet.pages().iter().map(|p| format!("“{}”", p.name)).collect::<Vec<_>>().join(", ");
    sheet.pages().iter().position(|p| p.name.to_lowercase() == lower).ok_or_else(|| format!("There is no sheet “{name}”. The sheets are {}.", all()))
}

/// Закрепление, сортировка и фильтр действуют на именованном листе, не открывая его.
fn arrange(sheet: &mut Sheet, args: &Args) -> Result<Json, String> {
    let name = args.text("name").unwrap_or_default();
    let action = args.text("action").unwrap_or_default();
    let (rows, cols) = (args.whole("rows"), args.whole("columns"));
    // В частности, remove с параметром range не должен удалить лист вместо нескольких строк.
    if (action != "freeze" && (rows.is_some() || cols.is_some()))
        || (action != "rename" && args.text("to").is_some())
        || (action != "filter" && args.text("keep").is_some())
        || (action != "sort" && args.flag("descending").is_some())
        || (!matches!(action, "sort" | "filter") && (args.text("range").is_some() || args.text("column").is_some()))
    {
        return Err(format!("Use only the arguments for “{action}”."));
    }
    match action {
        "add" => {
            let name = sheet.check_name(name, None)?;
            sheet.add_page(name);
        }
        "rename" => {
            let at = page_at(sheet, name)?;
            sheet.rename_page(at, args.text("to").ok_or("“to” is the new name.")?)?;
        }
        "remove" => {
            let at = page_at(sheet, name)?;
            if sheet.pages().len() == 1 {
                return Err("This is the only sheet, it can't be removed.".into());
            }
            sheet.remove_page(at);
        }
        "freeze" => {
            if rows.is_none() && cols.is_none() {
                return Err("Give “rows” or “columns” to freeze, or 0 to unfreeze.".into());
            }
            if rows.unwrap_or(0) >= ROWS || cols.unwrap_or(0) >= COLS {
                return Err("Leave at least one row and one column unfrozen.".into());
            }
            let at = page_at(sheet, name)?;
            let layout = &sheet.pages()[at].layout;
            let frozen = (rows.unwrap_or(layout.frozen.0), cols.unwrap_or(layout.frozen.1));
            if layout.merges.iter().any(|m| m.crosses(frozen)) {
                return Err("A frozen edge cannot run through merged cells.".into());
            }
            sheet.on(at, |s| s.lay(|l| l.frozen = frozen));
        }
        "unfilter" => sheet.on(page_at(sheet, name)?, |s| s.lay(|l| l.hidden.clear())),
        "sort" | "filter" => {
            let selection = range(args.text("range").ok_or("Give the table range or one cell in it.")?)?;
            let column = args.text("column").and_then(col_index).ok_or("Give a column letter such as B.")?;
            return sheet.on(page_at(sheet, name)?, |s| {
                let r = s.table(selection, column);
                if !(r.lo.col..=r.hi.col).contains(&column) {
                    return Err(format!("The column must be inside {r}."));
                }
                if action == "sort" {
                    s.sort_rows(r, column, args.flag("descending").unwrap_or(false))?;
                    Ok(moved(s))
                } else {
                    s.filter_rows(r, column, args.text("keep").ok_or("Give the displayed text to keep.")?)?;
                    Ok(json!({ "range": r.to_string(), "hidden": s.layout().hidden.len() as i64 }))
                }
            });
        }
        _ => return Err(format!("Unknown sheet action “{action}”.")),
    }
    Ok(json!({ "sheets": names(sheet) }))
}

fn names(sheet: &Sheet) -> Vec<Json> {
    sheet.pages().iter().map(|p| p.name.as_str().into()).collect()
}

impl Commands for Book {
    /// Глубина отмены.
    type Mark = usize;
    type Place = (PageId, Pos);

    fn commands() -> &'static [Command] {
        &ALL
    }

    fn perform(&mut self, name: &str, args: &Args) -> Result<Json, String> {
        let sheet = &mut self.sheet;
        let at = args.text("sheet").map_or(Ok(sheet.here()), |name| page_at(sheet, name))?;
        match name {
            "read" => {
                let mut answer = read(&sheet.pages()[at], args)?;
                if let Some(o) = answer.as_object_mut() {
                    o.insert(0, ("sheet".to_owned(), sheet.pages()[at].name.as_str().into()));
                    o.insert(1, ("sheets".to_owned(), Json::Array(names(sheet))));
                }
                Ok(answer)
            }
            "find" => find(sheet, args),
            "sheet" => arrange(sheet, args),
            "insert" | "remove" => sheet.on(at, |s| lines(s, args, name == "insert")),
            "write" => sheet.on(at, |s| write(s, args)),
            "fill" => sheet.on(at, |s| fill(s, args)),
            "format" => sheet.on(at, |s| looks::format(s, args)),
            "clear" => sheet.on(at, |s| {
                let r = s.used(range(args.text("range").unwrap_or_default())?);
                s.clear(r);
                Ok(json!({ "range": r.to_string() }))
            }),
            _ => Err(format!("There is no command “{name}”.")),
        }
    }

    fn mark(&self) -> usize {
        self.sheet.depth()
    }

    fn join(&mut self, mark: usize) {
        self.sheet.join(mark);
    }

    fn changed(&self, mark: &usize) -> Vec<(PageId, Pos)> {
        self.sheet.changed(*mark)
    }

    fn lit(&self) -> &Lit<(PageId, Pos)> {
        &self.lit
    }

    fn lit_mut(&mut self) -> &mut Lit<(PageId, Pos)> {
        &mut self.lit
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shelf::commands::{Turn, run, version};

    fn ask(b: &mut Book, name: &str, mut args: Json) -> Result<Json, String> {
        if ALL.iter().any(|c| c.name == name && c.edits) {
            args.as_object_mut().unwrap().push(("version".to_owned(), version(b).into()));
        }
        run(b, name, &args)
    }

    fn shown(b: &Book, at: &str) -> String {
        b.sheet.display(Pos::parse(at).unwrap())
    }

    fn budget() -> Book {
        let mut b = Book::default();
        let rows = json!([["Item", "Net"], ["Paper", 100], ["Ink", "$20"], [null, true]]);
        ask(&mut b, "write", json!({ "at": "A1", "rows": rows })).unwrap();
        b.sheet.forget_history();
        b
    }

    #[test]
    fn a_column_with_tax_is_added_the_way_a_person_would() {
        let mut b = budget();
        let turn = Turn::begin(&mut b);
        ask(&mut b, "write", json!({ "at": "C1", "rows": [["VAT"], ["=B2*0.2"]] })).unwrap();
        let answer = ask(&mut b, "fill", json!({ "from": "C2", "to": "C2:C3" })).unwrap();
        assert_eq!(answer.get("errors").unwrap(), &json!({}));
        ask(&mut b, "format", json!({ "range": "C:C", "number": "currency-rub", "bold": true, "fill": "#E3F1E7" })).unwrap();
        turn.finish(&mut b);
        assert_eq!((shown(&b, "C2"), shown(&b, "C3")), ("20.00\u{A0}₽".into(), "4.00\u{A0}₽".into()));
        assert_eq!(b.sheet.input(Pos::parse("C3").unwrap()), "=B3*0.2");
        assert!(b.sheet.style(Pos::parse("C1").unwrap()).bold);
        assert_eq!(b.sheet.last_used(), Pos::parse("C4").unwrap(), "оформление столбца не растит лист");
        assert!(b.sheet.undo());
        assert_eq!((shown(&b, "C1"), shown(&b, "B2")), (String::new(), "100".into()));
        assert!(!b.sheet.undo(), "весь ответ был одним шагом");
        assert!(b.sheet.redo());
        assert_eq!(shown(&b, "C3"), "4.00\u{A0}₽");
    }

    #[test]
    fn a_row_goes_between_the_others_and_out_again() {
        let mut b = budget();
        ask(&mut b, "write", json!({ "at": "B4", "rows": [["=SUM(B2:B3)"]] })).unwrap();
        ask(&mut b, "sheet", json!({ "action": "add", "name": "Итог" })).unwrap();
        ask(&mut b, "write", json!({ "at": "A1", "rows": [["=Sheet1!B4"]] })).unwrap();
        let turn = Turn::begin(&mut b);
        let args = |mut v: Json, b: &Book| {
            v.as_object_mut().unwrap().push(("version".to_owned(), version(b).into()));
            v
        };
        let a = args(json!({ "place": "3:4", "sheet": "Sheet1" }), &b);
        let answer = turn.run(&mut b, "insert", &a).unwrap();
        assert_eq!((answer.get("used").unwrap(), answer.get("errors").unwrap()), (&json!("A1:B6"), &json!({})));
        let a = args(json!({ "at": "A3", "rows": [["Glue", 30]], "sheet": "Sheet1" }), &b);
        turn.run(&mut b, "write", &a).unwrap();
        let sheet = &b.sheet;
        assert_eq!((sheet.pages()[0].input(Pos::new(5, 1)), sheet.pages()[0].display(Pos::new(5, 1))), ("=SUM(B2:B5)", "150".into()));
        assert_eq!((sheet.pages()[1].input(Pos::new(0, 0)), shown(&b, "A1")), ("=Sheet1!B6", "150".into()));
        turn.finish(&mut b);
        assert!(b.sheet.undo());
        assert_eq!(b.sheet.pages()[0].input(Pos::new(3, 1)), "=SUM(B2:B3)");
        let answer = ask(&mut b, "remove", json!({ "place": "B:B", "sheet": "Sheet1" })).unwrap();
        assert_eq!(answer.get("used").unwrap(), &json!("A1:A3"));
        assert_eq!(shown(&b, "A1"), "#REF!");
        for bad in ["B2:C3", "A:ZZ", "5"] {
            assert!(ask(&mut b, "insert", json!({ "place": bad })).is_err(), "{bad}");
        }
    }

    #[test]
    fn reading_tells_the_input_from_what_is_shown() {
        let mut b = budget();
        ask(&mut b, "write", json!({ "at": "B5", "rows": [["=SUM(B2:B3)"]] })).unwrap();
        let read = ask(&mut b, "read", json!({ "range": "2:5" })).unwrap();
        assert_eq!(read.get("used").unwrap(), &json!("A1:B5"));
        let cells = read.get("cells").unwrap();
        assert_eq!(cells.get("A2").unwrap(), &json!("Paper"));
        b.sheet.restyle(Range::new(Pos::new(0, 0), Pos::new(0, 0)), |st| (st.bold, st.fill) = (true, Some(0xE3F1E7)));
        let head = ask(&mut b, "read", json!({ "range": "A1" })).unwrap();
        let head = head.get("cells").unwrap().get("A1").unwrap();
        assert_eq!((head.get("bold"), head.get("fill").and_then(Json::as_str)), (Some(&true.into()), Some("#e3f1e7")));
        assert_eq!(cells.get("B3").unwrap(), &json!({ "input": "$20", "shown": "$20.00", "format": "currency" }));
        assert_eq!(cells.get("B5").unwrap().get("shown").unwrap(), &json!("120"));
        assert!(cells.get("A1").is_none());
        let found = ask(&mut b, "find", json!({ "text": "sum(" })).unwrap();
        assert!(found.get("cells").unwrap().get("B5").is_some());
    }

    #[test]
    fn cell_styles_and_row_heights_can_be_read_reset_and_undone() {
        let mut b = budget();
        ask(&mut b, "format", json!({
            "range": "B2:C3", "height": 48, "wrap": true, "valign": "middle", "alert": "over-one",
            "borders": "outer", "line": "double", "border_color": "#C0FFEE"
        })).unwrap();
        let read = ask(&mut b, "read", json!({ "range": "A1:C4" })).unwrap();
        let cells = read.get("cells").unwrap();
        let b2 = cells.get("B2").unwrap();
        assert_eq!(b2.get("borders"), Some(&json!(["double-c0ffee", null, null, "double-c0ffee"])));
        assert_eq!(b2.get("wrap"), Some(&true.into()));
        assert_eq!(b2.get("valign"), Some(&json!("middle")));
        assert_eq!(b2.get("alert"), Some(&json!("over-one")));
        assert_eq!(cells.get("C3").unwrap().get("borders"), Some(&json!([null, "double-c0ffee", "double-c0ffee", null])));
        assert_eq!(read.get("layout").unwrap().get("heights").unwrap().get("2:3").unwrap().as_f64(), Some(48.0));
        assert!(b.sheet.undo());
        assert!(b.sheet.layout().heights.is_empty());
        assert_eq!(b.sheet.style(Pos::new(1, 1)), Style::default());
        assert!(!b.sheet.undo());
        assert!(b.sheet.redo());
        ask(&mut b, "format", json!({ "range": "B2:C3", "height": 0, "wrap": false, "valign": "auto", "alert": "none", "borders": "none" })).unwrap();
        let read = ask(&mut b, "read", json!({ "range": "B2:C3" })).unwrap();
        assert!(read.get("layout").is_none());
        assert_eq!(read.get("cells").unwrap().get("B2"), Some(&json!("100")));
        assert!(read.get("cells").unwrap().get("C3").is_none());
        assert_eq!(shown(&b, "B3"), "$20.00");
    }

    #[test]
    fn merging_and_writing_never_lose_or_hide_values() {
        let mut b = budget();
        let was = version(&b);
        assert!(ask(&mut b, "format", json!({ "range": "A1:B1", "merge": true, "bold": true, "height": 60 })).unwrap_err().contains("B1"));
        assert_eq!(version(&b), was);
        assert_eq!((shown(&b, "A1"), shown(&b, "B1")), ("Item".into(), "Net".into()));
        ask(&mut b, "format", json!({ "range": "B1:D1", "merge": true })).unwrap();
        let read = ask(&mut b, "read", json!({ "range": "C1" })).unwrap();
        assert_eq!(read.get("layout").unwrap().get("merges"), Some(&json!(["B1:D1"])));
        let was = version(&b);
        assert!(ask(&mut b, "format", json!({ "range": "C1:E1", "merge": true })).is_err());
        assert!(ask(&mut b, "write", json!({ "at": "B1", "rows": [["new", "lost"]] })).is_err());
        assert!(ask(&mut b, "fill", json!({ "from": "A1", "to": "A1:C1" })).is_err());
        assert_eq!(version(&b), was);
        assert_eq!(shown(&b, "B1"), "Net");
        ask(&mut b, "format", json!({ "range": "C1", "merge": false })).unwrap();
        assert!(b.sheet.layout().merges.is_empty());
        ask(&mut b, "write", json!({ "at": "C1", "rows": [["ok"]] })).unwrap();
        assert_eq!(shown(&b, "C1"), "ok");
    }

    #[test]
    fn sorting_a_named_sheet_reports_moved_addresses_and_formula_errors() {
        let mut b = budget();
        ask(&mut b, "write", json!({ "at": "B4", "rows": [["=SUM(B2:B3)"]] })).unwrap();
        ask(&mut b, "write", json!({ "at": "C2", "rows": [["=1/0"]] })).unwrap();
        ask(&mut b, "sheet", json!({ "action": "add", "name": "Other" })).unwrap();
        let answer = ask(&mut b, "sheet", json!({ "name": "Sheet1", "action": "sort", "column": "b", "range": "A2" })).unwrap();
        assert_eq!(answer.get("used"), Some(&json!("A1:C4")));
        assert_eq!(answer.get("errors"), Some(&json!({ "C3": "#DIV/0!" })));
        assert_eq!(b.sheet.here(), 1);
        let page = &b.sheet.pages()[0];
        assert_eq!(page.input(Pos::new(1, 0)), "Ink");
        assert_eq!(page.display(Pos::new(3, 1)), "120");
        ask(&mut b, "sheet", json!({ "name": "Sheet1", "action": "sort", "column": "B", "range": "A1:C4", "descending": true })).unwrap();
        assert_eq!(b.sheet.pages()[0].input(Pos::new(1, 0)), "Paper");
    }

    #[test]
    fn freezing_and_filtering_keep_the_hidden_values_and_undo_together() {
        let mut b = budget();
        let turn = Turn::begin(&mut b);
        ask(&mut b, "sheet", json!({ "name": "Sheet1", "action": "freeze", "rows": 1, "columns": 2 })).unwrap();
        ask(&mut b, "sheet", json!({ "name": "Sheet1", "action": "freeze", "columns": 0 })).unwrap();
        let filtered = ask(&mut b, "sheet", json!({ "name": "Sheet1", "action": "filter", "range": "A1:B4", "column": "B", "keep": "$20.00" })).unwrap();
        assert!(filtered.get("used").is_none());
        assert!(turn.finish(&mut b), "изменение только вида листа тоже считается правкой");
        let read = ask(&mut b, "read", json!({})).unwrap();
        let layout = read.get("layout").unwrap();
        assert_eq!(layout.get("frozen"), Some(&json!({ "rows": 1, "columns": 0 })));
        assert_eq!(layout.get("hidden"), Some(&json!(["2:2", "4:4"])));
        assert_eq!(read.get("cells").unwrap().get("A2"), Some(&json!("Paper")));
        assert!(b.sheet.undo());
        assert_eq!(b.sheet.layout(), &Default::default());
        assert!(b.sheet.redo());
        ask(&mut b, "sheet", json!({ "name": "Sheet1", "action": "filter", "range": "A1:B4", "column": "A", "keep": "" })).unwrap();
        let read = ask(&mut b, "read", json!({})).unwrap();
        assert_eq!(read.get("layout").unwrap().get("hidden"), Some(&json!(["2:3"])));
        ask(&mut b, "sheet", json!({ "name": "Sheet1", "action": "unfilter" })).unwrap();
        assert!(b.sheet.layout().hidden.is_empty());
    }

    #[test]
    fn large_sheets_are_read_in_parts() {
        let mut b = Book::default();
        b.sheet.set_many((0..MOST).map(|r| (Pos::new(r, 0), "x".to_owned())));
        b.sheet.set_many((0..MOST + 10).map(|r| (Pos::new(r, 1), "1".to_owned())));
        let first = ask(&mut b, "read", json!({})).unwrap();
        let next = first.get("next").unwrap().as_i64().unwrap();
        assert_eq!(next as usize, MOST / 2 + 1);
        let rest = ask(&mut b, "read", json!({ "range": format!("{}:{ROWS}", MOST) })).unwrap();
        assert!(rest.get("next").is_none() && rest.get("cells").unwrap().get("B2010").is_some());
    }

    #[test]
    fn mistakes_are_explained_and_change_nothing() {
        let mut b = budget();
        let was = version(&b);
        for (name, args, want) in [
            ("write", json!({ "at": "ZZ1", "rows": [["a", "b"]] }), "does not fit"),
            ("write", json!({ "at": "A0", "rows": [["a"]] }), "one cell"),
            ("write", json!({ "at": "A1", "rows": [] }), "from 1 to"),
            ("write", json!({ "at": "A1", "rows": ["a"] }), "array of rows"),
            ("clear", json!({ "range": "ABC" }), "not a range"),
            ("clear", json!({ "range": "A1:A99999" }), "not a range"),
            ("format", json!({ "range": "A1", "number": "roman" }), "no number format"),
            ("format", json!({ "range": "A1", "color": "red" }), "#rrggbb"),
            ("format", json!({ "range": "A1", "align": "up" }), "one of left"),
            ("format", json!({ "range": "A1", "height": 601, "wrap": true }), "height"),
            ("format", json!({ "range": "A1", "line": "double" }), "borders"),
            ("format", json!({ "range": "A1", "border_color": "red", "borders": "all" }), "#rrggbb"),
            ("sheet", json!({ "name": "Sheet1", "action": "freeze", "rows": 10000 }), "unfrozen"),
            ("sheet", json!({ "name": "Sheet1", "action": "freeze" }), "freeze"),
            ("sheet", json!({ "name": "Sheet1", "action": "filter", "range": "A1:B4", "column": "B" }), "keep"),
            ("sheet", json!({ "name": "Sheet1", "action": "sort", "range": "A1:B4", "column": "C" }), "inside"),
            ("sheet", json!({ "name": "Sheet1", "action": "sort", "range": "A1:B4", "column": "B1" }), "column letter"),
            ("sheet", json!({ "name": "Sheet1", "action": "remove", "range": "A1:B4" }), "arguments"),
            ("fill", json!({ "from": "A1", "to": "B2:B3" }), "include it"),
            ("drop", json!({}), "no command"),
        ] {
            let why = ask(&mut b, name, args).unwrap_err();
            assert!(why.contains(want), "{name}: {why}");
        }
        assert_eq!(version(&b), was);
        let answer = ask(&mut b, "write", json!({ "at": "D1", "rows": [["=NOPE(1)", "=1/0", "'=x"]] })).unwrap();
        let errors = answer.get("errors").unwrap();
        assert_eq!((errors.get("D1").unwrap(), errors.get("E1").unwrap(), errors.get("F1")), (&json!("#NAME?"), &json!("#DIV/0!"), None));
    }

    #[test]
    fn steps_of_a_person_are_never_joined() {
        let mut b = budget();
        for i in 0..150 {
            b.sheet.set(Pos::new(10, 0), i.to_string());
        }
        let turn = Turn::begin(&mut b);
        ask(&mut b, "write", json!({ "at": "A11", "rows": [["a"]] })).unwrap();
        ask(&mut b, "write", json!({ "at": "A11", "rows": [["b"]] })).unwrap();
        turn.finish(&mut b);
        b.sheet.undo();
        assert_eq!(shown(&b, "A11"), "149");
        b.sheet.undo();
        assert_eq!(shown(&b, "A11"), "148");
        // Ответ без правок ничего не склеивает.
        let turn = Turn::begin(&mut b);
        b.sheet.undo();
        turn.finish(&mut b);
        assert_eq!(shown(&b, "A11"), "147");
    }

    #[test]
    fn changed_cells_are_lit_until_the_next_edit() {
        let mut b = budget();
        let turn = Turn::begin(&mut b);
        let now = version(&b);
        turn.run(&mut b, "write", &json!({ "at": "F9", "rows": [["1", "2"]], "version": now })).unwrap();
        let now = version(&b);
        turn.run(&mut b, "clear", &json!({ "range": "F9", "version": now })).unwrap();
        assert_eq!(shelf::commands::lit(&b), [(1, Pos::new(8, 6))]);
        assert!(turn.finish(&mut b));
        assert_eq!(shelf::commands::lit(&b), [(1, Pos::new(8, 6))]);
        b.sheet.set(Pos::new(0, 0), "x");
        assert!(shelf::commands::lit(&b).is_empty());
        let turn = Turn::begin(&mut b);
        assert!(!turn.finish(&mut b));
    }

    #[test]
    fn sheets_are_listed_changed_and_reached_from_each_other() {
        let mut b = Book::default();
        ask(&mut b, "write", json!({ "at": "A1", "rows": [["5"], ["7"]] })).unwrap();
        let list = ask(&mut b, "sheet", json!({ "action": "add", "name": "Итоги 2027" })).unwrap();
        assert_eq!(list.get("sheets").unwrap().to_string(), r#"["Sheet1","Итоги 2027"]"#);
        ask(&mut b, "write", json!({ "at": "B1", "rows": [["=SUM(Sheet1!A1:A2)"]], "sheet": "итоги 2027" })).unwrap();
        ask(&mut b, "sheet", json!({ "action": "rename", "name": "Sheet1", "to": "Расходы" })).unwrap();
        let got = ask(&mut b, "read", json!({ "sheet": "Итоги 2027" })).unwrap().to_string();
        assert!(got.contains("=SUM(Расходы!A1:A2)") && got.contains("\"12\"") && got.contains(r#""sheets":["Расходы","Итоги 2027"]"#), "{got}");
        assert!(ask(&mut b, "find", json!({ "text": "7" })).unwrap().to_string().contains("Расходы!A2"));
        assert!(ask(&mut b, "read", json!({ "sheet": "Нет" })).unwrap_err().contains("“Расходы”"));
        assert!(ask(&mut b, "sheet", json!({ "action": "add", "name": "расходы" })).is_err());
        ask(&mut b, "sheet", json!({ "action": "remove", "name": "Расходы" })).unwrap();
        assert!(ask(&mut b, "sheet", json!({ "action": "remove", "name": "Итоги 2027" })).unwrap_err().contains("only sheet"));
        assert_eq!(b.sheet.display(Pos::new(0, 1)), "#REF!");
    }
}
