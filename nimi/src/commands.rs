//! Команды помощника для форматированного текста.
//!
//! Текст ходит в HTML: его модели знают лучше любой своей разметки, а поле умеет и читать его, и
//! писать без потерь. Абзацы считаются с единицы, мягкий перенос нового абзаца не начинает.

use std::ops::Range;

use rune::rune_json::{Value, json};
use rune::{Block, Mark, TextEdit};
use shelf::commands::{self, Args, Command, Commands, Content, FIND, Kind, Lit, MOST_CHARS, Param, REPLACE};
use shelf::words::link_url;

use crate::text::Text;

const FROM: Param = Param::must("from", Kind::Whole, "The first paragraph.");
const TO: Param = Param::may("to", Kind::Whole, "The last paragraph. The same as `from` if omitted.");
const HTML: &str = "Simple HTML: h1–h3, p, ul, ol, li, blockquote, pre, hr, br, b, i, u, s, code, a and span with a color style.";

const STYLES: [(&str, Block); 8] = [
    ("title", Block::Heading(1)),
    ("heading", Block::Heading(2)),
    ("subheading", Block::Heading(3)),
    ("body", Block::Paragraph),
    ("quote", Block::Quote),
    ("code", Block::Code),
    ("bullets", Block::Bullet(0)),
    ("numbers", Block::Numbered(0)),
];
const STYLE_NAMES: [&str; 8] = {
    let mut names = [""; 8];
    let mut i = 0;
    while i < 8 {
        names[i] = STYLES[i].0;
        i += 1;
    }
    names
};

static ALL: [Command; 7] = [
    Command {
        name: "read",
        about: "Read the document as numbered paragraphs in simple HTML. Long documents come in parts: `next` is the paragraph to continue from.",
        params: &[Param::may("from", Kind::Whole, "The first paragraph. 1 if omitted.")],
        edits: false,
    },
    FIND,
    REPLACE,
    Command {
        name: "write",
        about: "Put new paragraphs in place of existing ones. To change a few words, use `replace` instead.",
        params: &[FROM, TO, Param::must("html", Kind::Text, HTML)],
        edits: true,
    },
    Command {
        name: "insert",
        about: "Add new paragraphs.",
        params: &[
            Param::must("after", Kind::Whole, "The paragraph to add after. 0 adds at the very beginning."),
            Param::must("html", Kind::Text, HTML),
        ],
        edits: true,
    },
    Command { name: "remove", about: "Remove whole paragraphs.", params: &[FROM, TO], edits: true },
    Command {
        name: "style",
        about: "Change the paragraph style and keep the text and its formatting.",
        params: &[FROM, TO, Param::must("style", Kind::OneOf(&STYLE_NAMES), "The new style.")],
        edits: true,
    },
];

/// Абзац: его строки (мягких переносов может быть несколько) и место в тексте.
struct Paragraph {
    lines: Range<usize>,
    range: Range<usize>,
}

fn paragraphs(e: &TextEdit) -> Vec<Paragraph> {
    let mut out: Vec<Paragraph> = Vec::new();
    for p in e.paragraphs() {
        match out.last_mut().filter(|_| p.soft_break) {
            Some(last) => {
                last.lines.end = p.index + 1;
                last.range.end = p.range.end;
            }
            None => out.push(Paragraph { lines: p.index..p.index + 1, range: p.range }),
        }
    }
    out
}

