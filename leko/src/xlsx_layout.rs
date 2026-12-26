//! Вид листа Excel. Изменения в исходной книге не должны затрагивать другие окна,
//! группировку строк и области за пределами нашего листа.

use std::collections::BTreeSet;

use shelf::ooxml::{Splices, append, retag};

use super::*;

/// В Excel высота строки в пунктах, у нас — в пикселях при 96 точках на дюйм.
const POINT: f32 = 96.0 / 72.0;

type Frozen = (usize, usize);

pub(super) fn merge_range(n: &Node) -> Option<Range> {
    let (a, b) = n.attr("ref")?.split_once(':')?;
    Some(Range::new(address(a)?, address(b)?))
}

pub(super) fn read(root: &Node) -> Layout {
    let mut layout = Layout::default();
    if let Some(pane) = root.find(&["sheetViews", "sheetView", "pane"])
        && matches!(pane.attr("state"), Some("frozen" | "frozenSplit"))
    {
        let split = |attr, max| pane.attr_as::<f64>(attr).unwrap_or_default().clamp(0.0, max as f64) as usize;
        layout.frozen = (split("ySplit", ROWS - 1), split("xSplit", COLS - 1));
    }
    if let Some(group) = root.child("mergeCells") {
        layout.merges = group.all("mergeCell").filter_map(merge_range).filter(|m| on_sheet(m.hi) && !m.is_single()).collect();
        layout.merges.sort_by_key(|m| m.lo);
    }
    layout
}

pub(super) fn read_row(layout: &mut Layout, row: usize, n: &Node) {
    if is_on(n, "hidden") {
        layout.hidden.insert(row);
    }
    if let Some(ht) = n.attr_as::<f32>("ht").filter(|h| h.is_finite() && *h > 0.0) {
        layout.resize(row, Some(ht * POINT));
    }
}

pub(super) fn rows(layout: &Layout) -> impl Iterator<Item = usize> + '_ {
    layout.heights.keys().chain(&layout.hidden).copied()
}

pub(super) fn new_row(layout: &Layout, row: usize) -> String {
    let tag = format!(r#"<row r="{}">"#, row + 1);
    row_tag(&tag, row, layout, &Layout::default(), false)
}

pub(super) fn row_tag(tag: &str, row: usize, now: &Layout, was: &Layout, added: bool) -> String {
    let mut set = Vec::new();
    // `spans` лишь подсказывает, какие столбцы заняты, и теперь подсказывал бы неверно.
    if added {
        set.push(("spans", None));
    }
    let ht;
    if now.heights.get(&row) != was.heights.get(&row) {
        ht = now.heights.get(&row).map(|h| (h / POINT).to_string());
        set.push(("ht", ht.as_deref()));
        set.push(("customHeight", ht.as_ref().map(|_| "1")));
    }
    let hidden = now.hidden.contains(&row);
    if hidden != was.hidden.contains(&row) {
        set.push(("hidden", hidden.then_some("1")));
    }
    retag(tag, &set)
}

fn active((rows, cols): Frozen) -> &'static str {
    match (rows, cols) {
        (0, 0) => "topLeft",
        (0, _) => "topRight",
        (_, 0) => "bottomLeft",
        _ => "bottomRight",
    }
}

fn pane(tag: &str, frozen: Frozen) -> String {
    let (rows, cols) = frozen;
    let split = |n: usize| (n > 0).then(|| n.to_string());
    retag(tag, &[
        ("xSplit", split(cols).as_deref()),
        ("ySplit", split(rows).as_deref()),
        ("topLeftCell", Some(&Pos::new(rows, cols).to_string())),
        ("activePane", Some(active(frozen))),
        ("state", Some("frozen")),
    ])
}

