//! Подсказка не забирает фокус у строки формул: после выбора сразу можно указать ячейку мышью.
use crate::calc::{ALL, Function};
use crate::state::{BAR_FIELD, CELL_FIELD, Editor, Host, Place};
use crate::view::accent;
use rune::{Align, Color, El, Key, KeyEvent, Side, col, row, text};
use shelf::lang::{find, is_russian};
use shelf::ui::{font, hairline, ink, muted, white};

fn folded(s: &str) -> String {
    s.to_uppercase().replace('Ё', "Е").replace('Х', "X")
}

/// Префикс прямо перед кареткой, вне строк и имён листов. В середине адреса Tab оставляем полю.
fn prefix(e: &Editor) -> Option<&str> {
    e.editing?;
    let (a, b) = e.field.range();
    let (before, after) = e.field.text.split_at(a);
    let letter = |c: char| c.is_alphanumeric() || c == '.' || c == '_';
    if a != b || !before.starts_with('=') || after.starts_with(letter) || after.trim_start().starts_with(['(', '!']) {
        return None;
    }
    let word = before.rsplit(|c| !letter(c)).next()?;
    if !word.starts_with(char::is_alphabetic) || matches!(word.to_uppercase().as_str(), "TRUE" | "FALSE" | "ИСТИНА" | "ЛОЖЬ")
    {
        return None;
    }
    let left = before[..a - word.len()].trim_end();
    if !left.ends_with(['=', '+', '-', '*', '/', '^', '&', '<', '>', '(', ',', ';']) {
        return None;
    }
    let mut quote = None;
    for c in left.chars() {
        if Some(c) == quote {
            quote = None;
        } else if quote.is_none() && matches!(c, '"' | '\'') {
            quote = Some(c);
        }
    }
    quote.is_none().then_some(word)
}

struct List<'a> {
    word: &'a str,
    items: Vec<&'static Function>,
    picked: usize,
}
fn list(e: &Editor) -> Option<List<'_>> {
    let word = prefix(e)?;
    let start = folded(word);
    let mut items = Vec::new();
    for f in &ALL {
        let name = if start.is_ascii() { f.name.to_owned() } else { folded(f.russian) };
        if name == start {
            items.insert(0, f);
        } else if name.starts_with(&start) {
            items.push(f);
        }
    }
    items.truncate(6);
    if items.is_empty() {
        return None;
    }
    let picked = if e.hint.0 == word { e.hint.1.min(items.len() - 1) } else { 0 };
    Some(List { word, items, picked })
}

fn insert(e: &mut Editor, f: &Function) {
    let Some(word) = prefix(e) else { return };
    let at = e.field.range().0;
    e.field.set_selection(at - word.len(), at);
    let end = if f.args.is_empty() { "()" } else { "(" };
    e.field.insert(&format!("{}{end}", f.name));
    e.hint = Default::default();
    e.pointed = None;
    if let Some(edit) = &mut e.editing {
        edit.quick = false;
    }
}

pub fn key(e: &mut Editor, ev: &KeyEvent) -> bool {
    if ev.mods.shift || ev.mods.cmd || ev.mods.ctrl || !matches!(ev.key, Key::Up | Key::Down | Key::Enter | Key::Tab) {
        return false;
    }
    let Some(l) = list(e) else { return false };
    let n = l.items.len();
    match ev.key {
        Key::Up => e.hint = (l.word.into(), (l.picked + n - 1) % n),
        Key::Down => e.hint = (l.word.into(), (l.picked + 1) % n),
        _ => insert(e, l.items[l.picked]),
    }
    true
}

fn signature(f: &Function) -> String {
    let ru = is_russian();
    if !ru && f.args.is_empty() {
        return f.about.into();
    }
    let args = f
        .args
        .iter()
        .enumerate()
        .map(|(i, &arg)| {
            let name = if ru { find(arg).unwrap_or(arg) } else { arg };
            if i >= *f.arity.start() && arg != "…" { format!("[{name}]") } else { name.to_owned() }
        })
        .collect::<Vec<_>>()
        .join(if ru { "; " } else { ", " });
    if ru { format!("{}({args})", f.russian) } else { args }
}

pub fn show<H: Host>(h: &H, width: f32) -> Option<El> {
    let s = h.sight();
    let l = list(s.editor)?;
    let anchor = if s.editing?.place == Place::Cell { CELL_FIELD } else { BAR_FIELD };
    let mut menu = col()
        .key("functions")
        .w((width - 12.0).clamp(200.0, 540.0))
        .padding(5.0)
        .radius(9.0)
        .fill(white())
        .border(1.0, hairline())
        .shadow(6.0, 24.0, Color::srgba(0x0000002E))
        .role("listbox")
        .anchored(anchor, Side::Bottom, Align::Start, 6.0);
    for (i, f) in l.items.into_iter().enumerate() {
        let args = signature(f);
        let label = if is_russian() { format!("{}: {args}", f.name) } else { format!("{args}: {}", f.about) };
        let line = row()
            .key(format!("hint-{}", f.name))
            .w_full()
            .h(30.0)
            .radius(5.0)
            .px(9.0)
            .gap(12.0)
            .items_center()
            .role("option")
            .label(label)
            .preserve_focus_on_press(true)
            .fill(if i == l.picked { accent().alpha(0.13) } else { white() })
            .hover(accent().alpha(0.08))
            .child(text(f.name).w(112.0).font(font(12.0, 600.0)).color(ink()).truncate())
            .child(text(args).grow(1.0).min_w(0.0).font(font(12.0, 400.0)).color(muted()).truncate())
            .on_press(move |h: &mut H| insert(h.desk().editor, f));
        menu = menu.child(line);
    }
    Some(menu)
}
