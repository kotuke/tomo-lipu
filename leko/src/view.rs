//! Окно таблицы: панель инструментов, строка формул и сетка.

use shelf::ui::{self, dropdown, font, gap, hairline, ink, muted, red, swatch_button, white};
use shelf::{Shell, icons as ic, tr};
use rune::tok::TextStyle;
use rune::{Align, Color, Cursor, Cx, El, Icon, Tx, col, el, row, text, text_input};

use crate::format::{self, Format};
use crate::formula::{COLS, Pos, ROWS, Range, col_name};
use crate::sheet::HAlign;
use crate::state::*;

type Action = fn(&mut App, &mut Tx);

shelf::palette! {
    grid_line = Color::srgb(0xEDEDF0);
    head_on = Color::srgb(0xE4F1E7);
    head = Color::srgb(0xFBFBFC);
    accent = Color::srgb(0x3F9B56);
    tint = Color::srgba(0x3F9B561A);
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
fn cell_font(bold: bool, italic: bool) -> TextStyle {
    let f = font(13.0, if bold { 600.0 } else { 400.0 }).features("'tnum' 1");
    if italic { f.italic() } else { f }
}

pub fn view(s: &App, cx: &mut Cx<App>) -> El {
    let main = col().child(toolbar(s)).child(formula_bar(s)).child(grid(s));
    ui::frame(s, cx, main, menu(s))
}

fn icon_button(key: &'static str, label: &'static str, i: &'static Icon, on: bool, f: Action) -> El {
    ui::icon_button(App::theme(), key, label, i, on, f)
}

fn open_menu(m: Menu) -> impl Fn(&mut App, &mut Tx) {
    move |s, _| s.menu = Some(m)
}

// --- Панель инструментов и строка формул ----------------------------------------------------------

fn toolbar(s: &App) -> El {
    let st = s.sheet().style(s.anchor);
    let align = s.sheet().align(s.anchor);
    ui::toolbar(s)
        .child(dropdown("menu-format", "Number Format", st.format.name(), open_menu(Menu::Format)))
        .child(gap())
        .child(icon_button("bold", "Bold", &ic::BOLD, st.bold, App::toggle_bold))
        .child(icon_button("italic", "Italic", &ic::ITALIC, st.italic, App::toggle_italic))
        .child(swatch_button(
            "menu-color",
            "Text Color",
            &ic::LETTER_A,
            st.color.map_or(ink(), Color::srgb),
            open_menu(Menu::Color),
        ))
        .child(swatch_button(
            "menu-fill",
            "Fill Color",
            &ic::BUCKET_DROPLET,
            Color::srgb(st.fill.unwrap_or(0xE4E4E7)),
            open_menu(Menu::Fill),
        ))
        .child(gap())
        .child(icon_button("align-left", "Align Left", &ic::ALIGN_LEFT, align == HAlign::Left, |s, tx| {
            s.set_align(HAlign::Left, tx);
        }))
        .child(icon_button("align-center", "Align Center", &ic::ALIGN_CENTER, align == HAlign::Center, |s, tx| {
            s.set_align(HAlign::Center, tx);
        }))
        .child(icon_button("align-right", "Align Right", &ic::ALIGN_RIGHT, align == HAlign::Right, |s, tx| {
            s.set_align(HAlign::Right, tx);
        }))
        .child(gap())
        .child(icon_button("sum", "Insert Sum", &ic::SUM, false, App::auto_sum))
        .child(icon_button("menu-more", "More", &ic::DOTS_CIRCLE_HORIZONTAL, false, |s, _| s.menu = Some(Menu::More)))
}

fn formula_bar(s: &App) -> El {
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
            .on_edit(|s: &mut App| &mut s.field)
            .on_input_key(App::field_key)
            .on_focus_change(|s: &mut App, on, _| if on { s.edit_bar() } else { s.store() })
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

fn grid(s: &App) -> El {
    let width = GUTTER + s.doc().col_x(COLS);
    let numbers = col()
        .key("numbers")
        .sticky_left(0.0)
        .w(GUTTER)
        .fill(head())
        .growth(rune::GrowthSpec::default())
        .virtual_rows(ROWS, ROW, |_: &App, i| i.to_string().into(), row_number);
    let rows = col()
        .key("rows")
        .w(width - GUTTER)
        .on_drag(|s: &mut App, d, tx| s.drag_cells(d, tx))
        .growth(rune::GrowthSpec::default())
        .virtual_rows(ROWS, ROW, |_: &App, i| i.to_string().into(), grid_row);
    let scroll = s.scroll.clone();
    let view = col()
        .key(GRID)
        .w_full()
        .h_full()
        .scroll_xy()
        .on_scroll_offset(move |p| scroll.set(p))
        .child(col().w(width).child(header(s, width)).child(row().w(width).child(numbers).child(rows)));
    el().w_full().grow(1.0).min_h(0.0).child(view).children(stats(s))
}

fn header(s: &App, width: f32) -> El {
    let sel = s.selection();
    let corner = el()
        .key("corner")
        .sticky_left(0.0)
        .size(GUTTER, HEADER)
        .fill(head())
        .border_sides([0.0, 1.0, 1.0, 0.0], hairline());
    let mut line = row().key("header").sticky_top(0.0).w(width).h(HEADER).fill(head()).child(corner);
    for c in 0..COLS {
        let on = (sel.lo.col..=sel.hi.col).contains(&c);
        let grip = el()
            .key("grip")
            .pin(None, Some(0.0), Some(0.0), Some(0.0))
            .w(6.0)
            .cursor(Cursor::ResizeColumn)
            .on_drag(move |s: &mut App, d, _| s.resize_col(c, d));
        line = line.child(
            el().key(format!("col-{}", col_name(c)))
                .w(s.doc().widths[c])
                .h(HEADER)
                .center()
                .fill(if on { head_on() } else { head() })
                .border_sides([0.0, 0.0, 1.0, 0.0], hairline())
                .on_drag(move |s: &mut App, d, tx| s.drag_cols(c, d, tx))
                .child(header_text(col_name(c).to_string(), on))
                .child(el().pin(None, Some(4.0), Some(0.0), Some(4.0)).w(1.0).fill(hairline()))
                .child(grip),
        );
    }
    line
}

fn header_text(t: String, on: bool) -> El {
    text(t)
        .font(font(11.0, if on { 600.0 } else { 400.0 }).features("'tnum' 1"))
        .color(if on { Color::srgb(0x2F7A44) } else { muted() })
}

fn row_number(s: &App, r: usize) -> El {
    let sel = s.selection();
    let on = (sel.lo.row..=sel.hi.row).contains(&r);
    el().size(GUTTER, ROW)
        .center()
        .fill(if on { head_on() } else { head() })
        .border_sides([0.0, 1.0, 0.0, 0.0], hairline())
        .on_drag(move |s: &mut App, d, tx| s.drag_rows(r, d, tx))
        .child(header_text((r + 1).to_string(), on))
}

fn grid_row(s: &App, r: usize) -> El {
    let sel = s.selection();
    let on = (sel.lo.row..=sel.hi.row).contains(&r);
    // Маркер и редактор выходят за край строки, поэтому она рисуется поверх следующей.
    let above = r == sel.hi.row || s.editing.is_some_and(|e| e.pos.row == r);
    let mut line = row().w_full().h(ROW).paint_order(i16::from(above));
    for c in 0..COLS {
        line = line.child(cell(s, Pos::new(r, c), sel));
    }
    if on {
        line = line.child(outline(s, sel, r, accent(), 2.0));
    }
    if let Some(f) = s.filling.filter(|f| (f.lo.row..=f.hi.row).contains(&r)) {
        line = line.child(outline(s, f, r, accent().alpha(0.6), 1.0));
    }
    if r == sel.hi.row && s.editing.is_none() && sel.hi != Pos::new(ROWS - 1, COLS - 1) {
        line = line.child(fill_handle(s, sel));
    }
    if let Some(e) = s.editing.filter(|e| e.place == Place::Cell && e.pos.row == r) {
        line = line.child(cell_editor(s, e.pos));
    }
    line
}

fn cell(s: &App, p: Pos, sel: Range) -> El {
    let sheet = s.sheet();
    let st = sheet.style(p);
    let mut e = row()
        .w(s.doc().widths[p.col])
        .h(ROW)
        .px(8.0)
        .items_center()
        .border_sides([0.0, 1.0, 1.0, 0.0], grid_line());
    if let Some(fill) = st.fill {
        e = e.fill(Color::srgb(fill));
    }
    if sel.contains(p) && !sel.is_single() {
        let mut shade = el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(tint());
        if p == s.anchor {
            shade = shade.border(1.0, accent());
        }
        e = e.child(shade);
    }
    // Правка из строки формул видна в ячейке сразу, ещё до ввода.
    let shown = match s.editing {
        Some(ed) if ed.pos == p => s.field.text.clone(),
        _ => sheet.display(p),
    };
    if shown.is_empty() {
        return e;
    }
    let color = if sheet.is_alert(p) { red() } else { st.color.map_or(ink(), Color::srgb) };
    let align = match sheet.align(p) {
        HAlign::Left => Align::Start,
        HAlign::Center => Align::Center,
        HAlign::Right => Align::End,
    };
    let label = format!("{p}, {shown}");
    e.key(p.to_string()).child(
        text(shown).label(label).font(cell_font(st.bold, st.italic)).color(color).grow(1.0).min_w(0.0).align(align).truncate(),
    )
}

/// Часть рамки диапазона, которая приходится на строку `r`.
fn outline(s: &App, range: Range, r: usize, color: Color, w: f32) -> El {
    let x = s.doc().col_x(range.lo.col);
    let width = s.doc().col_x(range.hi.col) + s.doc().widths[range.hi.col] - x;
    let side = |on: bool| if on { w } else { 0.0 };
    // На 1 pt левее, чтобы рамка легла поверх линии сетки, а не рядом с ней.
    el().absolute(x - 1.0, 0.0)
        .size(width + 1.0, ROW)
        .border_sides([side(r == range.lo.row), w, side(r == range.hi.row), w], color)
}

fn fill_handle(s: &App, sel: Range) -> El {
    let x = s.doc().col_x(sel.hi.col) + s.doc().widths[sel.hi.col];
    el().key("fill-handle")
        .absolute(x - 6.0, ROW - 6.0)
        .size(10.0, 10.0)
        .center()
        .cursor(Cursor::Crosshair)
        .on_drag(|s: &mut App, d, tx| s.drag_fill(d, tx))
        .child(el().size(9.0, 9.0).radius(4.5).fill(accent()).border(1.0, white()))
}

fn cell_editor(s: &App, p: Pos) -> El {
    let st = s.sheet().style(p);
    // Поле растёт вместе с текстом, чтобы длинная формула не пряталась в узком столбце.
    let width = s.doc().widths[p.col].max(s.field.text.chars().count() as f32 * 8.0 + 24.0).min(420.0);
    row()
        .absolute(s.doc().col_x(p.col) - 1.0, 0.0)
        .size(width + 1.0, ROW)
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
                .on_edit(|s: &mut App| &mut s.field)
                .on_input_key(App::field_key)
                .on_focus_change(|s: &mut App, on, _| if !on { s.store() }),
        )
}

fn stats(s: &App) -> Option<El> {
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

// --- Меню -----------------------------------------------------------------------------------------

fn menu(s: &App) -> Option<El> {
    let menu = s.menu?;
    let st = s.sheet().style(s.anchor);
    let mut list = col();
    let anchor = match menu {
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
                list = list.child(menu_item(&name, on, None, move |s, tx| s.restyle(tx, |st| st.format = f)));
            }
            "menu-format"
        }
        Menu::Color => {
            for (name, c) in TEXT_COLORS {
                let dot = Color::srgb(c.unwrap_or(0x1D1D1F));
                list = list.child(menu_item(name, st.color == c, Some(dot), move |s, tx| {
                    s.restyle(tx, |st| st.color = c);
                }));
            }
            "menu-color"
        }
        Menu::Fill => {
            for (name, c) in FILLS {
                let dot = Color::srgb(c.unwrap_or(0xFFFFFF));
                list = list.child(menu_item(name, st.fill == c, Some(dot), move |s, tx| {
                    s.restyle(tx, |st| st.fill = c);
                }));
            }
            "menu-fill"
        }
        Menu::More => {
            let items: [(&str, Action); 5] = [
                ("Undo", App::undo),
                ("Redo", App::redo),
                ("Clear Contents", |s, _| s.clear()),
                ("Clear Formatting", |s, tx| s.restyle(tx, |st| *st = Default::default())),
                ("Export…", App::export),
            ];
            let last: [(&str, Action); 2] = [("Rename…", App::start_rename), ("Move to Trash…", App::ask_delete)];
            for (name, f) in items.into_iter().chain(s.google_items()).chain(last) {
                if name == "Export…" {
                    list = list.child(ui::menu_line());
                }
                list = list.child(menu_item(name, false, None, move |s, tx| {
                    s.menu = None;
                    f(s, tx);
                }));
            }
            "menu-more"
        }
    };
    Some(ui::menu(list, anchor, |s: &mut App| s.menu = None))
}

fn menu_item(name: &str, on: bool, dot: Option<Color>, f: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    ui::menu_item(App::theme(), name, on, dot, f)
}