/// Ставит `new` вместо строк `lines`. Пустой `new` убирает строки совсем.
fn splice(e: &mut TextEdit, lines: Range<usize>, new: Option<Content>) {
    let mut c = Content::of(e);
    let starts: Vec<usize> = std::iter::once(0).chain(c.text.match_indices('\n').map(|(i, _)| i + 1)).collect();
    let start = |line: usize| starts.get(line).copied().unwrap_or(c.text.len());
    let last = lines.end == starts.len();
    let (mut cut, mut new) = (start(lines.start)..start(lines.end), new);
    let count = new.as_ref().map_or(0, |n| n.blocks.len());
    match &mut new {
        // Перенос перед следующей строкой остаётся за вставкой.
        Some(n) if !last => n.text.push('\n'),
        Some(n) if lines.is_empty() => {
            n.text.insert(0, '\n');
            n.marks.iter_mut().for_each(|m| (m.start, m.end) = (m.start + 1, m.end + 1));
        }
        None if last => cut.start = cut.start.saturating_sub(1),
        _ => {}
    }
    let new = new.unwrap_or(Content { text: String::new(), marks: Vec::new(), blocks: Vec::new(), breaks: Vec::new() });
    let moved = |p: usize| if p >= cut.end { p - cut.len() + new.text.len() } else { p.min(cut.start) };
    let carets = e.range();
    let mut marks = Vec::new();
    for m in c.marks {
        // Начертание, которое шло насквозь, остаётся по обе стороны вставки.
        for (a, b) in [(m.start, m.end.min(cut.start)), (m.start.max(cut.end), m.end)] {
            if a < b {
                let mut part = m.clone();
                (part.start, part.end) = if a >= cut.end { (moved(a), moved(b)) } else { (a, b) };
                marks.push(part);
            }
        }
    }
    marks.extend(new.marks.into_iter().map(|mut m| {
        (m.start, m.end) = (m.start + cut.start, m.end + cut.start);
        m
    }));
    marks.sort_by_key(|m| (m.start, m.end));
    let shift = |l: u32| (l as usize - lines.len() + count) as u32;
    let mut breaks: Vec<u32> = c.breaks.iter().copied().filter(|l| (*l as usize) < lines.start).collect();
    breaks.extend(new.breaks.iter().map(|l| l + lines.start as u32));
    breaks.extend(c.breaks.iter().copied().filter(|l| *l as usize >= lines.end).map(shift));
    let carets = (moved(carets.0), moved(carets.1));
    c.text.replace_range(cut, &new.text);
    c.blocks.splice(lines, new.blocks);
    if c.blocks.is_empty() {
        c.blocks.push(Block::Paragraph);
    }
    Content { text: c.text, marks, blocks: c.blocks, breaks }.put(e);
    e.set_selection(carets.0, carets.1);
}

/// Разбирает HTML помощника. Опасные адреса ссылок отбрасываются, текст остаётся.
fn parse(html: &str) -> Result<Content, String> {
    let e = Text::new(TextEdit::from_html_with_color(html)).edit;
    if e.text.trim().is_empty() && !e.blocks().contains(&Block::Rule) {
        return Err("“html” has no text. To delete paragraphs, use `remove`.".into());
    }
    let mut c = Content::of(&e);
    c.marks.retain(|m| match &m.mark {
        Mark::Link(url) => link_url(url).is_some(),
        _ => true,
    });
    Ok(c)
}

fn read(e: &TextEdit, args: &Args) -> Result<Value, String> {
    let all = paragraphs(e);
    let from = args.whole("from").unwrap_or(1);
    if from == 0 || from > all.len() {
        return Err(format!("There are {} paragraphs.", all.len()));
    }
    let blocks = e.paragraphs();
    let (mut out, mut size) = (Vec::new(), 0);
    for (i, p) in all.iter().enumerate().skip(from - 1) {
        let html = match blocks[p.lines.start].block {
            Block::Rule => "<hr>".to_owned(),
            b => {
                // Пустой абзац ничего не выделяет, а стиль у него есть.
                let html = e.selected_html_range(p.range.clone());
                if html.is_empty() { format!("<p data-style=\"{}\"></p>", crate::text::block_name(b)) } else { html }
            }
        };
        size += html.len();
        if size > MOST_CHARS && !out.is_empty() {
            return Ok(json!({ "paragraphs": out, "total": all.len(), "next": i + 1 }));
        }
        out.push(json!({ "n": i + 1, "html": html }));
    }
    Ok(json!({ "paragraphs": out, "total": all.len() }))
}

impl Commands for Text {
    type Mark = Content;
    type Place = Range<usize>;

