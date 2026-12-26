//! Обычный абзац и ячейка набираются в одном и том же поле Rune.
use super::*;
use crate::search::Hit;
use crate::table::Table;
use rune::text::{RichLayoutOptions, installed_families, measure_lines_styled, measure_styled};
use rune::{GridTrack, SpanStyle, TextEdit};
use std::ops::Range;

pub(super) fn families() -> impl Iterator<Item = &'static str> {
    installed_families().iter().map(|f| f.name()).filter(|s| !s.starts_with(['.', '@']))
}

/// Подмена касается только экрана. В меню и файле остаётся исходное имя.
fn similar(name: &str) -> &str {
    if families().any(|f| f.eq_ignore_ascii_case(name)) {
        return name;
    }
    let lower = name.to_lowercase();
    let has = |names: &[&str]| names.iter().any(|s| lower.contains(s));
    if has(&["mono", "courier", "consolas", "menlo", "code"]) {
        "Courier New"
    } else if has(&["serif", "cambria", "times", "georgia", "garamond", "baskerville", "book", "palatino"]) && !lower.contains("sans") {
        "Times New Roman"
    } else {
        "Arial"
    }
}

fn rich() -> RichStyle {
    RichStyle {
        code_bg: tone(0xEAF1FA, 0xEEEEF0),
        code_block_bg: tone(0xF1F6FC, 0xF5F5F6),
        link: Color::srgb(0x2F7DE1),
        quote_bar: tone(0x9CC4F2, 0xC7C7CC),
        marker: Some(accent()),
        ..RichStyle::default()
    }
}

fn field<H: Host>(s: Sight, e: &TextEdit, width: f32, cell: Option<CellAt>, hits: &[Hit]) -> El {
    let base = TextStyle { line_height: SIZE * 1.55, ..font(SIZE, 400.) };
    let mut spans = Vec::new();
    let mut styles = Vec::new();
    let faces = face::faces(e, 0..e.text.len());
    let mut cursor = 0;
    for p in e.paragraphs() {
        let usual = s.text.styles.of(p.block);
        let r = p.range;
        if r.is_empty() {
            continue;
        }
        if let Some(l) = p.block.heading_level() {
            spans.push(Span::new(r.start, r.end).weight(650.).color(if l == 1 { ink() } else { heading() }));
        }
        while cursor < faces.len() && faces[cursor].0.end <= r.start {
            cursor += 1;
        }
        for (part, f) in faces[cursor..].iter().take_while(|(x, _)| x.start < r.end) {
            let (a, b) = (part.start.max(r.start), part.end.min(r.end));
            if a >= b {
                continue;
            }
            let size = f32::from(f.size.unwrap_or(usual.size)) * SIZE / 22.;
            let mut span = Span::new(a, b).size(size);
            if let Some(color) = f.color {
                span = span.color(Color::srgb(color));
            } else if f.mark().is_some() {
                span = span.color(if p.block.is_heading() && p.block != Block::Heading(1) { heading() } else { ink() });
            }
            spans.push(span);
            let name = f.font.as_deref().unwrap_or(&usual.font);
            styles.push(SpanStyle::new(a, b).family(similar(name)));
        }
    }
    for m in e.marks() {
        match &m.mark {
            Mark::Underline => spans.push(Span {
                underline: Some(face::face_at(e, m.start).color.map(Color::srgb).unwrap_or(ink())),
                ..Span::new(m.start, m.end)
            }),
            Mark::Code if face::face_at(e, m.start).font.is_none() => {
                styles.push(SpanStyle::new(m.start, m.end).family(similar(&s.text.styles.of(Block::Code).font)))
            }
            _ => {}
        }
    }
    let mut field = text_input(e, base)
        .w_full()
        .caret(accent(), accent().alpha(0.22))
        .rich_style(rich())
        .spellcheck(true)
        .return_inserts_newline(true)
        .wrap_anywhere()
        .on_input_copy(|s: &mut H, cut, _| s.desk().copy(cut))
        .on_input_paste(|s: &mut H, c, _| s.desk().paste(c));
    field = aligned(field, e, width, base, &spans, &mut styles);
    let places: Vec<_> = hits.iter().filter(|h| h.cell == cell).map(|h| h.range.clone()).collect();
    spans.extend(find::spans(e, &places));
    if s.text.active_cell() == cell {
        field = find::mark(field, find::at(e, &places).map(|i| places[i].start));
    }
    if cell.is_none() {
        spans.extend(edits(s));
        for (r, _) in s.text.anchors() {
            spans.push(Span::new(r.start, r.end).size(1.).color(Color::srgba(0)));
        }
    }
    field.spans(spans).span_styles(styles)
}

