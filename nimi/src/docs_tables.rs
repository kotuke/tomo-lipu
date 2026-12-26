//! Таблицы Google Docs. Обычные правки пишем по ячейкам, меняя только затронутые диапазоны.
//! Строки и столбцы меняем на месте: от пересоздания пропали бы поля и границы чужих ячеек.

use super::*;

fn cell_len(c: &Cell) -> usize {
    // Знак начала ячейки и заключительный перевод строки.
    2 + c.edit.text.encode_utf16().count()
}

pub(super) fn len(t: &Table) -> usize {
    // Начало и конец таблицы, начало каждой строки, затем её ячейки.
    2 + t.rows.len() + t.cells().map(|(_, c)| cell_len(c)).sum::<usize>()
}

fn suggested(v: &Json) -> bool {
    ["suggestedInsertionIds", "suggestedDeletionIds"].iter().any(|k| list(v, k).next().is_some())
}

/// Если в ячейке есть что-то, чего редактор не понимает, вся таблица остаётся защищённой меткой.
pub(super) fn read(t: &Json, length: usize, lists: Option<&Json>, styles: &Styles) -> Option<Table> {
    let count = int(t, "rows").checked_mul(int(t, "columns"))?;
    if suggested(t) || !(1..=table::MOST).contains(&count) {
        return None;
    }
    let widths = list(t, "tableStyle.tableColumnProperties")
        .map(|p| at(p, "width.magnitude").and_then(Json::as_f64).unwrap_or_default() as f32)
        .collect();
    let mut rows = Vec::new();
    let mut lined = false;
    for row in list(t, "tableRows") {
        if suggested(row) {
            return None;
        }
        let mut cells = Vec::new();
        for c in list(row, "tableCells") {
            if suggested(c) {
                return None;
            }
            let mut units = Vec::new();
            for e in list(c, "content") {
                let p = e.get("paragraph")?;
                if p.get("positionedObjectIds").is_some() {
                    return None;
                }
                read_paragraph(p, lists, styles, &mut units);
            }
            if units.is_empty() || units.iter().any(Unit::is_pinned) {
                return None;
            }
            let align = units.last()?.look.align;
            let mut cell = Cell::new(to_text(&tidy(units), styles).edit);
            if cell.edit.text.is_empty() {
                cell.face.align = align;
                if let Some(style) = list(c, "content")
                    .next()
                    .and_then(|e| list(e, "paragraph.elements").next())
                    .and_then(|e| at(e, "textRun.textStyle"))
                {
                    let base = styles.of(cell.edit.blocks()[0]);
                    cell.face.font = font_name(style).filter(|f| !f.eq_ignore_ascii_case(&base.font));
                    cell.face.size = font_size(style).filter(|n| *n != base.size);
                }
            }
            let empty = Json::Null;
            let style = c.get("tableCellStyle").unwrap_or(&empty);
            cell.span = (int(style, "rowSpan").max(1), int(style, "columnSpan").max(1));
            if let Some(rgb) = at(style, "backgroundColor.color.rgbColor") {
                let part = |k: &str| {
                    (rgb.get(k).and_then(Json::as_f64).unwrap_or_default().clamp(0.0, 1.0) * 255.0).round() as u32
                };
                cell.fill = Some(part("red") << 16 | part("green") << 8 | part("blue"));
            }
            lined |= at(style, "borderTop.width.magnitude").and_then(Json::as_f64) != Some(0.0);
            cells.push(cell);
        }
        rows.push(cells);
    }
    let table = Table::checked(widths, rows, lined)?;
    // Нестандартная сетка: нельзя вычислять индексы следующих правок наугад.
    (table.columns() == int(t, "columns") && table.rows.len() == int(t, "rows") && len(&table) == length)
        .then_some(table)
}

fn words_in(c: &Cell) -> Vec<Unit> {
    let mut units = of_edit(&c.edit, None);
    if c.edit.text.is_empty()
        && let Some(end) = units.last_mut()
    {
        end.look.align = c.face.align;
    }
    units
}

