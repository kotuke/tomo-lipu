//! Команды помощника для заметки. Строки считаются с единицы, как в редакторах кода.

use std::ops::Range;

use rune::TextEdit;
use rune::rune_json::{Value, json};
use shelf::commands::{self, Args, Command, Commands, Content, FIND, Kind, Lit, MOST_CHARS, Param, REPLACE};

use crate::note::Note;

const FROM: Param = Param::must("from", Kind::Whole, "The first line.");
const TO: Param = Param::may("to", Kind::Whole, "The last line. The same as `from` if omitted.");

static ALL: [Command; 6] = [
    Command {
        name: "read",
        about: "Read the note as numbered Markdown lines. Long notes come in parts: `next` is the line to continue from.",
        params: &[Param::may("from", Kind::Whole, "The first line. 1 if omitted.")],
        edits: false,
    },
    FIND,
    REPLACE,
    Command {
        name: "write",
        about: "Put Markdown in place of whole lines.",
        params: &[FROM, TO, Param::must("text", Kind::Text, "The new lines.")],
        edits: true,
    },
    Command {
        name: "insert",
        about: "Add Markdown as new lines.",
        params: &[
            Param::must("after", Kind::Whole, "The line to add after. 0 adds at the very beginning."),
            Param::must("text", Kind::Text, "The new lines."),
        ],
        edits: true,
    },
    Command { name: "remove", about: "Remove whole lines.", params: &[FROM, TO], edits: true },
];

/// Границы строк, без знаков переноса.
fn lines(text: &str) -> Vec<Range<usize>> {
    let mut at = 0;
    text.split('\n')
        .map(|l| {
            let r = at..at + l.len();
            at = r.end + 1;
            r
        })
        .collect()
}

fn read(e: &TextEdit, args: &Args) -> Result<Value, String> {
    let all = lines(&e.text);
    let from = args.whole("from").unwrap_or(1);
    if from == 0 || from > all.len() {
        return Err(format!("There are {} lines.", all.len()));
    }
    let (mut out, mut size) = (Vec::new(), 0);
    for (i, r) in all.iter().enumerate().skip(from - 1) {
        size += r.len();
        // Хотя бы одну строку отдаём всегда, иначе с длинной не сдвинуться.
        if size > MOST_CHARS && !out.is_empty() {
            return Ok(json!({ "lines": out, "total": all.len(), "next": i + 1 }));
        }
        out.push(json!({ "n": i + 1, "text": &e.text[r.clone()] }));
    }
    Ok(json!({ "lines": out, "total": all.len() }))
}

/// Ставит `text` вместо куска и оставляет курсор человека там, где он был.
fn put(e: &mut TextEdit, r: Range<usize>, text: &str) {
    e.finish_composition();
    let (a, b) = e.range();
    e.undo_group(|e| {
        e.set_selection(r.start, r.end);
        e.insert(text);
    });
    let place = |p: usize| match p {
        p if p <= r.start => p,
        p if p >= r.end => p - r.len() + text.len(),
        _ => r.start,
    };
    e.set_selection(place(a), place(b));
}

impl Commands for Note {
    type Mark = Content;
    type Place = Range<usize>;

