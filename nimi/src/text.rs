//! Содержимое документа: форматированный текст, его запись в файл и счётчики.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;

use rune::rune_json::{Value, json};
use rune::{Block, Mark, MarkRange, TextEdit};
use shelf::commands::Lit;
use shelf::{Body, Foreign, Imported};

use crate::docs::Paper;
use crate::docx;

pub struct Text {
    pub edit: TextEdit,
    /// Что изменил помощник.
    pub lit: Lit<Range<usize>>,
}

impl Default for Text {
    fn default() -> Self {
        Self::new(TextEdit::default())
    }
}

impl Text {
    pub fn new(edit: TextEdit) -> Self {
        Self { edit: edit.rich().allow_color(true).with_return_inserts_newline(true), lit: Lit::default() }
    }
}

impl Body for Text {
    type Cloud = Paper;

    fn revision(&self) -> u64 {
        // `TextEdit::content_revision` не замечает смены оформления, поэтому считаем сами.
        let mut h = DefaultHasher::new();
        self.edit.text.hash(&mut h);
        self.edit.marks().hash(&mut h);
        self.edit.blocks().hash(&mut h);
        self.edit.soft_breaks().hash(&mut h);
        h.finish()
    }

    fn save(&self) -> Value {
        let marks: Vec<Value> = self
            .edit
            .marks()
            .iter()
            .filter_map(|m| {
                let (name, value) = mark_name(&m.mark)?;
                Some(json!([m.start, m.end, name, value]))
            })
            .collect();
        // Обычные абзацы не пишем: их большинство.
        let blocks: Vec<Value> = self
            .edit
            .blocks()
            .iter()
            .enumerate()
            .filter(|(_, b)| **b != Block::Paragraph)
            .map(|(line, b)| json!([line, block_name(*b)]))
            .collect();
        let breaks: Vec<Value> = self.edit.soft_breaks().iter().map(|l| (*l).into()).collect();
        json!({ "text": self.edit.text.clone(), "marks": marks, "blocks": blocks, "breaks": breaks })
    }

    fn load(v: &Value) -> Option<Self> {
        let text = v.get("text")?.as_str()?;
        let index = |v: &Value| usize::try_from(v.as_u64()?).ok();
        let mut marks = Vec::new();
        for m in v.get("marks")?.as_array()? {
            let [start, end, name, value] = m.as_array()? else { return None };
            let range = index(start)?..index(end)?;
            // `get` заодно проверяет, что границы не режут символ пополам.
            text.get(range.clone()).filter(|s| !s.is_empty())?;
            marks.push(MarkRange::new(range, parse_mark(name.as_str()?, value.as_str()?)?));
        }
        let mut blocks = vec![Block::Paragraph; text.split('\n').count()];
        for b in v.get("blocks")?.as_array()? {
            let [line, name] = b.as_array()? else { return None };
            *blocks.get_mut(index(line)?)? = parse_block(name.as_str()?)?;
        }
        let mut breaks = Vec::new();
        for l in v.get("breaks")?.as_array()? {
            breaks.push(index(l).filter(|l| *l > 0 && *l < blocks.len())? as u32);
        }
        // Разрешение на цвет должно стоять раньше разметки, иначе цвета отбросятся.
        let mut edit = Self::new(TextEdit::new(text)).edit;
        edit.set_blocks(blocks);
        edit.set_marks(marks);
        edit.set_soft_breaks(breaks);
        edit.clear_history();
        Some(Self { edit, lit: Lit::default() })
    }

    fn preview(&self) -> String {
        // Заголовок обычно повторяет название документа, поэтому показываем первый обычный текст.
        let body = self
            .edit
            .paragraphs()
            .into_iter()
            .filter(|p| !p.block.is_heading())
            .map(|p| self.edit.text[p.range].trim().to_owned())
            .find(|t| !t.is_empty());
        let line = body.or_else(|| self.edit.text.lines().map(str::trim).find(|l| !l.is_empty()).map(Into::into));
        line.unwrap_or_default().chars().take(120).collect()
    }

    fn contains(&self, lower: &str) -> bool {
        self.edit.text.to_lowercase().contains(lower)
    }

    const EXT: &'static str = "docx";
    const FORMAT: &'static str = "Word Document";
    const OLD: &'static [(&'static str, &'static str)] = &[("doc", "Word 97–2003"), ("rtf", "RTF"), ("odt", "OpenDocument")];

    fn import_copy(_ext: &str, bytes: Vec<u8>) -> Result<Vec<Imported<Self>>, String> {
        crate::old::read(bytes)
    }

    fn import(bytes: Vec<u8>) -> Result<Vec<Imported<Self>>, String> {
        docx::read(bytes)
    }

    fn export(&self, _title: &str) -> Result<Vec<u8>, String> {
        docx::write(self)
    }

    const FOREIGN: Option<Foreign> = Some(Foreign {
        ext: "pages",
        app: "Pages",
        bundle: "com.apple.Pages",
        format: "Microsoft Word",
    });

    fn update(&self, original: Vec<u8>, _place: &str) -> Result<Vec<u8>, String> {
        docx::patch(self, original)
    }

