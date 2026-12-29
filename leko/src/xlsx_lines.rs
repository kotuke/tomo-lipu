//! Вставка и удаление строк и столбцов в самом файле Excel.
//!
//! Новое содержимое ячеек впишет обычная правка. Здесь сдвигается то, что иначе
//! осталось бы на прежних местах: рамки, высота строк, объединения, правила, примечания, графики,
//! имена, формулы скрытых листов.

use super::*;
use crate::lines::{Axis, Op, reline};

/// Последняя строка и последний столбец листа Excel.
const MOST: Pos = Pos { row: 1_048_575, col: 16_383 };
const LOST: &str = "#REF!";

/// Элементы, которые исчезают вместе со своими ячейками.
const TIED: [&str; 10] = [
    "mergeCell",
    "hyperlink",
    "dataValidation",
    "conditionalFormatting",
    "protectedRange",
    "ignoredError",
    "comment",
    "threadedComment",
    "sparkline",
    "cellWatch",
];
/// Их перечни: пустыми они не бывают.
const GROUPS: [&str; 9] = [
    "mergeCells",
    "hyperlinks",
    "dataValidations",
    "conditionalFormattings",
    "protectedRanges",
    "ignoredErrors",
    "sparklines",
    "sparklineGroup",
    "cellWatches",
];

struct Shift<'a> {
    /// Имя листа строчными буквами.
    sheet: &'a str,
    op: Op,
    /// Ссылка без имени листа относится к нему же.
    here: bool,
    /// В книгах Calc даже первый xf может задавать выравнивание, рамки или шрифт.
    styled_zero: bool,
}

