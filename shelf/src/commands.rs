//! Команды, которыми документ правит программа, а не человек: ИИ-помощник или скрипт.
//!
//! Команда меняет сам документ и об окне ничего не знает, поэтому правка видна сразу, а проверить
//! её можно без окна. Описания и ошибки английские: их читает модель, а не пользователь.
//!
//! Правящая команда называет версию документа, которую видела. Если за это время текст поменял
//! человек, команда ничего не делает и просит перечитать: чужая правка дороже потраченного запроса.

use std::ops::Range;

use rune::rune_json::{Value, json};
use rune::{Block, Mark, MarkRange, TextEdit};

use crate::diff::align;
use crate::library::Body;

/// Больше этого команда за раз не отдаёт: ответ должен помещаться в запрос к модели.
pub const MOST_CHARS: usize = 12_000;
/// Столько совпадений покажет поиск.
const MATCHES: usize = 50;

pub struct Command {
    pub name: &'static str,
    pub about: &'static str,
    pub params: &'static [Param],
    /// Меняет ли команда документ.
    pub edits: bool,
}

pub struct Param {
    pub name: &'static str,
    pub about: &'static str,
    pub kind: Kind,
    pub required: bool,
}

pub enum Kind {
    Text,
    /// Целое от нуля.
    Whole,
    Flag,
    OneOf(&'static [&'static str]),
    /// Строки с ячейками: текст, число, логическое значение или `null`.
    Cells,
}

impl Param {
    pub const fn must(name: &'static str, kind: Kind, about: &'static str) -> Self {
        Self { name, about, kind, required: true }
    }

    pub const fn may(name: &'static str, kind: Kind, about: &'static str) -> Self {
        Self { name, about, kind, required: false }
    }
}

const VERSION: Param = Param::must("version", Kind::Text, "The version from the last answer. If the document has changed since, nothing is done.");

impl Kind {
    fn schema(&self) -> Value {
        match self {
            Self::Text => json!({ "type": "string" }),
            Self::Whole => json!({ "type": "integer", "minimum": 0 }),
            Self::Flag => json!({ "type": "boolean" }),
            Self::OneOf(names) => {
                let names: Vec<Value> = names.iter().map(|n| (*n).into()).collect();
                json!({ "type": "string", "enum": names })
            }
            Self::Cells => json!({
                "type": "array",
                "items": { "type": "array", "items": { "type": ["string", "number", "boolean", "null"] } },
            }),
        }
    }

    fn fits(&self, v: &Value) -> bool {
        let cell = |v: &Value| !matches!(v, Value::Array(_) | Value::Object(_));
        match self {
            Self::Text => v.as_str().is_some(),
            Self::Whole => v.as_u64().is_some(),
            Self::Flag => v.as_bool().is_some(),
            Self::OneOf(names) => v.as_str().is_some_and(|s| names.contains(&s)),
            Self::Cells => v.as_array().is_some_and(|rows| rows.iter().all(|r| r.as_array().is_some_and(|r| r.iter().all(cell)))),
        }
    }

    fn name(&self) -> String {
        match self {
            Self::Text => "a string".into(),
            Self::Whole => "a whole number".into(),
            Self::Flag => "true or false".into(),
            Self::OneOf(names) => format!("one of {}", names.join(", ")),
            Self::Cells => "an array of rows, each an array of cells".into(),
        }
    }
}

impl Command {
    fn all_params(&self) -> impl Iterator<Item = &Param> {
        self.params.iter().chain(self.edits.then_some(&VERSION))
    }

    /// Описание инструмента в виде, который понимают модели с вызовом функций.
    pub fn schema(&self) -> Value {
        let mut fields = Vec::new();
        for p in self.all_params() {
            let mut field = p.kind.schema();
            if let Some(o) = field.as_object_mut() {
                o.push(("description".to_owned(), p.about.into()));
            }
            fields.push((p.name.to_owned(), field));
        }
        let required: Vec<Value> = self.all_params().filter(|p| p.required).map(|p| p.name.into()).collect();
        json!({
            "type": "function",
            "function": {
                "name": self.name,
                "description": self.about,
                "parameters": {
                    "type": "object",
                    "properties": Value::Object(fields.into_iter().collect()),
                    "required": required,
                    "additionalProperties": false,
                },
            },
        })
    }

