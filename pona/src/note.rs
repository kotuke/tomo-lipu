//! Содержимое заметки: исходный Markdown и его разбор.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use rune::TextEdit;
use rune::rune_json::{Value, json};
use shelf::commands::Lit;
use shelf::encoding::Encoding;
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
    /// У простого текста: чем он отличается от заметки. `None` у Markdown.
    pub plain: Option<Plain>,
}

/// Простой текст: знаки Markdown в нём ничего не значат, а кодировка у файла может быть старая.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plain {
    pub ext: &'static str,
    pub encoding: Encoding,
}

impl Default for Plain {
    fn default() -> Self {
        Self { ext: "txt", encoding: Encoding::Utf8 }
    }
}

/// Файлы, которые правятся как простой текст.
pub const PLAIN: &[&str] = &["txt", "text", "log", "ini", "cfg", "conf", "json", "xml", "yaml", "yml", "sql", "bsl"];

/// Больше этого в редакторе уже тормозит.
const LARGEST: usize = 5 << 20;

impl Default for Note {
    fn default() -> Self {
        Self::new("")
    }
}

impl Note {
    pub fn new(text: &str) -> Self {
        let mut edit = TextEdit::new(text).with_return_inserts_newline(true);
        edit.set_caret(0);
        Self { edit, scan: RefCell::new(None), lit: Lit::default(), plain: None }
    }

    pub fn plain(text: &str, plain: Plain) -> Self {
        Self { plain: Some(plain), ..Self::new(text) }
    }

    /// Читает тот же файл в другой кодировке: угаданная бывает неверной. `false`, если текст уже
    /// поправили так, что байты файла не восстановить.
    pub fn reread(&mut self, encoding: Encoding) -> bool {
        let Some(p) = &mut self.plain else { return false };
        let Some(text) = p.encoding.encode(&self.edit.text).ok().and_then(|bytes| encoding.decode(&bytes)) else { return false };
        p.encoding = encoding;
        self.edit.replace_text(text);
        self.edit.set_caret(0);
        true
    }

    pub fn scan(&self) -> Rc<Scan> {
        let now = self.edit.content_revision();
        let mut kept = self.scan.borrow_mut();
        match &*kept {
            Some((seen, scan)) if *seen == now => scan.clone(),
            _ => {
                let scan = Rc::new(match self.plain {
                    Some(_) => Scan { plain: self.edit.text.clone(), first: first_line(&self.edit.text), ..Scan::default() },
                    None => Scan::new(&self.edit.text),
                });
                *kept = Some((now, scan.clone()));
                scan
            }
        }
    }
}

impl Body for Note {
    type Cloud = Local;

    fn revision(&self) -> u64 {
        // Смена кодировки меняет файл, хотя текст тот же.
        self.edit.content_revision() * 8 + self.plain.map_or(0, |p| p.encoding as u64)
    }

    fn save(&self) -> Value {
        match self.plain {
            Some(p) => json!({ "text": self.edit.text.clone(), "ext": p.ext, "encoding": p.encoding.id() }),
            None => json!({ "markdown": self.edit.text.clone() }),
        }
    }

    fn load(v: &Value) -> Option<Self> {
        let part = |key: &str| v.get(key)?.as_str();
        if let Some(text) = part("markdown") {
            return Some(Self::new(text));
        }
        let ext = PLAIN.iter().find(|e| Some(**e) == part("ext"))?;
        Some(Self::plain(part("text")?, Plain { ext, encoding: Encoding::parse(part("encoding")?)? }))
    }

    fn preview(&self) -> String {
        self.scan().first.trim().chars().take(120).collect()
    }

    fn contains(&self, lower: &str) -> bool {
        self.edit.text.to_lowercase().contains(lower)
    }

