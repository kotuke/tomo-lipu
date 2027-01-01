//! Окно таблицы: панель инструментов, строка формул и сетка.

use rune::tok::TextStyle;
use rune::{Align, Color, Cursor, Cx, El, Icon, Key, KeyEvent, PointerPress, PopupItem, PopupMenu, Tx, col, el, row, text, text_input};
use shelf::ui::{self, GRAPHITE, dropdown, font, gap, hairline, ink, muted, red, swatch_button, tone, white};
use shelf::{Notice, commands, find, icons as ic, tr};

use crate::chart_view;
use crate::charts::What;
use crate::format::{self, Format};
use crate::formula::{COLS, Pos, ROWS, Range, col_name};
use crate::layout::Geo;
use crate::lines::Axis;
use crate::sheet::{self, HAlign, LineKind, PageId, VAlign};
use crate::state::*;

type Action<H> = fn(&mut H, &mut Tx);

shelf::palette! {
    grid_line = Color::srgb(0xEDEDF0);
    head_on = tone(0xE4F1E7, 0xE7E7EA);
    head = Color::srgb(0xFBFBFC);
    accent = tone(0x3F9B56, GRAPHITE);
}

/// Цвета меню «текст» и «заливка»; `None` возвращает оформление по умолчанию.
const TEXT_COLORS: [(&str, Option<u32>); 6] = [
    ("Default", None),
    ("Green", Some(0x2F8A48)),
    ("Red", Some(0xC9342B)),
    ("Blue", Some(0x2563C9)),
    ("Orange", Some(0xB85C00)),
    ("Gray", Some(0x6E6E73)),
];
const FILLS: [(&str, Option<u32>); 6] = [
    ("None", None),
    ("Green", Some(0xE3F1E7)),
    ("Red", Some(0xFBE6E4)),
    ("Blue", Some(0xE3ECFA)),
    ("Yellow", Some(0xFDF3D0)),
    ("Gray", Some(0xF1F1F3)),
];

/// Цифры одной ширины: суммы в столбце выстраиваются по разрядам.
pub(crate) fn cell_font(bold: bool, italic: bool) -> TextStyle {
    let f = font(13.0, if bold { 600.0 } else { 400.0 }).features("'tnum' 1");
    if italic { f.italic() } else { f }
}

pub fn view<H: Host>(s: &H, cx: &mut Cx<H>) -> El {
    let compact = ui::toolbar_width(s, cx) < 632.0;
    // Ключ отличает редакторы друг от друга, когда в одном окне открывают документы разных видов.
    let main = col()
        .key("sheet-editor")
        .child(toolbar(s, cx, compact))
        .children(find::bar(s))
        .child(formula_bar::<H>(s.sight()))
        .child(grid(s))
        .child(tabs::<H>(s.sight()));
    let menu = menu(s, compact).or_else(|| crate::hints::show(s, ui::editor_width(s, cx)));
    ui::frame_with_outline(s, cx, main, menu, numbers_outline::<H>(s.sight()))
}

fn icon_button<H: Host>(key: &'static str, label: &'static str, i: &'static Icon, on: bool, f: Action<H>) -> El {
    ui::icon_button(H::theme(), key, label, i, on, f)
}

fn open_menu<H: Host>(m: Menu) -> impl Fn(&mut H, &mut Tx) {
    move |s, _| s.desk().menu = Some(m)
}

// --- Панель инструментов и строка формул ----------------------------------------------------------

fn can_chart<H: Host>(s: &H) -> bool {
    let doc = s.library().doc();
    doc.link.is_none() && !doc.file.as_ref().is_some_and(|f| f.path.to_lowercase().ends_with(".numbers"))
}

fn toolbar<H: Host>(s: &H, cx: &Cx<H>, compact: bool) -> El {
    let bar = ui::toolbar(s, cx);
    let can_insert = !compact && can_chart(s);
    let corner = s.corner();
    let s = s.sight();
    let st = s.sheet().style(s.anchor);
    let bar = bar.child(dropdown("menu-format", "Number Format", st.format.name(), open_menu::<H>(Menu::Format))).child(gap());
    let bar = if compact { bar } else { style_buttons::<H>(bar, s, false).child(gap()) };
    bar.child(icon_button("menu-cells", "Cell Layout", &ic::BORDER_ALL, false, |s: &mut H, tx| {
        s.desk().commit(tx);
        s.desk().menu = Some(Menu::Cells);
    }))
    .child(icon_button("sum", "Insert Sum", &ic::SUM, false, |s: &mut H, tx| s.desk().auto_sum(tx)))
    .children(can_insert.then(|| icon_button("menu-chart", "Insert Chart", &ic::CHART_BAR, false, |s: &mut H, _| s.desk().menu = Some(Menu::Chart))))
    .child(icon_button("menu-lines", "Rows and Columns", &ic::TABLE_PLUS, false, |s: &mut H, _| s.desk().menu = Some(Menu::Lines)))
    .child(icon_button("menu-data", "Sort and Filter", &ic::FILTER, !s.sheet().layout().hidden.is_empty(), |s: &mut H, tx| {
        s.desk().commit(tx);
        s.desk().menu = Some(Menu::Data);
    }))
    .child(icon_button("menu-more", "More", &ic::DOTS_CIRCLE_HORIZONTAL, false, |s: &mut H, _| s.desk().menu = Some(Menu::More)))
    .children(corner)
}

/// В узком окне те же кнопки доступны в меню оформления ячеек.
fn style_buttons<H: Host>(bar: El, s: Sight, compact: bool) -> El {
    let st = s.sheet().style(s.anchor);
    let align = s.sheet().align(s.anchor);
    bar.child(icon_button("bold", "Bold", &ic::BOLD, st.bold, |s: &mut H, tx| s.desk().toggle_bold(tx)))
        .child(icon_button("italic", "Italic", &ic::ITALIC, st.italic, |s: &mut H, tx| s.desk().toggle_italic(tx)))
        .child(swatch_button("menu-color", "Text Color", &ic::LETTER_A, st.color.map_or(ink(), Color::srgb), open_menu::<H>(Menu::Color)))
        .child(swatch_button(
            "menu-fill",
            "Fill Color",
            &ic::BUCKET_DROPLET,
            Color::srgb(st.fill.unwrap_or(0xE4E4E7)),
            open_menu::<H>(Menu::Fill),
        ))
        .children((!compact).then(gap))
        .child(icon_button("align-left", "Align Left", &ic::ALIGN_LEFT, align == HAlign::Left, |s: &mut H, tx| {
            s.desk().set_align(HAlign::Left, tx);
        }))
        .child(icon_button("align-center", "Align Center", &ic::ALIGN_CENTER, align == HAlign::Center, |s: &mut H, tx| {
            s.desk().set_align(HAlign::Center, tx);
        }))
        .child(icon_button("align-right", "Align Right", &ic::ALIGN_RIGHT, align == HAlign::Right, |s: &mut H, tx| {
            s.desk().set_align(HAlign::Right, tx);
        }))
}

