//! Файлы Office Open XML (`.xlsx`, `.docx`): архив ZIP с частями в XML и связями между ними.
//!
//! Файлы приходят извне, поэтому размер частей и вложенность ограничены, а любая ошибка
//! превращается в сообщение для пользователя.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Cursor, Read, Write};
use std::ops::Range;
use std::path::Path;

use quick_xml::Reader;
use quick_xml::XmlVersion;
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::{BytesStart, Event};
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

use crate::lang::{is_russian, t};
use crate::tr;

/// Предел одной распакованной части: защита от архива, который раздувается при распаковке.
const MAX_PART: u64 = 128 << 20;
/// Файлы Word вкладывают таблицы друг в друга, но не настолько: обход дерева рекурсивный.
const MAX_DEPTH: usize = 200;

pub(crate) fn damaged() -> String {
    tr!("The file is damaged or isn’t in the right format.").to_owned()
}

pub const RELS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

#[derive(Debug)]
pub enum Child {
    Node(Node),
    Text(String),
}

/// Элемент XML. Префиксы пространств имён отброшены: у строгого и переходного вариантов формата
/// адреса пространств разные, а имена элементов одни.
#[derive(Debug, Default)]
pub struct Node {
    pub name: String,
    attrs: Vec<(String, String)>,
    pub children: Vec<Child>,
    /// Место элемента в исходном XML, вместе с тегами и без них.
    pub range: Range<usize>,
    pub inner: Range<usize>,
}

impl Node {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    pub fn attr_as<T: std::str::FromStr>(&self, name: &str) -> Option<T> {
        self.attr(name)?.trim().parse().ok()
    }

    pub fn nodes(&self) -> impl Iterator<Item = &Self> {
        self.children.iter().filter_map(|c| match c {
            Child::Node(n) => Some(n),
            Child::Text(_) => None,
        })
    }

    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Self> {
        self.nodes().filter(move |n| n.name == name)
    }

    pub fn child(&self, name: &str) -> Option<&Self> {
        self.nodes().find(|n| n.name == name)
    }

    /// Спускается по именам: `find(&["pPr", "pStyle"])`.
    pub fn find(&self, path: &[&str]) -> Option<&Self> {
        path.iter().try_fold(self, |n, name| n.child(name))
    }

    /// Атрибут `val` дочернего элемента: так записано большинство свойств.
    pub fn val(&self, child: &str) -> Option<&str> {
        self.child(child)?.attr("val")
    }

    /// Свойство-переключатель: сам элемент без `val` уже означает «включено».
    pub fn flag(&self, child: &str) -> Option<bool> {
        Some(!matches!(self.child(child)?.attr("val"), Some("0" | "false" | "off" | "none")))
    }

    /// Собственный текст элемента, без вложенных.
    pub fn text(&self) -> String {
        self.children
            .iter()
            .filter_map(|c| match c {
                Child::Text(t) => Some(t.as_str()),
                Child::Node(_) => None,
            })
            .collect()
    }

    /// Есть ли внутри, на любой глубине, элемент с таким именем.
    pub fn contains(&self, name: &str) -> bool {
        self.nodes().any(|n| n.name == name || n.contains(name))
    }
}

/// Решает при разборе, пропустить ли элемент со всем содержимым. Второй аргумент `true` для
/// элементов внутри уже пропущенного: ответ на них не влияет, но их можно посчитать.
pub type Skip<'a> = &'a mut dyn FnMut(&Node, bool) -> bool;

pub fn parse(xml: &str) -> Result<Node, String> {
    parse_skipping(xml, &mut |_, _| false)
}

