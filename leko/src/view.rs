//! Окно таблицы: панель инструментов, строка формул и сетка.

use shelf::ui::{self, GRAPHITE, dropdown, font, gap, hairline, ink, muted, red, swatch_button, tone, white};
use shelf::{Notice, commands, find, icons as ic, tr};
use rune::tok::TextStyle;
use rune::{Align, Color, Cursor, Cx, El, Icon, Key, KeyEvent, PointerEvent, PointerPress, PopupItem, PopupMenu, Tx, col, el, row, text, text_input};

use crate::format::{self, Format};
use crate::formula::{COLS, Pos, ROWS, Range, col_name};
use crate::lines::Axis;
use crate::sheet::{HAlign, PageId};
use crate::state::*;

type Action<H> = fn(&mut H, &mut Tx);

shelf::palette! {
    grid_line = Color::srgb(0xEDEDF0);
    head_on = tone(0xE4F1E7, 0xE7E7EA);
    head = Color::srgb(0xFBFBFC);
    accent = tone(0x3F9B56, GRAPHITE);
    tint = accent().alpha(0.1);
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

pub fn view<H: Host>(s: &H, cx: &mut Cx<H>) -> El {
    // Ключ отличает редакторы друг от друга, когда в одном окне открывают документы разных видов.
    let main = col().key("sheet-editor").child(toolbar(s, cx)).children(find::bar(s)).child(formula_bar::<H>(s.sight())).child(grid(s)).child(tabs::<H>(s.sight()));
    ui::frame(s, cx, main, menu(s))
}

fn icon_button<H: Host>(key: &'static str, label: &'static str, i: &'static Icon, on: bool, f: Action<H>) -> El {
    ui::icon_button(H::theme(), key, label, i, on, f)
}

fn open_menu<H: Host>(m: Menu) -> impl Fn(&mut H, &mut Tx) {
    move |s, _| s.desk().menu = Some(m)
}

// --- Панель инструментов и строка формул ----------------------------------------------------------

fn toolbar<H: Host>(s: &H, cx: &Cx<H>) -> El {
    let bar = ui::toolbar(s, cx);
    let corner = s.corner();
    let s = s.sight();
    let st = s.sheet().style(s.anchor);
    let align = s.sheet().align(s.anchor);
    bar.child(dropdown("menu-format", "Number Format", st.format.name(), open_menu::<H>(Menu::Format)))
        .child(gap())
        .child(icon_button("bold", "Bold", &ic::BOLD, st.bold, |s: &mut H, tx| s.desk().toggle_bold(tx)))
        .child(icon_button("italic", "Italic", &ic::ITALIC, st.italic, |s: &mut H, tx| s.desk().toggle_italic(tx)))
        .child(swatch_button(
            "menu-color",
            "Text Color",
            &ic::LETTER_A,
            st.color.map_or(ink(), Color::srgb),
            open_menu::<H>(Menu::Color),
        ))
        .child(swatch_button(
            "menu-fill",
            "Fill Color",
            &ic::BUCKET_DROPLET,
            Color::srgb(st.fill.unwrap_or(0xE4E4E7)),
            open_menu::<H>(Menu::Fill),
        ))
        .child(gap())
        .child(icon_button("align-left", "Align Left", &ic::ALIGN_LEFT, align == HAlign::Left, |s: &mut H, tx| {
            s.desk().set_align(HAlign::Left, tx);
        }))
        .child(icon_button("align-center", "Align Center", &ic::ALIGN_CENTER, align == HAlign::Center, |s: &mut H, tx| {
            s.desk().set_align(HAlign::Center, tx);
        }))
        .child(icon_button("align-right", "Align Right", &ic::ALIGN_RIGHT, align == HAlign::Right, |s: &mut H, tx| {
            s.desk().set_align(HAlign::Right, tx);
        }))
        .child(gap())
        .child(icon_button("sum", "Insert Sum", &ic::SUM, false, |s: &mut H, tx| s.desk().auto_sum(tx)))
        .child(icon_button("menu-lines", "Rows and Columns", &ic::TABLE_PLUS, false, |s: &mut H, _| s.desk().menu = Some(Menu::Lines)))
        .child(icon_button("menu-more", "More", &ic::DOTS_CIRCLE_HORIZONTAL, false, |s: &mut H, _| s.desk().menu = Some(Menu::More)))
        .children(corner)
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

fn grid<H: Host>(h: &H) -> El {
    let s = h.sight();
    let width = GUTTER + s.book.col_x(COLS);
    let numbers = col()
        .key("numbers")
        .sticky_left(0.0)
        .w(GUTTER)
        .fill(head())
        .on_secondary_press_local(|s: &mut H, e, tx| {
            let row = row_at(e);
            s.desk().aim(Pos::new(row, 0), Pos::new(row, COLS - 1), tx);
            cells_menu(s, e.window(), tx);
        })
        .growth(rune::GrowthSpec::default())
        .virtual_rows(ROWS, ROW, |_: &H, i| i.to_string().into(), row_number::<H>);
    let rows = col()
        .key("rows")
        // Щелчок, который вписывает ссылку в формулу, не должен заканчивать её правку.
        .preserve_focus_on_press(points(s.editor))
        .w(width - GUTTER)
        .on_drag(|s: &mut H, d, tx| s.desk().drag_cells(d, tx))
        .on_secondary_press_local(|s: &mut H, e, tx| {
            let p = Pos::new(row_at(e), s.sight().book.col_at(e.x));
            s.desk().aim(p, p, tx);
            cells_menu(s, e.window(), tx);
        })
        .growth(rune::GrowthSpec::default())
        .virtual_rows(ROWS, ROW, |_: &H, i| i.to_string().into(), grid_row::<H>);
    let scroll = s.scroll.clone();
    let view = col()
        .key(GRID)
        .w_full()
        .h_full()
        .scroll_xy()
        .on_scroll_offset(move |p| scroll.set(p))
        .on_scroll_offset_state(|s: &mut H, p, tx| {
            if !s.desk().look(p) {
                tx.live_only();
            }
        })
        .child(col().w(width).child(header::<H>(s, width)).child(row().w(width).child(numbers).child(rows)));
    el().w_full().grow(1.0).min_h(0.0).child(view).children(stats(s))
}

fn row_at(e: PointerEvent) -> usize {
    ((e.y / ROW).max(0.0) as usize).min(ROWS - 1)
}

fn header<H: Host>(s: Sight, width: f32) -> El {
    let sel = s.selection();
    let corner = el()
        .key("corner")
        .sticky_left(0.0)
        .size(GUTTER, HEADER)
        .fill(head())
        .border_sides([0.0, 1.0, 1.0, 0.0], hairline());
    let mut line = row().key("header").sticky_top(0.0).w(width).h(HEADER).fill(head()).child(corner);
    line = line.child(el().w(s.book.col_x(s.window.start)));
    for c in s.window.clone() {
        let on = (sel.lo.col..=sel.hi.col).contains(&c);
        let grip = el()
            .key("grip")
            .pin(None, Some(0.0), Some(0.0), Some(0.0))
            .w(6.0)
            .cursor(Cursor::ResizeColumn)
            .on_drag(move |s: &mut H, d, _| s.desk().resize_col(c, d));
        line = line.child(
            el().key(format!("col-{}", col_name(c)))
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
                .child(grip),
        );
    }
    line
}

fn header_text(t: String, on: bool) -> El {
    text(t)
        .font(font(11.0, if on { 600.0 } else { 400.0 }).features("'tnum' 1"))
        .color(if on { tone(0x2F7A44, 0x1D1D1F) } else { muted() })
}

fn row_number<H: Host>(s: &H, r: usize) -> El {
    let sel = s.sight().selection();
    let on = (sel.lo.row..=sel.hi.row).contains(&r);
    el().size(GUTTER, ROW)
        .center()
        .fill(if on { head_on() } else { head() })
        .border_sides([0.0, 1.0, 0.0, 0.0], hairline())
        .on_drag(move |s: &mut H, d, tx| s.desk().drag_rows(r, d, tx))
        .child(header_text((r + 1).to_string(), on))
}

fn grid_row<H: Host>(s: &H, r: usize) -> El {
    let places = places(s);
    let s = s.sight();
    let sel = s.selection();
    let on = (sel.lo.row..=sel.hi.row).contains(&r);
    // Маркер и редактор выходят за край строки, поэтому она рисуется поверх следующей.
    let above = r == sel.hi.row || s.editing.is_some_and(|e| e.pos.row == r);
    let mut line = row().w_full().h(ROW).paint_order(i16::from(above));
    line = line.child(el().w(s.book.col_x(s.window.start)));
    for c in s.window.clone() {
        line = line.child(cell(s, &places, Pos::new(r, c), sel));
    }
    if on {
        line = line.child(outline(s, sel, r, accent(), 2.0));
    }
    if let Some(f) = s.filling.filter(|f| (f.lo.row..=f.hi.row).contains(&r)) {
        line = line.child(outline(s, f, r, accent().alpha(0.6), 1.0));
    }
    let pointed = s.pointed.as_ref().filter(|p| p.page == s.sheet().here_id() && (p.range.lo.row..=p.range.hi.row).contains(&r));
    if let Some(p) = pointed {
        line = line.child(outline(s, p.range, r, accent().alpha(0.6), 1.5));
    }
    if r == sel.hi.row && s.editing.is_none() && sel.hi != Pos::new(ROWS - 1, COLS - 1) {
        line = line.child(fill_handle::<H>(s, sel));
    }
    if let Some(e) = s.editing.filter(|e| e.place == Place::Cell && e.pos.row == r && e.page == s.sheet().here_id()) {
        line = line.child(cell_editor::<H>(s, e.pos));
    }
    line
}

fn cell(s: Sight, places: &[(PageId, Pos)], p: Pos, sel: Range) -> El {
    let sheet = s.sheet();
    let st = sheet.style(p);
    let mut e = row()
        .w(s.book.widths()[p.col])
        .h(ROW)
        .px(8.0)
        .items_center()
        .border_sides([0.0, 1.0, 1.0, 0.0], grid_line());
    if let Some(fill) = st.fill {
        e = e.fill(Color::srgb(fill));
    }
    // Места идут по строкам и столбцам.
    if commands::lit(s.book).binary_search(&(s.sheet().here_id(), p)).is_ok() {
        e = e.child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(ui::edited()));
    }
    if !places.is_empty() && is_found(s, places, p) {
        let color = if p == s.anchor { find::here_tint() } else { find::match_tint() };
        e = e.child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(color));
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
        Some(ed) if ed.pos == p && ed.page == sheet.here_id() => s.field.text.clone(),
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
fn outline(s: Sight, range: Range, r: usize, color: Color, w: f32) -> El {
    let x = s.book.col_x(range.lo.col);
    let width = s.book.col_x(range.hi.col) + s.book.widths()[range.hi.col] - x;
    let side = |on: bool| if on { w } else { 0.0 };
    // На 1 pt левее, чтобы рамка легла поверх линии сетки, а не рядом с ней.
    el().absolute(x - 1.0, 0.0)
        .size(width + 1.0, ROW)
        .border_sides([side(r == range.lo.row), w, side(r == range.hi.row), w], color)
}

fn fill_handle<H: Host>(s: Sight, sel: Range) -> El {
    let x = s.book.col_x(sel.hi.col) + s.book.widths()[sel.hi.col];
    el().key("fill-handle")
        .absolute(x - 6.0, ROW - 6.0)
        .size(10.0, 10.0)
        .center()
        .cursor(Cursor::Crosshair)
        .on_drag(|s: &mut H, d, tx| s.desk().drag_fill(d, tx))
        .child(el().size(9.0, 9.0).radius(4.5).fill(accent()).border(1.0, white()))
}

fn cell_editor<H: Host>(s: Sight, p: Pos) -> El {
    let st = s.sheet().style(p);
    // Поле растёт вместе с текстом, чтобы длинная формула не пряталась в узком столбце.
    let width = s.book.widths()[p.col].max(s.field.text.chars().count() as f32 * 8.0 + 24.0).min(420.0);
    row()
        .absolute(s.book.col_x(p.col) - 1.0, 0.0)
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
                .on_edit(|s: &mut H| &mut s.desk().editor.field)
                .on_input_key(field_key::<H>)
                .on_focus_change(|s: &mut H, on, _| if !on { s.desk().left(Place::Cell) }),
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

/// Вкладки листов под сеткой.
fn tabs<H: Host>(s: Sight) -> El {
    let picking = points(s.editor);
    let pages = s.sheet().pages();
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
                .on_focus_change(|s: &mut H, on, _| if !on { name_page(s) });
            let width = (s.name.text.chars().count() as f32 * 8.0 + 28.0).clamp(64.0, 240.0);
            return row().key(format!("naming-{}", p.id)).w(width).h(26.0).px(8.0).items_center().radius(6.0).border(1.0, accent()).child(field);
        }
        row()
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
            .label(p.name.clone())
            .on_press(move |s: &mut H, tx: &mut Tx| s.desk().open_page(i, tx))
            .on_double_press(move |s: &mut H, tx: &mut Tx| s.desk().start_naming(i, tx))
            .on_secondary_press(move |s: &mut H, at, tx| page_menu(s, i, at, tx))
            .child(text(p.name.clone()).font(font(13.0, if on { 600.0 } else { 400.0 })).color(if on { ink() } else { muted() }).min_w(0.0).truncate())
    };
    let list = row().key("sheet-tabs").shrink().min_w(0.0).gap(2.0).items_center().scroll_x().role("tablist").label(tr!("Sheets")).children(pages.iter().enumerate().map(tab));
    let add = icon_button::<H>("add-sheet", "Add Sheet", &ic::PLUS, false, |s, tx| s.desk().add_page(tx));
    row().key("sheets").w_full().h(36.0).px(10.0).gap(4.0).items_center().border_sides([1.0, 0.0, 0.0, 0.0], hairline()).child(list).child(add)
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
        out.push(Some(("above", name(n, tr!("Add Row Above"), tr!("Add {} Rows Above", n)), "alt+up", |s, tx| add_lines(s, Axis::Rows, false, tx))));
        out.push(Some(("below", name(n, tr!("Add Row Below"), tr!("Add {} Rows Below", n)), "alt+down", |s, tx| add_lines(s, Axis::Rows, true, tx))));
    }
    if let Some(n) = cols {
        out.push(Some(("before", name(n, tr!("Add Column Before"), tr!("Add {} Columns Before", n)), "alt+left", |s, tx| add_lines(s, Axis::Cols, false, tx))));
        out.push(Some(("after", name(n, tr!("Add Column After"), tr!("Add {} Columns After", n)), "alt+right", |s, tx| add_lines(s, Axis::Cols, true, tx))));
    }
    out.push(None);
    // Сочетание удаляет только то, что выделено целиком, см. `Desk::key`.
    let minus = if rows.is_none() || cols.is_none() { "mod+minus" } else { "" };
    if let Some(n) = rows {
        out.push(Some(("drop-rows", name(n, tr!("Delete Row"), tr!("Delete {} Rows", n)), minus, |s, tx| s.desk().drop_lines(Axis::Rows, tx))));
    }
    if let Some(n) = cols {
        out.push(Some(("drop-columns", name(n, tr!("Delete Column"), tr!("Delete {} Columns", n)), minus, |s, tx| s.desk().drop_lines(Axis::Cols, tx))));
    }
    out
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

fn menu<H: Host>(s: &H) -> Option<El> {
    let sight = s.sight();
    let menu = sight.menu?;
    let st = sight.sheet().style(sight.anchor);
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
                    s.desk().restyle(tx, |st| st.fill = c);
                }));
            }
            "menu-fill"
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
        Menu::More => {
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
    Some(ui::menu(list, anchor, |s: &mut H| s.desk().menu = None))
}

fn menu_item<H: Host>(name: &str, on: bool, dot: Option<Color>, f: impl Fn(&mut H, &mut Tx) + 'static) -> El {
    ui::menu_item(H::theme(), name, on, dot, f)
}