/// Центр и правый край у всего поля умеет сам Rune. При разных абзацах отступ входит только в
/// отображение первого знака строки: исходные позиции, буфер обмена и поиск не меняются.
fn aligned(mut field: El, e: &TextEdit, width: f32, base: TextStyle, spans: &[Span], styles: &mut Vec<SpanStyle>) -> El {
    let all = face::paragraphs(e);
    if all.iter().all(|p| p.align == all[0].align) {
        match all[0].align {
            Align::Start => return field,
            Align::Center => return field.align(rune::Align::Center),
            Align::End => return field.align(rune::Align::End),
            Align::Justify => {}
        }
    }
    let mut replace = Vec::new();
    let mut spacing = Vec::new();
    let options = RichLayoutOptions::new().wrap_anywhere();
    let measure = |r: Range<usize>| {
        let mut runs = Vec::new();
        for span in spans.iter().filter(|s| (s.start as usize) < r.end && (s.end as usize) > r.start) {
            let mut run = span.clone();
            run.start = run.start.saturating_sub(r.start as u32);
            run.end = (run.end.min(r.end as u32)).saturating_sub(r.start as u32);
            runs.push(run);
        }
        let fonts: Vec<_> = styles
            .iter()
            .filter_map(|s| {
                let a = s.range().start.max(r.start);
                let b = s.range().end.min(r.end);
                if a >= b {
                    return None;
                }
                Some(SpanStyle::new(a - r.start, b - r.start).family(s.span_family()?.clone()))
            })
            .collect();
        measure_styled(&e.text[r], &runs, &fonts, base, None, options).0
    };
    let mut i = 0;
    for (r, _) in measure_lines_styled(&e.text, spans, base, Some(width), options) {
        if r.is_empty() {
            continue;
        }
        while i + 1 < all.len() && r.start >= all[i].range.end {
            i += 1;
        }
        let p = &all[i];
        if p.align == Align::Start {
            continue;
        }
        let text = e.text[r.clone()].trim_end();
        if text.is_empty() {
            continue;
        }
        let spare = (width - measure(r.start..r.start + text.len()) - 1.).max(0.);
        if p.align == Align::Justify {
            if r.end >= p.range.end || e.text[r.end..].starts_with('\n') {
                continue;
            }
            let gaps = text.matches(' ').count();
            if gaps > 0 {
                for (at, _) in text.match_indices(' ') {
                    let a = r.start + at;
                    spacing.push(SpanStyle::new(a, a + 1).letter_spacing(spare / gaps as f32));
                }
            }
            continue;
        }
        let shift = if p.align == Align::Center { spare * 0.5 } else { spare };
        if r.start == 0 {
            field = field.text_indent(shift);
            continue;
        }
        let ch = text.chars().next().unwrap();
        let size = spans
            .iter()
            .rev()
            .find_map(|s| if s.start as usize <= r.start && r.start < (s.end as usize) { s.size } else { None })
            .unwrap_or(SIZE);
        let n = (shift / size * 4.).floor() as usize;
        let pad = "\u{2003}".repeat(n / 4) + &"\u{2005}".repeat(n % 4);
        replace.push((r.start..r.start + ch.len_utf8(), format!("{pad}{ch}")));
    }
    styles.extend(spacing);
    field.replace_ranges(replace)
}

