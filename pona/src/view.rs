//! Окно заметки: панель инструментов, исходный текст с живым оформлением и страница для чтения.

use rune::tok::TextStyle;
use rune::{Color, Cx, El, Icon, LineFill, Span, Tx, col, el, text_input};
use rune_kit::{Kit, Markdown, MarkdownStyle};
use shelf::ui::{self, dropdown, font, gap, ink, muted, white};
use shelf::words::{counts, grouped};
use shelf::{Shell, icons as ic};
use shelf::tr;

use crate::edit::{self, Kind};
use crate::scan::{Look, Scan, Style};
use crate::state::*;

type Action = fn(&mut App, &mut Tx);

const PAGE_W: f32 = 720.0;
/// Пропорции листа Letter.
const PAGE_H: f32 = PAGE_W * 11.0 / 8.5;
const PAD: f32 = 72.0;
const SIZE: f32 = 15.0;
const MONO: f32 = 13.0;

shelf::palette! {
    desk = Color::srgb(0xF2F0F8);
    accent = Color::srgb(0x7B5CD0);
    heading = Color::srgb(0x4A3585);
    sign = Color::srgb(0xA79FBD);
    code_bg = Color::srgb(0xF6F4FB);
    chip = Color::srgb(0xEFEBF9);
    bar = Color::srgb(0xC4B5EE);
    rule = Color::srgb(0xE3DDF2);
}

pub fn view(s: &App, cx: &mut Cx<App>) -> El {
    let main = col().child(toolbar(s)).child(page(s));
    ui::frame(s, cx, main, menu(s))
}

/// Кнопка панели не забирает фокус: выделение в тексте остаётся на месте.
fn tool(key: &'static str, label: &'static str, i: &'static Icon, on: bool, f: Action) -> El {
    ui::icon_button(App::theme(), key, label, i, on, f).preserve_focus_on_press(true)
}

fn toolbar(s: &App) -> El {
    let mut bar = ui::toolbar(s);
    if !s.reading {
        let kind = s.kind();
        bar = bar
            .child(
                dropdown("menu-style", "Paragraph Style", s.kind_name(), |s: &mut App, _| s.menu = Some(Menu::Style))
                    .preserve_focus_on_press(true),
            )
            .child(gap())
            .child(tool("bold", "Bold", &ic::BOLD, s.has(Style::Bold), |s, tx| s.style(Style::Bold, tx)))
            .child(tool("italic", "Italic", &ic::ITALIC, s.has(Style::Italic), |s, tx| s.style(Style::Italic, tx)))
            .child(tool("strike", "Strikethrough", &ic::STRIKETHROUGH, s.has(Style::Strike), |s, tx| {
                s.style(Style::Strike, tx);
            }))
            .child(tool("code", "Code", &ic::CODE, s.has(Style::Code), |s, tx| s.style(Style::Code, tx)))
            .child(gap())
            .child(tool("bullets", "Bulleted List", &ic::LIST, kind == Kind::Bullet, |s, tx| {
                s.set_kind(Kind::Bullet, tx);
            }))
            .child(tool("numbers", "Numbered List", &ic::LIST_NUMBERS, kind == Kind::Number, |s, tx| {
                s.set_kind(Kind::Number, tx);
            }))
            .child(tool("tasks", "Task List", &ic::LIST_CHECK, kind == Kind::Task, |s, tx| s.set_kind(Kind::Task, tx)))
            .child(tool("quote", "Quote", &ic::BLOCKQUOTE, !s.in_code() && edit::is_quote(s.edit()), App::quote))
            .child(gap())
            .child(tool("menu-link", "Link", &ic::LINK, s.has(Style::Link), App::open_link));
    }
    bar.child(tool("menu-more", "More", &ic::DOTS_CIRCLE_HORIZONTAL, false, |s, _| s.menu = Some(Menu::More)))
        .child(gap())
        .child(tool("reading", "Reading View", &ic::EYE, s.reading, App::toggle_reading))
}

fn look(r: std::ops::Range<usize>, look: Look) -> Span {
    let s = Span::new(r.start, r.end);
    match look {
        Look::Heading(1) => s.size(28.0).weight(650.0).color(ink()),
        Look::Heading(2) => s.size(19.0).weight(650.0).color(heading()),
        Look::Heading(_) => s.size(16.0).weight(650.0).color(heading()),
        Look::Bold => s.weight(650.0),
        Look::Italic => s.italic(),
        Look::Code => Span { bg: Some(chip()), bg_pad: 3.0, ..s.mono().size(MONO) },
        Look::CodeBlock | Look::Table => s.mono().size(MONO),
        // Моноширинный пробел вдвое шире обычного: иначе вложенность едва видна.
        Look::Indent => s.mono(),
        Look::Html => s.mono().size(MONO).color(muted()),
        Look::Quote | Look::Strike | Look::Done => s.color(muted()),
        Look::Link => s.color(accent()),
        Look::Sign => s.weight(600.0).color(accent()),
        Look::Marker => s.color(sign()),
    }
}