impl Shift<'_> {
    fn formula(&self, src: &str) -> String {
        reline(src, self.sheet, self.here, self.op, MOST)
    }

    /// Области через пробел. Пусто, если не осталось ни одной.
    fn areas(&self, list: &str) -> String {
        let moved = |a: &str| reline(a, self.sheet, true, self.op, MOST);
        list.split_whitespace().map(moved).filter(|a| a != LOST).collect::<Vec<_>>().join(" ")
    }

    fn own_areas(n: &Node) -> Option<String> {
        let inside = || n.nodes().find(|c| c.name == "sqref").map(Node::text);
        n.attr("sqref").or(n.attr("ref")).or(n.attr("r")).map(ToOwned::to_owned).or_else(inside)
    }

    fn is_gone(&self, n: &Node) -> bool {
        if TIED.contains(&n.name.as_str()) {
            let Some(areas) = Self::own_areas(n) else { return false };
            let left = self.areas(&areas);
            // Объединение, от которого осталась одна ячейка, Excel счёл бы ошибкой.
            let single = left.split_once(':').is_none_or(|(a, b)| a == b);
            return left.is_empty() || n.name == "mergeCell" && single;
        }
        GROUPS.contains(&n.name.as_str()) && n.nodes().next().is_some() && n.nodes().all(|c| self.is_gone(c))
    }

    /// Всё, кроме самих ячеек: области, формулы, примечания.
    fn walk(&self, n: &Node, xml: &str, e: &mut Splices) {
        if self.here && self.is_gone(n) {
            return e.replace(n.range.clone(), "");
        }
        let mut set: Vec<(&str, Option<String>)> = Vec::new();
        if self.here {
            for key in ["ref", "sqref", "topLeftCell", "activeCell"] {
                if let Some(old) = n.attr(key) {
                    let new = self.areas(old);
                    if new != old {
                        // Курсор и прокрутка на удалённом месте возвращаются к началу листа.
                        set.push((key, if new.is_empty() { (key != "topLeftCell").then(|| "A1".into()) } else { Some(new) }));
                    }
                }
            }
            if GROUPS.contains(&n.name.as_str()) && n.attr("count").is_some() {
                let left = n.nodes().filter(|c| !self.is_gone(c)).count();
                set.push(("count", Some(left.to_string())));
            }
            // Разрывы страниц: номер строки, после которой он стоит.
            let breaks = if self.op.axis == Axis::Rows { "rowBreaks" } else { "colBreaks" };
            if n.name == breaks {
                for b in n.nodes() {
                    match b.attr_as::<usize>("id").and_then(|i| self.op.moved(i)) {
                        Some(i) => {
                            let tag = b.range.start..b.inner.start;
                            e.replace(tag.clone(), retag(&xml[tag], &[("id", Some(&i.to_string()))]));
                        }
                        None => e.replace(b.range.clone(), ""),
                    }
                }
            }
        }
        if !set.is_empty() {
            let tag = n.range.start..n.inner.start;
            let set: Vec<(&str, Option<&str>)> = set.iter().map(|(k, v)| (*k, v.as_deref())).collect();
            e.replace(tag.clone(), retag(&xml[tag], &set));
        }
        if n.nodes().next().is_none() {
            let old = n.text();
            let new = match n.name.as_str() {
                "sqref" if self.here => self.areas(&old),
                name if FORMULAS.contains(&name) => self.formula(&old),
                _ => return,
            };
            if new != old {
                e.replace(n.inner.clone(), esc(&new));
            }
            return;
        }
        n.nodes().filter(|c| c.name != "sheetData").for_each(|c| self.walk(c, xml, e));
    }

    /// Ячейки листа. Общие формулы становятся собственными: после сдвига у каждой свои ссылки.
    fn cells(&self, root: &Node, xml: &str, like: usize, e: &mut Splices) -> Result<(), String> {
        let rows = rows(root);
        let mut shared: HashMap<&str, (Pos, String)> = HashMap::new();
        for (p, f) in rows.iter().flat_map(|r| &r.cells).filter_map(|(p, c)| Some((*p, c.child("f")?))) {
            if let Some(id) = f.attr("si").filter(|_| f.attr("t") == Some("shared") && !f.text().is_empty()) {
                shared.insert(id, (p, f.text()));
            }
        }
        let open = |n: &Node| n.range.start..n.inner.start;
        for r in &rows {
            let line = if self.here && self.op.axis == Axis::Rows { self.op.moved(r.number.saturating_sub(1)) } else { Some(r.number.saturating_sub(1)) };
            let Some(line) = line else {
                self.check_arrays(r)?;
                e.replace(r.node.range.clone(), "");
                continue;
            };
            if self.here {
                let set = [("r", Some((line + 1).to_string())), ("spans", None)];
                let set: Vec<(&str, Option<&str>)> = set.iter().map(|(k, v)| (*k, v.as_deref())).collect();
                e.replace(open(r.node), retag(&xml[open(r.node)], &set));
            }
            for (p, c) in &r.cells {
                let to = if self.here { self.op.pos(*p) } else { Some(*p) };
                let Some(to) = to else {
                    self.check_array(c)?;
                    e.replace(c.range.clone(), "");
                    continue;
                };
                if self.here {
                    e.replace(open(c), retag(&xml[open(c)], &[("r", Some(&cell_name(to)))]));
                }
                let Some(f) = c.child("f") else { continue };
                match f.attr("t") {
                    Some("shared") => {
                        let from = f.attr("si").and_then(|id| shared.get(id)).ok_or_else(unknown)?;
                        let own = slide(&from.1, p.row as isize - from.0.row as isize, p.col as isize - from.0.col as isize);
                        let own = self.formula(&own.ok_or_else(unknown)?);
                        e.replace(f.range.clone(), format!("<f>{}</f>", esc(&own)));
                    }
                    Some("dataTable") if self.here => return Err(stuck()),
                    kind => {
                        if kind == Some("array") && self.here {
                            let area = f.attr("ref").unwrap_or_default();
                            let moved = self.areas(area);
                            // Массив считается одной формулой: раздвинуть его нельзя.
                            if size(&moved) != size(area) {
                                return Err(stuck());
                            }
                            e.replace(open(f), retag(&xml[open(f)], &[("ref", Some(&moved))]));
                        }
                        let (old, new) = (f.text(), self.formula(&f.text()));
                        if old != new {
                            e.replace(f.inner.clone(), esc(&new));
                        }
                    }
                }
            }
        }
        if self.here && self.op.insert {
            self.blanks(root, &rows, like, e)?;
        }
        Ok(())
    }

    fn check_arrays(&self, r: &Row) -> Result<(), String> {
        r.cells.iter().try_for_each(|(_, c)| self.check_array(c))
    }

    /// Удалить можно только массив целиком.
    fn check_array(&self, c: &Node) -> Result<(), String> {
        let area = c.child("f").filter(|f| matches!(f.attr("t"), Some("array" | "dataTable"))).and_then(|f| f.attr("ref"));
        if area.is_some_and(|a| !self.areas(a).is_empty()) { Err(stuck()) } else { Ok(()) }
    }

    /// Новые строки и столбцы: пустые ячейки с рамками и шрифтом соседа `like`.
    fn blanks(&self, root: &Node, rows: &[Row], like: usize, e: &mut Splices) -> Result<(), String> {
        let Op { axis, at, count, .. } = self.op;
        let blank = |p: Pos, c: &Node| {
            let style = c.attr("s").filter(|s| *s != "0" || self.styled_zero);
            style.map_or(String::new(), |s| format!(r#"<c r="{}" s="{s}"/>"#, cell_name(p)))
        };
        if axis == Axis::Cols {
            for r in rows {
                let line = r.number.saturating_sub(1);
                let Some((_, c)) = r.cells.iter().find(|(p, _)| p.col == like) else { continue };
                let new: String = (at..at + count).map(|i| blank(Pos::new(line, i), c)).collect();
                let next = r.cells.iter().find(|(p, _)| p.col >= at).map_or(r.node.inner.end, |(_, c)| c.range.start);
                e.insert(next, new);
            }
            return Ok(());
        }
        let Some(model) = rows.iter().find(|r| r.number == like + 1) else { return Ok(()) };
        let mut new = String::new();
        for i in at..at + count {
            let cells: String = model.cells.iter().map(|(p, c)| blank(Pos::new(i, p.col), c)).collect();
            let own = model.node.attr("s").filter(|_| is_on(model.node, "customFormat"));
            let own = own.map_or(String::new(), |s| format!(r#" s="{s}" customFormat="1""#));
            if !(cells.is_empty() && own.is_empty()) {
                let _ = write!(new, r#"<row r="{}"{own}>{cells}</row>"#, i + 1);
            }
        }
        let data = root.child("sheetData").ok_or_else(unknown)?;
        match rows.iter().find(|r| r.number > at) {
            Some(next) => e.insert(next.node.range.start, new),
            None => e.insert(data.inner.end, new),
        }
        Ok(())
    }

    /// Ширины столбцов записаны отрезками. Вставленное внутрь отрезка его растягивает.
    fn columns(&self, root: &Node, xml: &str, like: usize, e: &mut Splices) {
        let Some(cols) = root.child("cols").filter(|_| self.op.axis == Axis::Cols) else { return };
        let mut out = String::new();
        let new = self.op.at..self.op.at + self.op.count;
        for c in cols.all("col") {
            let (Some(min), Some(max)) = (c.attr_as::<usize>("min"), c.attr_as::<usize>("max")) else { continue };
            let (min, max) = (min.max(1) - 1, max.max(1) - 1);
            let Some((a, b)) = self.op.span(min, max, MOST.col) else { continue };
            // Сосед отдаёт свою ширину и тем, кто встал рядом с его отрезком.
            let ours = self.op.insert && (min..=max).contains(&like);
            let (a, b) = if ours { (a.min(new.start), b.max(new.end - 1)) } else { (a, b) };
            out += &retag(&xml[c.range.start..c.inner.start], &[("min", Some(&(a + 1).to_string())), ("max", Some(&(b + 1).to_string()))]);
            out += &xml[c.inner.start..c.range.end];
        }
        if out.is_empty() {
            e.replace(cols.range.clone(), "");
        } else {
            e.replace(cols.inner.clone(), out);
        }
    }
}

fn stuck() -> String {
    tr!("An array formula or a data table is in the way. Rows and columns can’t be inserted or deleted inside it.").to_owned()
}

/// Адрес ячейки: столбцов в Excel больше, чем букв.
fn cell_name(p: Pos) -> String {
    let mut c = p.col;
    let mut name = String::new();
    loop {
        name.insert(0, char::from(b'A' + (c % 26) as u8));
        if c < 26 {
            return format!("{name}{}", p.row + 1);
        }
        c = c / 26 - 1;
    }
}

/// Сколько в области строк и столбцов.
fn size(area: &str) -> Option<(usize, usize)> {
    let (a, b) = area.split_once(':').unwrap_or((area, area));
    let (a, b) = (address(a)?, address(b)?);
    Some((b.row.checked_sub(a.row)?, b.col.checked_sub(a.col)?))
}

/// Вносит в файл вставки и удаления одного листа. `now` подсказывает, у какого соседа новые строки взяли
/// оформление.
pub fn apply(bytes: Vec<u8>, now: &Page, was: &Page, ops: &[Op], old_palette: bool) -> Result<Vec<u8>, String> {
    // В цепочке сдвигов сосед определяется уже на промежуточном листе, а старые цвета
    // известны лишь для исходного: не заменяем их ошибочно явными RGB.
    if old_palette && !was.old_colors.is_empty() && ops.len() > 1 && ops.iter().any(|op| op.insert) {
        return Err(unknown());
    }
    let mut bytes = bytes;
    for op in ops {
        let mut file = Opened::new(bytes)?;
        let like = neighbour(now, was, *op, old_palette);
        let changes = one(&mut file, was, *op, like)?;
        let done = file.pkg.rebuild(changes)?;
        // Порядок расчёта и просьба о пересчёте лежат в уже изменённых частях.
        let mut file = Opened::new(done)?;
        let mut changes = Changes::new();
        recalculate(&mut file, true, &mut changes)?;
        bytes = file.pkg.rebuild(changes)?;
    }
    Ok(bytes)
}

/// Сосед, на которого похожи новые строки: тот, что выше, или тот, что ниже.
fn neighbour(now: &Page, was: &Page, op: Op, old_palette: bool) -> usize {
    let above = op.at.checked_sub(1);
    let before = |p| {
        let mut style = look(was, p);
        if old_palette && let Some(old) = was.old_colors.get(&p) {
            (style.fill, style.color, style.borders) = (old.fill, old.color, old.borders);
        }
        style
    };
    let score = |i: usize| {
        let other = if op.axis == Axis::Rows { COLS } else { ROWS };
        // Дальше занятой области сравнивать нечего.
        let last = was.last_used();
        let other = other.min(if op.axis == Axis::Rows { last.col } else { last.row } + 1);
        let at = |i: usize, j: usize| if op.axis == Axis::Rows { Pos::new(i, j) } else { Pos::new(j, i) };
        (0..other).filter(|j| look(now, at(op.at, *j)) == before(at(i, *j))).count()
    };
    match above {
        Some(a) if score(a) >= score(op.at) => a,
        _ => op.at,
    }
}

fn one(file: &mut Opened, was: &Page, op: Op, like: usize) -> Result<Changes, String> {
    let at = file.sheets(&mut Losses::default()).into_iter().find(|s| s.id == was.id).ok_or_else(unknown)?;
    let name = at.name.to_lowercase();
    let styled_zero = file.cx.styles.cells.first().is_some_and(|(style, _)| *style != Style::default());
    let shift = |here: bool| Shift { sheet: &name, op, here, styled_zero };
    let mut changes = Changes::new();
    let rels = file.pkg.rels(&at.path)?;
    let own = |kind: &str| rels.iter().filter(|r| r.kind == kind && !r.external).map(|r| r.target.clone()).collect::<Vec<_>>();
    let tables = own("table");
    for path in file.pkg.paths() {
        let folder = path.strip_prefix("xl/").and_then(|p| p.split('/').next()).unwrap_or_default().to_owned();
        let ours = ["worksheets", "charts", "chartsheets", "drawings", "pivotCache", "tables"].contains(&folder.as_str());
        if !(ours && path.ends_with(".xml") && !path.contains("/_rels/")) {
            continue;
        }
        let Some(xml) = file.pkg.text(&path)? else { continue };
        let root = parse(&xml)?;
        let mut e = Splices::default();
        if path == at.path {
            if !xml[root.range.clone()].starts_with("<worksheet") {
                return Err(unknown());
            }
            if root.child("sheetProtection").is_some_and(|p| is_on(p, "sheet")) {
                return Err(tr!("The sheet is protected from changes in Excel.").into());
            }
            let s = shift(true);
            s.cells(&root, &xml, like, &mut e)?;
            s.columns(&root, &xml, like, &mut e);
            root.nodes().filter(|c| !matches!(c.name.as_str(), "sheetData" | "cols" | "dimension")).for_each(|c| s.walk(c, &xml, &mut e));
            if let Some(d) = root.child("dimension") {
                e.replace(d.range.clone(), "");
            }
        } else if folder == "worksheets" {
            let s = shift(false);
            // Чужой лист трогаем, только если он смотрит сюда: иначе общие формулы делить незачем.
            let lower = xml.to_lowercase();
            if lower.contains(&esc(&name)) || lower.contains(&esc(&name.replace('\'', "''"))) {
                s.cells(&root, &xml, like, &mut e)?;
                root.nodes().filter(|c| c.name != "sheetData").for_each(|c| s.walk(c, &xml, &mut e));
            }
        } else if tables.contains(&path) {
            table(&root, op)?;
            shift(true).walk(&root, &xml, &mut e);
        } else {
            source(&root, &xml, &shift(false), &mut e);
            shift(false).walk(&root, &xml, &mut e);
        }
        if !e.is_empty() {
            let text = e.apply(&xml)?;
            parse(&text)?;
            changes.insert(path, Some(text));
        }
    }
    let main = file.main.clone();
    let xml = file.pkg.text(&main)?.ok_or_else(unknown)?;
    let mut e = Splices::default();
    shift(false).walk(&parse(&xml)?, &xml, &mut e);
    if !e.is_empty() {
        changes.insert(main, Some(e.apply(&xml)?));
    }
    for path in own("pivotTable") {
        let xml = file.pkg.text(&path)?.ok_or_else(unknown)?;
        let root = parse(&xml)?;
        let area = root.child("location").and_then(|l| l.attr("ref")).unwrap_or_default();
        if size(&shift(true).areas(area)) != size(area) {
            return Err(tr!("A pivot table is in the way. Rows and columns can’t be inserted or deleted inside it.").into());
        }
        let mut e = Splices::default();
        root.nodes().filter(|n| n.name == "location").for_each(|n| shift(true).walk(n, &xml, &mut e));
        if !e.is_empty() {
            changes.insert(path, Some(e.apply(&xml)?));
        }
    }
    for path in own("drawing") {
        let xml = match changes.get(&path) {
            Some(Some(xml)) => xml.clone(),
            _ => file.pkg.text(&path)?.ok_or_else(unknown)?,
        };
        let mut e = Splices::default();
        parse(&xml)?.nodes().for_each(|a| anchor(a, op, &mut e));
        if !e.is_empty() {
            changes.insert(path, Some(e.apply(&xml)?));
        }
    }
    for path in own("comments").into_iter().chain(own("threadedComment")) {
        let xml = file.pkg.text(&path)?.ok_or_else(unknown)?;
        let mut e = Splices::default();
        shift(true).walk(&parse(&xml)?, &xml, &mut e);
        if !e.is_empty() {
            changes.insert(path, Some(e.apply(&xml)?));
        }
    }
    for path in own("vmlDrawing") {
        // Старые программы пишут сюда перенос строки незакрытым, и Excel такое читает.
        let xml = file.pkg.text(&path)?.ok_or_else(unknown)?.replace("<br>", "<br/>");
        let mut e = Splices::default();
        parse(&xml)?.nodes().filter(|n| n.name == "shape").for_each(|s| balloon(s, op, &mut e));
        if !e.is_empty() {
            changes.insert(path, Some(e.apply(&xml)?));
        }
    }
    Ok(changes)
}

/// Умная таблица растягивается строками, но её столбцы описаны поимённо, а без шапки её не бывает.
fn table(root: &Node, op: Op) -> Result<(), String> {
    let area = root.attr("ref").unwrap_or_default();
    let (a, b) = area.split_once(':').unwrap_or((area, area));
    let (Some(a), Some(b)) = (address(a), address(b)) else { return Err(unknown()) };
    let (lo, hi) = (op.axis.of(a), op.axis.of(b));
    let last = op.at + op.count - 1;
    let fine = match (op.axis, op.insert) {
        (Axis::Cols, true) => op.at <= lo || op.at > hi,
        (Axis::Cols, false) => last < lo || op.at > hi,
        (Axis::Rows, true) => true,
        (Axis::Rows, false) => {
            let head = root.attr_as::<usize>("headerRowCount").unwrap_or(1);
            let foot = root.attr_as::<usize>("totalsRowCount").unwrap_or(0);
            // Хотя бы одна строка данных остаётся.
            let body = lo + head..=hi - foot.min(hi);
            let cut = body.clone().filter(|i| (op.at..=last).contains(i)).count();
            let inside = last < lo || op.at > hi || body.contains(&op.at) && body.contains(&last);
            inside && cut < body.count()
        }
    };
    if fine { Ok(()) } else { Err(tr!("An Excel table is in the way: its columns and header can only be changed in Excel.").into()) }
}

/// Исходные данные сводной таблицы.
fn source(root: &Node, xml: &str, s: &Shift, e: &mut Splices) {
    let Some(n) = root.find(&["cacheSource", "worksheetSource"]) else { return };
    if n.attr("sheet").is_some_and(|x| x.to_lowercase() == s.sheet)
        && let Some(old) = n.attr("ref")
    {
        let new = s.areas(old);
        if !new.is_empty() && new != old {
            let tag = n.range.start..n.inner.start;
            e.replace(tag.clone(), retag(&xml[tag], &[("ref", Some(&new))]));
        }
    }
}

/// Рисунок или график держится за ячейки своими углами.
fn anchor(a: &Node, op: Op, e: &mut Splices) {
    if a.attr("editAs") == Some("absolute") {
        return;
    }
    if matches!(a.name.as_str(), "AlternateContent" | "Choice" | "Fallback") {
        return a.nodes().for_each(|n| anchor(n, op, e));
    }
    let key = if op.axis == Axis::Rows { "row" } else { "col" };
    let corner = |name: &str| a.child(name).and_then(|c| c.child(key));
    let place = |n: &Node| n.text().trim().parse::<usize>().ok();
    let Some((from, start)) = corner("from").and_then(|n| Some((n, place(n)?))) else { return };
    let begin = op.moved(start).unwrap_or(op.at);
    if begin != start {
        e.replace(from.inner.clone(), begin.to_string());
    }
    if let Some((to, end)) = corner("to").and_then(|n| Some((n, place(n)?))) {
        let new = if a.attr("editAs") == Some("oneCell") {
            // Размер такого рисунка от ячеек не зависит.
            begin + (end - start.min(end))
        } else {
            op.moved(end).unwrap_or(op.at).max(begin)
        };
        if new != end {
            e.replace(to.inner.clone(), new.to_string());
        }
    }
}

/// Окошко примечания: ячейка и место рядом с ней.
fn balloon(shape: &Node, op: Op, e: &mut Splices) {
    let Some(data) = shape.child("ClientData") else { return };
    let key = if op.axis == Axis::Rows { "Row" } else { "Column" };
    if let Some(n) = data.child(key)
        && let Ok(i) = n.text().trim().parse::<usize>()
    {
        match op.moved(i) {
            Some(to) if to != i => e.replace(n.inner.clone(), to.to_string()),
            Some(_) => {}
            None => return e.replace(shape.range.clone(), ""),
        }
    }
    let Some(n) = data.child("Anchor") else { return };
    let mut parts: Vec<String> = n.text().split(',').map(|p| p.trim().to_owned()).collect();
    for i in if op.axis == Axis::Rows { [2, 6] } else { [0, 4] } {
        if let Some(p) = parts.get_mut(i)
            && let Ok(old) = p.parse::<usize>()
        {
            *p = op.moved(old).unwrap_or(op.at).to_string();
        }
    }
    e.replace(n.inner.clone(), parts.join(", "));
}

#[cfg(test)]
#[path = "xlsx_lines_tests.rs"]
mod tests;
