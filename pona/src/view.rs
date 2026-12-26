//! Окно заметки: панель инструментов, исходный текст с живым оформлением и страница для чтения.

use std::ops::Range;

use rune::tok::TextStyle;
use rune::{Align, Color, Cursor, Cx, El, Icon, LineFill, Span, Tx, col, el, row, text, text_input};
use rune_kit::{Highlight, Kit, Markdown, MarkdownStyle};
use shelf::find::{self, FOUND_MARK};
use shelf::ui::{self, GRAPHITE, dropdown, font, gap, ink, muted, tone, white};
use shelf::words::{counts, grouped};
use shelf::encoding::Encoding;
use shelf::{Notice, commands, icons as ic, tr};

use crate::edit::{self, Kind};
use crate::scan::{Look, Scan, Style};
use crate::state::*;
use crate::table::{self, Side, Table};

type Action<H> = fn(&mut H, &mut Tx);

const PAGE_W: f32 = 720.0;
/// Пропорции листа Letter.
const PAGE_H: f32 = PAGE_W * 11.0 / 8.5;
const PAD: f32 = 72.0;
const SIZE: f32 = 15.0;
const MONO: f32 = 13.0;

shelf::palette! {
    desk = tone(0xF2F0F8, 0xF1F1F3);
    accent = tone(0x7B5CD0, GRAPHITE);
    heading = tone(0x4A3585, 0x1D1D1F);
    sign = tone(0xA79FBD, 0xA1A1A8);
    code_bg = tone(0xF6F4FB, 0xF5F5F6);
    chip = tone(0xEFEBF9, 0xEEEEF0);
    bar = tone(0xC4B5EE, 0xC7C7CC);
    rule = tone(0xE3DDF2, 0xE2E2E6);
    /// Ссылку от текста отличает только цвет, поэтому серой ей быть нельзя.
    link = tone(0x7B5CD0, 0x2F7DE1);
}

pub fn view<H: Host>(s: &H, cx: &mut Cx<H>) -> El {
    // Ключ отличает редакторы друг от друга, когда в одном окне открывают документы разных видов.
    let main = col().key("note-editor").child(toolbar(s, cx)).children(find::bar(s)).child(page(s));
    ui::frame(s, cx, main, menu(s))
}

/// Кнопка панели не забирает фокус: выделение в тексте остаётся на месте.
fn tool<H: Host>(key: &'static str, label: &'static str, i: &'static Icon, on: bool, f: Action<H>) -> El {
    ui::icon_button(H::theme(), key, label, i, on, f).preserve_focus_on_press(true)
}

fn toolbar<H: Host>(s: &H, cx: &Cx<H>) -> El {
    let mut bar = ui::toolbar(s, cx);
    let corner = s.corner();
    let s = s.sight();
    if let Some(p) = s.plain() {
        let old = dropdown("menu-encoding", "Text Encoding", p.encoding.name(), |s: &mut H, _| s.desk().menu = Some(Menu::Encoding));
        return bar.child(old.preserve_focus_on_press(true)).child(gap()).child(more::<H>()).children(corner);
    }
    if !s.is_reading() {
        let kind = s.kind();
        bar = bar
            .child(
                dropdown("menu-style", "Paragraph Style", s.kind_name(), |s: &mut H, _| s.desk().menu = Some(Menu::Style))
                    .preserve_focus_on_press(true),
            )
            .child(gap())
            .child(tool("bold", "Bold", &ic::BOLD, s.has(Style::Bold), |s: &mut H, tx| s.desk().style(Style::Bold, tx)))
            .child(tool("italic", "Italic", &ic::ITALIC, s.has(Style::Italic), |s: &mut H, tx| s.desk().style(Style::Italic, tx)))
            .child(tool("strike", "Strikethrough", &ic::STRIKETHROUGH, s.has(Style::Strike), |s: &mut H, tx| {
                s.desk().style(Style::Strike, tx);
            }))
            .child(tool("code", "Code", &ic::CODE, s.has(Style::Code), |s: &mut H, tx| s.desk().style(Style::Code, tx)))
            .child(gap())
            .child(tool("bullets", "Bulleted List", &ic::LIST, kind == Kind::Bullet, |s: &mut H, tx| {
                s.desk().set_kind(Kind::Bullet, tx);
            }))
            .child(tool("numbers", "Numbered List", &ic::LIST_NUMBERS, kind == Kind::Number, |s: &mut H, tx| {
                s.desk().set_kind(Kind::Number, tx);
            }))
            .child(tool("tasks", "Task List", &ic::LIST_CHECK, kind == Kind::Task, |s: &mut H, tx| s.desk().set_kind(Kind::Task, tx)))
            .child(tool("quote", "Quote", &ic::BLOCKQUOTE, !s.in_code() && edit::is_quote(s.edit()), |s: &mut H, tx| s.desk().quote(tx)))
            .child(gap())
            .child(tool("menu-link", "Link", &ic::LINK, s.has(Style::Link), |s: &mut H, tx| s.desk().open_link(tx)));
    }
    bar.child(more::<H>())
        .child(gap())
        .child(tool("reading", "Reading View", &ic::EYE, s.reading, |s: &mut H, tx| s.desk().toggle_reading(tx)))
        .children(corner)
}

