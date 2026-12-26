//! Содержимое заметки: исходный Markdown и его разбор.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use rune::TextEdit;
use rune::rune_json::{Value, json};
use shelf::commands::Lit;
use shelf::google::Local;
use shelf::{Body, Imported};
use shelf::tr;

use crate::scan::Scan;

pub struct Note {
    pub edit: TextEdit,
    /// Разбор и версия текста, для которой он сделан: окно спрашивает его на каждом кадре.
    scan: RefCell<Option<(u64, Rc<Scan>)>>,
    /// Что изменил помощник.
    pub lit: Lit<Range<usize>>,
}

impl Default for Note {
    fn default() -> Self {
        Self::new("")
    }
}

impl Note {
    pub fn new(text: &str) -> Self {
        let mut edit = TextEdit::new(text).with_return_inserts_newline(true);
        edit.set_caret(0);
        Self { edit, scan: RefCell::new(None), lit: Lit::default() }
    }

    pub fn scan(&self) -> Rc<Scan> {
        let now = self.edit.content_revision();
        let mut kept = self.scan.borrow_mut();
        match &*kept {
            Some((seen, scan)) if *seen == now => scan.clone(),
            _ => {
                let scan = Rc::new(Scan::new(&self.edit.text));
                *kept = Some((now, scan.clone()));
                scan
            }
        }
    }
}

impl Body for Note {
    type Cloud = Local;

    fn revision(&self) -> u64 {
        self.edit.content_revision()
    }

    fn save(&self) -> Value {
        json!({ "markdown": self.edit.text.clone() })
    }

    fn load(v: &Value) -> Option<Self> {
        Some(Self::new(v.get("markdown")?.as_str()?))
    }

    fn preview(&self) -> String {
        self.scan().first.trim().chars().take(120).collect()
    }

    fn contains(&self, lower: &str) -> bool {
        self.edit.text.to_lowercase().contains(lower)
    }

    const EXT: &'static str = "md";
    const ALSO: &'static [&'static str] = &["markdown", "mdown", "txt"];
    const FORMAT: &'static str = "Markdown Document";

    fn import(bytes: Vec<u8>) -> Result<Vec<Imported<Self>>, String> {
        let text = String::from_utf8(bytes).map_err(|_| tr!("The file isn’t UTF-8 text."))?;
        let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text).replace("\r\n", "\n").replace('\r', "\n");
        Ok(vec![Imported { name: None, place: String::new(), body: Self::new(&text), notes: Default::default() }])
    }

    fn export(&self, _title: &str) -> Result<Vec<u8>, String> {
        Ok(self.edit.text.clone().into_bytes())
    }

    fn update(&self, original: Vec<u8>, _place: &str) -> Result<Vec<u8>, String> {
        let was = String::from_utf8(original).map_err(|_| tr!("The file isn’t UTF-8 text."))?;
        // Метка порядка байтов и концы строк остаются такими, какими были в файле.
        let mark = if was.starts_with('\u{FEFF}') { "\u{FEFF}" } else { "" };
        let count = |s: &str| was.matches(s).count();
        let windows = count("\r\n");
        let end = if windows * 2 > count("\n") {
            "\r\n"
        } else if count("\r") > windows && count("\n") == windows {
            "\r"
        } else {
            "\n"
        };
        Ok(format!("{mark}{}", self.edit.text.replace('\n', end)).into_bytes())
    }

    fn is_same(&self, other: &Self) -> bool {
        self.edit.text == other.edit.text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::rune_json::parse_owned;

    #[test]
    fn files_go_through_unchanged() {
        let text = "---\ntags: [a]\n---\n\n#  Странный   отступ\n\n* a\n+ b\n\n\\*x\\* &amp; <b>y</b>  \n\n\n|a|\n|-|\n";
        let note = Note::import(text.into()).unwrap().remove(0).body;
        assert_eq!(note.export("").unwrap(), text.as_bytes());
        let kept = Note::load(&parse_owned(&note.save().to_string()).unwrap()).unwrap();
        assert_eq!(kept.edit.text, text);
    }

    #[test]
    fn foreign_line_ends_and_encodings() {
        let note = Note::import("\u{FEFF}a\r\nb\rc".into()).unwrap().remove(0).body;
        assert_eq!(note.edit.text, "a\nb\nc");
        assert!(Note::import(vec![0xCF, 0xF0, 0xE8]).is_err(), "текст в cp1251 не портим");
        let update = |was: &str, now: &str| String::from_utf8(Note::new(now).update(was.into(), "").unwrap()).unwrap();
        assert_eq!(update("\u{FEFF}a\r\nb\r\n", "a\nc\n"), "\u{FEFF}a\r\nc\r\n");
        assert_eq!(update("a\rb", "a\nb\nc"), "a\rb\rc");
        assert_eq!(update("a\nb", "a\n"), "a\n");
    }

    #[test]
    fn the_scan_follows_edits() {
        let mut note = Note::new("# T\n\nold **text**");
        assert_eq!(note.preview(), "old text");
        note.edit.replace_text_recorded("new");
        assert_eq!(note.preview(), "new");
        note.edit.undo();
        assert_eq!(note.preview(), "old text");
    }
}