fn formula_bar<H: Host>(s: Sight) -> El {
    let in_cell = s.editing.is_some_and(|e| e.place == Place::Cell);
    let f = cell_font(false, false);
    // Пока правка идёт в ячейке, здесь только её текст: второе поле показывало бы второй курсор.
    let field = if in_cell {
        text(s.field.text.clone()).font(f).grow(1.0).min_w(0.0).truncate()
    } else {
        text_input(&s.field, f)
            .key(BAR_FIELD)
            .single_line()
            .grow(1.0)
            .min_w(0.0)
            .label(tr!("Formula"))
            .caret(accent(), accent().alpha(0.25))
            .on_edit(|s: &mut H| &mut s.desk().editor.field)
            .on_input_key(field_key::<H>)
            .on_focus_change(|s: &mut H, on, _| if on { s.desk().edit_bar() } else { s.desk().left(Place::Bar) })
    };
    row()
        .w_full()
        .h(33.0)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], hairline())
        .child(
            text(name_box(s.selection()))
                .key("name-box")
                .font(font(12.0, 500.0).features("'tnum' 1"))
                .color(muted())
                .w(76.0)
                .pl(17.0)
                .truncate(),
        )
        .child(el().w(1.0).h(17.0).fill(hairline()))
        .child(el().w(11.0))
        .child(field)
        .child(el().w(12.0))
}

/// Целые столбцы и строки пишутся коротко: `C:C`, `4:6`.
fn name_box(r: Range) -> String {
    if r.lo.row == 0 && r.hi.row == ROWS - 1 {
        format!("{}:{}", col_name(r.lo.col), col_name(r.hi.col))
    } else if r.lo.col == 0 && r.hi.col == COLS - 1 {
        format!("{}:{}", r.lo.row + 1, r.hi.row + 1)
    } else {
        r.to_string()
    }
}

// --- Сетка ----------------------------------------------------------------------------------------

fn field_key<H: Host>(s: &mut H, ev: &KeyEvent, tx: &mut Tx) -> bool {
    s.desk().field_key(ev, tx)
}

/// Номера и ячейки получают одни и те же высоты, даже пока строка не попадала на экран.
fn band<H: Host>(h: &H, build: fn(&H, usize, &Geo) -> El) -> El {
    let s = h.sight();
    let geo = s.geo();
    let (r, _) = s.pinned(&geo);
    let skip = geo.before(r);
    let mut band = col().w_full();
    if skip > 0 {
        let pinned = col()
            .key("pinned")
            .w_full()
            .sticky_top(HEADER)
            .fill(white())
            .children(geo.shown[..skip].iter().map(|&r| build(h, r as usize, &geo)))
            .child(el().pin(Some(0.0), None, Some(0.0), Some(0.0)).h(1.5).fill(muted()));
        band = band.child(pinned);
    }
    let count = geo.shown.len() - skip;
    let (key, heights, mark) = (geo.clone(), geo.clone(), (geo.mark, skip));
    band.child(
        col()
            .key("moving")
            .w_full()
            .growth(rune::GrowthSpec::default())
            .virtual_rows(
                count,
                ROW,
                move |_: &H, i| key.shown[i + skip].to_string().into(),
                move |h, i| build(h, geo.shown[i + skip] as usize, &geo),
            )
            .virtual_row_heights(move |_: &H, i| heights.row_h(heights.shown[i + skip] as usize))
            .virtual_row_heights_version(mark)
            .virtual_rows_version(mark),
    )
}

fn grid<H: Host>(h: &H) -> El {
    let s = h.sight();
    let width = GUTTER + s.book.col_x(COLS);
    let numbers =
        band(h, row_number::<H>).key("numbers").sticky_left(0.0).w(GUTTER).fill(head()).on_secondary_press_local(|s: &mut H, e, tx| {
            let row = s.sight().hit(0.0, e.y).row;
            s.desk().aim(Pos::new(row, 0), Pos::new(row, COLS - 1), tx);
            cells_menu(s, e.window(), tx);
        });
    let rows = band(h, grid_row::<H>)
        .key("rows")
        .preserve_focus_on_press(points(s.editor))
        .w(width - GUTTER)
        .on_drag(|s: &mut H, d, tx| s.desk().drag_cells(d, tx))
        .on_secondary_press_local(|s: &mut H, e, tx| {
            let p = s.sight().hit(e.x, e.y);
            s.desk().aim(p, p, tx);
            cells_menu(s, e.window(), tx);
        });
    let cells = el().w(width - GUTTER).child(rows).children(chart_view::layer::<H>(s));
    let scroll = s.scroll.clone();
    let viewport = scroll.get().viewport;
    let paper = s.sheet().paper();
    let resize = paper.map(|_| scroll.get());
    let (top, left) = s.sheet().layout().frozen;
    let view = col()
        .key(GRID)
        .w_full()
        .h_full()
        .scroll_xy()
        .on_scroll_offset(move |p| scroll.set(p))
        .on_scroll_offset_state(move |s: &mut H, p, tx| {
            let (cells, charts) = (s.desk().look(p), s.desk().look_at_charts(p));
            let redraw = resize.is_some_and(|prev| prev.viewport != p.viewport
                || top > 0 && prev.offset[0] != p.offset[0]
                || left > 0 && prev.offset[1] != p.offset[1]);
            if !cells && !charts && !redraw {
                tx.live_only();
            }
        })
        .child(col().w(width).child(header::<H>(s, width)).child(row().w(width).child(numbers).child(cells)));
    // Все виртуальные строки лежат над одной подложкой, привязанной к окну сетки.
    let layer = paper.map(|paper| {
        let rect = el().key("sheet-paper").pin(Some(GUTTER), Some(HEADER), Some(0.0), Some(0.0));
        paper.layer(rect, [(viewport[0] - GUTTER).max(1.0), (viewport[1] - HEADER).max(1.0)])
    });
    el().w_full().grow(1.0).min_h(0.0).children(layer).child(view).children(stats(s))
}