fn more<H: Host>() -> El {
    tool("menu-more", "More", &ic::DOTS_CIRCLE_HORIZONTAL, false, |s: &mut H, _| s.desk().menu = Some(Menu::More))
}

/// Таблица сеткой. Ячейка правится на месте, строки и столбцы — в меню по правому щелчку.
fn grid<H: Host>(s: Sight, places: &[Range<usize>], i: usize, t: &Table) -> El {
    let src = &s.edit().text;
    // Ширина столбца по самому длинному слову и длине текста, как в готовых таблицах.
    let weight = |c: usize| {
        let texts = (0..t.rows.len()).map(|r| table::typed(t.raw(src, r, c)));
        let (word, all) = texts.fold((3, 3), |(w, l), t| {
            let word = t.split_whitespace().map(|w| w.chars().count()).max().unwrap_or(0);
            (w.max(word), l.max(t.chars().count()))
        });
        all.min(48).max(word.min(24)) as f32
    };
    let weights: Vec<f32> = (0..t.columns()).map(weight).collect();
    let rows = (0..t.rows.len()).map(|r| {
        let head = r == 0;
        let cells = weights.iter().enumerate().map(|(c, w)| grid_cell::<H>(s, places, i, t, r, c, *w));
        row()
            .key(format!("row-{i}-{r}"))
            .w_full()
            .items_stretch()
            .border_sides([if head { 0.0 } else { 1.0 }, 0.0, 0.0, 0.0], rule())
            .fill(if head { code_bg() } else { white() })
            .children(cells)
    });
    let sheet = col().w_full().radius(8.0).border(1.0, rule()).clip_rounded(8.0).children(rows);
    // Строка под таблицей идёт сразу за ней, поэтому воздух снизу нужен свой.
    col().key(format!("table-{i}")).w_full().pb(4.0).role("table").child(sheet)
}