fn view(frozen: Frozen) -> String {
    format!(r#"<sheetView workbookViewId="0">{}</sheetView>"#, pane("<pane/>", frozen))
}

pub(super) fn views(frozen: Frozen) -> String {
    if frozen == (0, 0) { return String::new() }
    format!("<sheetViews>{}</sheetViews>", view(frozen))
}

pub(super) fn freeze(frozen: Frozen, xml: &str, root: &Node, edits: &mut Splices) {
    let Some(group) = root.child("sheetViews") else {
        let before = root.nodes().find(|n| !matches!(n.name.as_str(), "sheetPr" | "dimension"));
        edits.insert(before.map_or(root.inner.end, |n| n.range.start), views(frozen));
        return;
    };
    let Some(v) = group.child("sheetView") else {
        append(xml, group, &view(frozen), edits);
        return;
    };
    match v.child("pane") {
        Some(p) if frozen == (0, 0) => edits.replace(p.range.clone(), ""),
        Some(p) => {
            let tag = p.range.start..p.inner.start;
            edits.replace(tag.clone(), pane(&xml[tag], frozen));
        }
        None if v.inner.start == v.range.end => append(xml, v, &pane("<pane/>", frozen), edits),
        None => edits.insert(v.inner.start, pane("<pane/>", frozen)),
    }
    // У каждой панели своё выделение. При снятии закрепления оставляем текущее.
    let old = v.child("pane").and_then(|p| p.attr("activePane")).unwrap_or("topLeft");
    let current = v.all("selection").find(|n| n.attr("pane").unwrap_or("topLeft") == old).or_else(|| v.child("selection"));
    if let Some(current) = current {
        for n in v.all("selection") {
            if n.range == current.range {
                let tag = n.range.start..n.inner.start;
                let to = (frozen != (0, 0)).then(|| active(frozen));
                edits.replace(tag.clone(), retag(&xml[tag], &[("pane", to)]));
            } else {
                edits.replace(n.range.clone(), "");
            }
        }
    }
}

fn merge_xml(m: &Range) -> String {
    format!(r#"<mergeCell ref="{m}"/>"#)
}

pub(super) fn merges(areas: &[Range]) -> String {
    if areas.is_empty() { return String::new() }
    let inside: String = areas.iter().map(merge_xml).collect();
    format!(r#"<mergeCells count="{}">{inside}</mergeCells>"#, areas.len())
}

/// Сохраняем исходные теги нетронутых областей, включая выходящие за край листа.
pub(super) fn merge_changes(now: &[Range], xml: &str, root: &Node, edits: &mut Splices) {
    let Some(group) = root.child("mergeCells") else {
        // По схеме объединения стоят после фильтров и представлений, но до правил оформления.
        let before = root.nodes().skip_while(|n| n.name != "sheetData").find(|n| !matches!(n.name.as_str(),
            "sheetData" | "sheetCalcPr" | "sheetProtection" | "protectedRanges" | "scenarios" | "autoFilter" |
            "sortState" | "dataConsolidate" | "customSheetViews"));
        edits.insert(before.map_or(root.inner.end, |n| n.range.start), merges(now));
        return;
    };
    let mut added: BTreeSet<_> = now.iter().map(|m| (m.lo, m.hi)).collect();
    let mut gone = Vec::new();
    let mut kept = 0;
    for n in group.all("mergeCell") {
        if let Some(m) = merge_range(n)
            && on_sheet(m.hi) && !m.is_single() && !added.remove(&(m.lo, m.hi))
        {
            gone.push(n);
        } else {
            kept += 1;
        }
    }
    let count = kept + added.len();
    if count == 0 {
        edits.replace(group.range.clone(), "");
        return;
    }
    let new: String = added.into_iter().map(|(lo, hi)| merge_xml(&Range::new(lo, hi))).collect();
    let open = group.range.start..group.inner.start;
    let tag = retag(&xml[open.clone()], &[("count", Some(&count.to_string()))]);
    if group.inner.start == group.range.end {
        edits.replace(open, format!("{}>{new}</mergeCells>", tag.trim_end_matches("/>")));
    } else {
        edits.replace(open, tag);
        for n in gone {
            edits.replace(n.range.clone(), "");
        }
        edits.insert(group.inner.end, new);
    }
}