fn header<H: Host>(s: Sight, width: f32) -> El {
    let sel = s.selection();
    let corner = el().key("corner").sticky_left(0.0).size(GUTTER, HEADER).fill(head()).border_sides([0.0, 1.0, 1.0, 0.0], hairline());
    let mut line = row().key("header").sticky_top(0.0).w(width).h(HEADER).fill(head()).child(corner);
    let g = s.geo();
    let (_, frozen) = s.pinned(&g);
    let mut fixed = row().sticky_left(GUTTER).h(HEADER).fill(head());
    let start = s.window.start.max(frozen);
    for c in (0..frozen).chain(start..s.window.end) {
        let on = (sel.lo.col..=sel.hi.col).contains(&c);
        let grip = el()
            .key("grip")
            .pin(None, Some(0.0), Some(0.0), Some(0.0))
            .w(6.0)
            .cursor(Cursor::ResizeColumn)
            .on_drag(move |s: &mut H, d, _| s.desk().resize_col(c, d));
        let label = el()
            .key(format!("col-{}", col_name(c)))
            .w(s.book.widths()[c])
            .h(HEADER)
            .center()
            .fill(if on { head_on() } else { head() })
            .border_sides([0.0, 0.0, 1.0, 0.0], hairline())
            .on_drag(move |s: &mut H, d, tx| s.desk().drag_cols(c, d, tx))
            .on_secondary_press(move |s: &mut H, at, tx| {
                s.desk().aim(Pos::new(0, c), Pos::new(ROWS - 1, c), tx);
                cells_menu(s, at, tx);
            })
            .child(header_text(col_name(c), on))
            .child(el().pin(None, Some(4.0), Some(0.0), Some(4.0)).w(1.0).fill(hairline()))
            .child(grip);
        if c < frozen {
            fixed = fixed.child(label);
        } else {
            line = line.child(label.absolute(GUTTER + g.col_x(c), 0.0));
        }
    }
    if frozen > 0 {
        line = line.child(fixed);
    }
    line
}

fn header_text(t: String, on: bool) -> El {
    text(t).font(font(11.0, if on { 600.0 } else { 400.0 }).features("'tnum' 1")).color(if on { tone(0x2F7A44, 0x1D1D1F) } else { muted() })
}

fn row_number<H: Host>(s: &H, r: usize, g: &Geo) -> El {
    let sel = s.sight().selection();
    let on = (sel.lo.row..=sel.hi.row).contains(&r);
    let grip = el()
        .key(format!("row-grip-{r}"))
        .pin(Some(0.0), None, Some(0.0), Some(0.0))
        .h(5.0)
        .cursor(Cursor::ResizeRow)
        .on_drag(move |s: &mut H, d, _| s.desk().resize_row(r, d));
    el().size(GUTTER, g.row_h(r))
        .center()
        .clip_soft(0.0)
        .fill(if on { head_on() } else { head() })
        .border_sides([0.0, 1.0, 0.0, 0.0], hairline())
        .on_drag(move |s: &mut H, d, tx| s.desk().drag_rows(r, d, tx))
        .child(header_text((r + 1).to_string(), on))
        .child(grip)
}

/// У листа Numbers своя подложка. Заголовки и поле ввода остаются
/// частью интерфейса, а в сетке на тёмном фоне нужны светлые линии и рамка.
#[derive(Clone, Copy)]
struct GridColors {
    paper: Color,
    line: Color,
    selection: Color,
    dark: bool,
}

fn dark(rgb: u32) -> bool {
    let [_, r, g, b] = rgb.to_be_bytes();
    299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b) < 128_000
}

impl GridColors {
    fn new(bg: Option<u32>, rich: Option<&crate::paper::Paper>) -> Self {
        let dark = rich.map_or_else(|| bg.is_some_and(dark), |p| p.dark());
        let paper = bg.map_or(white(), Color::srgb);
        let line = if dark {
            white().alpha(0.20)
        } else if rich.is_some() || bg.is_some_and(|c| c != 0xFFFFFF) {
            ink().alpha(0.14)
        } else {
            grid_line()
        };
        Self { paper, line, selection: if dark { white() } else { accent() }, dark }
    }
}

fn grid_row<H: Host>(s: &H, r: usize, g: &Geo) -> El {
    let places = places(s);
    let s = s.sight();
    let sel = s.selection();
    let above = r == sel.hi.row || s.editing.is_some_and(|e| e.pos.row == r);
    let (top, frozen) = s.pinned(g);
    let paper = s.sheet().paper();
    let colors = GridColors::new(s.sheet().numbers_background(), paper);
    let mut line = row().w_full().h(g.row_h(r)).paint_order(i16::from(above));
    // Под закреплённой полосой проходят прокручиваемые ячейки. Закрываем их
    // тем же фрагментом подложки, иначе в прозрачной шапке видны два ряда.
    let pinned = |part: El, fixed: bool| {
        let Some(paper) = paper else { return part.fill(colors.paper) };
        let pos = s.scroll.get();
        let [w, h] = [(pos.viewport[0] - GUTTER).max(1.0), (pos.viewport[1] - HEADER).max(1.0)];
        let x = if fixed { 0.0 } else { pos.offset[0] };
        let y = g.row_y(r) - if r < top { 0.0 } else { pos.offset[1] };
        let slice = paper.layer(el().size(w, h).absolute(x, -y), [w, h]);
        part.child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).clip_soft(0.0).child(slice))
    };
    if paper.is_none() || r < top { line = pinned(line, false); }

    let segment = |mut part: El, cols: std::ops::Range<usize>, fixed: bool| {
        let mut c = cols.start;
        while c < cols.end {
            let at = Pos::new(r, c);
            let m = s.sheet().layout().merge_at(at).unwrap_or(Range::new(at, at));
            c = m.hi.col + 1;
            let (w, h) = g.size(m);
            let x = g.col_x(m.lo.col);
            let body = cell(s, &places, m, sel, w, h, colors);
            // Каждая строка рисует свой срез объединения: верх мог уйти за край окна.
            let tile = if m.lo.row == m.hi.row {
                body
            } else {
                el().size(w, g.row_h(r)).clip_soft(0.0).child(body.absolute(0.0, g.row_y(m.lo.row) - g.row_y(r)))
            };
            part = part.child(tile.absolute(x, 0.0));
        }
        let frame = |range: Range, color, thickness| {
            if range.lo.row <= r && r <= range.hi.row && (range.lo.col < frozen || !fixed) {
                Some(outline(g, range, r, color, thickness))
            } else {
                None
            }
        };
        part = part.children(frame(sel, colors.selection, 2.0));
        if let Some(f) = s.filling {
            part = part.children(frame(f, colors.selection.alpha(0.6), 1.0));
        }
        if let Some(p) = s.pointed.as_ref().filter(|p| p.page == s.sheet().here_id()) {
            part = part.children(frame(p.range, colors.selection.alpha(0.6), 1.5));
        }
        if (sel.hi.col < frozen) == fixed && r == sel.hi.row && s.editing.is_none() && sel.hi != Pos::new(ROWS - 1, COLS - 1) {
            part = part.child(fill_handle::<H>(g, sel));
        }
        if let Some(e) =
            s.editing.filter(|e| e.place == Place::Cell && e.pos.row == r && e.page == s.sheet().here_id() && (e.pos.col < frozen) == fixed)
        {
            part = part.child(cell_editor::<H>(s, g, e.pos));
        }
        part
    };
    line = segment(line, s.window.start.max(frozen)..s.window.end, false);
    if frozen != 0 {
        let fixed = pinned(row().sticky_left(GUTTER).size(g.col_x(frozen), g.row_h(r)).clip_x(), true);
        line = line.child(segment(fixed, 0..frozen, true).child(el().pin(None, Some(0.0), Some(0.0), Some(0.0)).w(1.5).fill(muted())));
    }
    line
}