    fn check(&self, args: &Value) -> Result<(), String> {
        let given = args.as_object().ok_or("Arguments must be an object.")?;
        for (name, v) in given.iter() {
            let Some(p) = self.all_params().find(|p| p.name == name.as_str()) else {
                return Err(format!("“{}” has no argument “{name}”.", self.name));
            };
            if !p.kind.fits(v) && !(v.is_null() && !p.required) {
                return Err(format!("“{name}” must be {}.", p.kind.name()));
            }
        }
        match self.all_params().find(|p| p.required && args.get(p.name).is_none()) {
            Some(p) => Err(format!("“{}” needs “{}”.", self.name, p.name)),
            None => Ok(()),
        }
    }
}

/// Проверенные параметры команды.
pub struct Args<'a>(&'a Value);

impl<'a> Args<'a> {
    pub fn text(&self, name: &str) -> Option<&'a str> {
        self.0.get(name)?.as_str()
    }

    pub fn whole(&self, name: &str) -> Option<usize> {
        usize::try_from(self.0.get(name)?.as_u64()?).ok()
    }

    pub fn flag(&self, name: &str) -> Option<bool> {
        self.0.get(name)?.as_bool()
    }

    pub fn rows(&self, name: &str) -> impl Iterator<Item = &'a [Value]> {
        self.0.get(name).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_array)
    }

    /// Номера с единицы, включая последний. Проверены по длине документа.
    pub fn span(&self, total: usize) -> Result<std::ops::Range<usize>, String> {
        let from = self.whole("from").unwrap_or(1);
        let to = self.whole("to").unwrap_or(from);
        if from == 0 || to < from || to > total {
            return Err(format!("There are {total} lines or paragraphs, from 1 to {total}."));
        }
        Ok(from - 1..to)
    }
}

/// Документ, который понимает команды.
pub trait Commands: Body {
    /// Состояние, от которого отсчитывается ход помощника.
    type Mark;
    /// Место правки, как его подсвечивает окно: кусок текста или ячейка.
    type Place: Clone;

    fn commands() -> &'static [Command];
    /// Выполняет проверенную команду. Ошибка это текст для модели; документ при ней не меняется.
    fn perform(&mut self, name: &str, args: &Args) -> Result<Value, String>;

    fn mark(&self) -> Self::Mark;
    /// Склеивает шаги отмены, сделанные после `mark`, в один.
    fn join(&mut self, mark: Self::Mark);

    /// Места, изменённые после `mark`, по порядку.
    fn changed(&self, mark: &Self::Mark) -> Vec<Self::Place>;
    fn lit(&self) -> &Lit<Self::Place>;
    fn lit_mut(&mut self) -> &mut Lit<Self::Place>;
}

/// Что изменил помощник. Окно подсвечивает это, пока документ не поправят дальше.
#[derive(Clone)]
pub struct Lit<P> {
    revision: u64,
    places: Vec<P>,
    here: Option<P>,
}

impl<P> Default for Lit<P> {
    fn default() -> Self {
        Self { revision: 0, places: Vec::new(), here: None }
    }
}

/// Подсвеченные места. Пусто, если документ после помощника уже правили.
pub fn lit<B: Commands>(body: &B) -> &[B::Place] {
    let l = body.lit();
    if l.places.is_empty() || l.revision != body.revision() { &[] } else { &l.places }
}

/// Где была последняя правка: туда прокручивается окно.
pub fn here<B: Commands>(body: &B) -> Option<&B::Place> {
    body.lit().here.as_ref()
}

/// Версия документа, как её видит помощник.
pub fn version<B: Body>(body: &B) -> String {
    format!("{:x}", body.revision())
}