pub fn parse_skipping(xml: &str, skip: Skip) -> Result<Node, String> {
    let bad = |_| damaged();
    let mut reader = Reader::from_str(xml);
    // Корень `stack[0]` это сам документ, его единственный ребёнок станет результатом.
    let mut stack = vec![Node::default()];
    let mut skipped = 0;
    loop {
        let from = reader.buffer_position() as usize;
        match reader.read_event().map_err(|_| damaged())? {
            Event::Start(e) => {
                let to = reader.buffer_position() as usize;
                let n = Node { range: from..to, inner: to..to, ..node(&e)? };
                if skipped > 0 {
                    skip(&n, true);
                    skipped += 1;
                } else if skip(&n, false) {
                    skipped = 1;
                } else if stack.len() > MAX_DEPTH {
                    return Err(damaged());
                } else {
                    stack.push(n);
                }
            }
            Event::Empty(e) => {
                let to = reader.buffer_position() as usize;
                let n = Node { range: from..to, inner: to..to, ..node(&e)? };
                if !skip(&n, skipped > 0) && skipped == 0 {
                    push(&mut stack, Child::Node(n));
                }
            }
            Event::End(_) if skipped > 0 => skipped -= 1,
            Event::End(_) => {
                let mut n = stack.pop().filter(|_| !stack.is_empty()).ok_or_else(damaged)?;
                n.inner.end = from;
                n.range.end = reader.buffer_position() as usize;
                push(&mut stack, Child::Node(n));
            }
            _ if skipped > 0 => {}
            Event::Text(t) => push_text(&mut stack, &t.xml10_content().map_err(|_| damaged())?),
            Event::CData(t) => push_text(&mut stack, &t.decode().map_err(|_| damaged())?),
            Event::GeneralRef(r) => {
                if let Some(c) = r.resolve_char_ref().map_err(bad)? {
                    push_text(&mut stack, c.encode_utf8(&mut [0; 4]));
                } else if let Some(s) = resolve_predefined_entity(&r.decode().map_err(|_| damaged())?) {
                    push_text(&mut stack, s);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    let [root] = &mut stack[..] else { return Err(damaged()) };
    std::mem::take(root)
        .children
        .into_iter()
        .find_map(|c| match c {
            Child::Node(n) => Some(n),
            Child::Text(_) => None,
        })
        .ok_or_else(damaged)
}

fn node(e: &BytesStart) -> Result<Node, String> {
    let name = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let mut attrs = Vec::new();
    for a in e.attributes() {
        let a = a.map_err(|_| damaged())?;
        let value = a.normalized_value(XmlVersion::Implicit1_0).map_err(|_| damaged())?;
        attrs.push((name(a.key.local_name().as_ref()), value.into_owned()));
    }
    Ok(Node { name: name(e.local_name().as_ref()), attrs, ..Node::default() })
}

fn push(stack: &mut [Node], c: Child) {
    if let Some(top) = stack.last_mut() {
        top.children.push(c);
    }
}

/// Сущности вроде `&amp;` приходят отдельными событиями, поэтому соседний текст склеиваем.
fn push_text(stack: &mut [Node], s: &str) {
    let Some(top) = stack.last_mut() else { return };
    match top.children.last_mut() {
        Some(Child::Text(t)) => t.push_str(s),
        _ => top.children.push(Child::Text(s.to_owned())),
    }
}

/// Связь части с другой частью или с внешним адресом.
#[derive(Clone, Debug)]
pub struct Rel {
    pub id: String,
    /// Последний отрезок адреса типа: `worksheet`, `hyperlink`.
    pub kind: String,
    /// Путь внутри архива, а у внешней связи адрес как есть.
    pub target: String,
    pub external: bool,
}

pub struct Package {
    zip: ZipArchive<Cursor<Vec<u8>>>,
}

impl Package {
    pub fn open(bytes: Vec<u8>) -> Result<Self, String> {
        // Зашифрованные файлы и форматы до 2007 года лежат в другом контейнере.
        if bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) {
            return Err(tr!("The file is password-protected or saved in an older Office format.").into());
        }
        Ok(Self { zip: ZipArchive::new(Cursor::new(bytes)).map_err(|_| damaged())? })
    }

    /// Текст части. `None`, если её нет: большинство частей необязательны.
    pub fn text(&mut self, path: &str) -> Result<Option<String>, String> {
        let Ok(file) = self.zip.by_name(path) else { return Ok(None) };
        let mut out = Vec::new();
        file.take(MAX_PART + 1).read_to_end(&mut out).map_err(|_| damaged())?;
        if out.len() as u64 > MAX_PART {
            return Err(tr!("The file is too large.").into());
        }
        let text = String::from_utf8(out).map_err(|_| damaged())?;
        // Без метки порядка байтов места элементов в разобранном XML совпадают с местами в тексте.
        Ok(Some(text.strip_prefix('\u{feff}').map(Into::into).unwrap_or(text)))
    }

    pub fn part(&mut self, path: &str) -> Result<Option<Node>, String> {
        self.text(path)?.map(|t| parse(&t)).transpose()
    }

    /// Главная часть документа: `xl/workbook.xml` или `word/document.xml`.
    pub fn main(&mut self) -> Result<String, String> {
        let rels = self.rels("")?;
        rels.into_iter().find(|r| r.kind == "officeDocument").map(|r| r.target).ok_or_else(damaged)
    }

    pub fn rels(&mut self, part: &str) -> Result<Vec<Rel>, String> {
        let (folder, file) = part.rsplit_once('/').unwrap_or(("", part));
        let slash = if folder.is_empty() { "" } else { "/" };
        let Some(root) = self.part(&format!("{folder}{slash}_rels/{file}.rels"))? else { return Ok(Vec::new()) };
        Ok(root
            .all("Relationship")
            .filter_map(|r| {
                let external = r.attr("TargetMode") == Some("External");
                let target = r.attr("Target")?;
                Some(Rel {
                    id: r.attr("Id")?.into(),
                    kind: r.attr("Type")?.rsplit('/').next()?.into(),
                    target: if external { target.into() } else { resolve(folder, target) },
                    external,
                })
            })
            .collect())
    }
}

impl Package {
    /// Тот же архив с заменёнными частями. Остальные переносятся байт в байт, `None` убирает часть.
    pub fn rebuild(mut self, mut changes: BTreeMap<String, Option<String>>) -> Result<Vec<u8>, String> {
        let said = |e: zip::result::ZipError| e.to_string();
        let mut out = ZipWriter::new(Cursor::new(Vec::new()));
        let write = |out: &mut ZipWriter<_>, path: &str, text: &str| {
            out.start_file(path, SimpleFileOptions::default()).map_err(said)?;
            out.write_all(text.as_bytes()).map_err(|e| e.to_string())
        };
        for i in 0..self.zip.len() {
            let file = self.zip.by_index_raw(i).map_err(said)?;
            let path = file.name().map_err(said)?.into_owned();
            match changes.remove(&path) {
                Some(Some(text)) => write(&mut out, &path, &text)?,
                Some(None) => {}
                None => out.raw_copy_file(file).map_err(said)?,
            }
        }
        for (path, text) in changes {
            if let Some(text) = text {
                write(&mut out, &path, &text)?;
            }
        }
        Ok(out.finish().map_err(said)?.into_inner())
    }

    /// Пути всех частей.
    pub fn paths(&self) -> Vec<String> {
        self.zip.file_names().map(|n| n.map_or_else(|_| String::new(), |n| n.into_owned())).collect()
    }

    /// Правка подписанного файла сделала бы подпись недействительной.
    /// Закрыт ли файл OpenDocument паролем: оглавление у него открыто, а остальное нет.
    pub fn is_locked(&mut self) -> bool {
        self.text("META-INF/manifest.xml").is_ok_and(|m| m.is_some_and(|m| m.contains("encryption-data")))
    }

    /// Есть ли внутри файл с таким путём.
    pub fn has(&self, path: &str) -> bool {
        self.zip.index_for_name(path).is_some()
    }

    pub fn is_signed(&mut self) -> bool {
        self.rels("").is_ok_and(|r| r.iter().any(|r| r.kind.contains("signature")))
    }
}

/// Замены кусков исходного XML. Всё, чего они не касаются, остаётся как было.
#[derive(Default)]
pub struct Splices(Vec<(Range<usize>, String)>);

impl Splices {
    pub fn replace(&mut self, range: Range<usize>, with: impl Into<String>) {
        self.0.push((range, with.into()));
    }

    /// Вставки в одно место идут в том порядке, в котором их добавили.
    pub fn insert(&mut self, at: usize, what: impl Into<String>) {
        self.replace(at..at, what);
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn apply(mut self, xml: &str) -> Result<String, String> {
        self.0.sort_by_key(|(r, _)| (r.start, r.end));
        let mut out = String::with_capacity(xml.len());
        let mut at = 0;
        for (r, with) in self.0 {
            if r.start < at {
                return Err(tr!("The changes overlap.").into());
            }
            out += &xml[at..r.start];
            out += &with;
            at = r.end;
        }
        Ok(out + &xml[at..])
    }
}

/// Дописывает элементы в конец `n`, даже если он записан одним тегом `<a/>`.
pub fn append(xml: &str, n: &Node, what: &str, edits: &mut Splices) {
    let whole = &xml[n.range.clone()];
    if n.inner.start == n.range.end {
        let tag = whole.trim_end_matches("/>").trim_end();
        let name = tag[1..].split_whitespace().next().unwrap_or_default();
        edits.replace(n.range.clone(), format!("{tag}>{what}</{name}>"));
    } else {
        edits.insert(n.inner.end, what);
    }
}

/// Открывающий тег с другими значениями атрибутов. `None` убирает атрибут.
pub fn retag(tag: &str, changes: &[(&str, Option<&str>)]) -> String {
    let (body, end) = match tag.strip_suffix("/>") {
        Some(b) => (b, "/>"),
        None => (tag.trim_end_matches('>'), ">"),
    };
    let cut = body.find(|c: char| c.is_whitespace()).unwrap_or(body.len());
    let (name, mut rest) = body.split_at(cut);
    let mut out = name.to_owned();
    while let Some((key, after)) = rest.split_once('=') {
        let key = key.trim();
        let after = after.trim_start();
        let Some(quote) = after.chars().next() else { break };
        let Some((value, next)) = after[1..].split_once(quote) else { break };
        if !changes.iter().any(|(k, _)| *k == key) {
            let _ = write!(out, " {key}={quote}{value}{quote}");
        }
        rest = next;
    }
    for (key, value) in changes {
        if let Some(v) = value {
            let _ = write!(out, r#" {key}="{}""#, esc(v));
        }
    }
    out + end
}

fn resolve(folder: &str, target: &str) -> String {
    let full = if target.starts_with('/') { target.to_owned() } else { format!("{folder}/{target}") };
    let mut out: Vec<&str> = Vec::new();
    for s in full.split('/') {
        match s {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    out.join("/")
}

/// Текст для XML. Управляющие символы формат запрещает даже в виде ссылок, поэтому они выпадают.
pub fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out += "&amp;",
            '<' => out += "&lt;",
            '>' => out += "&gt;",
            '"' => out += "&quot;",
            '\t' | '\n' => out.push(c),
            '\u{0}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => {}
            c => out.push(c),
        }
    }
    out
}

/// Часть нового файла: путь, тип содержимого и XML без заголовка.
pub struct Part<'a> {
    pub path: &'a str,
    pub content_type: &'a str,
    pub xml: String,
}

/// Собирает файл. Первая часть главная, `rels` это готовые элементы её связей.
pub fn build(parts: &[Part], rels: &str) -> Result<Vec<u8>, String> {
    const PKG: &str = "http://schemas.openxmlformats.org/package/2006";
    let main = parts[0].path;
    let types: String = parts
        .iter()
        .map(|p| format!(r#"<Override PartName="/{}" ContentType="{}"/>"#, p.path, p.content_type))
        .collect();
    let types = format!(
        r#"<Types xmlns="{PKG}/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>{types}</Types>"#
    );
    let wrap = |r: &str| format!(r#"<Relationships xmlns="{PKG}/relationships">{r}</Relationships>"#);
    let root = wrap(&format!(r#"<Relationship Id="rId1" Type="{RELS}/officeDocument" Target="{main}"/>"#));
    let (folder, file) = main.rsplit_once('/').unwrap_or(("", main));

    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let mut add = |path: &str, xml: &str| {
        zip.start_file(path, SimpleFileOptions::default()).map_err(|e| e.to_string())?;
        let head = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
        zip.write_all(head.as_bytes()).and_then(|()| zip.write_all(xml.as_bytes())).map_err(|e| e.to_string())
    };
    add("[Content_Types].xml", &types)?;
    add("_rels/.rels", &root)?;
    add(&format!("{folder}/_rels/{file}.rels"), &wrap(rels))?;
    for p in parts {
        add(p.path, &p.xml)?;
    }
    Ok(zip.finish().map_err(|e| e.to_string())?.into_inner())
}

/// Готовим экспорт рядом с целью, чтобы заменить файл целиком даже на другом диске.
/// Если папка не разрешает создание или замену, прежний файл остаётся нетронутым.
pub fn write_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_export(path, |out| out.write_all(bytes))
}

fn write_export(path: &Path, write: impl FnOnce(&mut fs::File) -> io::Result<()>) -> io::Result<()> {
    let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut nonce = [0_u8; 12];
    rune_rand::fill_os_random(&mut nonce).map_err(|_| io::ErrorKind::Other)?;
    let temp = folder.join(format!(".tomo-lipu-{}.tmp", rune_base64::URL_SAFE_NO_PAD.encode(nonce)));
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 0);
    let mut out = options.write(true).create_new(true).open(&temp)?;
    let saved = write(&mut out).and_then(|()| out.sync_all());
    // Windows не разрешает переименовать или удалить открытый без общего доступа файл.
    drop(out);
    if let Err(failed) = saved.and_then(|()| fs::rename(&temp, path)) {
        if let Err(cleanup) = fs::remove_file(&temp)
            && cleanup.kind() != io::ErrorKind::NotFound
        {
            let detail = tr!("Couldn’t remove the temporary export {}. {}", temp.display(), cleanup);
            return Err(io::Error::new(cleanup.kind(), format!("{failed}. {detail}")));
        }
        return Err(failed);
    }
    Ok(())
}

/// Что не перенеслось при импорте: одинаковые замечания складываются в одно со счётом.
#[derive(Clone, Debug, Default)]
pub struct Losses(Vec<Loss>);

#[derive(Clone, Debug, PartialEq)]
enum Loss {
    /// Концовки для одного и нескольких и сам счёт: «1 image was left out».
    Counted(&'static str, &'static str, usize),
    Said(String),
}

impl Losses {
    pub fn add(&mut self, one: &'static str, many: &'static str, n: usize) {
        if n == 0 {
            return;
        }
        let same = self.0.iter_mut().find_map(|l| match l {
            Loss::Counted(o, _, count) if *o == one => Some(count),
            _ => None,
        });
        match same {
            Some(count) => *count += n,
            None => self.0.push(Loss::Counted(one, many, n)),
        }
    }

    /// Замечание, которое не считают.
    pub fn say(&mut self, text: String) {
        let said = Loss::Said(text);
        if !self.0.contains(&said) {
            self.0.push(said);
        }
    }

    /// Складывает замечания к разным листам одного файла: порознь у книги за год их не прочитать.
    pub fn join(&mut self, other: Self) {
        for l in other.0 {
            match l {
                Loss::Counted(one, many, n) => self.add(one, many, n),
                Loss::Said(text) => self.say(text),
            }
        }
    }

    pub fn into_notes(self) -> Vec<String> {
        let line = |l| match l {
            // По-русски слова зависели бы от числа, поэтому оно стоит после двоеточия.
            Loss::Counted(one, _, n) if is_russian() => format!("{}: {}.", t(one), crate::words::grouped(n)),
            Loss::Counted(one, _, 1) => format!("1 {one}"),
            Loss::Counted(_, many, n) => format!("{} {many}", crate::words::grouped(n)),
            Loss::Said(text) => text,
        };
        self.0.into_iter().map(line).collect()
    }
}

/// Цвет `RRGGBB` или `AARRGGBB`.
pub fn hex_color(s: &str) -> Option<u32> {
    if !matches!(s.len(), 6 | 8) || !s.is_ascii() {
        return None;
    }
    u32::from_str_radix(&s[s.len() - 6..], 16).ok()
}

pub type RelMap = HashMap<String, Rel>;

pub fn by_id(rels: Vec<Rel>) -> RelMap {
    rels.into_iter().map(|r| (r.id.clone(), r)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_replaces_the_destination_only_after_a_complete_write() {
        let dir = crate::library::tests::Temp::new("export-replace");
        fs::create_dir(&dir.0).unwrap();
        let target = dir.0.join("Budget.xlsx");
        write_file(&target, b"old").unwrap();
        let failed = write_export(&target, |out| {
            out.write_all(b"partial")?;
            assert_eq!(fs::read(&target).unwrap(), b"old");
            assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);
            Err(io::ErrorKind::WriteZero.into())
        });
        assert_eq!(failed.unwrap_err().kind(), io::ErrorKind::WriteZero);
        assert_eq!(fs::read(&target).unwrap(), b"old");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);

        write_file(&target, b"complete").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"complete");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn export_cleans_up_when_the_destination_cannot_be_replaced() {
        let dir = crate::library::tests::Temp::new("export-refused");
        let target = dir.0.join("Plan.docx");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("keep"), b"old").unwrap();
        assert!(write_file(&target, b"new").is_err());
        assert_eq!(fs::read(target.join("keep")).unwrap(), b"old");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn the_same_losses_of_many_sheets_are_told_once() {
        let mut all = Losses::default();
        for n in [1, 0, 1233] {
            let mut sheet = Losses::default();
            sheet.add("link became plain text.", "links became plain text.", n);
            sheet.add("comment was left out.", "comments were left out.", n % 2);
            sheet.say("Check that it looks right.".into());
            all.join(sheet);
        }
        assert_eq!(all.clone().into_notes(), ["1,234 links became plain text.", "2 comments were left out.", "Check that it looks right."]);
        let ru = crate::lang::in_russian(|| all.into_notes());
        assert_eq!(ru[..2], ["Ссылки стали обычным текстом: 1\u{A0}234.", "Не перенеслись комментарии: 2."]);
    }

    #[test]
    fn xml_becomes_a_tree_without_prefixes() {
        let n = parse("<?xml version='1.0'?><w:a x:id='1 &amp; 2'><w:t>A &lt;b&gt; &#x44F;</w:t><b val=\"0\"/><i/></w:a>").unwrap();
        assert_eq!((n.name.as_str(), n.attr("id")), ("a", Some("1 & 2")));
        assert_eq!(n.child("t").unwrap().text(), "A <b> я");
        assert_eq!((n.flag("b"), n.flag("i"), n.flag("u")), (Some(false), Some(true), None));
    }

    #[test]
    fn skipped_elements_are_not_stored_but_can_be_counted() {
        let mut inside = 0;
        let n = parse_skipping("<a><b><c/><c>x</c></b><d/></a>", &mut |n, deep| {
            inside += usize::from(deep && n.name == "c");
            n.name == "b"
        });
        assert_eq!(n.unwrap().nodes().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["d"]);
        assert_eq!(inside, 2);
    }

    #[test]
    fn untouched_xml_stays_as_it_was() {
        let xml = "<?xml version='1.0'?><w:a w:x = '1'  y=\"&lt;\"><w:b/><w:c>я</w:c> </w:a>";
        let n = parse(xml).unwrap();
        let (b, c) = (n.child("b").unwrap(), n.child("c").unwrap());
        assert_eq!((&xml[b.range.clone()], &xml[c.range.clone()], &xml[c.inner.clone()]), ("<w:b/>", "<w:c>я</w:c>", "я"));
        let mut e = Splices::default();
        append(xml, b, "<n/>", &mut e);
        append(xml, c, "!", &mut e);
        e.insert(c.range.end, "1");
        e.insert(c.range.end, "2");
        assert_eq!(e.apply(xml).unwrap(), "<?xml version='1.0'?><w:a w:x = '1'  y=\"&lt;\"><w:b><n/></w:b><w:c>я!</w:c>12 </w:a>");
        assert_eq!(retag("<w:a w:x = '1'  y=\"&lt;\">", &[("w:x", Some("<2")), ("z", None)]), "<w:a y=\"&lt;\" w:x=\"&lt;2\">");
        assert_eq!(retag("<c r=\"A1\"/>", &[("r", None), ("s", Some("3"))]), "<c s=\"3\"/>");
    }

    #[test]
    fn a_rebuilt_package_keeps_what_it_does_not_know() {
        let part = |path, xml: &str| Part { path, content_type: "t", xml: xml.into() };
        let bytes = build(&[part("a/one.xml", "<a/>"), part("a/two.xml", "<b/>"), part("a/three.xml", "<c/>")], "").unwrap();
        let changes = [("a/one.xml", Some("<z/>")), ("a/two.xml", None), ("a/new.xml", Some("<n/>"))];
        let changes = changes.map(|(p, t)| (p.to_owned(), t.map(str::to_owned))).into();
        let mut p = Package::open(Package::open(bytes).unwrap().rebuild(changes).unwrap()).unwrap();
        let names: Vec<_> = ["a/one.xml", "a/two.xml", "a/three.xml", "a/new.xml"]
            .map(|path| p.part(path).unwrap().map(|n| n.name).unwrap_or_default())
            .into();
        assert_eq!(names, ["z", "", "c", "n"]);
    }

    #[test]
    fn hostile_input_is_an_error_not_a_crash() {
        let deep = "<a>".repeat(100_000);
        for bad in ["", "text", "<a>", "<a></b>", "</a>", "<a b></a>", &deep] {
            assert!(parse(bad).is_err(), "{:.20}", bad);
        }
        assert!(Package::open(b"not a zip".to_vec()).is_err());
        assert!(Package::open(vec![0xD0, 0xCF, 0x11, 0xE0, 0]).err().unwrap().contains("password"));
    }

    #[test]
    fn a_built_package_opens_again() {
        let part = Part { path: "xl/workbook.xml", content_type: "t", xml: format!("<w>{}</w>", esc("a<&\u{1}\"я")) };
        let rel = r#"<Relationship Id="r1" Type="x/y/worksheet" Target="../a/b.xml"/>"#;
        let mut p = Package::open(build(&[part], rel).unwrap()).unwrap();
        let main = p.main().unwrap();
        assert_eq!(main, "xl/workbook.xml");
        assert_eq!(p.part(&main).unwrap().unwrap().text(), "a<&\"я");
        let r = &p.rels(&main).unwrap()[0];
        assert_eq!((r.kind.as_str(), r.target.as_str()), ("worksheet", "a/b.xml"));
        assert!(p.part("missing.xml").unwrap().is_none());
    }
}
