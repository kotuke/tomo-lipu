//! Поиск и замена в открытом документе. Полоса общая для всех редакторов, а где искать и как показать
//! найденное, знает сам редактор: он отдаёт окну свой [`Finder`].

use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;

use rune::{Color, El, Key, KeyEvent, Span, TextEdit, Tx, col, el, row, text, text_input};

use crate::shell::Shell;
use crate::ui::{self, font, hairline, icon_button, muted, red, small_button};
use crate::{icons as ic, tr};

pub const FIND_FIELD: &str = "find-field";
pub const REPLACE_FIELD: &str = "replace-field";
/// Невидимая метка у текущего совпадения: до неё прокручивают.
pub const FOUND_MARK: &str = "found-mark";

crate::palette! {
    /// Совпадение и то из них, на котором стоим.
    match_tint = Color::srgba(0xFF9F0A40);
    here_tint = Color::srgba(0xFF9F0AB3);
}

/// Полоса поиска. Запрос остаётся, когда открывают другой документ.
#[derive(Default)]
pub struct Find {
    pub open: bool,
    /// Видна ли строка замены.
    pub replacing: bool,
    pub query: TextEdit,
    pub with: TextEdit,
    pub case: bool,
    /// Сколько мест заменили последней кнопкой.
    replaced: Option<usize>,
}

impl Find {
    /// Что ищут. `None`, если полоса закрыта или пуста.
    pub fn query(&self) -> Option<Query> {
        (self.open && !self.query.text.is_empty()).then(|| Query::new(&self.query.text, self.case))
    }
}

/// Сколько нашлось и какое место из них выбрано.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub count: usize,
    pub at: Option<usize>,
}

/// Как искать в открытом документе.
pub struct Finder<S> {
    /// Что нашлось по запросу [`crate::Library::find`].
    pub found: fn(&S) -> Found,
    /// Выбирает найденное место и показывает его.
    pub seek: fn(&mut S, Seek, &mut Tx),
    /// Заменяет выбранное место или все сразу и говорит, сколько вышло.
    pub swap: fn(&mut S, bool, &mut Tx) -> usize,
    /// Выделенный текст: с ним открывается полоса.
    pub seed: fn(&S) -> String,
    /// Полосу закрыли: фокус возвращается в документ.
    pub leave: fn(&mut S, &mut Tx),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seek {
    /// Ближайшее от места, где стоим, включая его: так поиск идёт вслед за набором запроса.
    Here,
    Next,
    Back,
}

impl Seek {
    /// Место в списке, если выбрано `at`, а от курсора дальше идёт `after`.
    pub fn pick(self, count: usize, at: Option<usize>, after: usize) -> Option<usize> {
        let last = count.checked_sub(1)?;
        Some(match (self, at) {
            (Self::Here, Some(i)) => i,
            (Self::Next, Some(i)) => (i + 1) % count,
            (Self::Back, Some(i)) => i.checked_sub(1).unwrap_or(last),
            (Self::Here | Self::Next, None) => after % count,
            (Self::Back, None) => after.checked_sub(1).unwrap_or(last),
        })
    }
}

/// Запрос. Без учёта регистра «е» и «ё» одно и то же, а неразрывный пробел всегда как обычный.
#[derive(Clone, Debug)]
pub struct Query {
    what: String,
    case: bool,
}

fn fold(c: char, case: bool, out: &mut String) {
    match c {
        '\u{A0}' | '\u{202F}' => out.push(' '),
        _ if case => out.push(c),
        'ё' | 'Ё' => out.push('е'),
        _ => out.extend(c.to_lowercase()),
    }
}

impl Query {
    pub fn new(what: &str, case: bool) -> Self {
        let mut folded = String::new();
        what.chars().for_each(|c| fold(c, case, &mut folded));
        Self { what: folded, case }
    }

    /// Начинается ли запрос с этого знака.
    pub fn starts_with(&self, c: char) -> bool {
        self.what.starts_with(c)
    }

    /// Отличает этот запрос от другого.
    pub fn key(&self) -> u64 {
        let mut h = DefaultHasher::new();
        (&self.what, self.case).hash(&mut h);
        h.finish()
    }