fn borders(mut e: El, lines: sheet::Borders, w: f32, h: f32) -> El {
    for (i, line) in lines.into_iter().enumerate() {
        let Some(line) = line else { continue };
        let color = line.color.map_or(ink(), Color::srgb);
        let horizontal = i % 2 == 0;
        let length = if horizontal { w } else { h };
        let stroke = |at: f32, size: f32, offset: f32, thick: f32| {
            let edge = match i {
                sheet::BOTTOM => h - thick - offset,
                sheet::RIGHT => w - thick - offset,
                _ => offset,
            };
            let bar = el().fill(color);
            if horizontal { bar.absolute(at, edge).size(size, thick) } else { bar.absolute(edge, at).size(thick, size) }
        };
        match line.kind {
            LineKind::Dashed | LineKind::Dotted => {
                let size = if line.kind == LineKind::Dashed { 5.0 } else { 1.0 };
                let mut at = 0.0;
                while at < length && at < 5000.0 {
                    e = e.child(stroke(at, (length - at).min(size), 0.0, 1.0));
                    at += size + 2.0;
                }
            }
            LineKind::Double => e = e.child(stroke(0.0, length, 0.0, 1.0)).child(stroke(0.0, length, 2.0, 1.0)),
            kind => {
                e = e.child(stroke(
                    0.0,
                    length,
                    0.0,
                    match kind {
                        LineKind::Medium => 2.0,
                        LineKind::Thick => 3.0,
                        _ => 1.0,
                    },
                ))
            }
        }
    }
    e
}

fn cell(s: Sight, places: &[(PageId, Pos)], m: Range, sel: Range, w: f32, h: f32, colors: GridColors) -> El {
    let p = m.lo;
    let sheet = s.sheet();
    let st = sheet.style(p);
    let mut e = row().size(w, h).px(8.0).border_sides([0.0, 1.0, 1.0, 0.0], colors.line);
    if let Some(fill) = st.fill {
        e = e.fill(Color::srgb(fill).alpha(f32::from(st.fill_alpha.unwrap_or(255)) / 255.0));
    }
    let mut edges = st.borders;
    if !m.is_single() {
        edges[sheet::BOTTOM] = sheet.style(Pos::new(m.hi.row, p.col)).borders[sheet::BOTTOM].or(edges[sheet::BOTTOM]);
        edges[sheet::RIGHT] = sheet.style(Pos::new(p.row, m.hi.col)).borders[sheet::RIGHT].or(edges[sheet::RIGHT]);
    }
    e = borders(e, edges, w, h);
    // Места идут по строкам и столбцам.
    if commands::lit(s.book).binary_search(&(s.sheet().here_id(), p)).is_ok() {
        e = e.child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(ui::edited()));
    }
    if !places.is_empty() && is_found(s, places, p) {
        let color = if p == s.anchor { find::here_tint() } else { find::match_tint() };
        e = e.child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(color));
    }
    if sel.contains(p) && sel != m {
        let mut shade = el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(colors.selection.alpha(0.1));
        if p == s.anchor {
            shade = shade.border(1.0, colors.selection);
        }
        e = e.child(shade);
    }
    // Правка из строки формул видна в ячейке сразу, ещё до ввода.
    let shown = match s.editing {
        Some(ed) if ed.pos == p && ed.page == sheet.here_id() => s.field.text.clone(),
        _ => sheet.display(p),
    };
    if shown.is_empty() {
        return e;
    }
    let color = if sheet.is_alert(p) {
        red()
    } else if let Some(rgb) = st.color {
        Color::srgb(rgb)
    } else if colors.dark && st.fill.is_none_or(dark) {
        white()
    } else {
        ink()
    };
    let align = match sheet.align(p) {
        HAlign::Left => Align::Start,
        HAlign::Center => Align::Center,
        HAlign::Right => Align::End,
    };
    let label = format!("{p}, {shown}");
    let t = text(shown).label(label).font(cell_font(st.bold, st.italic)).color(color).grow(1.0).min_w(0.0).align(align);
    e = match st.valign.unwrap_or(VAlign::Middle) {
        VAlign::Top => e.items_start().pt(3.0),
        VAlign::Middle => e.items_center(),
        VAlign::Bottom => e.items_end().pb(3.0),
    };
    e.key(p.to_string()).clip_soft(0.0).child(if st.wrap { t.wrap() } else { t.truncate() })
}

fn outline(g: &Geo, range: Range, r: usize, color: Color, w: f32) -> El {
    let side = |on: bool| if on { w } else { 0.0 };
    el().absolute(g.col_x(range.lo.col) - 1.0, 0.0)
        .size(g.size(range).0 + 1.0, g.row_h(r))
        .border_sides([side(r == range.lo.row), w, side(r == range.hi.row), w], color)
}