fn grid_cell<H: Host>(s: Sight, places: &[Range<usize>], i: usize, t: &Table, r: usize, c: usize, weight: f32) -> El {
    let head = r == 0;
    let base = TextStyle { line_height: 21.0, ..font(14.0, if head { 600.0 } else { 400.0 }) };
    let align = match t.sides[c] {
        Side::Right => Align::End,
        Side::Center => Align::Center,
        _ => Align::Start,
    };
    let frame = row()
        .key(format!("cell-{i}-{r}-{c}"))
        .flex_basis(0.0)
        .grow(weight)
        .min_w(36.0)
        .min_h(37.0)
        .px(10.0)
        .py(8.0)
        .border_sides([0.0, 0.0, 0.0, if c == 0 { 0.0 } else { 1.0 }], rule())
        .on_secondary_press(move |s: &mut H, at, tx| cell_menu(s, i, r, c, at, tx));
    let place = t.rows.get(r).and_then(|r| r.get(c));
    let edited = place.is_some_and(|p| commands::lit(s.note).iter().any(|l| l.start < p.end && p.start < l.end));
    let frame = if edited { frame.fill(ui::edited()) } else { frame };
    // Текст ячейки показан без разметки, поэтому найденное отмечает вся она.
    let near = place.map_or(0..0, |p| places.partition_point(|m| m.start < p.start)..places.partition_point(|m| m.start < p.end));
    let here = find::at(s.edit(), places).is_some_and(|at| near.contains(&at));
    let frame = match near.is_empty() {
        true => frame,
        false => frame.fill(if here { find::here_tint() } else { find::match_tint() }),
    };
    let editing = s.editor.cell.as_ref().filter(|e| (e.table, e.row, e.column) == (i, r, c));
    if let Some(e) = editing {
        let field = text_input(&e.edit, base)
            .key(CELL)
            .grow(1.0)
            .min_w(0.0)
            .label(tr!("Cell"))
            .align(align)
            .caret(accent(), accent().alpha(0.22))
            .return_inserts_newline(true)
            .on_input_key(|s: &mut H, ev, tx| s.desk().cell_key(ev, tx))
            .on_edit_opt(|s: &mut H| s.desk().editor.cell.as_mut().map(|c| &mut c.edit))
            .on_focus_change(move |s: &mut H, on, _| {
                // Поле соседней ячейки могло уже занять это место.
                if !on && s.sight().editor.cell.as_ref().is_some_and(|e| (e.table, e.row, e.column) == (i, r, c)) {
                    s.desk().store_cell();
                }
            });
        let ring = el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).border(2.0, accent());
        return frame.child(field).child(ring);
    }
    let (shown, looks) = table::shown(t.raw(&s.edit().text, r, c));
    let label = if shown.is_empty() { tr!("Empty cell").to_owned() } else { shown.clone() };
    let struck: Vec<_> = looks.iter().filter(|(_, l)| *l == Look::Strike).map(|(r, _)| (r.start, r.end, Some(muted()))).collect();
    let body = text(shown)
        .font(base)
        .color(ink())
        .grow(1.0)
        .min_w(0.0)
        .wrap_anywhere()
        .align(align)
        .spans(looks.into_iter().map(|(r, l)| look(r, l)).collect::<Vec<_>>())
        .strikes(struck);
    frame.role("cell").label(label).cursor(Cursor::Text).on_press(move |s: &mut H, tx: &mut Tx| s.desk().edit_cell(i, r, c, tx)).child(body)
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
        Look::Link => s.color(link()),
        Look::Sign => s.weight(600.0).color(accent()),
        Look::Marker => s.color(sign()),
    }
}

