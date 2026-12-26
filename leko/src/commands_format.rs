//! Оформление ячеек и вид листа в командах помощника.

use rune::rune_json::{Value as Json, json};
use shelf::commands::{Args, Command, Kind, Param};

use super::{MOST, RANGE, SHEET, range};
use crate::formula::{COLS, Pos, ROWS, Range};
use crate::layout::{Layout, MAX_ROW, MIN_ROW};
use crate::sheet::{Alert, BOTTOM, HAlign, LEFT, Line, LineKind, RIGHT, Sheet, TOP, VAlign};
use crate::store::load_style;

pub(super) const FORMAT: Command = Command {
    name: "format",
    about: "Change how cells look. What is omitted stays the same. Use an explicit cell range for merges. Whole rows and columns are styled only within the used area.",
    params: &[
        Param::must("range", Kind::Text, RANGE),
        Param::may(
            "number",
            Kind::Text,
            "general, number, date, time, datetime, percent0 to percent2, currency (US dollars) or currency-<code>, such as currency-eur or currency-rub.",
        ),
        Param::may("bold", Kind::Flag, "Bold text."),
        Param::may("italic", Kind::Flag, "Italic text."),
        Param::may("color", Kind::Text, "Text color as #rrggbb, or none."),
        Param::may("fill", Kind::Text, "Fill color as #rrggbb, or none."),
        Param::may("align", Kind::OneOf(&["left", "center", "right", "auto"]), "Horizontal alignment."),
        Param::may("valign", Kind::OneOf(&["top", "middle", "bottom", "auto"]), "Vertical alignment."),
        Param::may("wrap", Kind::Flag, "Wrap long text onto multiple lines."),
        Param::may(
            "alert",
            Kind::OneOf(&["negative", "over-one", "none"]),
            "Show negative numbers or values above 1 (100%) in red, or remove the rule.",
        ),
        Param::may(
            "borders",
            Kind::OneOf(&["all", "outer", "inner", "top", "right", "bottom", "left", "none"]),
            "Draw borders of the range, or remove all with none.",
        ),
        Param::may(
            "line",
            Kind::OneOf(&["thin", "medium", "thick", "dashed", "dotted", "double"]),
            "Line style for new borders. Defaults to thin.",
        ),
        Param::may("border_color", Kind::Text, "Color of new borders as #rrggbb. Defaults to black."),
        Param::may("height", Kind::Whole, "Height of each row in the range, in points (8 to 600); 0 restores automatic height."),
        Param::may(
            "merge",
            Kind::Flag,
            "True merges a rectangle; only its top left may contain data. False splits all merged cells touching the range.",
        ),
        Param::may("sheet", Kind::Text, SHEET),
    ],
    edits: true,
};

/// В ответе строки нумеруются с единицы. Тысячи скрытых строк подряд занимают одно поле.
fn runs<T: Copy + PartialEq>(rows: impl Iterator<Item = (usize, T)>) -> impl Iterator<Item = (String, T)> {
    let mut rows = rows.peekable();
    std::iter::from_fn(move || {
        let (start, value) = rows.next()?;
        let mut end = start;
        while rows.next_if(|&(r, v)| r == end + 1 && v == value).is_some() {
            end += 1;
        }
        Some((format!("{}:{}", start + 1, end + 1), value))
    })
}

pub(super) fn layout(l: &Layout, r: Range) -> Option<Json> {
    let mut out = Vec::new();
    let rows = r.lo.row..=r.hi.row;
    let mut heights = runs(l.heights.range(rows.clone()).map(|(&row, &h)| (row, h)));
    let mut hidden = runs(l.hidden.range(rows).map(|&row| (row, ())));
    let mut merges = l.merges.iter().filter(|m| r.meets(**m));
    if l.frozen != (0, 0) {
        out.push(("frozen".to_owned(), json!({ "rows": l.frozen.0 as i64, "columns": l.frozen.1 as i64 })));
    }
    let spans: Vec<Json> = merges.by_ref().take(MOST).map(|m| m.to_string().into()).collect();
    if !spans.is_empty() {
        out.push(("merges".to_owned(), Json::Array(spans)));
    }
    let sized: Vec<_> = heights.by_ref().take(MOST).map(|(rows, h)| (rows, Json::from(f64::from(h)))).collect();
    if !sized.is_empty() {
        out.push(("heights".to_owned(), Json::Object(sized.into_iter().collect())));
    }
    let skipped: Vec<Json> = hidden.by_ref().take(MOST).map(|(rows, ())| rows.into()).collect();
    if !skipped.is_empty() {
        out.push(("hidden".to_owned(), Json::Array(skipped)));
    }
    if merges.next().is_some() || heights.next().is_some() || hidden.next().is_some() {
        out.push(("more".to_owned(), "Read a smaller range for the rest of the layout.".into()));
    }
    (!out.is_empty()).then(|| Json::Object(out.into_iter().collect()))
}

fn color(args: &Args, name: &str) -> Result<Option<Option<u32>>, String> {
    let Some(s) = args.text(name) else { return Ok(None) };
    if s == "none" {
        return Ok(Some(None));
    }
    let hex = s.strip_prefix('#').filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()));
    hex.and_then(|h| u32::from_str_radix(h, 16).ok()).map(|c| Some(Some(c))).ok_or(format!("“{name}” must be #rrggbb or none."))
}

