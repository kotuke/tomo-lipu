//! Окно текста: панель инструментов и страница.

use rune::tok::TextStyle;
use rune::{Block, Color, Cx, El, Icon, Mark, RichStyle, Span, Tx, col, el, text_input};
use shelf::ui::{self, dropdown, font, gap, ink, muted, swatch_button, white};
use shelf::words::{counts, grouped};
use shelf::{Shell, icons as ic};
use shelf::tr;

use crate::state::*;

type Action = fn(&mut App, &mut Tx);

const PAGE_W: f32 = 720.0;
/// Пропорции листа Letter.
const PAGE_H: f32 = PAGE_W * 11.0 / 8.5;
const SIZE: f32 = 15.0;

shelf::palette! {
    desk = Color::srgb(0xEEF3F9);
    accent = Color::srgb(0x2F7DE1);
    heading = Color::srgb(0x1F4E8C);
}

const COLORS: [(&str, Option<u32>); 6] = [
    ("Default", None),
    ("Blue", Some(0x2563C9)),
    ("Teal", Some(0x0F7C8A)),
    ("Red", Some(0xC9342B)),
    ("Orange", Some(0xB85C00)),
    ("Gray", Some(0x6E6E73)),
];

pub fn view(s: &App, cx: &mut Cx<App>) -> El {
    let main = col().child(toolbar(s)).child(page(s));
    ui::frame(s, cx, main, menu(s))
}

/// Кнопка панели не забирает фокус: выделение в тексте остаётся на месте.
fn tool(key: &'static str, label: &'static str, i: &'static Icon, on: bool, f: Action) -> El {
    ui::icon_button(App::theme(), key, label, i, on, f).preserve_focus_on_press(true)
}

fn open_menu(m: Menu) -> impl Fn(&mut App, &mut Tx) {
    move |s, _| s.menu = Some(m)
}

fn toolbar(s: &App) -> El {
    let e = s.edit();
    let has = |m: Mark| e.has_mark(&m);
    let block = e.current_block();
    let color = e.active_color().and_then(rune::color::hex).unwrap_or(ink());
    ui::toolbar(s)
        .child(dropdown("menu-style", "Paragraph Style", s.style_name(), open_menu(Menu::Style)).preserve_focus_on_press(true))
        .child(gap())
        .child(tool("bold", "Bold", &ic::BOLD, has(Mark::Bold), |s, tx| s.mark(Mark::Bold, tx)))
        .child(tool("italic", "Italic", &ic::ITALIC, has(Mark::Italic), |s, tx| s.mark(Mark::Italic, tx)))
        .child(tool("underline", "Underline", &ic::UNDERLINE, has(Mark::Underline), |s, tx| {
            s.mark(Mark::Underline, tx);
        }))
        .child(tool("strike", "Strikethrough", &ic::STRIKETHROUGH, has(Mark::Strike), |s, tx| {
            s.mark(Mark::Strike, tx);
        }))
        .child(
            swatch_button("menu-color", "Text Color", &ic::LETTER_A, color, open_menu(Menu::Color))
                .preserve_focus_on_press(true),
        )
        .child(gap())
        .child(tool("bullets", "Bulleted List", &ic::LIST, matches!(block, Block::Bullet(_)), |s, tx| {
            s.block(Block::Bullet(0), tx);
        }))
        .child(tool("numbers", "Numbered List", &ic::LIST_NUMBERS, matches!(block, Block::Numbered(_)), |s, tx| {
            s.block(Block::Numbered(0), tx);
        }))
        .child(tool("quote", "Quote", &ic::BLOCKQUOTE, block == Block::Quote, |s, tx| s.block(Block::Quote, tx)))
        .child(gap())
        .child(tool("menu-link", "Link", &ic::LINK, e.active_link().is_some(), App::open_link))
        .child(tool("menu-more", "More", &ic::DOTS_CIRCLE_HORIZONTAL, false, |s, _| s.menu = Some(Menu::More)))
}

/// Размеры и цвет заголовков. Rune сам увеличивает их слабее, чем нужно странице.
fn headings(s: &App) -> impl Iterator<Item = Span> {
    let style = |b: Block| match b.heading_level()? {
        1 => Some((28.0, ink())),
        2 => Some((19.0, heading())),
        _ => Some((16.0, heading())),
    };
    let lines = s.edit().paragraphs().into_iter();
    lines
        .filter(|p| !p.range.is_empty())
        .filter_map(move |p| {
            let (size, color) = style(p.block)?;
            Some(Span::new(p.range.start, p.range.end).size(size).weight(650.0).color(color))
        })
}