fn editor<H: Host>(s: Sight, places: &[Range<usize>]) -> El {
    let scan = s.scan();
    let (a, b) = s.edit().range();
    // Знаки возвращаются, как только курсор или выделение касаются их куска.
    let veils = scan.veils.iter().filter(|v| b < v.node.start || v.node.end < a);
    let code = scan.code.iter().map(|r| LineFill::new(r.start, r.end).bg(code_bg()).outset(14.0, 6.0));
    let quotes = scan.quotes.iter().map(|r| LineFill::new(r.start, r.end).left_bar(3.0, bar()).outset_x(14.0));
    let tables = s.tables();
    let hidden = tables.iter().map(|t| if t.range.start > 0 { t.hidden() } else { t.range.clone() });
    let lit = commands::lit(s.note);
    // В таблице правку подсвечивают её ячейки: исходный текст там скрыт.
    let edits = lit.iter().filter(|r| !r.is_empty()).map(|r| Span { bg: Some(ui::edited()), ..Span::new(r.start, r.end) });
    let base = match s.plain() {
        Some(_) => TextStyle { line_height: MONO * 1.6, ..font(MONO, 400.0).mono() },
        None => TextStyle { line_height: SIZE * 1.65, ..font(SIZE, 400.0) },
    };
    let field = text_input(s.edit(), base)
        .key(EDITOR)
        .w_full()
        .min_h(PAGE_H - 2.0 * PAD)
        .label(tr!("Note"))
        .placeholder(tr!("Start writing…"), muted())
        .caret(accent(), accent().alpha(0.22))
        .spans(scan.looks.iter().map(|(r, l)| look(r.clone(), *l)).chain(edits).chain(find::spans(s.edit(), places)).collect::<Vec<_>>())
        .strikes(strikes(&scan))
        .replace_ranges(veils.flat_map(|v| v.parts.iter().cloned()))
        .conceal(hidden)
        .line_fills(code.chain(quotes))
        // В настройках и коде подчёркнутым было бы почти всё.
        .spellcheck(s.plain().is_none_or(|p| matches!(p.ext, "txt" | "text")))
        .spellcheck_skip(scan.looks.iter().filter(|(_, l)| literal(*l)).map(|(r, _)| r.clone()))
        .spellcheck_skip(scan.inlines.iter().map(|i| i.close.clone()))
        .return_inserts_newline(true)
        .on_input_key(|s: &mut H, ev, tx| s.desk().editor_key(ev, tx))
        .on_edit(|s: &mut H| &mut s.desk().note.edit);
    let here = commands::here(s.note).map(|r| r.start).filter(|p| s.edit().text.is_char_boundary(*p));
    let above = |p: usize| tables.iter().find(|t| t.range.contains(&p)).map_or(p, |t| t.range.start.saturating_sub(1));
    let here = here.map(above);
    let field = ui::edit_mark(field, here);
    let field = find::mark(field, find::at(s.edit(), places).map(|i| above(places[i].start)));
    tables.iter().enumerate().fold(field, |f, (i, t)| f.line_widget_auto(t.range.start.saturating_sub(1), grid::<H>(s, places, i, t)))
}

/// Код и разметку проверка правописания не касается.
fn literal(l: Look) -> bool {
    matches!(l, Look::Code | Look::CodeBlock | Look::Html | Look::Marker)
}

fn strikes(scan: &Scan) -> Vec<(usize, usize, Option<Color>)> {
    let struck = scan.inlines.iter().filter(|i| i.style == Style::Strike);
    struck.map(|i| (i.open.end, i.close.start, Some(muted()))).collect()
}

fn reader<H: Host>(s: &H) -> El {
    let marks = page_places(s);
    let here = find::at(s.sight().edit(), &places(s));
    let marks = marks.iter().enumerate().map(|(i, r)| {
        let on = Some(i) == here;
        let look = Highlight::new().bg(if on { find::here_tint() } else { find::match_tint() }).pad(0.0);
        (r.clone(), if on { look.key(FOUND_MARK) } else { look })
    });
    let marks: Vec<_> = marks.collect();
    let s = s.sight();
    let head = |size: f32, lh: f32| TextStyle { line_height: lh, ..font(size, 650.0) };
    let style = MarkdownStyle::neutral(false)
        .text(ink())
        .muted(muted())
        .link(link())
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
        .highlights(marks)
        .style(style)
        .selectable(true)
        .scroll_wide(true)
        .wrap_anywhere(true)
        .windowed(true)
        .on_link_tx(follow::<H>)
        .on_task(|s: &mut H, _, at, done| s.desk().check(at, done))
        .build(&Kit::neutral(false))
        .w_full()
        .min_h(PAGE_H - 2.0 * PAD)
}