fn selected(borders: &str, r: Range, p: Pos, side: usize) -> bool {
    let edge = match side {
        TOP => p.row == r.lo.row,
        RIGHT => p.col == r.hi.col,
        BOTTOM => p.row == r.hi.row,
        LEFT => p.col == r.lo.col,
        _ => false,
    };
    match borders {
        "all" | "none" => true,
        "inner" => !edge,
        "outer" => edge,
        other => edge && ["top", "right", "bottom", "left"][side] == other,
    }
}

/// Сначала проверяем все параметры: даже оформление должно остаться прежним при отказе объединять.
pub(super) fn format(sheet: &mut Sheet, args: &Args) -> Result<Json, String> {
    let target = range(args.text("range").unwrap_or_default())?;
    let r = sheet.used(target);
    let number = match args.text("number") {
        None => None,
        Some("general") => Some(Default::default()),
        Some(name) => {
            let known = load_style(&json!({ "format": name })).ok_or(format!("There is no number format “{name}”."))?;
            Some(known.format)
        }
    };
    let (text, fill) = (color(args, "color")?, color(args, "fill")?);
    let (bold, italic, wrap) = (args.flag("bold"), args.flag("italic"), args.flag("wrap"));
    let align = args.text("align").map(|a| match a {
        "left" => Some(HAlign::Left),
        "center" => Some(HAlign::Center),
        "right" => Some(HAlign::Right),
        _ => None,
    });
    let valign = args.text("valign").map(|a| match a {
        "top" => Some(VAlign::Top),
        "middle" => Some(VAlign::Middle),
        "bottom" => Some(VAlign::Bottom),
        _ => None,
    });
    let alert = args.text("alert").map(|a| match a {
        "negative" => Some(Alert::Negative),
        "over-one" => Some(Alert::OverOne),
        _ => None,
    });
    let borders = args.text("borders");
    let line = args.text("line");
    let ink = color(args, "border_color")?;
    if matches!(borders, None | Some("none")) && (line.is_some() || ink.is_some()) {
        return Err("Specify the borders to draw before setting their line or color.".into());
    }
    let height = args.whole("height");
    if height.is_some_and(|h| h != 0 && !(MIN_ROW..=MAX_ROW).contains(&(h as f32))) {
        return Err(format!("Use a height from {MIN_ROW} to {MAX_ROW}, or 0 for automatic height."));
    }
    let merge = args.flag("merge");
    if merge == Some(true) {
        if target.is_single() || target.hi.row - target.lo.row + 1 == ROWS || target.hi.col - target.lo.col + 1 == COLS {
            return Err("Merge a block of cells such as A1:C1, not a single cell or whole rows or columns.".into());
        }
        if target.crosses(sheet.layout().frozen) || sheet.layout().hidden.range(target.lo.row..=target.hi.row).next().is_some() {
            return Err("A merge cannot cross a frozen edge or include hidden rows.".into());
        }
        if sheet.layout().cover(target) != target {
            return Err("The range cuts through a merged cell. Unmerge it first.".into());
        }
        if let Some((p, _, _)) = sheet.cells().find(|(p, input, _)| *p != target.lo && target.contains(*p) && !input.is_empty()) {
            return Err(format!("Merging would discard {p}. Only {} may contain data.", target.lo));
        }
    }
    let restyle = number.is_some()
        || bold.is_some()
        || italic.is_some()
        || fill.is_some()
        || text.is_some()
        || align.is_some()
        || valign.is_some()
        || alert.is_some()
        || wrap.is_some();
    if !restyle && borders.is_none() && height.is_none() && merge.is_none() {
        return Err("Specify at least one change to the formatting.".into());
    }
    let before = sheet.depth();
    if restyle {
        sheet.restyle(r, |st| {
            st.format = number.unwrap_or(st.format);
            st.bold = bold.unwrap_or(st.bold);
            st.italic = italic.unwrap_or(st.italic);
            st.color = text.unwrap_or(st.color);
            st.fill = fill.unwrap_or(st.fill);
            st.align = align.unwrap_or(st.align);
            st.valign = valign.unwrap_or(st.valign);
            st.wrap = wrap.unwrap_or(st.wrap);
            st.alert = alert.unwrap_or(st.alert);
        });
    }
    if let Some(borders) = borders {
        let kind = match line {
            Some("medium") => LineKind::Medium,
            Some("thick") => LineKind::Thick,
            Some("dashed") => LineKind::Dashed,
            Some("dotted") => LineKind::Dotted,
            Some("double") => LineKind::Double,
            _ => LineKind::Thin,
        };
        let ink = (borders != "none").then_some(Line { kind, color: ink.flatten() });
        sheet.border(r, |p, side| selected(borders, r, p, side).then_some(ink));
    }
    if height.is_some() || merge.is_some() {
        sheet.lay(|layout| {
            if let Some(h) = height {
                for row in target.lo.row..=target.hi.row {
                    layout.resize(row, (h != 0).then_some(h as f32));
                }
            }
            match merge {
                Some(true) => layout.merge(target),
                Some(false) => layout.unmerge(target),
                None => {}
            }
        });
    }
    sheet.join(before);
    let applied = if restyle || borders.is_some() { r } else { target };
    Ok(json!({ "range": applied.to_string() }))
}
