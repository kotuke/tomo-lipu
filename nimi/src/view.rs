//! Окно текста: панель инструментов и страница.

use rune::tok::TextStyle;
use rune::{Block, Color, Cx, El, Icon, Key, Mark, RichStyle, Span, Tx, col, el, icon, row, text, text_input};
use shelf::find;
use shelf::ui::{self, GRAPHITE, dropdown, font, gap, ink, muted, swatch_button, tone, white};
use shelf::words::{counts, grouped};
use shelf::{commands, icons as ic, tr};

use crate::face::{self, Align};
use crate::state::*;
#[path = "field.rs"]
mod field;

type Action<H> = fn(&mut H, &mut Tx);

const PAGE_W: f32 = 720.0;
/// Пропорции листа Letter.
const PAGE_H: f32 = PAGE_W * 11.0 / 8.5;
const SIZE: f32 = 15.0;

shelf::palette! {
    desk = tone(0xEEF3F9, 0xF1F1F3);
    accent = tone(0x2F7DE1, GRAPHITE);
    heading = tone(0x1F4E8C, 0x1D1D1F);
}

const COLORS: [(&str, Option<u32>); 6] = [
    ("Default", None),
    ("Blue", Some(0x2563C9)),
    ("Teal", Some(0x0F7C8A)),
    ("Red", Some(0xC9342B)),
    ("Orange", Some(0xB85C00)),
    ("Gray", Some(0x6E6E73)),
];

pub fn view<H: Host>(s: &H, cx: &mut Cx<H>) -> El {
    // Ключ отличает редакторы друг от друга, когда в одном окне открывают документы разных видов.
    let room = ui::editor_width(s, cx);
    let corner = s.corner();
    let tools = ui::toolbar_width(s, cx) - if corner.is_some() { 30. } else { 0. };
    let slim = tools < 470.;
    let main = col()
        .key("text-editor")
        .child(toolbar(s, cx, tools, slim, corner))
        .children(find::bar(s))
        .child(page(s, room))
        .on_key_preview(|s: &mut H, ev, tx| s.desk().preview(ev, tx));
    ui::frame(s, cx, main, menu(s, slim, cx.window_size().1))
}

/// Кнопка панели не забирает фокус: выделение в тексте остаётся на месте.
fn tool<H: Host>(key: &'static str, label: &'static str, i: &'static Icon, on: bool, f: Action<H>) -> El {
    ui::icon_button(H::theme(), key, label, i, on, f).preserve_focus_on_press(true)
}

fn open_menu<H: Host>(m: Menu) -> impl Fn(&mut H, &mut Tx) {
    move |s, _| s.desk().menu = Some(m)
}

const ALIGNS: [(Align, &str, &str, &Icon); 4] = [
    (Align::Start, "align-left", "Align Left", &ic::ALIGN_LEFT),
    (Align::Center, "align-center", "Align Center", &ic::ALIGN_CENTER),
    (Align::End, "align-right", "Align Right", &ic::ALIGN_RIGHT),
    (Align::Justify, "align-justify", "Justify", &ic::ALIGN_JUSTIFIED),
];

fn size_label(n: u16) -> String {
    format!("{}", f32::from(n) / 2.)
}

fn values(s: Sight) -> (String, String, Option<Align>) {
    let e = s.edit();
    let (a, b) = e.range();
    let all = face::paragraphs(e);
    let touched = &all[face::touched(&all, (a, b))];
    let mut font = None;
    let mut size = None;
    let mut align = None;
    let mixed = tr!("Mixed").to_string();
    let mut set = |block, f: face::Face| {
        let base = s.text.styles.of(block);
        let family = f.font.unwrap_or_else(|| base.font.clone());
        let n = size_label(f.size.unwrap_or(base.size));
        if font.as_ref().is_some_and(|v| v != &family) {
            font = Some(mixed.clone());
        } else {
            font = Some(family);
        }
        if size.as_ref().is_some_and(|v| v != &n) {
            size = Some(mixed.clone());
        } else {
            size = Some(n);
        }
    };
    if a == b {
        let f = face::typing(e);
        if touched[0].range.is_empty() {
            align = Some(f.align);
        }
        set(e.current_block(), f);
    } else {
        for p in touched {
            let block = e.blocks()[p.lines.start];
            for (r, f) in face::faces(e, a.max(p.range.start)..b.min(p.range.end)) {
                if e.text[r].trim_matches('\n').is_empty() {
                    continue;
                }
                set(block, f);
            }
        }
    }
    if align.is_none() && touched.iter().all(|p| p.align == touched[0].align) {
        align = Some(touched[0].align);
    }
    (font.unwrap_or_default(), size.unwrap_or_default(), align)
}