/// Линию под текстом рисуем сами: у Rune 080b627 она в поле ввода остаётся прозрачной.
fn underlines(s: &App) -> impl Iterator<Item = Span> {
    let marks = s.edit().marks();
    marks.iter().filter(|m| m.mark == Mark::Underline).map(|m| {
        let color = marks
            .iter()
            .filter(|c| c.start <= m.start && m.start < c.end)
            .find_map(|c| c.mark.color_hex().and_then(rune::color::hex));
        Span { underline: Some(color.unwrap_or(ink())), ..Span::new(m.start, m.end) }
    })
}

fn page(s: &App) -> El {
    let rich = RichStyle {
        code_bg: Color::srgb(0xEAF1FA),
        code_block_bg: Color::srgb(0xF1F6FC),
        link: accent(),
        quote_bar: Color::srgb(0x9CC4F2),
        marker: Some(accent()),
        ..RichStyle::default()
    };
    let editor = text_input(s.edit(), TextStyle { line_height: SIZE * 1.65, ..font(SIZE, 400.0) })
        .key(EDITOR)
        .w_full()
        .min_h(PAGE_H - 2.0 * 72.0)
        .label(tr!("Document"))
        .placeholder(tr!("Start writing…"), muted())
        .caret(accent(), accent().alpha(0.22))
        .rich_style(rich)
        .pill_colors(Color::srgb(0xE1EEFC), Some(Color::srgb(0x1F5FB8)))
        .spans(headings(s).chain(underlines(s)).collect::<Vec<_>>())
        .spellcheck(true)
        .indent_with_tab(true)
        .return_inserts_newline(true)
        .on_edit(|s: &mut App| s.edit_mut());
    let sheet = col()
        .w_full()
        .max_w(PAGE_W)
        .px(76.0)
        .py(72.0)
        .fill(white())
        .border(1.0, Color::srgb(0xDFE7F0))
        .radius(3.0)
        .shadow(2.0, 14.0, Color::srgba(0x1F4E8C14))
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

fn stats(s: &App) -> El {
    let e = s.edit();
    let picked = e.selected();
    let (words, chars, minutes) = counts(if picked.is_empty() { &e.text } else { picked });
    let read = tr!("{} min", if words == 0 { 0 } else { minutes });
    ui::pill([("Words", grouped(words)), ("Characters", grouped(chars)), ("Reading", read)])
}

fn menu(s: &App) -> Option<El> {
    let theme = App::theme();
    let mut list = col();
    let anchor = match s.menu? {
        Menu::Style => {
            let now = s.edit().current_block();
            for (name, b) in STYLES {
                list = list.child(ui::menu_item(theme, name, b.same_kind(now), None, move |s: &mut App, tx| {
                    s.change(tx, |e| e.set_block(b));
                }));
            }
            "menu-style"
        }
        Menu::Color => {
            let now = s.edit().active_color();
            for (name, c) in COLORS {
                let hex = c.map(|c| format!("#{c:06x}"));
                let on = now == hex.as_deref();
                let dot = Color::srgb(c.unwrap_or(0x1D1D1F));
                list = list.child(ui::menu_item(theme, name, on, Some(dot), move |s: &mut App, tx| {
                    s.change(tx, |e| e.set_color(hex.as_deref()));
                }));
            }
            "menu-color"
        }
        Menu::Link => {
            return Some(ui::link_popover(
                theme,
                &s.link,
                s.bad_link,
                |s: &mut App| &mut s.link,
                App::link_key,
                App::apply_link,
                |s| s.menu = None,
            ));
        }
        Menu::More => {
            let items: [(&str, Action); 5] = [
                ("Undo", |s, tx| s.change(tx, |e| e.undo())),
                ("Redo", |s, tx| s.change(tx, |e| e.redo())),
                ("Insert Divider", |s, tx| s.change(tx, |e| e.insert_rule())),
                ("Clear Formatting", App::clear_formatting),
                ("Export…", App::export),
            ];
            let last: [(&str, Action); 2] = [("Rename…", App::start_rename), ("Move to Trash…", App::ask_delete)];
            for (name, f) in items.into_iter().chain(s.google_items()).chain(last) {
                if name == "Export…" {
                    list = list.child(ui::menu_line());
                }
                list = list.child(ui::menu_item(theme, name, false, None, f));
            }
            "menu-more"
        }
    };
    Some(ui::menu(list, anchor, |s: &mut App| s.menu = None))
}
