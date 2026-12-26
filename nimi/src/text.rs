//! Содержимое документа: форматированный текст, его запись в файл и счётчики.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;

use rune::rune_json::{Value, json};
use rune::{Block, Mark, MarkRange, TextEdit};
use shelf::commands::Lit;
use shelf::{Body, Foreign, Imported};

use crate::docs::Paper;
use crate::docx;
use crate::face::{Align, Face, recolor};
use crate::settle::Settling;
use crate::table::{self, Table, Tables, anchors, id_of};

/// Шрифт и размер, которыми в этом документе набран абзац одного вида.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Type {
    pub font: String,
    /// В половинах пункта.
    pub size: u16,
}

/// Виды абзацев: обычный, шесть заголовков, цитата и код.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Styles(Box<[Type; 9]>);

impl Default for Styles {
    /// Такими стили выходят в новом файле Word.
    fn default() -> Self {
        let own = |font: &str, size| Type { font: font.into(), size };
        let head = |size| own("Arial", size);
        Self(Box::new([
            own("Arial", 22),
            head(40),
            head(28),
            head(24),
            head(22),
            head(22),
            head(22),
            own("Arial", 22),
            own("Courier New", 20),
        ]))
    }
}

impl Styles {
    fn index(b: Block) -> usize {
        match b {
            Block::Heading(l) => usize::from(l.clamp(1, 6)),
            Block::Quote => 7,
            Block::Code => 8,
            _ => 0,
        }
    }

    pub fn of(&self, b: Block) -> &Type {
        &self.0[Self::index(b)]
    }

    pub fn set(&mut self, b: Block, font: Option<String>, size: Option<u16>) {
        let t = &mut self.0[Self::index(b)];
        t.font = font.unwrap_or_else(|| std::mem::take(&mut t.font));
        t.size = size.unwrap_or(t.size);
    }

    pub(crate) fn save(&self) -> Value {
        self.0.iter().map(|t| json!([t.font.clone(), i64::from(t.size)])).collect::<Vec<_>>().into()
    }

    pub(crate) fn load(v: &Value) -> Option<Self> {
        let mut out = Self::default();
        for (t, v) in out.0.iter_mut().zip(v.as_array()?) {
            let [font, size] = v.as_array()? else { return None };
            *t = Type { font: font.as_str()?.into(), size: u16::try_from(size.as_u64()?).ok()? };
        }
        Some(out)
    }
}

pub struct Text {
    pub edit: TextEdit,
    pub tables: Tables,
    pub styles: Styles,
    /// Что изменил помощник.
    pub lit: Lit<Range<usize>>,
    /// Документ записала версия, которая не знала таблиц, шрифтов и выравнивания.
    pub(crate) old: bool,
    pub(crate) desk: Box<Settling>,
}

impl Default for Text {
    fn default() -> Self {
        Self::new(TextEdit::default())
    }
}

impl Text {
    pub fn new(edit: TextEdit) -> Self {
        let edit = edit.rich().allow_color(true).with_return_inserts_newline(true);
        Self { edit, tables: Tables::default(), styles: Styles::default(), lit: Lit::default(), old: false, desk: Box::default() }
    }

    pub fn from_html(html: &str) -> Self {
        let Some(parts) = table::of_html(html) else {
            return Self::new(crate::face::import_html(html));
        };
        let mut draft = crate::draft::Draft::default();
        for part in parts {
            match part {
                table::Piece::Table(t) => draft.table(t),
                table::Piece::Html(h) => {
                    let e = crate::face::import_html(&h);
                    if e.text.trim().is_empty() {
                        continue;
                    }
                    for p in e.paragraphs() {
                        if p.soft_break {
                            draft.soft.push(draft.blocks.len() as u32);
                        }
                        draft.push(p.block, Face::default(), vec![]);
                        let start = draft.text.len();
                        draft.text += &e.text[p.range.clone()];
                        for m in e.marks() {
                            let (a, b) = (m.start.max(p.range.start), m.end.min(p.range.end));
                            if a < b {
                                draft.marks.push(MarkRange::new(start + a - p.range.start..start + b - p.range.start, m.mark.clone()));
                            }
                        }
                    }
                }
            }
        }
        draft.body()
    }