fn page<H: Host>(h: &H) -> El {
    let s = h.sight();
    // Простой текст это чаще настройки и журналы: им нужна ширина, а не поля.
    let (width, side, top) = if s.plain().is_some() { (1080.0, 32.0, 28.0) } else { (PAGE_W, 76.0, PAD) };
    let sheet = col()
        .w_full()
        .max_w(width)
        .px(side)
        .py(top)
        .fill(white())
        .border(1.0, tone(0xE4DFF0, 0xE2E2E6))
        .radius(3.0)
        .shadow(2.0, 14.0, tone(0x4A3585, 0x000000).alpha(0.08))
        .child(if s.is_reading() { reader(h) } else { editor::<H>(s, &places(h)) });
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
fn stats(s: Sight) -> El {
    if s.plain().is_some() {
        let text = if s.edit().selected().is_empty() { &s.edit().text } else { s.edit().selected() };
        return ui::pill([("Lines", grouped(text.split('\n').count())), ("Characters", grouped(text.chars().count()))]);
    }
    let picked = if s.is_reading() { "" } else { s.edit().selected() };
    let (words, chars, minutes) =
        if picked.is_empty() { counts(&s.scan().plain) } else { counts(&Scan::new(picked).plain) };
    let read = tr!("{} min", if words == 0 { 0 } else { minutes });
    ui::pill([("Words", grouped(words)), ("Characters", grouped(chars)), ("Reading", read)])
}

fn menu<H: Host>(s: &H) -> Option<El> {
    let sight = s.sight();
    let theme = H::theme();
    let mut list = col();
    let anchor = match sight.menu? {
        Menu::Style => {
            let now = sight.kind();
            for (name, kind) in KINDS {
                let on = kind == now && !sight.in_code();
                // Повторный выбор того же вида ничего не меняет, иначе заголовок пропал бы.
                list = list.child(ui::menu_item(theme, name, on, None, move |s: &mut H, tx| {
                    if s.sight().kind() == kind { s.desk().menu = None } else { s.desk().set_kind(kind, tx) }
                }));
            }
            list = list.child(ui::menu_item(theme, "Code", sight.in_code(), None, |s: &mut H, tx| s.desk().code_block(tx)));
            "menu-style"
        }
        Menu::Encoding => {
            let now = sight.plain()?.encoding;
            for e in Encoding::OLD.into_iter().filter(|_| now.is_old()) {
                list = list.child(ui::menu_item(theme, e.name(), e == now, None, move |s: &mut H, tx| {
                    if !s.desk().reread(e, tx) {
                        let line = tr!("The text has been edited since, or the file is damaged.").into();
                        s.library_mut().notice = Some(Notice { title: tr!("Can’t read the file in this encoding").into(), lines: vec![line] });
                    }
                }));
            }
            if now.is_old() {
                list = list.child(ui::menu_line());
            }
            list = list.child(ui::menu_item(theme, "Convert to UTF-8", now == Encoding::Utf8, None, |s: &mut H, tx| s.desk().modernize(tx)));
            "menu-encoding"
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
            let edits: [(&str, Action<H>); 5] = [
                ("Undo", |s, tx| s.desk().change(tx, |e, _| e.undo())),
                ("Redo", |s, tx| s.desk().change(tx, |e, _| e.redo())),
                ("Insert Table", |s, tx| s.desk().table(tx)),
                ("Insert Code Block", |s, tx| s.desk().code_block(tx)),
                ("Insert Divider", |s, tx| s.desk().divider(tx)),
            ];
            let files: [(&str, Action<H>); 4] = [
                ("Find…", |s, tx| {
                    s.desk().menu = None;
                    s.start_find(tx);
                }),
                ("Export…", H::export),
                ("Rename…", H::start_rename),
                ("Move to Trash…", H::ask_delete),
            ];
            let [find, export, rest @ ..] = files;
            let files = [find, export].into_iter().chain(s.cloud_items()).chain(rest);
            // Вставлять в простой текст нечего.
            let edits = edits.into_iter().take(if sight.plain().is_some() { 2 } else { 5 });
            for (name, f) in edits.filter(|_| !sight.is_reading()).chain(files) {
                if name == "Export…" && !sight.is_reading() {
                    list = list.child(ui::menu_line());
                }
                list = list.child(ui::menu_item(theme, name, false, None, f));
            }
            "menu-more"
        }
    };
    Some(ui::menu(list, anchor, |s: &mut H| s.desk().menu = None))
}