    const EXT: &'static str = "md";
    const ALSO: &'static [&'static str] = &["markdown", "mdown", "txt", "text", "log", "ini", "cfg", "conf", "json", "xml", "yaml", "yml", "sql", "bsl"];
    const FORMAT: &'static str = "Markdown Document";

    fn format(&self) -> (&'static str, &'static str) {
        self.plain.map_or((Self::EXT, Self::FORMAT), |p| (p.ext, "Plain Text"))
    }

    fn import(bytes: Vec<u8>) -> Result<Vec<Imported<Self>>, String> {
        let (_, text) = decode(&bytes)?;
        Ok(vec![Imported { name: None, place: String::new(), body: Self::new(&lines(&text)), notes: Default::default() }])
    }

    fn import_file(ext: &str, bytes: Vec<u8>) -> Result<Vec<Imported<Self>>, String> {
        let Some(ext) = PLAIN.iter().find(|e| e.eq_ignore_ascii_case(ext)) else { return Self::import(bytes) };
        let (encoding, text) = decode(&bytes)?;
        let body = Self::plain(&lines(&text), Plain { ext, encoding });
        Ok(vec![Imported { name: None, place: String::new(), body, notes: Default::default() }])
    }

    fn export(&self, _title: &str) -> Result<Vec<u8>, String> {
        encode(self.plain.unwrap_or_default().encoding, &self.edit.text)
    }

    fn update(&self, original: Vec<u8>, _place: &str) -> Result<Vec<u8>, String> {
        let (encoding, was) = decode(&original)?;
        // Концы строк и у заметки кодировка остаются такими, какими были в файле.
        let count = |s: &str| was.matches(s).count();
        let windows = count("\r\n");
        let end = if windows * 2 > count("\n") {
            "\r\n"
        } else if count("\r") > windows && count("\n") == windows {
            "\r"
        } else {
            "\n"
        };
        encode(self.plain.map_or(encoding, |p| p.encoding), &self.edit.text.replace('\n', end))
    }

    fn is_same(&self, other: &Self) -> bool {
        if self.plain == other.plain {
            return self.edit.text == other.edit.text;
        }
        let (Some(a), Some(b)) = (self.plain, other.plain) else { return false };
        if a.ext != b.ext || !a.encoding.is_old() {
            return false;
        }
        // ASCII не отличить от UTF-8 без метки. У прочего Unicode кодировку не переопределяем.
        if !b.encoding.is_old() {
            return b.encoding == Encoding::Utf8 && self.edit.text.is_ascii() && self.edit.text == other.edit.text;
        }
        // На коротком тексте при проверке записи можно угадать другую таблицу. Обе обратимы:
        // после нормализации концов строк должны совпасть все байты, а не догадки о кодировке.
        let Ok(expected) = a.encoding.encode(&self.edit.text) else { return false };
        b.encoding.encode(&other.edit.text) == Ok(expected)
    }
}

fn decode(bytes: &[u8]) -> Result<(Encoding, String), String> {
    if bytes.len() > LARGEST {
        return Err(tr!("The file is too large to edit as text.").into());
    }
    let e = Encoding::of(bytes);
    e.and_then(|e| Some((e, e.decode(bytes)?))).ok_or(tr!("The file isn’t readable text.").into())
}

fn encode(e: Encoding, text: &str) -> Result<Vec<u8>, String> {
    e.encode(text).map_err(|c| tr!("The file is in {}, which has no “{}”. Convert it to UTF-8 in the encoding menu.", e.name(), c))
}