    /// Места в тексте по порядку, без наложений.
    pub fn places(&self, text: &str) -> Vec<Range<usize>> {
        if self.what.is_empty() {
            return Vec::new();
        }
        let mut folded = String::with_capacity(text.len());
        // Начала знаков здесь и в исходном тексте. Записаны только там, где разница между ними меняется.
        let mut steps: Vec<(usize, usize)> = vec![(0, 0)];
        // Знаки, которые без регистра стали длиннее или короче: внутри них совпадение не кончается.
        let mut odd: Vec<Range<usize>> = Vec::new();
        for (i, c) in text.char_indices() {
            let from = folded.len();
            fold(c, self.case, &mut folded);
            let (new, old) = (folded.len() - from, c.len_utf8());
            if new != old {
                odd.push(from..from + new);
                steps.push((from + new, i + old));
            }
        }
        let back = |p: usize| {
            let (new, old) = steps[steps.partition_point(|s| s.0 <= p) - 1];
            old + p - new
        };
        let whole = |p: usize| !odd.iter().any(|r| r.start < p && p < r.end);
        let found = folded.match_indices(&self.what).map(|(i, m)| (i, i + m.len()));
        found.filter(|(a, b)| odd.is_empty() || whole(*a) && whole(*b)).map(|(a, b)| back(a)..back(b)).collect()
    }

    pub fn has(&self, text: &str) -> bool {
        if self.case && !text.contains(['\u{A0}', '\u{202F}']) { text.contains(&self.what) } else { !self.places(text).is_empty() }
    }