fn editor(s: &App) -> El {
    let scan = s.scan();
    let (a, b) = s.edit().range();
    // Знаки возвращаются, как только курсор или выделение касаются их куска.
    let veils = scan.veils.iter().filter(|v| b < v.node.start || v.node.end < a);
    let code = scan.code.iter().map(|r| LineFill::new(r.start, r.end).bg(code_bg()).outset(14.0, 6.0));
    let quotes = scan.quotes.iter().map(|r| LineFill::new(r.start, r.end).left_bar(3.0, bar()).outset_x(14.0));
    text_input(s.edit(), TextStyle { line_height: SIZE * 1.65, ..font(SIZE, 400.0) })
        .key(EDITOR)
        .w_full()
        .min_h(PAGE_H - 2.0 * PAD)
        .label(tr!("Note"))
        .placeholder(tr!("Start writing…"), muted())
        .caret(accent(), accent().alpha(0.22))
        .spans(scan.looks.iter().map(|(r, l)| look(r.clone(), *l)).collect::<Vec<_>>())
        .strikes(strikes(&scan))
        .replace_ranges(veils.flat_map(|v| v.parts.iter().cloned()))
        .line_fills(code.chain(quotes))
        .spellcheck(true)
        .spellcheck_skip(scan.looks.iter().filter(|(_, l)| literal(*l)).map(|(r, _)| r.clone()))
        .spellcheck_skip(scan.inlines.iter().map(|i| i.close.clone()))
        .return_inserts_newline(true)
        .on_input_key(App::editor_key)
        .on_edit(|s: &mut App| s.edit_mut())
}

/// Код и разметку проверка правописания не касается.
fn literal(l: Look) -> bool {
    matches!(l, Look::Code | Look::CodeBlock | Look::Html | Look::Marker)
}

fn strikes(scan: &Scan) -> Vec<(usize, usize, Option<Color>)> {
    let struck = scan.inlines.iter().filter(|i| i.style == Style::Strike);
    struck.map(|i| (i.open.end, i.close.start, Some(muted()))).collect()
}

fn reader(s: &App) -> El {
    let head = |size: f32, lh: f32| TextStyle { line_height: lh, ..font(size, 650.0) };
    let style = MarkdownStyle::neutral(false)
        .text(ink())
        .muted(muted())
        .link(accent())
        .body_font(TextStyle { line_height: SIZE * 1.65, ..font(SIZE, 400.0) })
        .heading_font(1, head(28.0, 36.0))
        .heading_font(2, head(19.0, 26.0))
        .heading_font(3, head(16.0, 24.0))
        .heading_color(heading())
        .heading_level_color(1, ink())
        .strong_weight(650.0)
        .inline_code_bg(chip())
        .code_block(code_bg(), rule())
        .quote(bar(), 3.0, 14.0, muted())
        .rule(rule())
        .table_full_width(true)
        .selection(accent().alpha(0.22));
    Markdown::new(s.page())
        .key("reader")
        .style(style)
        .selectable(true)
        .scroll_wide(true)
        .wrap_anywhere(true)
        .windowed(true)
        .on_link_tx(App::follow)
        .on_task(|s: &mut App, _, at, done| s.check(at, done))
        .build(&Kit::neutral(false))
        .w_full()
        .min_h(PAGE_H - 2.0 * PAD)
}

fn page(s: &App) -> El {
    let sheet = col()
        .w_full()
        .max_w(PAGE_W)
        .px(76.0)
        .py(PAD)
        .fill(white())
        .border(1.0, Color::srgb(0xE4DFF0))
        .radius(3.0)
        .shadow(2.0, 14.0, Color::srgba(0x4A358514))
        .child(if s.reading { reader(s) } else { editor(s) });
    let desk = col()
        .key(PAGE)
        .w_full()
        .h_full()
        .fill(desk())
        .scroll(rune::ScrollSpec::default())
        .child(col().w_full().px(28.0).pt(28.0).pb(72.0).items_center().child(sheet));
    el().w_full().grow(1.0).min_h(0.0).child(desk).child(stats(s))
}

/// Считает слова без знаков разметки.
fn stats(s: &App) -> El {
    let picked = if s.reading { "" } else { s.edit().selected() };
    let (words, chars, minutes) =
        if picked.is_empty() { counts(&s.scan().plain) } else { counts(&Scan::new(picked).plain) };
    let read = tr!("{} min", if words == 0 { 0 } else { minutes });
    ui::pill([("Words", grouped(words)), ("Characters", grouped(chars)), ("Reading", read)])
}

fn menu(s: &App) -> Option<El> {
    let theme = App::theme();
    let mut list = col();
    let anchor = match s.menu? {
        Menu::Style => {
            let now = s.kind();
            for (name, kind) in KINDS {
                let on = kind == now && !s.in_code();
                // Повторный выбор того же вида ничего не меняет, иначе заголовок пропал бы.
                list = list.child(ui::menu_item(theme, name, on, None, move |s: &mut App, tx| {
                    if s.kind() == kind { s.menu = None } else { s.set_kind(kind, tx) }
                }));
            }
            list = list.child(ui::menu_item(theme, "Code", s.in_code(), None, App::code_block));
            "menu-style"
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
            let edits: [(&str, Action); 5] = [
                ("Undo", |s, tx| s.change(tx, |e, _| e.undo())),
                ("Redo", |s, tx| s.change(tx, |e, _| e.redo())),
                ("Insert Table", App::table),
                ("Insert Code Block", App::code_block),
                ("Insert Divider", App::divider),
            ];
            let files: [(&str, Action); 3] = [
                ("Export…", App::export),
                ("Rename…", App::start_rename),
                ("Move to Trash…", App::ask_delete),
            ];
            for (name, f) in edits.into_iter().filter(|_| !s.reading).chain(files) {
                if name == "Export…" && !s.reading {
                    list = list.child(ui::menu_line());
                }
                list = list.child(ui::menu_item(theme, name, false, None, f));
            }
            "menu-more"
        }
    };
    Some(ui::menu(list, anchor, |s: &mut App| s.menu = None))
}