    fn commands() -> &'static [Command] {
        &ALL
    }

    fn perform(&mut self, name: &str, args: &Args) -> Result<Value, String> {
        let e = &mut self.edit;
        let all = lines(&e.text);
        let text = args.text("text").unwrap_or_default().replace("\r\n", "\n");
        let text = text.strip_suffix('\n').unwrap_or(&text);
        match name {
            "read" => return read(e, args),
            "find" => return commands::find(e.text.split('\n'), args),
            "replace" => return commands::replace(e, args),
            "write" => {
                let span = args.span(all.len())?;
                put(e, all[span.start].start..all[span.end - 1].end, text);
            }
            "insert" => match args.whole("after").unwrap_or(0) {
                0 if e.text.is_empty() => put(e, 0..0, text),
                0 => put(e, 0..0, &format!("{text}\n")),
                n if n > all.len() => return Err(format!("There are {} lines.", all.len())),
                n => put(e, all[n - 1].end..all[n - 1].end, &format!("\n{text}")),
            },
            "remove" => {
                let span = args.span(all.len())?;
                let (start, end) = (all[span.start].start, all[span.end - 1].end);
                // Вместе со строками уходит и один перенос: тот, что после, а в конце тот, что перед.
                let r = if end < e.text.len() { start..end + 1 } else { start.saturating_sub(1)..end };
                put(e, r, "");
            }
            _ => return Err(format!("There is no command “{name}”.")),
        }
        Ok(json!({ "total": lines(&e.text).len() }))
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
    use shelf::commands::{Turn, run, version};

    fn ask(n: &mut Note, name: &str, mut args: Value) -> Result<Value, String> {
        if ALL.iter().any(|c| c.name == name && c.edits) {
            args.as_object_mut().unwrap().push(("version".to_owned(), version(n).into()));
        }
        run(n, name, &args)
    }

    #[test]
    fn lines_are_written_inserted_and_removed() {
        let mut n = Note::new("# Plan\n\none\ntwo");
        let read = ask(&mut n, "read", json!({})).unwrap();
        assert_eq!(read.get("lines").unwrap().as_array().unwrap()[2], json!({ "n": 3, "text": "one" }));
        n.edit.set_caret(n.edit.text.len());
        ask(&mut n, "write", json!({ "from": 3, "text": "раз\nещё" })).unwrap();
        assert_eq!((n.edit.text.as_str(), n.edit.range().0), ("# Plan\n\nраз\nещё\ntwo", n.edit.text.len()));
        ask(&mut n, "insert", json!({ "after": 0, "text": "top" })).unwrap();
        ask(&mut n, "insert", json!({ "after": 6, "text": "end\n" })).unwrap();
        assert_eq!(n.edit.text, "top\n# Plan\n\nраз\nещё\ntwo\nend");
        ask(&mut n, "remove", json!({ "from": 7 })).unwrap();
        ask(&mut n, "remove", json!({ "from": 1, "to": 3 })).unwrap();
        assert_eq!(n.edit.text, "раз\nещё\ntwo");
        assert!(ask(&mut n, "write", json!({ "from": 4, "text": "" })).is_err());
        ask(&mut n, "replace", json!({ "find": "ещё", "with": "два" })).unwrap();
        assert_eq!(n.edit.text, "раз\nдва\ntwo");
        ask(&mut n, "remove", json!({ "from": 1, "to": 3 })).unwrap();
        ask(&mut n, "insert", json!({ "after": 0, "text": "one" })).unwrap();
        assert_eq!(n.edit.text, "one");
    }

    #[test]
    fn a_whole_answer_is_undone_at_once() {
        let mut n = Note::new("a");
        n.edit.set_caret(1);
        n.edit.insert("b");
        let turn = Turn::begin(&mut n);
        ask(&mut n, "insert", json!({ "after": 1, "text": "c" })).unwrap();
        ask(&mut n, "write", json!({ "from": 1, "text": "d" })).unwrap();
        turn.finish(&mut n);
        assert_eq!(n.edit.text, "d\nc");
        n.edit.undo();
        assert_eq!(n.edit.text, "ab");
        n.edit.redo();
        assert_eq!(n.edit.text, "d\nc");
        n.edit.undo();
        n.edit.undo();
        assert_eq!(n.edit.text, "a", "правка человека отменяется отдельно");
    }

    #[test]
    fn an_answer_on_a_full_history_is_still_one_step() {
        let mut n = Note::new("");
        for i in 0..200 {
            n.edit.replace_text_recorded(format!("{i}"));
        }
        let turn = Turn::begin(&mut n);
        for i in 0..5 {
            ask(&mut n, "insert", json!({ "after": 1, "text": format!("x{i}") })).unwrap();
        }
        turn.finish(&mut n);
        n.edit.undo();
        assert_eq!(n.edit.text, "199");
    }

    #[test]
    fn long_notes_are_read_in_parts() {
        let mut n = Note::new(&format!("{}\nlast", vec!["x".repeat(100); 300].join("\n")));
        let first = ask(&mut n, "read", json!({})).unwrap();
        let next = first.get("next").unwrap().as_u64().unwrap();
        assert!((100..=121).contains(&next), "{next}");
        let tail = ask(&mut n, "read", json!({ "from": 301 })).unwrap();
        assert_eq!(tail.get("lines").unwrap().as_array().unwrap().len(), 1);
        assert!(tail.get("next").is_none());
    }

    #[test]
    fn a_change_by_the_person_stops_the_command() {
        let mut n = Note::new("one");
        let seen = version(&n);
        n.edit.set_caret(3);
        n.edit.insert("!");
        let args = json!({ "from": 1, "text": "two", "version": seen });
        assert!(run(&mut n, "write", &args).unwrap_err().contains("changed"));
        assert_eq!(n.edit.text, "one!");
        for (args, want) in [
            (json!({ "text": "x" }), "needs “from”"),
            (json!({ "from": "1", "text": "x" }), "whole number"),
            (json!({ "from": 1, "text": "x", "force": true }), "no argument “force”"),
        ] {
            let why = run(&mut n, "write", &args).unwrap_err();
            assert!(why.contains(want), "{why}");
        }
    }
}