/// Выполняет команду помощника. К ответу добавляет версию, с которой можно править дальше.
pub fn run<B: Commands>(body: &mut B, name: &str, args: &Value) -> Result<Value, String> {
    let Some(command) = B::commands().iter().find(|c| c.name == name) else {
        return Err(format!("There is no command “{name}”."));
    };
    command.check(args)?;
    let args = Args(args);
    if command.edits && args.text("version") != Some(version(body).as_str()) {
        return Err("The document has changed since you read it. Read it again and repeat.".into());
    }
    let mut answer = body.perform(name, &args)?;
    if let Some(o) = answer.as_object_mut() {
        o.push(("version".to_owned(), version(body).into()));
    }
    Ok(answer)
}

/// Один ответ помощника: сколько бы команд в нём ни было, отменяется он одним шагом.
pub struct Turn<B: Commands>(B::Mark);

impl<B: Commands> Turn<B> {
    pub fn begin(body: &mut B) -> Self {
        *body.lit_mut() = Lit::default();
        Self(body.mark())
    }

    /// [`run`] с подсветкой всего, что изменилось с начала хода.
    pub fn run(&self, body: &mut B, name: &str, args: &Value) -> Result<Value, String> {
        let (before, was) = (body.mark(), body.revision());
        let answer = run(body, name, args)?;
        if body.revision() != was {
            let here = body.changed(&before).into_iter().next();
            *body.lit_mut() = Lit { revision: body.revision(), places: body.changed(&self.0), here };
        }
        Ok(answer)
    }

    /// `true`, если документ за этот ход изменился.
    pub fn finish(self, body: &mut B) -> bool {
        let places = body.changed(&self.0);
        let here = body.lit_mut().here.take();
        body.join(self.0);
        let changed = !places.is_empty();
        *body.lit_mut() = Lit { revision: body.revision(), places, here };
        changed
    }
}

// --- Общее для документов из текста ---------------------------------------------------------------

/// Содержимое поля без истории и курсора.
#[derive(Clone, PartialEq)]
pub struct Content {
    pub text: String,
    pub marks: Vec<MarkRange>,
    pub blocks: Vec<Block>,
    pub breaks: Vec<u32>,
}

impl Content {
    pub fn of(e: &TextEdit) -> Self {
        let blocks = e.paragraphs().into_iter().map(|p| p.block).collect();
        Self { text: e.text.clone(), marks: e.marks().to_vec(), blocks, breaks: e.soft_breaks().to_vec() }
    }

    /// Ставит содержимое одним шагом отмены.
    pub fn put(self, e: &mut TextEdit) {
        e.finish_composition();
        e.undo_group(|e| {
            e.replace_text_recorded(self.text);
            e.set_blocks(self.blocks);
            e.set_marks(self.marks);
            e.set_soft_breaks(self.breaks);
        });
    }
}

/// [`Commands::join`] для поля с текстом. Считать шаги нельзя: на длинной истории старые выпадают.
pub fn join(e: &mut TextEdit, was: &Content) {
    e.finish_composition();
    let (now, carets) = (Content::of(e), e.range());
    if now == *was {
        return;
    }
    let mut steps = 0;
    while Content::of(e) != *was && e.history_len().0 > 0 {
        e.undo();
        steps += 1;
    }
    if Content::of(e) == *was {
        now.put(e);
    } else {
        // Начало хода из истории уже выпало: оставляем шаги порознь.
        for _ in 0..steps {
            e.redo();
        }
    }
    e.set_selection(carets.0, carets.1);
}