fn fill_handle<H: Host>(g: &Geo, sel: Range) -> El {
    let x = g.col_x(sel.hi.col + 1);
    el().key("fill-handle")
        .absolute(x - 6.0, g.row_h(sel.hi.row) - 6.0)
        .size(10.0, 10.0)
        .center()
        .cursor(Cursor::Crosshair)
        .on_drag(|s: &mut H, d, tx| s.desk().drag_fill(d, tx))
        .child(el().size(9.0, 9.0).radius(4.5).fill(accent()).border(1.0, white()))
}

fn cell_editor<H: Host>(s: Sight, g: &Geo, p: Pos) -> El {
    let st = s.sheet().style(p);
    // Поле растёт вместе с текстом, чтобы длинная формула не пряталась в узком столбце.
    let (w, h) = g.size(s.sheet().layout().merge_at(p).unwrap_or(Range::new(p, p)));
    let width = w.max((s.field.text.chars().count() as f32 * 8.0 + 24.0).min(420.0));
    row()
        .absolute(s.book.col_x(p.col) - 1.0, 0.0)
        .size(width + 1.0, h.max(ROW))
        .px(8.0)
        .items_center()
        .fill(white())
        .border(2.0, accent())
        .shadow(2.0, 8.0, Color::srgba(0x00000026))
        .child(
            text_input(&s.field, cell_font(st.bold, st.italic))
                .key(CELL_FIELD)
                .single_line()
                .grow(1.0)
                .min_w(0.0)
                .label(tr!("Cell"))
                .caret(accent(), accent().alpha(0.25))
                .on_edit(|s: &mut H| &mut s.desk().editor.field)
                .on_input_key(field_key::<H>)
                .on_focus_change(|s: &mut H, on, _| {
                    if !on {
                        s.desk().left(Place::Cell)
                    }
                }),
        )
}

fn stats(s: Sight) -> Option<El> {
    let sel = s.selection();
    let sum = s.sheet().summary(sel).filter(|x| x.count > 1)?;
    // Среднее и сумма целых без формата не должны тянуть хвост из десяти знаков.
    let show = |n: f64| format::number((n * 100.0).round() / 100.0, sum.format);
    let (total, average) = match sum.format {
        Format::Percent(_) => (format::number(sum.sum, sum.format), format::number(sum.average, sum.format)),
        _ => (show(sum.sum), show(sum.average)),
    };
    Some(ui::pill([("Sum", total), ("Average", average), ("Count", sum.count.to_string())]))
}

// --- Листы ----------------------------------------------------------------------------------------

/// У листов Numbers нет отдельных файлов на полке. Строка переключает редактор на одну
/// из таблиц книги, сохраняя и ссылку на оригинал, и текущую правку формулы.
fn numbers_outline<H: Host>(s: Sight) -> Option<ui::Outline> {
    let pages = s.sheet().pages();
    let active = pages[s.sheet().here()].numbers.as_ref()?;
    let folded = s.sheets_folded;
    let picking = points(s.editor);
    let toggle = el().key("numbers-fold").preserve_focus_on_press(picking)
        .on_press(|s: &mut H, tx: &mut Tx| {
            let mut desk = s.desk();
            desk.sheets_folded = !desk.sheets_folded;
            if !desk.sheets_folded {
                let sheet = desk.sheet();
                if let Some(table) = &sheet.pages()[sheet.here()].numbers {
                    tx.scroll_into_view_in("documents", format!("numbers-sheet-{}", table.sheet_id));
                }
            }
        });
    if folded {
        return Some(ui::Outline { toggle, rows: None });
    }
    let mut list = col().key("numbers-outline").w_full();
    let mut seen = std::collections::HashSet::new();
    for (i, page) in pages.iter().enumerate() {
        let Some(table) = &page.numbers else { continue };
        if !seen.insert(table.sheet_id) { continue; }
        let selected = table.sheet_id == active.sheet_id;
        let at = if selected { s.sheet().here() } else {
            s.last_table.get(&table.sheet_id).and_then(|id| s.sheet().place_of(*id)).unwrap_or(i)
        };
        let name = &table.sheet_name;
        let item = row()
            .key(format!("numbers-sheet-{}", table.sheet_id))
            .w_full().pl(24.0).pr(8.0).py(6.0).gap(6.0).items_center().radius(6.0)
            .fill(if selected { H::theme().pressed } else { ui::CLEAR }).hover(ui::hover())
            .role("treeitem").checked(selected).label(name.clone()).preserve_focus_on_press(picking)
            .on_press(move |s: &mut H, tx: &mut Tx| s.desk().open_page(at, tx))
            .child(rune::icon(&ic::FILE_TEXT, 16.0).color(if selected { H::theme().accent } else { muted() }))
            .child(text(name.clone()).font(font(13.0, if selected { 600.0 } else { 400.0 })).grow(1.0).min_w(0.0).wrap_anywhere());
        list = list.child(item);
    }
    Some(ui::Outline { toggle, rows: Some(list) })
}

/// Выбор доступен и со скрытой полкой, и когда вкладки не помещаются по ширине.
fn numbers_button<H: Host>(sheet: &str, picking: bool) -> El {
    row()
        .key("numbers-list")
        .h(26.0).max_w(162.0).px(8.0).gap(5.0).items_center().radius(6.0)
        .hover(ui::hover()).preserve_focus_on_press(picking)
        .role("button").label(tr!("Sheets and tables")).help(sheet)
        .on_press(|s: &mut H, tx: &mut Tx| {
            let mut desk = s.desk();
            desk.menu = Some(Menu::Numbers);
            tx.scroll_into_view(format!("numbers-pick-{}", desk.sheet().here_id()));
        })
        .child(rune::icon(&ic::LIST, 15.0).color(muted()))
        .child(text(sheet).font(font(13.0, 600.0)).min_w(0.0).truncate())
        .child(rune::icon(&ic::CHEVRON_DOWN, 12.0).color(muted()))
}