    fn is_same(&self, other: &Self) -> bool {
        docx::is_same(self, other)
    }
}

/// `None` у пометок, которых приложение не создаёт: их текст сохраняется без оформления.
fn mark_name(m: &Mark) -> Option<(&'static str, &str)> {
    Some(match m {
        Mark::Bold => ("bold", ""),
        Mark::Italic => ("italic", ""),
        Mark::Underline => ("underline", ""),
        Mark::Strike => ("strike", ""),
        Mark::Code => ("code", ""),
        Mark::Link(url) => ("link", url),
        Mark::Color(hex) => ("color", hex),
        Mark::Pill(id) => ("label", id),
        _ => return None,
    })
}

fn parse_mark(name: &str, value: &str) -> Option<Mark> {
    Some(match name {
        "bold" => Mark::Bold,
        "italic" => Mark::Italic,
        "underline" => Mark::Underline,
        "strike" => Mark::Strike,
        "code" => Mark::Code,
        "link" => Mark::Link(value.into()),
        "color" => Mark::Color(value.into()),
        "label" => Mark::Pill(value.into()),
        _ => return None,
    })
}

pub fn block_name(b: Block) -> String {
    match b {
        Block::Paragraph => "paragraph".into(),
        Block::Bullet(l) => format!("bullet{l}"),
        Block::Numbered(l) => format!("numbered{l}"),
        Block::Quote => "quote".into(),
        Block::Code => "code".into(),
        Block::Heading(l) => format!("heading{l}"),
        Block::Rule => "rule".into(),
    }
}

pub fn parse_block(name: &str) -> Option<Block> {
    let level = |prefix: &str| name.strip_prefix(prefix)?.parse::<u8>().ok();
    Some(match name {
        "paragraph" => Block::Paragraph,
        "quote" => Block::Quote,
        "code" => Block::Code,
        "rule" => Block::Rule,
        _ => level("bullet")
            .map(Block::Bullet)
            .or_else(|| level("numbered").map(Block::Numbered))
            .or_else(|| level("heading").map(Block::Heading))?
            .normalize(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::rune_json::parse_owned;

    fn reload(t: &Text) -> Text {
        Text::load(&parse_owned(&t.save().to_string()).unwrap()).unwrap()
    }

    fn same(a: &Text, b: &Text) {
        assert_eq!(a.edit.text, b.edit.text);
        assert_eq!(a.edit.marks(), b.edit.marks());
        assert_eq!(a.edit.paragraphs(), b.edit.paragraphs());
        assert_eq!(a.revision(), b.revision(), "чтение файла не должно выглядеть правкой");
    }

    #[test]
    fn every_sample_reads_back_the_same() {
        for d in crate::samples::all(0) {
            same(&reload(&d), &d);
        }
        same(&reload(&Text::default()), &Text::default());
    }

    #[test]
    fn every_kind_of_formatting_reads_back() {
        let html = concat!(
            "<h1>Заголовок</h1><p>Обычный <b>жир<i>ный</i></b> <u>u</u> <del>s</del> <code>c</code> ",
            "<a href=\"https://a.example/?q=1\">ссылка 🫐</a> <span style=\"color:#c9342b\">цвет</span><br>перенос</p>",
            "<p></p><ul><li>раз<ul><li>два</li></ul></li></ul><ol><li>три</li></ol>",
            "<blockquote>цитата</blockquote><hr><pre><code>let x = 1;\n  y</code></pre>",
        );
        let t = Text::new(TextEdit::from_html_with_color(html));
        assert!(t.edit.marks().len() == 7 && !t.edit.soft_breaks().is_empty());
        same(&reload(&t), &t);
    }

    #[test]
    fn broken_files_are_refused_instead_of_panicking() {
        for bad in [
            r#"{"text":"x"}"#,
            r#"{"text":"яблоко","marks":[[0,1,"bold",""]],"blocks":[],"breaks":[]}"#,
            r#"{"text":"x","marks":[[0,9,"bold",""]],"blocks":[],"breaks":[]}"#,
            r#"{"text":"x","marks":[[1,0,"bold",""]],"blocks":[],"breaks":[]}"#,
            r#"{"text":"x","marks":[[0,1,"blink",""]],"blocks":[],"breaks":[]}"#,
            r#"{"text":"x","marks":[],"blocks":[[4,"quote"]],"breaks":[]}"#,
            r#"{"text":"x","marks":[],"blocks":[],"breaks":[3]}"#,
        ] {
            assert!(Text::load(&parse_owned(bad).unwrap()).is_none(), "{bad}");
        }
    }

    #[test]
    fn revision_follows_formatting_but_not_the_caret() {
        let mut t = Text::new(TextEdit::new("one two"));
        let start = t.revision();
        t.edit.set_selection(0, 3);
        assert_eq!(t.revision(), start);
        t.edit.toggle_mark(Mark::Bold);
        let bold = t.revision();
        assert_ne!(bold, start);
        t.edit.set_block(Block::Heading(1));
        assert_ne!(t.revision(), bold);
    }
}