pub(super) fn clean(t: &mut Table) {
    for w in &mut t.widths {
        *w = w.max(5.0);
    }
    for c in t.cells_mut() {
        if c.edit.text.chars().any(is_refused) || c.edit.marks().iter().any(|m| m.mark.pill_id().is_some()) {
            let units = repair(&[], &words_in(c));
            c.edit = to_text(&units, &Styles::default()).edit;
        }
    }
}

fn same_shape(a: &Table, b: &Table) -> bool {
    a.rows.len() == b.rows.len()
        && a.columns() == b.columns()
        && a.rows.iter().flatten().zip(b.rows.iter().flatten()).all(|(x, y)| x.span == y.span)
}

fn blank(t: &Table) -> bool {
    t.cells().all(|(_, c)| c.span == (1, 1) && c.edit.text.is_empty())
}

/// Ответ на вставку сетки потерялся. Повторно вставлять такую же таблицу не нужно.
pub(super) fn shell(ours: &Unit, theirs: &Unit) -> bool {
    matches!((&ours.kind,&theirs.kind), (Kind::Table(a),Kind::Table(b))
        if a.rows.len() == b.rows.len() && a.columns() == b.columns() && blank(b))
}

pub(super) fn combine(
    base: &Table,
    ours: Option<&Unit>,
    theirs: Option<&Unit>,
    side: Option<Side>,
) -> Result<Option<Unit>, Vec<String>> {
    let value = |t: Table| Some(Unit::new(Kind::Table(Box::new(t))));
    let unchanged = |u: Option<&Unit>| matches!(u.map(|u| &u.kind), Some(Kind::Table(t)) if **t == *base);
    if unchanged(ours) || ours == theirs {
        return Ok(theirs.cloned());
    }
    if unchanged(theirs) {
        return Ok(ours.cloned());
    }
    if let (Some(a), Some(b)) = (ours, theirs)
        && shell(a, b)
        && let Kind::Table(o) = &a.kind
        && !same_shape(base, o)
    {
        return Ok(ours.cloned());
    }
    if let (Some(Kind::Table(o)), Some(Kind::Table(t))) = (ours.map(|u| &u.kind), theirs.map(|u| &u.kind))
        && same_shape(o, base)
        && same_shape(t, base)
    {
        let mut result = (**t).clone();
        result.lined = pick(&base.lined, &o.lined, &t.lined);
        for (i, w) in result.widths.iter_mut().enumerate() {
            *w = pick(&base.widths[i], &o.widths[i], w);
        }
        for ((pos, b), c) in base.cells().zip(result.cells_mut()) {
            let a = &o.rows[pos.0][pos.1];
            if a == b || a == c {
                continue;
            }
            if b == c {
                *c = a.clone();
                continue;
            }
            let merged = merge(&words_in(b), &words_in(a), &words_in(c), side)?;
            c.edit = to_text(&merged, &Styles::default()).edit;
            c.face = pick(&b.face, &a.face, &c.face);
            c.fill = pick(&b.fill, &a.fill, &c.fill);
        }
        return Ok(value(result));
    }
    // Строки изменились с одной стороны, текст с другой: не угадываем, куда он переехал.
    match side {
        Some(Side::Google) => Ok(theirs.cloned()),
        Some(Side::Mine) => Ok(ours.cloned()),
        None => Err(vec![tr!("Table {} × {}", base.rows.len(), base.columns())]),
    }
}