fn numbers_menu<H: Host>(s: Sight) -> El {
    let mut list = col().w_full().max_h(276.0).scroll(rune::ScrollSpec::default());
    let mut previous = None;
    for (i, page) in s.sheet().pages().iter().enumerate() {
        let Some(table) = &page.numbers else { continue };
        if previous != Some(table.sheet_id) {
            previous = Some(table.sheet_id);
            list = list.child(text(table.sheet_name.clone()).font(font(12.0, 600.0)).color(muted()).w_full().px(9.0).pt(8.0).pb(3.0).wrap_anywhere());
        }
        let on = i == s.sheet().here();
        let item = row()
            .key(format!("numbers-pick-{}", page.id))
            .w_full().px(9.0).py(6.0).gap(6.0).items_center().radius(5.0)
            .fill(if on { H::theme().selected } else { ui::CLEAR }).hover(ui::hover())
            .role("menuitem").checked(on).label(format!("{} — {}", table.sheet_name, table.table_name))
            .preserve_focus_on_press(points(s.editor))
            .on_press(move |s: &mut H, tx: &mut Tx| {
                let mut desk = s.desk();
                desk.menu = None;
                desk.open_page(i, tx);
            })
            .child(el().size(12.0, 12.0).children(on.then(|| rune::icon(&ic::CHECK, 12.0).color(H::theme().accent))))
            .child(text(table.table_name.clone()).font(font(13.0, 400.0)).grow(1.0).min_w(0.0).wrap_anywhere());
        list = list.child(item);
    }
    ui::menu(col().child(list), "numbers-list", |s: &mut H| s.desk().menu = None)
        .w(284.0)
        .anchored("numbers-list", rune::Side::Top, Align::Start, 5.0)
}

/// Вкладки листов под сеткой.
fn tabs<H: Host>(s: Sight) -> El {
    let picking = points(s.editor);
    let pages = s.sheet().pages();
    let numbers = pages[s.sheet().here()].numbers.as_ref();
    let tab = |(i, p): (usize, &crate::sheet::Page)| {
        let on = i == s.sheet().here();
        if s.naming == Some(p.id) {
            let field = text_input(&s.name, font(13.0, 500.0))
                .key(NAME_FIELD)
                .single_line()
                .grow(1.0)
                .min_w(0.0)
                .label(tr!("Sheet name"))
                .caret(accent(), accent().alpha(0.25))
                .on_edit(|s: &mut H| &mut s.desk().editor.name)
                .on_input_key(name_key::<H>)
                .on_focus_change(|s: &mut H, on, _| {
                    if !on {
                        name_page(s)
                    }
                });
            let width = (s.name.text.chars().count() as f32 * 8.0 + 28.0).clamp(64.0, 240.0);
            return row()
                .key(format!("naming-{}", p.id))
                .w(width)
                .h(26.0)
                .px(8.0)
                .items_center()
                .radius(6.0)
                .border(1.0, accent())
                .child(field);
        }
        let name = p.numbers.as_ref().map_or(&p.name, |t| &t.table_name);
        let button = row()
            .key(format!("sheet-{}", p.id))
            .h(26.0)
            .max_w(220.0)
            .px(10.0)
            .items_center()
            .radius(6.0)
            .fill(if on { H::theme().pressed } else { ui::CLEAR })
            .hover(if on { H::theme().pressed } else { ui::hover() })
            .preserve_focus_on_press(picking)
            .role("tab")
            .checked(on)
            .label(name.clone())
            .help(name.clone())
            .on_press(move |s: &mut H, tx: &mut Tx| s.desk().open_page(i, tx))
            .child(
                text(name.clone())
                    .font(font(13.0, if on { 600.0 } else { 400.0 }))
                    .color(if on { ink() } else { muted() })
                    .min_w(0.0)
                    .truncate(),
            );
        if numbers.is_some() {
            return button;
        }
        button
            .on_double_press(move |s: &mut H, tx: &mut Tx| s.desk().start_naming(i, tx))
            .on_secondary_press(move |s: &mut H, at, tx| page_menu(s, i, at, tx))
    };
    // Только видимые вкладки фильтруются. Индексы в книге общие для поиска, формул и кликов.
    let visible = pages.iter().enumerate().filter(|(_, p)| {
        numbers.is_none_or(|sheet| p.numbers.as_ref().is_some_and(|t| t.sheet_id == sheet.sheet_id))
    });
    let list = row()
        .key("sheet-tabs")
        .shrink()
        .min_w(0.0)
        .gap(2.0)
        .items_center()
        .scroll_x()
        .role("tablist")
        .label(if numbers.is_some() { tr!("Tables") } else { tr!("Sheets") })
        .children(visible.map(tab));
    let add = numbers.is_none().then(|| icon_button::<H>("add-sheet", "Add Sheet", &ic::PLUS, false, |s, tx| s.desk().add_page(tx)));
    row()
        .key("sheets")
        .w_full()
        .h(36.0)
        .px(10.0)
        .gap(4.0)
        .items_center()
        .border_sides([1.0, 0.0, 0.0, 0.0], hairline())
        .children(numbers.map(|t| numbers_button::<H>(&t.sheet_name, picking)))
        .child(list)
        .children(add)
}

fn name_key<H: Host>(s: &mut H, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match ev.key {
        Key::Enter => name_page(s),
        Key::Escape => s.desk().naming = None,
        _ => return false,
    }
    tx.blur();
    true
}

/// Записывает имя листа. Негодное не теряется молча: окошко говорит, что не так.
fn name_page<H: Host>(s: &mut H) {
    if let Err(why) = s.desk().finish_naming() {
        s.library_mut().notice = Some(Notice { title: tr!("Can’t rename the sheet").into(), lines: vec![why] });
    }
}

fn page_menu<H: Host>(s: &mut H, at: usize, place: PointerPress, tx: &mut Tx) {
    let count = s.sight().sheet().pages().len();
    let mut menu = PopupMenu::new().item(PopupItem::new("rename", tr!("Rename…"))).item(PopupItem::new("add", tr!("Add Sheet")));
    if count > 1 {
        menu = menu.separator();
        if at > 0 {
            menu = menu.item(PopupItem::new("left", tr!("Move Left")));
        }
        if at + 1 < count {
            menu = menu.item(PopupItem::new("right", tr!("Move Right")));
        }
        menu = menu.separator().item(PopupItem::new("remove", tr!("Delete Sheet")));
    }
    tx.popup_menu(menu, place, move |s: &mut H, picked, tx| match picked {
        Some("rename") => s.desk().start_naming(at, tx),
        Some("add") => {
            s.desk().open_page(at, tx);
            s.desk().add_page(tx);
        }
        Some("left") => s.desk().shift_page(at, -1, tx),
        Some("right") => s.desk().shift_page(at, 1, tx),
        Some("remove") => s.desk().remove_page(at, tx),
        _ => {}
    });
}

// --- Строки и столбцы ------------------------------------------------------------------------------

/// Пункт меню: ключ, название, сочетание клавиш и само действие.
type Line<H> = (&'static str, String, &'static str, Action<H>);