fn selector<H: Host>(key: &'static str, label: &'static str, value: String, width: f32, menu: Menu) -> El {
    row()
        .key(key)
        .w(width)
        .h(28.)
        .px(6.)
        .gap(2.)
        .items_center()
        .radius(6.)
        .hover(ui::hover())
        .role("button")
        .label(label)
        .help(value.clone())
        .preserve_focus_on_press(true)
        .child(text(&value).font(font(13., 500.)).color(ink()).grow(1.).min_w(0.).truncate())
        .child(icon(&ic::CHEVRON_DOWN, 12.).color(muted()))
        .on_press(move |s: &mut H, tx: &mut Tx| {
            let mut d = s.desk();
            d.menu = Some(menu);
            if menu == Menu::Size {
                d.size.replace_text(value.clone());
                d.size.set_selection(0, value.len());
                tx.focus_when_shown("custom-size", false);
            }
        })
}

fn toolbar<H: Host>(s: &H, cx: &Cx<H>, room: f32, slim: bool, corner: Option<El>) -> El {
    let mut bar = ui::toolbar(s, cx);
    let s = s.sight();
    let e = s.edit();
    let (font, size, align) = values(s);
    let has = |m: Mark| e.has_mark(&m);
    let block = e.current_block();
    let color = face::typing(e).color.map(Color::srgb).unwrap_or(ink());
    let wide = room >= 860.;
    let normal = room >= 615.;
    let compact = room < 560.;
    if !compact {
        bar = bar.child(
            dropdown("menu-style", "Paragraph Style", s.style_name(), open_menu::<H>(Menu::Style)).max_w(112.).preserve_focus_on_press(true),
        );
    } else {
        bar = bar.child(tool("menu-style", "Paragraph Style", &ic::LETTER_CASE, false, |s: &mut H, _| s.desk().menu = Some(Menu::Style)));
    }
    bar = bar
        .child(selector::<H>(
            "menu-font",
            tr!("Font"),
            font,
            if wide {
                122.
            } else if slim {
                74.
            } else {
                88.
            },
            Menu::Font,
        ))
        .child(selector::<H>("menu-size", tr!("Font Size"), size, 55., Menu::Size))
        .children((!slim).then(|| gap().key("type-gap")));
    if !slim {
        bar = bar.child(tool("bold", "Bold", &ic::BOLD, has(Mark::Bold), |s: &mut H, tx| s.desk().mark(Mark::Bold, tx))).child(tool(
            "italic",
            "Italic",
            &ic::ITALIC,
            has(Mark::Italic),
            |s: &mut H, tx| s.desk().mark(Mark::Italic, tx),
        ));
        if !compact {
            bar = bar.child(tool("underline", "Underline", &ic::UNDERLINE, has(Mark::Underline), |s: &mut H, tx| {
                s.desk().mark(Mark::Underline, tx)
            }));
        }
        if wide {
            bar = bar
                .child(tool("strike", "Strikethrough", &ic::STRIKETHROUGH, has(Mark::Strike), |s: &mut H, tx| s.desk().mark(Mark::Strike, tx)));
        }
        bar = bar
            .child(swatch_button("menu-color", "Text Color", &ic::LETTER_A, color, open_menu::<H>(Menu::Color)).preserve_focus_on_press(true))
            .child(gap().key("color-gap"));
        if wide {
            let actions: [Action<H>; 4] = [
                |s, tx| s.desk().change(tx, |e| face::set_align(e, Align::Start)),
                |s, tx| s.desk().change(tx, |e| face::set_align(e, Align::Center)),
                |s, tx| s.desk().change(tx, |e| face::set_align(e, Align::End)),
                |s, tx| s.desk().change(tx, |e| face::set_align(e, Align::Justify)),
            ];
            for ((a, key, name, icon), f) in ALIGNS.into_iter().zip(actions) {
                bar = bar.child(tool(key, name, icon, align == Some(a), f));
            }
        } else {
            let icon = ALIGNS.iter().find(|(a, ..)| Some(*a) == align).map_or(&ic::ALIGN_LEFT, |i| i.3);
            bar = bar.child(tool("menu-align", "Alignment", icon, false, |s: &mut H, _| s.desk().menu = Some(Menu::Align)));
        }
    }
    if normal {
        bar = bar
            .child(gap().key("list-gap"))
            .child(tool("bullets", "Bulleted List", &ic::LIST, matches!(block, Block::Bullet(_)), |s: &mut H, tx| {
                s.desk().block(Block::Bullet(0), tx)
            }))
            .child(tool("numbers", "Numbered List", &ic::LIST_NUMBERS, matches!(block, Block::Numbered(_)), |s: &mut H, tx| {
                s.desk().block(Block::Numbered(0), tx)
            }));
    }
    if wide {
        bar = bar.child(tool("quote", "Quote", &ic::BLOCKQUOTE, block == Block::Quote, |s: &mut H, tx| s.desk().block(Block::Quote, tx)));
    }
    bar = bar.child(tool("menu-link", "Link", &ic::LINK, e.active_link().is_some(), |s: &mut H, tx| s.desk().open_link(tx)));
    let cell = s.text.active_cell().is_some();
    bar.child(tool("menu-table", if cell { "Rows and Columns" } else { "Insert Table" }, &ic::TABLE_PLUS, cell, |s: &mut H, tx| {
        if s.sight().text.active_cell().is_some() {
            s.desk().menu = Some(Menu::Table);
        } else {
            s.desk().table("Insert Table", tx);
        }
    }))
    .child(tool("menu-more", "More", &ic::DOTS_CIRCLE_HORIZONTAL, false, |s: &mut H, _| s.desk().menu = Some(Menu::More)))
    .children(corner)
}