    /// Таблицы по порядку: место метки и номер.
    pub fn anchors(&self) -> Vec<(Range<usize>, u64)> {
        let mut all = anchors(&self.edit);
        all.retain(|(_, id)| self.tables.get(*id).is_some());
        all
    }

    /// Весь текст вместе с ячейками таблиц: для поиска, счётчиков и предпросмотра.
    pub fn plain(&self) -> String {
        let mut out = String::with_capacity(self.edit.text.len());
        let mut from = 0;
        for (r, id) in self.anchors() {
            out += &self.edit.text[from..r.start];
            if let Some(t) = self.tables.get(id) {
                let cells: Vec<&str> = t.cells().map(|(_, c)| c.edit.text.as_str()).collect();
                out += &cells.join("\n");
            }
            from = r.end;
        }
        out + &self.edit.text[from..]
    }
}

pub(crate) fn hash_edit(edit: &TextEdit, h: &mut impl Hasher) {
    edit.text.hash(h);
    for m in edit.marks() {
        // Номер у таблицы новый при каждом открытии, а сама она учтена отдельно.
        match (id_of(&m.mark), Face::of_mark(&m.mark)) {
            (Some(_), _) => (m.start, m.end).hash(h),
            (_, Some(face)) => (m.start, m.end, face).hash(h),
            _ => m.hash(h),
        }
    }
    edit.blocks().hash(h);
    edit.soft_breaks().hash(h);
}