/// [`Commands::changed`] для поля с текстом. Удалённому отвечает пустой кусок на его месте.
pub fn changed(was: &Content, e: &TextEdit) -> Vec<Range<usize>> {
    let now = Content::of(e);
    if now == *was {
        return Vec::new();
    }
    let (old, new) = (was.lines(), now.lines());
    let pairs = align(&old, &new, |a, b| a == b, |l| !l.text.trim().is_empty());
    let (mut out, mut at) = (Vec::new(), 0);
    let mut fresh = |gone: Range<usize>, came: Range<usize>| {
        if gone.len() == came.len() {
            out.extend(gone.zip(came).map(|(a, b)| old[a].differs(&new[b])));
        } else if came.is_empty() {
            let place = new.get(came.start).map_or(now.text.len(), |l| l.start);
            out.push(place..place);
        } else {
            // Среди новых строк могут быть и поправленные старые.
            let mut from = gone.start;
            for l in &new[came] {
                let pair = (from..gone.end).find(|i| old[*i].is_like(l));
                out.push(pair.map_or(l.start..l.start + l.text.len(), |i| old[i].differs(l)));
                from = pair.map_or(from, |i| i + 1);
            }
        }
    };
    let mut gone = 0;
    for (i, j) in pairs.iter().enumerate().filter_map(|(i, j)| Some((i, (*j)?))) {
        if gone < i || at < j {
            fresh(gone..i, at..j);
        }
        (gone, at) = (i + 1, j + 1);
    }
    if gone < old.len() || at < new.len() {
        fresh(gone..old.len(), at..new.len());
    }
    out
}

/// Строка документа с её оформлением.
struct Line<'a> {
    start: usize,
    text: &'a str,
    block: Option<Block>,
    marks: Vec<(usize, usize, &'a Mark)>,
}

impl PartialEq for Line<'_> {
    fn eq(&self, o: &Self) -> bool {
        self.text == o.text && self.block == o.block && self.marks == o.marks
    }
}

/// Сколько байтов совпадает у строк в начале и в конце.
fn edges(a: &str, b: &str) -> (usize, usize) {
    let head: usize = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).map(|(c, _)| c.len_utf8()).sum();
    let tail = a[head..].chars().rev().zip(b[head..].chars().rev()).take_while(|(x, y)| x == y);
    (head, tail.map(|(c, _)| c.len_utf8()).sum())
}

impl Line<'_> {
    /// Та же строка, в которой поправили меньше половины.
    fn is_like(&self, new: &Self) -> bool {
        let (head, tail) = edges(self.text, new.text);
        (head + tail) * 2 > self.text.len().max(new.text.len())
    }

    /// Чем строка `new` отличается от этой: слова целиком.
    fn differs(&self, new: &Self) -> Range<usize> {
        let (a, b) = (self.text, new.text);
        if a == b {
            return new.start..new.start + b.len();
        }
        let (head, tail) = edges(a, b);
        let (mut from, mut to) = (head, b.len() - tail);
        if from < to {
            from -= b[..from].chars().rev().take_while(|c| c.is_alphanumeric()).map(char::len_utf8).sum::<usize>();
            to += b[to..].chars().take_while(|c| c.is_alphanumeric()).map(char::len_utf8).sum::<usize>();
        }
        new.start + from..new.start + to
    }
}

impl Content {
    fn lines(&self) -> Vec<Line<'_>> {
        let mut at = 0;
        let mut out: Vec<Line> = Vec::new();
        for (i, text) in self.text.split('\n').enumerate() {
            out.push(Line { start: at, text, block: self.blocks.get(i).copied(), marks: Vec::new() });
            at += text.len() + 1;
        }
        for m in &self.marks {
            let first = out.partition_point(|l| l.start + l.text.len() <= m.start);
            for l in out[first..].iter_mut().take_while(|l| l.start < m.end) {
                let cut = |p: usize| p.clamp(l.start, l.start + l.text.len()) - l.start;
                let (a, b) = (cut(m.start), cut(m.end));
                if a < b {
                    l.marks.push((a, b, &m.mark));
                }
            }
        }
        out
    }
}

pub const FIND: Command = Command {
    name: "find",
    about: "Find text, ignoring case. Returns the numbers of the lines or paragraphs it is in.",
    params: &[Param::must("text", Kind::Text, "What to look for.")],
    edits: false,
};