/// Что изменил помощник.
fn edits(s: Sight<'_>) -> impl Iterator<Item = Span> {
    let lit = commands::lit(s.text).iter().filter(|r| !r.is_empty());
    lit.map(|r| Span { bg: Some(ui::edited()), ..Span::new(r.start, r.end) })
}

fn page<H: Host>(s: &H, room: f32) -> El {
    let hits = crate::search::hits(s);
    let s = s.sight();
    let pad = if room < 680. { 32. } else { 76. };
    let width = (room - 56.).min(PAGE_W) - 2. * pad - 2.;
    let editor = field::document::<H>(s, &hits, width.max(40.));
    let sheet = col()
        .w_full()
        .max_w(PAGE_W)
        .px(pad)
        .py(72.0)
        .fill(white())
        .border(1.0, tone(0xDFE7F0, 0xE2E2E6))
        .radius(3.0)
        .shadow(2.0, 14.0, tone(0x1F4E8C, 0x000000).alpha(0.08))
        .child(editor);
    let desk = col()
        .key(PAGE)
        .w_full()
        .h_full()
        .fill(desk())
        .scroll(rune::ScrollSpec::default())
        .child(col().w_full().px(28.0).pt(28.0).pb(72.0).items_center().child(sheet));
    el().w_full().grow(1.0).min_h(0.0).child(desk).child(stats(s))
}

fn stats(s: Sight) -> El {
    let e = s.edit();
    let picked = e.selected();
    let plain = s.text.plain();
    let (words, chars, minutes) = counts(if picked.is_empty() { &plain } else { picked });
    let read = tr!("{} min", if words == 0 { 0 } else { minutes });
    ui::pill([("Words", grouped(words)), ("Characters", grouped(chars)), ("Reading", read)])
}