    /// Текст с заменами и их число.
    pub fn swap(&self, text: &str, with: &str) -> (String, usize) {
        let places = self.places(text);
        let (mut out, mut from) = (String::new(), 0);
        for r in &places {
            out = out + &text[from..r.start] + with;
            from = r.end;
        }
        (out + &text[from..], places.len())
    }
}

/// Найденное, пока не сменились запрос и документ: окно спрашивает о нём каждый кадр.
pub struct Memo<T>(RefCell<Option<(u64, Rc<T>)>>);

impl<T> Default for Memo<T> {
    fn default() -> Self {
        Self(RefCell::new(None))
    }
}

impl<T> Memo<T> {
    pub fn get(&self, key: impl Hash, make: impl FnOnce() -> T) -> Rc<T> {
        let mut h = DefaultHasher::new();
        key.hash(&mut h);
        let key = h.finish();
        let mut kept = self.0.borrow_mut();
        match &*kept {
            Some((k, v)) if *k == key => v.clone(),
            _ => {
                let v = Rc::new(make());
                *kept = Some((key, v.clone()));
                v
            }
        }
    }
}

// --- Поиск в тексте -----------------------------------------------------------------------------

/// Какое из совпадений выделено.
pub fn at(e: &TextEdit, places: &[Range<usize>]) -> Option<usize> {
    let (a, b) = e.range();
    places.binary_search_by_key(&a, |r| r.start).ok().filter(|i| places[*i].end == b)
}

/// Выделяет нужное совпадение. `false`, если их нет.
pub fn seek(e: &mut TextEdit, places: &[Range<usize>], to: Seek) -> bool {
    e.finish_composition();
    let now = at(e, places);
    let after = places.partition_point(|r| r.start < e.range().0);
    let Some(i) = to.pick(places.len(), now, after) else { return false };
    e.set_selection(places[i].start, places[i].end);
    true
}

/// Заменяет выделенное совпадение или все сразу одним шагом отмены.
pub fn swap(e: &mut TextEdit, places: &[Range<usize>], all: bool, with: impl Fn(&Range<usize>) -> String) -> usize {
    e.finish_composition();
    // Поле документа держит абзацы переводами строк, а в замене их быть не может.
    let picked: Vec<Range<usize>> = if all { places.to_vec() } else { at(e, places).map(|i| places[i].clone()).into_iter().collect() };
    if picked.is_empty() {
        return 0;
    }
    let caret = picked[0].start + with(&picked[0]).len();
    e.undo_group(|e| {
        // С конца: места впереди ещё не сдвинулись.
        for r in picked.iter().rev() {
            e.set_selection(r.start, r.end);
            e.insert(&with(r));
        }
    });
    e.set_caret(caret);
    picked.len()
}

/// Подсветка найденного в поле.
pub fn spans(e: &TextEdit, places: &[Range<usize>]) -> Vec<Span> {
    /// На странице больше не разглядеть, а каждая полоска замедляет набор.
    const MOST: usize = 2000;
    let here = at(e, places);
    let from = here.map_or(0, |i| i.saturating_sub(MOST / 2));
    let shown = places.iter().enumerate().skip(from).take(MOST);
    shown.map(|(i, r)| Span { bg: Some(if Some(i) == here { here_tint() } else { match_tint() }), ..Span::new(r.start, r.end) }).collect()
}

/// Метка у выбранного места.
pub fn mark(field: El, at: Option<usize>) -> El {
    match at {
        Some(at) => field.line_widget(at, 0.01, el().key(FOUND_MARK)),
        None => field,
    }
}

// --- Полоса -------------------------------------------------------------------------------------

/// Открывает полосу. Выделенное слово сразу становится запросом.
pub fn open<S: Shell>(s: &mut S, replacing: bool, tx: &mut Tx) {
    let Some(how) = s.finder().filter(|_| !s.library().has_dialog()) else { return };
    let picked = Some((how.seed)(s)).filter(|t| !t.trim().is_empty() && !t.contains('\n') && t.chars().count() <= 200);
    let f = &mut s.library_mut().find;
    f.open = true;
    f.replacing |= replacing;
    f.replaced = None;
    if let Some(t) = picked {
        f.query.replace_text(t);
    }
    let end = f.query.text.len();
    f.query.set_selection(0, end);
    tx.focus_when_shown(FIND_FIELD, false);
}

pub fn close<S: Shell>(s: &mut S, tx: &mut Tx) {
    let f = &mut s.library_mut().find;
    if std::mem::take(&mut f.open) {
        f.replacing = false;
        f.replaced = None;
        if let Some(how) = s.finder() {
            (how.leave)(s, tx);
        }
    }
}

pub fn go<S: Shell>(s: &mut S, to: Seek, tx: &mut Tx) {
    if !s.library().find.open {
        return open(s, false, tx);
    }
    s.library_mut().find.replaced = None;
    if let Some(how) = s.finder() {
        (how.seek)(s, to, tx);
    }
}

fn replace<S: Shell>(s: &mut S, all: bool, tx: &mut Tx) {
    let Some(how) = s.finder() else { return };
    let found = (how.found)(s);
    if found.count == 0 {
        return;
    }
    // Первое нажатие показывает, что будет заменено.
    if !all && found.at.is_none() {
        return (how.seek)(s, Seek::Here, tx);
    }
    let n = (how.swap)(s, all, tx);
    s.library_mut().find.replaced = all.then_some(n);
    if !all {
        (how.seek)(s, if n > 0 { Seek::Here } else { Seek::Next }, tx);
    }
}

fn find_key<S: Shell>(s: &mut S, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match ev.key {
        Key::Enter => go(s, if ev.mods.shift { Seek::Back } else { Seek::Next }, tx),
        Key::Escape => close(s, tx),
        _ => return false,
    }
    true
}

fn replace_key<S: Shell>(s: &mut S, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match ev.key {
        Key::Enter => replace(s, false, tx),
        Key::Escape => close(s, tx),
        _ => return false,
    }
    true
}

/// Полоса под панелью инструментов.
pub fn bar<S: Shell>(s: &S) -> Option<El> {
    let f = &s.library().find;
    let found = (s.finder().filter(|_| f.open)?.found)(s);
    let accent = S::theme().accent;
    let tool = |key, label, i, on, f: fn(&mut S, &mut Tx)| icon_button(S::theme(), key, label, i, on, f);
    let field = |key: &'static str, edit: &TextEdit, at: fn(&mut S) -> &mut TextEdit, name: &'static str, keys: fn(&mut S, &KeyEvent, &mut Tx) -> bool| {
        let input = text_input(edit, font(13.0, 400.0))
            .key(key)
            .single_line()
            .grow(1.0)
            .min_w(0.0)
            .label(name)
            .placeholder(name, muted())
            .caret(accent, accent.alpha(0.25))
            .on_edit(at)
            .on_input_key(keys);
        row().h(28.0).grow(1.0).min_w(0.0).pl(8.0).pr(8.0).gap(6.0).items_center().radius(6.0).fill(ui::white()).border(1.0, hairline()).child(input)
    };
    let said = match (f.replaced, found) {
        _ if f.query.text.is_empty() => String::new(),
        (Some(n), _) => tr!("Replaced: {}", n),
        (_, Found { count: 0, .. }) => tr!("Not found").into(),
        (_, Found { count, at: Some(i) }) => tr!("{} of {}", i + 1, count),
        (_, Found { count, .. }) => count.to_string(),
    };
    let lost = found.count == 0 && f.replaced.is_none();
    let said = text(said.clone())
        .key("find-said")
        .font(font(12.0, 400.0).features("'tnum' 1"))
        .color(if lost { red() } else { muted() })
        .role("status")
        .label(said);
    let query = field(FIND_FIELD, &f.query, |s| &mut s.library_mut().find.query, tr!("Find"), find_key::<S>);
    // У каждого запроса своя метка: появилась новая, значит, запрос сменился, как бы его ни ввели.
    let fresh = el().key(format!("find-{:x}", f.query().map_or(0, |q| q.key()))).size(0.0, 0.0).on_mount(|s: &mut S, tx| go(s, Seek::Here, tx));
    let query = query.child(said).child(fresh);
    let line = || row().w_full().gap(4.0).items_center();
    // Ширина хвоста одна у обеих строк, чтобы поля стояли друг под другом.
    let tail = || row().w(if crate::lang::is_russian() { 214.0 } else { 178.0 }).gap(2.0).items_center();
    let first = line().child(query).child(
        tail()
            .child(tool("find-back", "Previous Match", &ic::CHEVRON_UP, false, |s, tx| go(s, Seek::Back, tx)))
            .child(tool("find-next", "Next Match", &ic::CHEVRON_DOWN, false, |s, tx| go(s, Seek::Next, tx)))
            .child(tool("find-case", "Match Case", &ic::LETTER_CASE, f.case, |s, tx| {
                s.library_mut().find.case ^= true;
                tx.focus(FIND_FIELD, false);
            }))
            .child(tool("find-replace", "Find and Replace", &ic::REPLACE, f.replacing, |s, tx| {
                let f = &mut s.library_mut().find;
                f.replacing = !f.replacing;
                tx.focus_when_shown(if f.replacing { REPLACE_FIELD } else { FIND_FIELD }, false);
            }))
            .child(el().grow(1.0))
            .child(tool("find-close", "Close", &ic::X, false, close::<S>)),
    );
    let second = f.replacing.then(|| {
        line().child(field(REPLACE_FIELD, &f.with, |s| &mut s.library_mut().find.with, tr!("Replace with"), replace_key::<S>)).child(
            tail()
                .gap(6.0)
                .child(small_button("replace-one", tr!("Replace"), |s: &mut S, tx| replace(s, false, tx)))
                .child(small_button("replace-all", tr!("Replace All"), |s: &mut S, tx| replace(s, true, tx))),
        )
    });
    let body = col()
        .key("find-bar")
        .w_full()
        .px(12.0)
        .py(6.0)
        .gap(6.0)
        .fill(ui::panel())
        .border_sides([0.0, 0.0, 1.0, 0.0], hairline())
        .role("search")
        .label(tr!("Find"))
        .child(first)
        .children(second);
    Some(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places(what: &str, case: bool, text: &str) -> Vec<String> {
        Query::new(what, case).places(text).into_iter().map(|r| text[r].to_owned()).collect()
    }

    #[test]
    fn case_yo_and_hard_spaces_do_not_hide_a_match() {
        assert_eq!(places("елка", false, "Ёлка, елка, ЕЛКА"), ["Ёлка", "елка", "ЕЛКА"]);
        assert_eq!(places("Елка", true, "Ёлка, елка, Елка"), ["Елка"]);
        assert_eq!(places("5 000", false, "итого 5\u{A0}000 ₽"), ["5\u{A0}000"]);
        assert_eq!(places("аа", false, "ааа"), ["аа"], "без наложений");
        assert!(places("", false, "текст").is_empty());
    }

    #[test]
    fn letters_that_change_length_keep_their_places() {
        // «İ» без регистра это два знака, поэтому дальше места сдвигаются.
        let text = "İstanbul и İzmir, zm";
        assert_eq!(places("zm", false, text), ["zm", "zm"]);
        assert_eq!(places("i", false, "İ i"), ["i"], "половина знака не совпадение");
        assert_eq!(places("и", false, text), ["и"]);
    }

    #[test]
    fn seeking_goes_round_and_replacing_is_one_step() {
        let mut e = TextEdit::new("кот и Кот, кот");
        let q = Query::new("кот", false);
        let all = q.places(&e.text);
        assert_eq!(all.len(), 3);
        e.set_caret(3);
        assert!(seek(&mut e, &all, Seek::Next));
        assert_eq!(at(&e, &all), Some(1));
        seek(&mut e, &all, Seek::Here);
        assert_eq!(at(&e, &all), Some(1), "набор запроса не убегает вперёд");
        seek(&mut e, &all, Seek::Next);
        seek(&mut e, &all, Seek::Next);
        assert_eq!(at(&e, &all), Some(0));
        seek(&mut e, &all, Seek::Back);
        assert_eq!(at(&e, &all), Some(2));
        assert_eq!(swap(&mut e, &all, false, |_| "пёс".into()), 1);
        assert_eq!(e.text, "кот и Кот, пёс");
        let all = q.places(&e.text);
        assert_eq!(swap(&mut e, &all, true, |_| "котик".into()), 2, "замена, в которой есть искомое, не повторяется");
        assert_eq!(e.text, "котик и котик, пёс");
        e.undo();
        assert_eq!(e.text, "кот и Кот, пёс");
        assert!(!seek(&mut e, &[], Seek::Next));
    }
}
