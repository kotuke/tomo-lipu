//! Окно текста: панель инструментов и страница.

use rune::tok::TextStyle;
use rune::{Block, Color, Cx, El, Icon, Mark, RichStyle, Span, Tx, col, el, text_input};
use shelf::ui::{self, GRAPHITE, dropdown, font, gap, ink, muted, swatch_button, tone, white};
use shelf::find;
use shelf::words::{counts, grouped};
use shelf::{commands, icons as ic, tr};

use crate::state::*;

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
    let main = col().key("text-editor").child(toolbar(s, cx)).children(find::bar(s)).child(page(s));
    ui::frame(s, cx, main, menu(s))
}

/// Кнопка панели не забирает фокус: выделение в тексте остаётся на месте.
fn tool<H: Host>(key: &'static str, label: &'static str, i: &'static Icon, on: bool, f: Action<H>) -> El {
    ui::icon_button(H::theme(), key, label, i, on, f).preserve_focus_on_press(true)
}

fn open_menu<H: Host>(m: Menu) -> impl Fn(&mut H, &mut Tx) {
    move |s, _| s.desk().menu = Some(m)
}

fn toolbar<H: Host>(s: &H, cx: &Cx<H>) -> El {
    let bar = ui::toolbar(s, cx);
    let corner = s.corner();
    let s = s.sight();
    let e = s.edit();
    let has = |m: Mark| e.has_mark(&m);
    let block = e.current_block();
    let color = e.active_color().and_then(rune::color::hex).unwrap_or(ink());
    bar.child(dropdown("menu-style", "Paragraph Style", s.style_name(), open_menu::<H>(Menu::Style)).preserve_focus_on_press(true))
        .child(gap())
        .child(tool("bold", "Bold", &ic::BOLD, has(Mark::Bold), |s: &mut H, tx| s.desk().mark(Mark::Bold, tx)))
        .child(tool("italic", "Italic", &ic::ITALIC, has(Mark::Italic), |s: &mut H, tx| s.desk().mark(Mark::Italic, tx)))
        .child(tool("underline", "Underline", &ic::UNDERLINE, has(Mark::Underline), |s: &mut H, tx| {
            s.desk().mark(Mark::Underline, tx);
        }))
        .child(tool("strike", "Strikethrough", &ic::STRIKETHROUGH, has(Mark::Strike), |s: &mut H, tx| {
            s.desk().mark(Mark::Strike, tx);
        }))
        .child(
            swatch_button("menu-color", "Text Color", &ic::LETTER_A, color, open_menu::<H>(Menu::Color))
                .preserve_focus_on_press(true),
        )
        .child(gap())
        .child(tool("bullets", "Bulleted List", &ic::LIST, matches!(block, Block::Bullet(_)), |s: &mut H, tx| {
            s.desk().block(Block::Bullet(0), tx);
        }))
        .child(tool("numbers", "Numbered List", &ic::LIST_NUMBERS, matches!(block, Block::Numbered(_)), |s: &mut H, tx| {
            s.desk().block(Block::Numbered(0), tx);
        }))
        .child(tool("quote", "Quote", &ic::BLOCKQUOTE, block == Block::Quote, |s: &mut H, tx| s.desk().block(Block::Quote, tx)))
        .child(gap())
        .child(tool("menu-link", "Link", &ic::LINK, e.active_link().is_some(), |s: &mut H, tx| s.desk().open_link(tx)))
        .child(tool("menu-more", "More", &ic::DOTS_CIRCLE_HORIZONTAL, false, |s: &mut H, _| s.desk().menu = Some(Menu::More)))
        .children(corner)
}

/// Размеры и цвет заголовков. Rune сам увеличивает их слабее, чем нужно странице.
fn headings(s: Sight<'_>) -> impl Iterator<Item = Span> {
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
fn underlines(s: Sight<'_>) -> impl Iterator<Item = Span> {
    let marks = s.edit().marks();
    marks.iter().filter(|m| m.mark == Mark::Underline).map(|m| {
        let color = marks
            .iter()
            .filter(|c| c.start <= m.start && m.start < c.end)
            .find_map(|c| c.mark.color_hex().and_then(rune::color::hex));
        Span { underline: Some(color.unwrap_or(ink())), ..Span::new(m.start, m.end) }
    })
}

/// Что изменил помощник.
fn edits(s: Sight<'_>) -> impl Iterator<Item = Span> {
    let lit = commands::lit(s.text).iter().filter(|r| !r.is_empty());
    lit.map(|r| Span { bg: Some(ui::edited()), ..Span::new(r.start, r.end) })
}

fn page<H: Host>(s: &H) -> El {
    let places = places(s);
    let s = s.sight();
    let rich = RichStyle {
        code_bg: tone(0xEAF1FA, 0xEEEEF0),
        code_block_bg: tone(0xF1F6FC, 0xF5F5F6),
        // Ссылку от текста отличает только цвет, поэтому серой ей быть нельзя.
        link: Color::srgb(0x2F7DE1),
        quote_bar: tone(0x9CC4F2, 0xC7C7CC),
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
        .pill_colors(tone(0xE1EEFC, 0xE7E7EA), Some(tone(0x1F5FB8, 0x1D1D1F)))
        .spans(headings(s).chain(underlines(s)).chain(edits(s)).chain(find::spans(s.edit(), &places)).collect::<Vec<_>>())
        .spellcheck(true)
        .indent_with_tab(true)
        .return_inserts_newline(true)
        .on_edit(|s: &mut H| &mut s.desk().text.edit);
    let editor = ui::edit_mark(editor, commands::here(s.text).map(|r| r.start.min(s.edit().text.len())).filter(|p| s.edit().text.is_char_boundary(*p)));
    let editor = find::mark(editor, find::at(s.edit(), &places).map(|i| places[i].start));
    let sheet = col()
        .w_full()
        .max_w(PAGE_W)
        .px(76.0)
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
    let (words, chars, minutes) = counts(if picked.is_empty() { &e.text } else { picked });
    let read = tr!("{} min", if words == 0 { 0 } else { minutes });
    ui::pill([("Words", grouped(words)), ("Characters", grouped(chars)), ("Reading", read)])
}

fn menu<H: Host>(s: &H) -> Option<El> {
    let sight = s.sight();
    let theme = H::theme();
    let mut list = col();
    let anchor = match sight.menu? {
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
            let now = sight.edit().active_color();
            for (name, c) in COLORS {
                let hex = c.map(|c| format!("#{c:06x}"));
                let on = now == hex.as_deref();
                let dot = Color::srgb(c.unwrap_or(0x1D1D1F));
                list = list.child(ui::menu_item(theme, name, on, Some(dot), move |s: &mut H, tx| {
                    s.desk().change(tx, |e| e.set_color(hex.as_deref()));
                }));
            }
            "menu-color"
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
            let items: [(&str, Action<H>); 6] = [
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
            "menu-more"
        }
    };
    Some(ui::menu(list, anchor, |s: &mut H| s.desk().menu = None))
}