fn menu<H: Host>(s: &H, slim: bool, height: f32) -> Option<El> {
    let sight = s.sight();
    let theme = H::theme();
    let mut list = col();
    let anchor = match sight.menu? {
        Menu::Table => {
            for name in [
                "Add Row Above",
                "Add Row Below",
                "Add Column Before",
                "Add Column After",
                "Select Row",
                "Select Column",
                "Select Table",
                "Delete Row",
                "Delete Column",
                "Delete Table",
            ] {
                if matches!(name, "Select Row" | "Delete Row") {
                    list = list.child(ui::menu_line());
                }
                list = list.child(ui::menu_item(theme, name, false, None, move |s: &mut H, tx: &mut Tx| s.desk().table(name, tx)));
            }
            "menu-table"
        }
        Menu::Align => {
            let now = values(sight).2;
            for (a, _, name, _) in ALIGNS {
                list = list.child(ui::menu_item(theme, name, now == Some(a), None, move |s: &mut H, tx: &mut Tx| {
                    s.desk().change(tx, |e| face::set_align(e, a))
                }));
            }
            "menu-align"
        }
        Menu::Font => {
            let now = values(sight).0;
            let first = sight.text.styles.of(sight.edit().current_block()).font.clone();
            let mut names = vec![first];
            if now != tr!("Mixed") && !now.is_empty() && now != names[0] {
                names.push(now.clone());
            }
            let mut scroll = col().w_full().h(320.).scroll(rune::ScrollSpec::default());
            let system = field::families().filter(|f| !names.iter().any(|n| n.eq_ignore_ascii_case(f))).map(str::to_owned);
            for name in names.iter().cloned().chain(system) {
                let item = choice(&name, now == name);
                scroll = scroll.child(item.on_press(move |s: &mut H, tx: &mut Tx| s.desk().typeface(Some(&name), None, tx)));
            }
            list = list.child(scroll);
            "menu-font"
        }
        Menu::Size => {
            let now = values(sight).1;
            list = list
                .child(
                    text_input(&sight.size, font(14., 400.))
                        .key("custom-size")
                        .single_line()
                        .w_full()
                        .h(30.)
                        .px(8.)
                        .border(1., accent())
                        .radius(5.)
                        .label(tr!("Font Size"))
                        .on_edit(|s: &mut H| &mut s.parts_mut().0.size)
                        .on_input_key(|s: &mut H, ev, tx| {
                            if ev.key == Key::Enter {
                                s.desk().apply_size(tx);
                                true
                            } else {
                                false
                            }
                        }),
                )
                .child(ui::menu_line());
            let mut scroll = col().w_full().h(280.).scroll(rune::ScrollSpec::default());
            for n in [8, 9, 10, 11, 12, 14, 16, 18, 20, 22, 24, 26, 28, 32, 36, 48, 60, 72] {
                let label = n.to_string();
                scroll =
                    scroll.child(choice(&label, label == now).on_press(move |s: &mut H, tx: &mut Tx| s.desk().typeface(None, Some(n * 2), tx)));
            }
            list = list.child(scroll);
            "menu-size"
        }
        Menu::Style => {
            let now = sight.edit().current_block();
            for (name, b) in STYLES {
                list = list.child(ui::menu_item(theme, name, b.same_kind(now), None, move |s: &mut H, tx| {
                    s.desk().change(tx, |e| e.set_block(b));
                }));
            }
            "menu-style"
        }
        Menu::Color => {
            let now = face::typing(sight.edit()).color;
            for (name, c) in COLORS {
                let on = now == c;
                let dot = Color::srgb(c.unwrap_or(0x1D1D1F));
                list = list.child(ui::menu_item(theme, name, on, Some(dot), move |s: &mut H, tx| {
                    s.desk().change(tx, |e| face::change(e, |f| f.color = c));
                }));
            }
            if slim { "menu-more" } else { "menu-color" }
        }
        Menu::Link => {
            return Some(ui::link_popover(
                theme,
                &sight.editor.link,
                sight.bad_link,
                |s: &mut H| &mut s.desk().editor.link,
                |s, ev, tx| s.desk().link_key(ev, tx),
                |s, tx| s.desk().apply_link(tx),
                |s| s.desk().menu = None,
            ));
        }
        Menu::More => {
            if slim {
                let e = sight.edit();
                let color = face::typing(e).color.map(Color::srgb).unwrap_or(ink());
                list = list.child(
                    row()
                        .w_full()
                        .justify_center()
                        .gap(4.)
                        .child(tool("bold", "Bold", &ic::BOLD, e.has_mark(&Mark::Bold), |s: &mut H, tx| s.desk().mark(Mark::Bold, tx)))
                        .child(tool("italic", "Italic", &ic::ITALIC, e.has_mark(&Mark::Italic), |s: &mut H, tx| {
                            s.desk().mark(Mark::Italic, tx)
                        }))
                        .child(
                            swatch_button("menu-color", "Text Color", &ic::LETTER_A, color, open_menu::<H>(Menu::Color))
                                .preserve_focus_on_press(true),
                        ),
                );
            }
            let mut alignment = row().w_full().justify_center().gap(4.);
            let now = values(sight).2;
            for (a, key, label, i) in ALIGNS {
                alignment = alignment.child(
                    el().key(format!("more-{key}"))
                        .role("button")
                        .label(shelf::lang::t(label))
                        .help(shelf::lang::t(label))
                        .size(28., 28.)
                        .radius(5.)
                        .center()
                        .hover(ui::hover())
                        .fill(if now == Some(a) { theme.selected } else { Color::srgba(0) })
                        .child(icon(i, 16.).color(ink()))
                        .on_press(move |s: &mut H, tx: &mut Tx| s.desk().change(tx, |e| face::set_align(e, a))),
                );
            }
            list = list.child(alignment).child(ui::menu_line());
            let items: [(&str, Action<H>); 10] = [
                ("Underline", |s, tx| s.desk().mark(Mark::Underline, tx)),
                ("Strikethrough", |s, tx| s.desk().mark(Mark::Strike, tx)),
                ("Bulleted List", |s, tx| s.desk().block(Block::Bullet(0), tx)),
                ("Numbered List", |s, tx| s.desk().block(Block::Numbered(0), tx)),
                ("Undo", |s, tx| s.desk().change(tx, |e| e.undo())),
                ("Redo", |s, tx| s.desk().change(tx, |e| e.redo())),
                ("Insert Divider", |s, tx| s.desk().change(tx, |e| e.insert_rule())),
                ("Clear Formatting", |s, tx| s.desk().clear_formatting(tx)),
                ("Find…", |s, tx| {
                    s.desk().menu = None;
                    s.start_find(tx);
                }),
                ("Export…", H::export),
            ];
            let last: [(&str, Action<H>); 2] = [("Rename…", H::start_rename), ("Move to Trash…", H::ask_delete)];
            for (name, f) in items.into_iter().chain(s.cloud_items()).chain(last) {
                if name == "Export…" {
                    list = list.child(ui::menu_line());
                }
                list = list.child(ui::menu_item(theme, name, false, None, f));
            }
            list = list.max_h(height - ui::TITLEBAR - 16.).scroll(rune::ScrollSpec::default());
            "menu-more"
        }
    };
    let mut menu = ui::menu(list, anchor, |s: &mut H| s.desk().menu = None);
    match sight.menu {
        Some(Menu::Font) => menu = menu.w(242.),
        Some(Menu::Size) => menu = menu.w(106.),
        _ => {}
    }
    Some(menu)
}

fn choice(name: &str, on: bool) -> El {
    row()
        .key(format!("item-{name}"))
        .role("menuitem")
        .label(name.to_owned())
        .w_full()
        .min_h(28.)
        .px(9.)
        .items_center()
        .radius(5.)
        .fill(if on { accent().alpha(0.14) } else { Color::srgba(0) })
        .hover(ui::hover())
        .child(text(name.to_owned()).font(font(13., 400.)).min_w(0.).truncate())
}