pub const REPLACE: Command = Command {
    name: "replace",
    about: "Replace exact text and keep the formatting around it. The text must be within one line and occur once, unless `all` is true.",
    params: &[
        Param::must("find", Kind::Text, "The exact text to replace."),
        Param::must("with", Kind::Text, "The new text, without line breaks."),
        Param::may("all", Kind::Flag, "Replace every occurrence."),
    ],
    edits: true,
};

/// Строки с совпадениями: номер с единицы и сама строка.
pub fn find<'a>(lines: impl Iterator<Item = &'a str>, args: &Args) -> Result<Value, String> {
    let what = args.text("text").unwrap_or_default().to_lowercase();
    if what.is_empty() {
        return Err("“text” is empty.".into());
    }
    let mut found: Vec<Value> = Vec::new();
    let mut more = false;
    for (i, line) in lines.enumerate().filter(|(_, l)| l.to_lowercase().contains(&what)) {
        more = found.len() == MATCHES;
        if more {
            break;
        }
        let shown: String = line.chars().take(300).collect();
        found.push(json!({ "n": i + 1, "text": shown }));
    }
    Ok(json!({ "matches": found, "more": more }))
}

pub fn replace(e: &mut TextEdit, args: &Args) -> Result<Value, String> {
    let (what, with) = (args.text("find").unwrap_or_default(), args.text("with").unwrap_or_default());
    if what.is_empty() || what.contains('\n') || with.contains(['\n', '\r']) {
        return Err("“find” must not be empty, and neither text may contain line breaks.".into());
    }
    let places: Vec<usize> = e.text.match_indices(what).map(|(i, _)| i).collect();
    match places.len() {
        0 => return Err("This exact text is not in the document.".into()),
        n if n > 1 && args.flag("all") != Some(true) => {
            return Err(format!("This text occurs {n} times. Give a longer piece or set “all”."));
        }
        _ => {}
    }
    e.finish_composition();
    let (a, b) = e.range();
    e.undo_group(|e| {
        // С конца: места впереди ещё не сдвинулись.
        for at in places.iter().rev() {
            e.set_selection(*at, at + what.len());
            e.insert(with);
        }
    });
    let shifted = |p: usize| {
        let before = places.iter().filter(|at| **at + what.len() <= p).count();
        let p = p + before * with.len() - before * what.len();
        // Курсор стоял внутри заменённого куска.
        (0..=p.min(e.text.len())).rev().find(|p| e.text.is_char_boundary(*p)).unwrap_or(0)
    };
    let (a, b) = (shifted(a), shifted(b));
    e.set_selection(a, b);
    Ok(json!({ "replaced": places.len() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lit_after(was: &str, now: &str) -> Vec<String> {
        let (was, now) = (Content::of(&TextEdit::new(was)), TextEdit::new(now));
        changed(&was, &now).into_iter().map(|r| now.text[r].to_owned()).collect()
    }

    #[test]
    fn only_what_changed_is_marked() {
        assert_eq!(lit_after("один два три\nчетыре", "один двадцать три\nчетыре"), ["двадцать"]);
        assert_eq!(lit_after("а\nб", "а\nновая\nещё\nб"), ["новая", "ещё"]);
        assert_eq!(lit_after("а\nб\nв", "а\nв"), [""]);
        assert_eq!(lit_after("а\nаванс 30 процентов\nв", "а\nновая\nаванс 50 процентов\nв"), ["новая", "50"]);
        assert_eq!(lit_after("сумма 100", "сумма 1000"), ["1000"]);
        assert_eq!(lit_after("то же", "то же"), [""; 0]);
        assert_eq!(lit_after("а, б", "а б"), [""]);
        // Оформление без правки слов.
        let mut e = TextEdit::new("раз\nдва").rich();
        let was = Content::of(&e);
        e.set_selection(7, 13);
        e.toggle_mark(Mark::Bold);
        assert_eq!(changed(&was, &e).first(), Some(&(7..13)));
    }
}