pub(crate) fn save_face(f: &Face) -> Option<Value> {
    let mut out = Vec::new();
    if let Some(font) = &f.font {
        out.push(("font".to_owned(), Value::from(font.clone())));
    }
    if let Some(size) = f.size {
        out.push(("size".into(), i64::from(size).into()));
    }
    if f.align != Align::Start {
        out.push(("align".into(), f.align.name().into()));
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

pub(crate) fn load_face(v: &Value) -> Face {
    let word = |key: &str| v.get(key).and_then(Value::as_str);
    Face {
        color: None,
        font: word("font").map(Into::into),
        size: v.get("size").and_then(Value::as_u64).and_then(|n| n.try_into().ok()),
        align: word("align").and_then(Align::parse).unwrap_or_default(),
    }
}

/// Текст с оформлением. Шрифт и выравнивание идут отдельно от пометок: прежние версии их пропустят.
pub(crate) fn save_edit(edit: &TextEdit) -> Value {
    let mut marks: Vec<Value> = Vec::new();
    let mut faces: Vec<Value> = Vec::new();
    for m in edit.marks() {
        if let Some(face) = Face::of_mark(&m.mark) {
            if let Some(c) = face.color {
                marks.push(json!([m.start, m.end, "color", format!("#{c:06x}")]));
            }
            faces.extend(save_face(&face).map(|f| json!([m.start, m.end, f])));
        } else if let Some((name, value)) = mark_name(&m.mark) {
            marks.push(json!([m.start, m.end, name, value]));
        }
    }
    // Обычные абзацы не пишем: их большинство.
    let blocks: Vec<Value> =
        edit.blocks().iter().enumerate().filter(|(_, b)| **b != Block::Paragraph).map(|(line, b)| json!([line, block_name(*b)])).collect();
    let breaks: Vec<Value> = edit.soft_breaks().iter().map(|l| (*l).into()).collect();
    let mut out = json!({ "text": edit.text.clone(), "marks": marks, "blocks": blocks, "breaks": breaks });
    if let Some(fields) = out.as_object_mut().filter(|_| !faces.is_empty()) {
        fields.push(("faces".into(), faces.into()));
    }
    out
}

pub(crate) fn load_edit(v: &Value) -> Option<TextEdit> {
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
    for f in v.get("faces").and_then(Value::as_array).into_iter().flatten() {
        let [start, end, face] = f.as_array()? else { return None };
        let range = index(start)?..index(end)?;
        text.get(range.clone()).filter(|s| !s.is_empty())?;
        let face = load_face(face);
        recolor(&mut marks, range, |f| *f = Face { color: f.color, ..face.clone() });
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
    let mut edit = Text::new(TextEdit::new(text)).edit;
    edit.set_blocks(blocks);
    edit.set_marks(marks);
    edit.set_soft_breaks(breaks);
    edit.clear_history();
    Some(edit)
}

/// Версия записи: с неё в документе есть таблицы, шрифты и выравнивание.
const SINCE: i64 = 2;

impl Body for Text {
    type Cloud = Paper;

    fn revision(&self) -> u64 {
        // `TextEdit::content_revision` не замечает смены оформления, поэтому считаем сами.
        let mut h = DefaultHasher::new();
        hash_edit(&self.edit, &mut h);
        for (_, id) in self.anchors() {
            if let Some(t) = self.tables.get(id) {
                t.hash_into(&mut h);
            }
        }
        h.finish()
    }

    fn save(&self) -> Value {
        let mut out = save_edit(&self.edit);
        let mut more = Vec::new();
        if !self.old {
            more.push(("since".to_owned(), Value::from(SINCE)));
        }
        if self.styles != Styles::default() {
            more.push(("styles".into(), self.styles.save()));
        }
        let tables: Vec<(String, Value)> =
            self.anchors().into_iter().filter_map(|(_, id)| Some((id.to_string(), self.tables.get(id)?.save()))).collect();
        if !tables.is_empty() {
            more.push(("tables".into(), Value::Object(tables)));
        }
        if let Some(fields) = out.as_object_mut() {
            fields.extend(more);
        }
        out
    }

    fn load(v: &Value) -> Option<Self> {
        let mut out = Self::new(load_edit(v)?);
        out.old = v.get("since").and_then(Value::as_i64).unwrap_or(0) < SINCE;
        if let Some(s) = v.get("styles") {
            out.styles = Styles::load(s)?;
        }
        // Номера выдаём заново: прежние могли достаться таблицам других документов.
        let mut marks = out.edit.marks().to_vec();
        let mut found = false;
        for m in &mut marks {
            let Some(id) = id_of(&m.mark) else { continue };
            let t = Table::load(v.get("tables")?.get(&id.to_string())?)?;
            m.mark = table::mark(out.tables.add(t));
            found = true;
        }
        if found {
            out.edit.set_marks(marks);
        }
        Some(out)
    }

    fn is_outdated(&self) -> bool {
        self.old
    }

    fn mend(&mut self) -> bool {
        self.mend_all()
    }

    fn preview(&self) -> String {
        // Заголовок обычно повторяет название документа, поэтому показываем первый обычный текст.
        let body = self
            .edit
            .paragraphs()
            .into_iter()
            .filter(|p| !p.block.is_heading())
            .map(|p| self.edit.text[p.range].replace(table::ANCHOR, "").trim().to_owned())
            .find(|t| !t.is_empty());
        let plain = self.plain();
        let line = body.or_else(|| plain.lines().map(str::trim).find(|l| !l.is_empty()).map(Into::into));
        line.unwrap_or_default().chars().take(120).collect()
    }

    fn contains(&self, lower: &str) -> bool {
        self.plain().to_lowercase().contains(lower)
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

    const FOREIGN: Option<Foreign> = Some(Foreign { ext: "pages", app: "Pages", bundle: "com.apple.Pages", format: "Microsoft Word" });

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
        "color" => Face::of_color(shelf::ooxml::hex_color(value.trim_start_matches('#'))).mark()?,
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