/// Что можно сделать со строками и столбцами выделения. `None` между группами.
fn line_items<H: Host>(s: Sight) -> Vec<Option<Line<H>>> {
    let name = |n: usize, one: &str, many: String| if n == 1 { one.to_owned() } else { many };
    let (rows, cols) = (s.selection().picked(Axis::Rows), s.selection().picked(Axis::Cols));
    let mut out: Vec<Option<Line<H>>> = Vec::new();
    if let Some(n) = rows {
        out.push(Some(("above", name(n, tr!("Add Row Above"), tr!("Add {} Rows Above", n)), "alt+up", |s, tx| {
            add_lines(s, Axis::Rows, false, tx)
        })));
        out.push(Some(("below", name(n, tr!("Add Row Below"), tr!("Add {} Rows Below", n)), "alt+down", |s, tx| {
            add_lines(s, Axis::Rows, true, tx)
        })));
    }
    if let Some(n) = cols {
        out.push(Some(("before", name(n, tr!("Add Column Before"), tr!("Add {} Columns Before", n)), "alt+left", |s, tx| {
            add_lines(s, Axis::Cols, false, tx)
        })));
        out.push(Some(("after", name(n, tr!("Add Column After"), tr!("Add {} Columns After", n)), "alt+right", |s, tx| {
            add_lines(s, Axis::Cols, true, tx)
        })));
    }
    out.push(None);
    // Сочетание удаляет только то, что выделено целиком, см. `Desk::key`.
    let minus = if rows.is_none() || cols.is_none() { "mod+minus" } else { "" };
    if let Some(n) = rows {
        out.push(Some(("drop-rows", name(n, tr!("Delete Row"), tr!("Delete {} Rows", n)), minus, |s, tx| {
            s.desk().drop_lines(Axis::Rows, tx)
        })));
    }
    if let Some(n) = cols {
        out.push(Some(("drop-columns", name(n, tr!("Delete Column"), tr!("Delete {} Columns", n)), minus, |s, tx| {
            s.desk().drop_lines(Axis::Cols, tx)
        })));
    }
    out.push(None);
    if s.sheet().layout().frozen != (0, 0) {
        out.push(Some(("unfreeze", tr!("Unfreeze Panes").into(), "", |s, tx| freeze(s, (0, 0), tx))));
    }
    out.push(Some(("freeze-top", tr!("Freeze Top Row").into(), "", |s, tx| freeze(s, (1, 0), tx))));
    out.push(Some(("freeze-left", tr!("Freeze First Column").into(), "", |s, tx| freeze(s, (0, 1), tx))));
    if s.anchor != Pos::default() {
        out.push(Some(("freeze", tr!("Freeze Above and Left").into(), "", |s, tx| {
            let at = s.sight().anchor;
            freeze(s, (at.row, at.col), tx);
        })));
    }
    out.push(Some(("fit", tr!("Auto Row Height").into(), "", |s, tx| {
        let mut d = s.desk();
        d.commit(tx);
        d.menu = None;
        let r = d.selection();
        d.sheet_mut().lay(|l| l.heights.retain(|row, _| !((r.lo.row..=r.hi.row).contains(row))));
    })));
    out
}

fn warn<H: Host>(s: &mut H, why: &str) {
    s.library_mut().notice = Some(Notice { title: tr!("Cell Layout").into(), lines: vec![why.into()] });
}

fn freeze<H: Host>(s: &mut H, at: (usize, usize), tx: &mut Tx) {
    let mut d = s.desk();
    d.commit(tx);
    d.menu = None;
    if d.sheet().layout().merges.iter().any(|m| m.crosses(at)) {
        return warn(s, tr!("A frozen edge can’t run through merged cells."));
    }
    let [w, h] = d.scroll.get().viewport;
    let g = d.sight().geo();
    if at != (0, 0) && (g.row_y(at.0) >= h - HEADER - ROW || g.col_x(at.1) >= w - GUTTER - MIN_COL) {
        return warn(s, tr!("Leave room to scroll. Select a cell closer to the top left."));
    }
    d.sheet_mut().lay(|l| l.frozen = at);
}

fn merge<H: Host>(s: &mut H, tx: &mut Tx) {
    let mut d = s.desk();
    d.commit(tx);
    d.menu = None;
    let r = d.selection();
    let layout = d.sheet().layout();
    if layout.merges.iter().any(|m| m.meets(r)) {
        d.sheet_mut().lay(|l| l.unmerge(r));
    } else if r.is_single() || r.hi.row - r.lo.row + 1 == ROWS || r.hi.col - r.lo.col + 1 == COLS {
        return warn(s, tr!("Select a block of cells to merge, not whole rows or columns."));
    } else if r.crosses(layout.frozen) {
        return warn(s, tr!("A frozen edge can’t run through merged cells."));
    } else if d.sheet().cells().filter(|(p, v, _)| r.contains(*p) && !v.is_empty()).nth(1).is_some() {
        return warn(s, tr!("Keep just one value in the selection before merging. Nothing was deleted."));
    } else if layout.hidden.range(r.lo.row..=r.hi.row).next().is_some() {
        return warn(s, tr!("Show all rows before merging cells."));
    } else {
        d.sheet_mut().merge(r);
    }
    d.select(r.lo, r.lo, tx);
}

fn cell_items<H: Host>(s: Sight) -> El {
    let st = s.sheet().style(s.anchor);
    let merged = s.sheet().layout().merges.iter().any(|m| m.meets(s.selection()));
    let mut list = col()
        .child(menu_item("Wrap Text", st.wrap, None, move |s: &mut H, tx| s.desk().restyle(tx, |v| v.wrap = !st.wrap)))
        .child(menu_item(if merged { "Unmerge Cells" } else { "Merge Cells" }, false, None, merge::<H>))
        .child(ui::menu_line());
    for (name, align) in [("Align Top", VAlign::Top), ("Align Middle", VAlign::Middle), ("Align Bottom", VAlign::Bottom)] {
        let on = st.valign.unwrap_or(VAlign::Middle) == align;
        list = list.child(menu_item(name, on, None, move |s: &mut H, tx| s.desk().restyle(tx, |v| v.valign = Some(align))));
    }
    list = list.child(ui::menu_line());
    for name in ["All Borders", "Outside Borders", "Bottom Border", "Thick Outside Borders", "No Borders"] {
        list = list.child(menu_item(name, false, None, move |s: &mut H, tx| {
            let mut d = s.desk();
            d.commit(tx);
            d.menu = None;
            let r = d.sheet().used(d.selection());
            let kind = if name == "Thick Outside Borders" { LineKind::Thick } else { LineKind::Thin };
            d.sheet_mut().border(r, |p, side| {
                let edge = [p.row == r.lo.row, p.col == r.hi.col, p.row == r.hi.row, p.col == r.lo.col];
                match name {
                    "No Borders" => Some(None),
                    "Bottom Border" if side != sheet::BOTTOM || !edge[side] => None,
                    "Outside Borders" | "Thick Outside Borders" if !edge[side] => None,
                    _ => Some(Some(sheet::Line { kind, color: None })),
                }
            });
        }));
    }
    list
}