fn lines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn first_line(text: &str) -> String {
    text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default().chars().take(200).collect()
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
        assert!(Note::import(vec![b'P', b'K', 0, 1]).is_err());
        let update = |was: &str, now: &str| String::from_utf8(Note::new(now).update(was.into(), "").unwrap()).unwrap();
        assert_eq!(update("\u{FEFF}a\r\nb\r\n", "a\nc\n"), "\u{FEFF}a\r\nc\r\n");
        assert_eq!(update("a\rb", "a\nb\nc"), "a\rb\rc");
        assert_eq!(update("a\nb", "a\n"), "a\n");
    }

    #[test]
    fn plain_text_stays_in_its_encoding() {
        let bytes = Encoding::Cyrillic.encode("# не заголовок\r\n* цена 5\r\n").unwrap();
        let mut n = Note::import_file("TXT", bytes.clone()).unwrap().remove(0).body;
        assert_eq!((n.edit.text.as_str(), n.scan().looks.len(), n.format().0), ("# не заголовок\n* цена 5\n", 0, "txt"));
        assert_eq!(n.update(bytes.clone(), "").unwrap(), bytes);
        let kept = Note::load(&parse_owned(&n.save().to_string()).unwrap()).unwrap();
        assert!(kept.is_same(&n));
        n.edit.replace_text("цена 5 😀");
        assert!(n.update(bytes.clone(), "").unwrap_err().contains('😀'), "знак не теряется молча");
        let was = n.revision();
        n.plain = Some(Plain { encoding: Encoding::Utf8, ..n.plain.unwrap() });
        assert_eq!(n.update(bytes, "").unwrap(), "цена 5 😀".as_bytes());
        assert_ne!(n.revision(), was, "смена кодировки тоже правка");
        // Неверную догадку исправляет сам человек.
        let mut n = Note::plain("оПХБЕР", Plain { ext: "txt", encoding: Encoding::Koi8 });
        assert!(n.reread(Encoding::Cyrillic));
        assert_eq!(n.edit.text, "Привет");
        assert!(!n.reread(Encoding::Utf8));
    }

    #[test]
    fn an_ascii_only_edit_keeps_the_original_encoding() {
        for encoding in Encoding::OLD {
            let word = if encoding == Encoding::Western { "déjà" } else { "Привет" };
            let bytes = encoding.encode(word).unwrap();
            let mut n = Note::plain(word, Plain { encoding, ext: "txt" });
            for ascii in ["123", "", "a\nb"] {
                n.edit.replace_text(ascii);
                let changed = n.update(bytes.clone(), "").unwrap();
                let back = Note::import_file("txt", changed.clone()).unwrap().remove(0).body;
                assert!(n.is_same(&back));
                assert!(!n.is_same(&Note::plain(ascii, Plain { encoding: Encoding::Utf8Mark, ext: "txt" })));
                assert!(!n.is_same(&Note::plain(ascii, Plain { encoding: Encoding::Utf8, ext: "log" })));
                n.edit.replace_text(word);
                assert_eq!(n.update(changed, "").unwrap(), bytes);
            }
        }
    }

    #[test]
    fn short_cyrillic_edits_survive_the_write_check_and_restart() {
        for via_ascii in [false, true] {
            let mut bytes = b"\xCF\xF0\xE8\xE2\xE5\xF2".to_vec();
            let read = |bytes| Note::import_file("txt", bytes).unwrap().remove(0).body;
            let restart = |n: &Note| Note::load(&parse_owned(&n.save().to_string()).unwrap()).unwrap();
            let mut n = read(bytes.clone());
            assert_eq!(n.edit.text, "Привет");
            if via_ascii {
                n.edit.replace_text("ASCII");
                bytes = n.update(bytes, "").unwrap();
                assert!(n.is_same(&read(bytes.clone())));
                n = restart(&n);
            }
            n.edit.replace_text("Ёж");
            let changed = n.update(bytes, "").unwrap();
            assert_eq!(changed, b"\xA8\xE6");
            assert!(n.is_same(&read(changed)));
            let kept = restart(&n);
            assert_eq!(kept.plain.unwrap().encoding, Encoding::Cyrillic);
            assert_eq!(kept.edit.text, "Ёж");
        }
    }

    #[test]
    fn ambiguous_text_still_requires_the_exact_bytes_and_format() {
        let plain = |text, encoding| Note::plain(text, Plain { ext: "txt", encoding });
        let n = plain("Ёж", Encoding::Cyrillic);
        assert!(n.is_same(&plain("¨æ", Encoding::Western)));
        assert!(!n.is_same(&plain("Ёж", Encoding::Dos)));
        assert!(!n.is_same(&plain("Ёж", Encoding::Utf8)));
        assert!(!n.is_same(&plain("¨ç", Encoding::Western)));
        assert!(!n.is_same(&Note::plain("¨æ", Plain { ext: "log", encoding: Encoding::Western })));
        assert!(!n.is_same(&Note::new("¨æ")));
        assert!(!plain("😀", Encoding::Cyrillic).is_same(&plain("😀", Encoding::Dos)));
        // D0 90: валидный UTF-8, а не догадка между однобайтными таблицами.
        assert!(!plain("Рђ", Encoding::Cyrillic).is_same(&plain("А", Encoding::Utf8)));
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