/// Сначала меняем уже существующие таблицы, с конца документа. В сравнении обычного текста
/// оставляем их как неподвижные границы. Новую таблицу и предшествующий ей перевод строки
/// вставим вместе, поэтому не даём поиску совпадений присвоить этот перевод строки.
pub(super) fn prepare(
    p: &mut Plan,
    base: &mut Vec<Unit>,
    new: &mut [Unit],
    start: usize,
) -> Option<Vec<Option<usize>>> {
    let at = positions(base, start);
    let mut skip = vec![false; new.len()];
    for (j, _) in new.iter().enumerate().filter(|(_, u)| u.is_table()) {
        debug_assert!(j > 0 && new[j - 1].is_end());
        skip[j - 1..=j].fill(true);
    }
    let boundaries = |units: &[Unit]| {
        let mut n = 0;
        units
            .iter()
            .map(|u| {
                n += usize::from(u.is_pinned());
                n
            })
            .collect::<Vec<_>>()
    };
    let (before, after) = (boundaries(base), boundaries(new));
    let mut removed = false;
    for (i, j) in pairs(base, new).into_iter().enumerate().rev() {
        let Kind::Table(old) = &base[i].kind else { continue };
        if let Some(j) = j
            && before[i] == after[j]
            && let Kind::Table(t) = &new[j].kind
        {
            skip[j - 1..=j].fill(false);
            if old != t {
                if same_shape(old, t) || shell(&new[j], &base[i]) {
                    write(p, old, t, at[i])?;
                } else {
                    let resized = resize(p, old, t, at[i])?;
                    write(p, &resized, t, at[i])?;
                }
                base[i] = new[j].clone();
            }
        } else {
            p.add("deleteContentRange", at[i]..at[i + 1], Vec::new());
            base.remove(i);
            removed = true;
        }
    }
    // Это может быть перемещение существующей таблицы, а не пара «удалить и создать».
    if removed && skip.contains(&true) {
        return None;
    }
    // Docs API не разрешает заполнять новую таблицу в том же batchUpdate. После вставки
    // в Google пока пустая сетка, а в редакторе остаётся весь текст. Штатная сверка прочтёт
    // её индексы и ревизию; следующий обмен отправит содержимое, даже после перезапуска.
    for (j, u) in new.iter_mut().enumerate() {
        if skip[j]
            && let Kind::Table(t) = &mut u.kind
        {
            **t = Table::new(t.rows.len(), t.columns());
        }
    }
    let indices: Vec<_> = (0..new.len()).filter(|j| !skip[*j]).collect();
    let plain: Vec<_> = indices.iter().map(|j| new[*j].clone()).collect();
    Some(strict_pairs(base, &plain).into_iter().map(|j| j.map(|j| indices[j])).collect())
}

pub(super) fn insert(p: &mut Plan, t: &Table, index: usize) {
    let location = json!({"index":index, "tabId":p.tab});
    p.requests.push(json!({"insertTable":{"location":location, "rows":t.rows.len(), "columns":t.columns()}}));
}

use crate::table::mapping;

/// В том же атомарном пакете после правки сетки заполняем новые ячейки и меняем старые.
/// В отличие от insertTable здесь сразу известны позиции всех абзацев.
fn resize(p: &mut Plan, old: &Table, t: &Table, start: usize) -> Option<Table> {
    if old.cells().chain(t.cells()).any(|(_, c)| c.span != (1, 1)) {
        return None;
    }
    let rows = mapping(old, t, true)?;
    let cols = mapping(old, t, false)?;
    for (vertical, count, indices) in [(true, old.rows.len(), &rows), (false, old.columns(), &cols)] {
        let at = |index: usize| {
            json!({"tableStartLocation":{"index":start,"tabId":p.tab},
            "rowIndex": if vertical {index} else {0}, "columnIndex":if vertical {0} else {index}})
        };
        if indices.len() < count {
            let mut keep = vec![false; count];
            for i in indices.iter().flatten() {
                keep[*i] = true;
            }
            for i in (0..count).rev().filter(|i| !keep[*i]) {
                let loc = at(i);
                p.requests.push(if vertical {
                    json!({"deleteTableRow":{"tableCellLocation":loc}})
                } else {
                    json!({"deleteTableColumn":{"tableCellLocation":loc}})
                });
            }
        } else {
            let inserted = (0..indices.len()).filter(|i| indices[*i].is_none());
            for (n, i) in (count..).zip(inserted) {
                let loc = at(i.min(n - 1));
                p.requests.push(if vertical {
                    json!({"insertTableRow":{"tableCellLocation":loc,"insertBelow": i==n}})
                } else {
                    json!({"insertTableColumn":{"tableCellLocation":loc,"insertRight": i==n}})
                });
            }
        }
    }
    // При вставке Google может взять заливку у соседней ячейки, выбранной опорной.
    // Сбрасываем только заливку у новых ячеек без собственного цвета, не трогая границы.
    let may_inherit = old.cells().any(|(_, cell)| cell.fill.is_some());
    let mut cells = Vec::new();
    for (r, y) in rows.iter().enumerate() {
        let mut line = Vec::new();
        for (c, x) in cols.iter().enumerate() {
            if let Some((y, x)) = y.zip(*x) {
                line.push(old.rows[y][x].clone());
            } else {
                if may_inherit && t.rows[r][c].fill.is_none() {
                    let location =
                        json!({"tableStartLocation":{"index":start,"tabId":p.tab}, "rowIndex":r,"columnIndex":c});
                    let range = json!({"tableCellLocation":location,"rowSpan":1,"columnSpan":1});
                    p.requests.push(json!({"updateTableCellStyle":{"tableRange":range,"tableCellStyle":{},"fields":"backgroundColor"}}));
                }
                line.push(Cell::default());
            }
        }
        cells.push(line);
    }
    let widths = cols.iter().map(|c| c.map_or(0.0, |i| old.widths[i])).collect();
    Some(Table { rows: cells, widths, lined: old.lined })
}