/// Меню правой кнопки на ячейках, номерах строк и буквах столбцов.
fn cells_menu<H: Host>(s: &mut H, at: PointerPress, tx: &mut Tx) {
    let mut menu = PopupMenu::new()
        .item(PopupItem::new("cut", tr!("Cut")))
        .item(PopupItem::new("copy", tr!("Copy")))
        .item(PopupItem::new("paste", tr!("Paste")))
        .separator();
    for item in line_items::<H>(s.sight()) {
        menu = match item {
            Some((id, name, keys, _)) => {
                let item = PopupItem::new(id, name);
                menu.item(match keys.parse() {
                    Ok(keys) => item.key_equivalent(keys),
                    Err(_) => item,
                })
            }
            None => menu.separator(),
        };
    }
    let menu = menu.separator().item(PopupItem::new("clear", tr!("Clear Contents")));
    tx.popup_menu(menu, at, |s: &mut H, picked, tx| match picked {
        Some("cut") => s.desk().cut(tx),
        Some("copy") => s.desk().copy(tx),
        Some("paste") => paste(s, tx),
        Some("clear") => s.desk().clear(),
        Some(id) => {
            if let Some((_, _, _, f)) = line_items::<H>(s.sight()).into_iter().flatten().find(|i| i.0 == id) {
                f(s, tx);
            }
        }
        None => {}
    });
}

// --- Меню -----------------------------------------------------------------------------------------

fn menu<H: Host>(s: &H, compact: bool) -> Option<El> {
    let sight = s.sight();
    let menu = sight.menu?;
    let st = sight.sheet().style(sight.anchor);
    let mut list = col();
    let anchor = match menu {
        Menu::Numbers => return Some(numbers_menu::<H>(sight)),
        Menu::Format => {
            let rare = Some(st.format).filter(|f| matches!(f, Format::Currency(_)) && !Format::MENU.contains(f));
            let mut formats = Format::MENU.to_vec();
            let last = formats.iter().rposition(|f| matches!(f, Format::Currency(_))).map_or(0, |i| i + 1);
            formats.splice(last..last, rare);
            for f in formats {
                let on = f.name() == st.format.name();
                let name = match f {
                    Format::Currency(c) => format!("{} ({})", shelf::lang::t(c.name()), c.sign()),
                    f => f.name().into(),
                };
                list = list.child(menu_item(&name, on, None, move |s: &mut H, tx| s.desk().restyle(tx, |st| st.format = f)));
            }
            "menu-format"
        }
        Menu::Color => {
            for (name, c) in TEXT_COLORS {
                let dot = Color::srgb(c.unwrap_or(0x1D1D1F));
                list = list.child(menu_item(name, st.color == c, Some(dot), move |s: &mut H, tx| {
                    s.desk().restyle(tx, |st| st.color = c);
                }));
            }
            "menu-color"
        }
        Menu::Fill => {
            for (name, c) in FILLS {
                let dot = Color::srgb(c.unwrap_or(0xFFFFFF));
                list = list.child(menu_item(name, st.fill == c, Some(dot), move |s: &mut H, tx| {
                    s.desk().restyle(tx, |st| (st.fill, st.fill_alpha) = (c, None));
                }));
            }
            "menu-fill"
        }
        Menu::Cells => {
            list = cell_items::<H>(sight);
            if compact {
                let tools = style_buttons::<H>(row().w_full().justify_center(), sight, true);
                list = col().child(tools).child(ui::menu_line()).child(list.w_full());
            }
            "menu-cells"
        }
        Menu::Data => {
            list = crate::data::menu::<H>(sight);
            "menu-data"
        }
        Menu::Lines => {
            for item in line_items::<H>(sight) {
                list = list.child(match item {
                    Some((_, name, _, f)) => menu_item(&name, false, None, f),
                    None => ui::menu_line(),
                });
            }
            "menu-lines"
        }
        Menu::Chart => {
            for what in What::ALL {
                list = list.child(menu_item(what.name(), false, None, move |s: &mut H, tx| chart_view::insert(s, what, tx)));
            }
            if compact { "menu-more" } else { "menu-chart" }
        }
        Menu::More => {
            if compact && can_chart(s) {
                list = list.child(menu_item("Insert Chart", false, None, open_menu::<H>(Menu::Chart)));
            }
            let items: [(&str, Action<H>); 6] = [
                ("Undo", |s, tx| s.desk().undo(tx)),
                ("Redo", |s, tx| s.desk().redo(tx)),
                ("Clear Contents", |s, _| s.desk().clear()),
                ("Clear Formatting", |s, tx| s.desk().restyle(tx, |st| *st = Default::default())),
                ("Find…", H::start_find),
                ("Export…", H::export),
            ];
            let last: [(&str, Action<H>); 2] = [("Rename…", H::start_rename), ("Move to Trash…", H::ask_delete)];
            for (name, f) in items.into_iter().chain(s.cloud_items()).chain(last) {
                if name == "Export…" {
                    list = list.child(ui::menu_line());
                }
                list = list.child(menu_item(name, false, None, move |s: &mut H, tx| {
                    s.desk().menu = None;
                    f(s, tx);
                }));
            }
            "menu-more"
        }
    };
    let anchor = if compact && matches!(menu, Menu::Color | Menu::Fill) { "menu-cells" } else { anchor };
    let panel = ui::menu(list, anchor, |s: &mut H| s.desk().menu = None);
    Some(if compact && menu == Menu::Cells { panel.w(216.0) } else { panel })
}

fn menu_item<H: Host>(name: &str, on: bool, dot: Option<Color>, f: impl Fn(&mut H, &mut Tx) + 'static) -> El {
    ui::menu_item(H::theme(), name, on, dot, f)
}