    fn commands() -> &'static [Command] {
        &ALL
    }

    fn perform(&mut self, name: &str, args: &Args) -> Result<Value, String> {
        let e = &mut self.edit;
        let all = paragraphs(e);
        let lines = |span: Range<usize>| all[span.start].lines.start..all[span.end - 1].lines.end;
        match name {
            "read" => return read(e, args),
            "find" => return commands::find(all.iter().map(|p| &e.text[p.range.clone()]), args),
            "replace" => return commands::replace(e, args),
            "write" => {
                let span = args.span(all.len())?;
                let new = parse(args.text("html").unwrap_or_default())?;
                splice(e, lines(span), Some(new));
            }
            "insert" => {
                let after = args.whole("after").unwrap_or(0);
                if after > all.len() {
                    return Err(format!("There are {} paragraphs.", all.len()));
                }
                let new = parse(args.text("html").unwrap_or_default())?;
                // В пустом документе единственный пустой абзац занимает место будущего текста.
                let at = if after == 0 { 0 } else { all[after - 1].lines.end };
                splice(e, if e.text.is_empty() { 0..all.len() } else { at..at }, Some(new));
            }
            "remove" => {
                let span = args.span(all.len())?;
                splice(e, lines(span), None);
            }
            "style" => {
                let span = args.span(all.len())?;
                let name = args.text("style").unwrap_or_default();
                let block = STYLES.iter().find(|(n, _)| *n == name).map_or(Block::Paragraph, |(_, b)| *b);
                let mut c = Content::of(e);
                for b in &mut c.blocks[lines(span)] {
                    // Линия это не текст, стиля у неё нет.
                    if *b != Block::Rule {
                        *b = block;
                    }
                }
                let carets = e.range();
                c.put(e);
                e.set_selection(carets.0, carets.1);
            }
            _ => return Err(format!("There is no command “{name}”.")),
        }
        Ok(json!({ "total": paragraphs(e).len() }))
    }

    fn mark(&self) -> Content {
        Content::of(&self.edit)
    }

    fn join(&mut self, mark: Content) {
        commands::join(&mut self.edit, &mark);
    }

    fn changed(&self, mark: &Content) -> Vec<Range<usize>> {
        commands::changed(mark, &self.edit)
    }

    fn lit(&self) -> &Lit<Range<usize>> {
        &self.lit
    }

    fn lit_mut(&mut self) -> &mut Lit<Range<usize>> {
        &mut self.lit
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shelf::Body;
    use shelf::commands::{Turn, run, version};

    fn text(html: &str) -> Text {
        let mut t = Text::new(TextEdit::from_html_with_color(html));
        t.edit.clear_history();
        t
    }

    fn ask(t: &mut Text, name: &str, mut args: Value) -> Result<Value, String> {
        if ALL.iter().any(|c| c.name == name && c.edits) {
            args.as_object_mut().unwrap().push(("version".to_owned(), version(t).into()));
        }
        run(t, name, &args)
    }

    const LETTER: &str = "<h1>План</h1><p>Один <b>жирный</b><br>перенос</p><ul><li>раз</li><li>два</li></ul><p>Конец</p>";

    fn shown(t: &Text) -> Vec<(Block, String)> {
        paragraphs(&t.edit).iter().map(|p| (t.edit.paragraphs()[p.lines.start].block, t.edit.text[p.range.clone()].to_owned())).collect()
    }

    #[test]
    fn what_was_read_writes_back_the_same() {
        for d in crate::samples::all(0).iter().map(|d| Text::load(&d.save()).unwrap()).chain([text(LETTER)]) {
            let mut t = d;
            let was = Content::of(&t.edit);
            let read = ask(&mut t, "read", json!({})).unwrap();
            for p in read.get("paragraphs").unwrap().as_array().unwrap() {
                let html = p.get("html").unwrap().as_str().unwrap();
                if html.contains("></p>") && html.starts_with("<p data-style") {
                    continue;
                }
                ask(&mut t, "write", json!({ "from": p.get("n").unwrap().clone(), "html": html })).unwrap();
                assert!(Content::of(&t.edit) == was, "{html}\n{:?}\n{:?}", t.edit.text, was.text);
            }
        }
    }

    #[test]
    fn paragraphs_are_added_changed_and_removed() {
        let mut t = text(LETTER);
        t.edit.set_caret(t.edit.text.len());
        ask(&mut t, "insert", json!({ "after": 2, "html": "<h2>Новый</h2><p>x <a href=\"https://a.b\">y</a></p>" })).unwrap();
        ask(&mut t, "insert", json!({ "after": 0, "html": "<p>верх</p>" })).unwrap();
        ask(&mut t, "insert", json!({ "after": 8, "html": "<p><i>низ</i></p>" })).unwrap();
        let names: Vec<_> = shown(&t).into_iter().map(|(_, s)| s).collect();
        assert_eq!(names, ["верх", "План", "Один жирный\nперенос", "Новый", "x y", "раз", "два", "Конец", "низ"]);
        assert_eq!(t.edit.soft_breaks(), [3]);
        let marked = |t: &Text| -> Vec<String> { t.edit.marks().iter().map(|m| t.edit.text[m.start..m.end].to_owned()).collect() };
        assert_eq!(marked(&t), ["жирный", "y", "низ"]);
        ask(&mut t, "remove", json!({ "from": 9 })).unwrap();
        ask(&mut t, "remove", json!({ "from": 1, "to": 3 })).unwrap();
        assert_eq!(shown(&t)[0], (Block::Heading(2), "Новый".into()));
        assert_eq!((t.edit.range().0, marked(&t)), (t.edit.text.len(), vec!["y".to_owned()]), "курсор остался в конце");
        ask(&mut t, "style", json!({ "from": 1, "to": 2, "style": "quote" })).unwrap();
        assert!(shown(&t)[..2].iter().all(|(b, _)| *b == Block::Quote));
        ask(&mut t, "remove", json!({ "from": 1, "to": 5 })).unwrap();
        assert_eq!(shown(&t), [(Block::Paragraph, String::new())]);
        ask(&mut t, "insert", json!({ "after": 1, "html": "<h1>Снова</h1>" })).unwrap();
        assert_eq!(shown(&t), [(Block::Heading(1), "Снова".into())]);
    }

    #[test]
    fn replacing_words_keeps_their_look() {
        let mut t = text("<p>Цена <b>10</b> и 10</p>");
        assert!(ask(&mut t, "replace", json!({ "find": "10", "with": "250" })).unwrap_err().contains("2 times"));
        ask(&mut t, "replace", json!({ "find": "10", "with": "250", "all": true })).unwrap();
        assert_eq!((t.edit.text.as_str(), t.edit.to_html().contains("<strong>250</strong>") || t.edit.to_html().contains("<b>250</b>")), ("Цена 250 и 250", true), "{}", t.edit.to_html());
        let found = ask(&mut t, "find", json!({ "text": "ЦЕНА" })).unwrap();
        assert_eq!(found.get("matches").unwrap().as_array().unwrap().len(), 1);
    }

    #[test]
    fn bad_html_does_no_harm() {
        let mut t = text("<p>x</p>");
        assert!(ask(&mut t, "write", json!({ "from": 1, "html": "" })).is_err());
        let html = "<script>alert(1)</script><p><a href=\"javascript:alert(1)\">ссылка</a> <b>не закрыт";
        ask(&mut t, "write", json!({ "from": 1, "html": html })).unwrap();
        assert!(!t.edit.text.contains("alert") && t.edit.text.contains("ссылка"), "{}", t.edit.text);
        assert!(t.edit.marks().iter().all(|m| !matches!(m.mark, Mark::Link(_))));
        assert!(Text::load(&t.save()).is_some());
    }

    #[test]
    fn a_whole_answer_is_undone_at_once() {
        let mut t = text(LETTER);
        let was = Content::of(&t.edit);
        let turn = Turn::begin(&mut t);
        ask(&mut t, "style", json!({ "from": 2, "style": "heading" })).unwrap();
        ask(&mut t, "write", json!({ "from": 1, "html": "<h1>Новый <u>план</u></h1>" })).unwrap();
        ask(&mut t, "remove", json!({ "from": 5 })).unwrap();
        turn.finish(&mut t);
        let now = Content::of(&t.edit);
        t.edit.undo();
        assert!(Content::of(&t.edit) == was);
        t.edit.redo();
        assert!(Content::of(&t.edit) == now);
        assert_eq!(t.edit.history_len(), (1, 0));
    }
}