fn write(p: &mut Plan, old: &Table, t: &Table, start: usize) -> Option<()> {
    let location = json!({"index":start, "tabId":p.tab});
    for (i, w) in t.widths.iter().enumerate() {
        if old.widths[i] == *w {
            continue;
        }
        let props = json!({"widthType":"FIXED_WIDTH", "width":{"unit":"PT", "magnitude":f64::from(*w)}});
        p.requests.push(json!({"updateTableColumnProperties":{
            "tableStartLocation":location.clone(), "columnIndices":[i], "tableColumnProperties":props, "fields":"widthType,width"
        }}));
    }
    if old.lined != t.lined {
        let border =
            json!({"width":{"unit":"PT", "magnitude":i64::from(t.lined)}, "dashStyle":"SOLID", "color":rgb("#000000")});
        let edges = ["borderTop", "borderBottom", "borderLeft", "borderRight"];
        let style = Json::Object(edges.iter().map(|k| ((*k).into(), border.clone())).collect());
        p.requests.push(json!({"updateTableCellStyle":{"tableStartLocation":location.clone(), "tableCellStyle":style, "fields":edges.join(",")}}));
    }
    let mut cursor = start + 1;
    let mut changes = Vec::new();
    let mut merges = Vec::new();
    for (r, row) in t.rows.iter().enumerate() {
        cursor += 1;
        for (c, cell) in row.iter().enumerate() {
            let was = &old.rows[r][c];
            if was.is_covered() {
                continue;
            }
            let first = cursor + 1;
            cursor += cell_len(was);
            if cell.is_covered() || cell == was {
                continue;
            }
            let range = |down: usize, right: usize| json!({"tableCellLocation":{"tableStartLocation":location.clone(), "rowIndex":r,"columnIndex":c}, "rowSpan":down,"columnSpan":right});
            if cell.fill != was.fill {
                let style = cell
                    .fill
                    .map_or_else(|| json!({}), |color| json!({"backgroundColor":rgb(&format!("#{color:06x}"))}));
                p.requests.push(json!({"updateTableCellStyle":{"tableRange":range(1,1),"tableCellStyle":style,"fields":"backgroundColor"}}));
            }
            if was.span != cell.span && cell.span != (1, 1) {
                merges.push(json!({"mergeTableCells":{"tableRange":range(cell.span.0,cell.span.1)}}));
            }
            changes.push((first, was, cell));
        }
    }
    for (first, was, cell) in changes.into_iter().rev() {
        p.requests.extend(plan(&words_in(was), &mut words_in(cell), first, p.tab)?);
        if cell.edit.text.is_empty() {
            let look = |c: &Cell| Look { font: c.face.font.clone(), size: c.face.size, ..Look::default() };
            let (_, fields) = look_fields(&look(was), &look(cell), false);
            if !fields.is_empty() {
                p.style(first..first + 1, &fields);
            }
        }
    }
    p.requests.extend(merges.into_iter().rev());
    Some(())
}