pub(super) fn document<H: Host>(s: Sight, hits: &[Hit], width: f32) -> El {
    let e = &s.text.edit;
    let mut editor = field::<H>(s, e, width, None, hits)
        .key(EDITOR)
        .min_h(PAGE_H - 144.)
        .label(tr!("Document"))
        .placeholder(tr!("Start writing…"), muted())
        .indent_with_tab(true)
        .on_focus_change(|s: &mut H, on, _| {
            if on {
                s.desk().text.leave_cell();
                s.desk().picked = None;
            }
        })
        .on_edit(|s: &mut H| &mut s.desk().text.edit);
    editor = ui::edit_mark(editor, commands::here(s.text).map(|r| r.start.min(e.text.len())).filter(|p| e.text.is_char_boundary(*p)));
    let anchors = s.text.anchors();
    if anchors.is_empty() {
        return editor.pill_colors(tone(0xE1EEFC, 0xE7E7EA), Some(tone(0x1F5FB8, 0x1D1D1F)));
    }
    editor = editor.pill_colors(Color::srgba(0), None);
    for (i, (r, id)) in anchors.into_iter().enumerate() {
        let Some(t) = s.text.tables.get(id) else { continue };
        let (a, b) = e.range();
        let selected = s.text.active_cell().is_none() && a <= r.start && r.end <= b;
        editor = editor.line_widget_auto(r.start, grid::<H>(s, (i, id), t, hits, width, selected));
    }
    editor
}

fn grid<H: Host>(s: Sight, (i, id): (usize, u64), t: &Table, hits: &[Hit], width: f32, selected: bool) -> El {
    let total = t.widths.iter().sum::<f32>();
    let widths: Vec<_> = t.widths.iter().map(|w| w * width / total).collect();
    let tracks: Vec<_> = widths.iter().map(|w| GridTrack::fixed(*w)).collect();
    let mut grid = el().key(format!("grid-{i}")).w_full().grid_columns(&tracks).grid_rows(&vec![GridTrack::auto(); t.rows.len()]).my(5.);
    let edge = if t.lined { tone(0xADBFD3, 0xABABB0) } else { tone(0xDFE7F0, 0xE6E6EA) };
    for ((r, c), cell) in t.cells() {
        let (down, right) = cell.span;
        let active = s.text.active_cell() == Some((id, (r, c)));
        let picked = selected
            || s.text.active_cell().is_some_and(|(n, _)| n == id)
                && s.picked.as_ref().is_some_and(|(rows, cols)| rows.contains(&r) && cols.contains(&c));
        let bg = if picked { H::theme().selected } else { cell.fill.map(Color::srgb).unwrap_or(white()) };
        let cell_w = (widths[c..c + right].iter().sum::<f32>() - 16.).max(1.);
        let input = field::<H>(s, &cell.edit, cell_w, Some((id, (r, c))), hits)
            .key(key(i, (r, c)))
            .min_h(22.)
            .label(tr!("Cell {}, {}", r + 1, c + 1))
            .on_focus_change(move |s: &mut H, on, _| {
                if on {
                    let mut d = s.desk();
                    if let Some((_, id)) = d.text.anchors().get(i) {
                        if d.text.active_cell() != Some((*id, (r, c))) {
                            d.picked = None;
                        }
                        d.text.enter_cell(*id, (r, c));
                    }
                }
            })
            .on_edit_opt(move |s: &mut H| {
                let t = s.parts_mut().1;
                let id = t.anchors().get(i)?.1;
                Some(&mut t.tables.get_mut(id)?.cell_mut((r, c))?.edit)
            });
        let border = if active { accent() } else { edge };
        let slot = col()
            .grid_place(c, right, r, down)
            .min_w(0.)
            .px(7.)
            .py(4.)
            .fill(bg)
            .border_sides([if r == 0 || active { 1. } else { 0. }, 1., 1., if c == 0 || active { 1. } else { 0. }], border)
            .child(input);
        grid = grid.child(slot);
    }
    grid
}
