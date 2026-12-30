//! Документ в Google Docs: чтение, слияние с чужими правками и запись только изменённого.
//!
//! Документ это последовательность слов, концов абзацев, таблиц и особых элементов. Картинки,
//! сноски и сложные таблицы видны как метки: удалить или переставить их отсюда нельзя.

use std::ops::Range;

use rune::rune_json::{Value as Json, json};
use rune::{Block, Mark, MarkRange, TextEdit};
use shelf::diff::align;
use shelf::google::{Api, ApiError, Cloud, Edits, Opened, Pulled, Side, Tab, escape};
use shelf::tr;

use crate::draft::Draft;
use crate::face::{self, Align, Face};
use crate::table::{self, Cell, Table, Tables};
use crate::text::{Styles, Text, block_name, parse_block};

#[path = "docs_tables.rs"]
mod grids;

/// Перенос строки внутри абзаца.
const SOFT: &str = "\u{B}";
const MONO: &str = "Roboto Mono";
const MONO_FONTS: [&str; 9] = [
    MONO,
    "Courier New",
    "Consolas",
    "Source Code Pro",
    "Inconsolata",
    "Ubuntu Mono",
    "Space Mono",
    "JetBrains Mono",
    "Fira Code",
];
/// Так Google сам красит ссылки.
const LINK_COLOR: &str = "#1155cc";

#[derive(Clone, Debug, Default, PartialEq)]
struct Look {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    code: bool,
    link: Option<String>,
    color: Option<String>,
    font: Option<String>,
    size: Option<u16>,
    /// Только у конца абзаца.
    align: Align,
}

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    /// Слово или отдельный знак.
    Word(String),
    End(Block),
    Table(Box<Table>),
    /// Элемент внутри абзаца: картинка, сноска, формула.
    Object(Item),
    /// Элемент между абзацами: таблица, оглавление, разрыв раздела.
    Lock(Item),
}

#[derive(Clone, Debug, PartialEq)]
struct Item {
    id: String,
    label: String,
    /// Сколько индексов элемент занимает у Google.
    len: usize,
}

#[derive(Clone, Debug, PartialEq)]
struct Unit {
    kind: Kind,
    look: Look,
}

impl Unit {
    fn new(kind: Kind) -> Self {
        Self { kind, look: Look::default() }
    }

    fn len(&self) -> usize {
        match &self.kind {
            Kind::Word(s) => s.encode_utf16().count(),
            Kind::End(_) => 1,
            Kind::Table(t) => grids::len(t),
            Kind::Object(i) | Kind::Lock(i) => i.len,
        }
    }

    fn is_end(&self) -> bool {
        matches!(self.kind, Kind::End(_))
    }

    fn is_lock(&self) -> bool {
        matches!(self.kind, Kind::Lock(_))
    }

    fn is_table(&self) -> bool {
        matches!(self.kind, Kind::Table(_))
    }

    fn is_pinned(&self) -> bool {
        matches!(self.kind, Kind::Object(_) | Kind::Lock(_))
    }
}

/// Одна ли это часть. Стиль абзаца, подпись и размер могли измениться у той же самой.
fn same(a: &Unit, b: &Unit) -> bool {
    match (&a.kind, &b.kind) {
        (Kind::Word(a), Kind::Word(b)) => a == b,
        (Kind::End(_), Kind::End(_)) | (Kind::Table(_), Kind::Table(_)) => true,
        (Kind::Object(a), Kind::Object(b)) | (Kind::Lock(a), Kind::Lock(b)) => a.id == b.id,
        _ => false,
    }
}

/// Вкладка документа, какой её видели в Google.
#[derive(Clone, Debug, PartialEq)]
pub struct Paper {
    revision: String,
    /// Индекс первой части: перед ней Google держит разрыв раздела.
    start: usize,
    styles: Styles,
    units: Vec<Unit>,
}

// --- Части текста -------------------------------------------------------------------------------

/// Делит текст на слова и отдельные знаки. Составные эмодзи и буквы с диакритикой не режет.
fn words(s: &str) -> Vec<&str> {
    let glued = |c: char| matches!(c as u32, 0x300..=0x36F | 0x200D | 0x20E3 | 0xFE00..=0xFE0F | 0x1F3FB..=0x1F3FF | 0xE0020..=0xE007F);
    let flag = |c: char| matches!(c as u32, 0x1F1E6..=0x1F1FF);
    let mut out = Vec::new();
    let mut start = 0;
    let mut last: Option<char> = None;
    let mut flags = 0;
    for (i, c) in s.char_indices() {
        let joined = last.is_some_and(|l| {
            glued(c) && l != '\u{B}'
                || l == '\u{200D}'
                || l.is_alphanumeric() && c.is_alphanumeric()
                || flag(l) && flag(c) && flags % 2 == 1
        });
        if !joined && i > start {
            out.push(&s[start..i]);
            start = i;
        }
        flags = if flag(c) { flags + 1 } else { 0 };
        last = Some(c);
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// Приводит части к одному виду: границы слов не зависят от того, как Google нарезал текст.
fn tidy(units: Vec<Unit>) -> Vec<Unit> {
    let mut out: Vec<Unit> = Vec::with_capacity(units.len());
    let mut run = String::new();
    let mut look = Look::default();
    let flush = |run: &mut String, look: &Look, out: &mut Vec<Unit>| {
        for w in words(run) {
            // У переноса строки оформления не видно.
            let look = if w == SOFT { Look::default() } else { look.clone() };
            out.push(Unit { kind: Kind::Word(w.to_owned()), look });
        }
        run.clear();
    };
    for mut u in units {
        if u.look.link.is_some() {
            u.look.underline = false;
            u.look.color.take_if(|c| c == LINK_COLOR);
        }
        match u.kind {
            Kind::Word(w) => {
                if u.look != look {
                    flush(&mut run, &look, &mut out);
                    look = u.look;
                }
                run += &w;
            }
            kind => {
                flush(&mut run, &look, &mut out);
                out.push(Unit { kind, look: u.look });
            }
        }
    }
    flush(&mut run, &look, &mut out);
    // Метка внутри блока кода стала бы обычным текстом, поэтому такой абзац кодом не бывает.
    let mut labelled = false;
    for u in &mut out {
        match &mut u.kind {
            Kind::Object(_) => labelled = true,
            Kind::End(b) if std::mem::take(&mut labelled) && *b == Block::Code => *b = Block::Paragraph,
            _ => {}
        }
    }
    // В блоке кода оформления нет.
    let mut code = false;
    for u in out.iter_mut().rev() {
        match u.kind {
            Kind::End(b) => {
                code = b == Block::Code;
                if code {
                    u.look.align = Align::Start;
                }
            }
            Kind::Lock(_) | Kind::Table(_) => code = false,
            _ if code => u.look = Look::default(),
            _ => {}
        }
    }
    out
}

const OBJECT: &str = "object:";
const LOCK: &str = "lock:";

fn of_text(body: &Text) -> Vec<Unit> {
    of_edit(&body.edit, Some(&body.tables))
}

/// Именованные стили в Google принадлежат файлу. При загрузке местного документа переносим
/// отличающийся шрифт абзаца как явное оформление, а не меняем общий стиль в Google.
fn rebase(units: &mut [Unit], source: &Styles, target: &Styles) {
    let mut block = Block::Paragraph;
    for u in units.iter_mut().rev() {
        match &mut u.kind {
            Kind::End(b) => block = *b,
            Kind::Word(w) if w != SOFT && block != Block::Code => {
                let (a, b) = (source.of(block), target.of(block));
                let l = &mut u.look;
                if !l.code && l.font.is_none() && a.font != b.font {
                    l.font = Some(a.font.clone());
                }
                if l.size.is_none() && a.size != b.size {
                    l.size = Some(a.size);
                }
                l.font.take_if(|f| f.eq_ignore_ascii_case(&b.font));
                l.size.take_if(|s| *s == b.size);
            }
            Kind::Table(t) => {
                for c in t.cells_mut() {
                    let mut inner = of_edit(&c.edit, None);
                    rebase(&mut inner, source, target);
                    c.edit = to_text(&inner, target).edit;
                }
            }
            _ => {}
        }
    }
}

fn of_edit(edit: &TextEdit, tables: Option<&Tables>) -> Vec<Unit> {
    let text = &edit.text;
    let marks = edit.marks();
    let mut cuts: Vec<usize> = marks.iter().flat_map(|m| [m.start, m.end]).collect();
    cuts.extend(text.match_indices('\n').flat_map(|(i, _)| [i, i + 1]));
    cuts.extend([0, text.len()]);
    cuts.sort_unstable();
    cuts.dedup();
    let blocks = edit.blocks();
    let soft = edit.soft_breaks();
    let mut alignment = vec![Align::Start; blocks.len()];
    for p in face::paragraphs(edit) {
        alignment[p.lines].fill(p.align);
    }
    let end =
        |line: usize| Unit { kind: Kind::End(blocks[line]), look: Look { align: alignment[line], ..Look::default() } };
    let mut out: Vec<Unit> = Vec::new();
    let mut line = 0;
    // Метка таблицы занимает строку одна: её перевод строки у Google не существует.
    let mut after_lock = false;
    let (mut next, mut active): (usize, Vec<&MarkRange>) = (0, Vec::new());
    let mut order: Vec<&MarkRange> = marks.iter().collect();
    order.sort_by_key(|m| m.start);
    for w in cuts.windows(2) {
        let (a, b) = (w[0], w[1]);
        while next < order.len() && order[next].start <= a {
            active.push(order[next]);
            next += 1;
        }
        active.retain(|m| m.end > a);
        let part = &text[a..b];
        if part == "\n" {
            line += 1;
            if !std::mem::take(&mut after_lock) {
                out.push(if soft.contains(&(line as u32)) {
                    Unit::new(Kind::Word(SOFT.into()))
                } else {
                    end(line - 1)
                });
            }
            continue;
        }
        after_lock = false;
        if let Some(m) = active.iter().find(|m| m.mark.pill_id().is_some()) {
            // Метка без границ внутри: её режут только чужие пометки.
            if m.start != a {
                continue;
            }
            if let Some(id) = table::id_of(&m.mark) {
                if let Some(t) = tables.and_then(|all| all.get(id)) {
                    out.push(Unit::new(Kind::Table(Box::new(t.clone()))));
                    after_lock = true;
                }
                continue;
            }
            let id = m.mark.pill_id().unwrap_or_default();
            let id = id.rsplit_once('#').map_or(id, |(id, _)| id);
            let item = |id: &str| Item { id: id.to_owned(), label: text[m.start..m.end].to_owned(), len: 0 };
            if let Some(id) = id.strip_prefix(LOCK) {
                if out.last().is_some_and(|u| !u.is_end()) {
                    out.push(Unit::new(Kind::End(Block::Paragraph)));
                }
                out.push(Unit::new(Kind::Lock(item(id))));
                after_lock = true;
            } else {
                out.push(Unit::new(Kind::Object(item(id.strip_prefix(OBJECT).unwrap_or(id)))));
            }
            continue;
        }
        let mut look = Look::default();
        for m in &active {
            match &m.mark {
                Mark::Bold => look.bold = true,
                Mark::Italic => look.italic = true,
                Mark::Underline => look.underline = true,
                Mark::Strike => look.strike = true,
                Mark::Code => look.code = true,
                Mark::Link(url) => look.link = Some(url.clone()),
                Mark::Color(_) => {
                    if let Some(f) = Face::of_mark(&m.mark) {
                        look.color = f.color.map(|c| format!("#{c:06x}"));
                        look.font = f.font;
                        look.size = f.size;
                    }
                }
                _ => {}
            }
        }
        out.push(Unit { kind: Kind::Word(part.to_owned()), look });
    }
    if !after_lock {
        out.push(end(line));
    } else {
        out.push(Unit::new(Kind::End(Block::Paragraph)));
    }
    tidy(out)
}

fn to_text(units: &[Unit], styles: &Styles) -> Text {
    let mut draft = Draft { styles: styles.clone(), ..Draft::default() };
    let mut pieces = Vec::new();
    let mut pills = 0;
    for u in units {
        let l = &u.look;
        match &u.kind {
            Kind::Word(w) if w == SOFT => pieces.push(("\n".into(), Vec::new())),
            Kind::Word(w) => {
                let flags = [
                    (l.bold, Mark::Bold),
                    (l.italic, Mark::Italic),
                    (l.underline, Mark::Underline),
                    (l.strike, Mark::Strike),
                    (l.code, Mark::Code),
                ];
                let mut found: Vec<Mark> = flags.into_iter().filter(|(on, _)| *on).map(|(_, m)| m).collect();
                found.extend(l.link.clone().map(Mark::Link));
                found.extend(
                    Face {
                        color: l.color.as_deref().and_then(|c| shelf::ooxml::hex_color(c.trim_start_matches('#'))),
                        font: l.font.clone(),
                        size: l.size,
                        align: Align::Start,
                    }
                    .mark(),
                );
                pieces.push((w.clone(), found));
            }
            Kind::Object(item) | Kind::Lock(item) => {
                pills += 1;
                let prefix = if u.is_lock() { LOCK } else { OBJECT };
                pieces.push((item.label.clone(), vec![Mark::Pill(format!("{prefix}{}#{pills}", item.id))]));
                if u.is_lock() {
                    draft.push(Block::Paragraph, Face::default(), std::mem::take(&mut pieces));
                }
            }
            Kind::Table(t) => draft.table((**t).clone()),
            Kind::End(block) => {
                draft.push(*block, Face { align: l.align, ..Face::default() }, std::mem::take(&mut pieces))
            }
        }
    }
    draft.body()
}

/// Ставит новые части в документ. Курсор остаётся у того же места в тексте.
fn put(body: &mut Text, units: &[Unit], styles: &Styles) {
    let old = &body.edit;
    let mut new = to_text(units, styles);
    let (a, b) = (old.text.as_str(), new.edit.text.as_str());
    let head: usize = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).map(|(c, _)| c.len_utf8()).sum();
    let rest = a.len().min(b.len()) - head;
    let tail: usize = a.chars().rev().zip(b.chars().rev()).take_while(|(x, y)| x == y).map(|(c, _)| c.len_utf8()).sum();
    let tail = tail.min(rest);
    let (from, to) = (a.len(), b.len());
    let place = |at: usize| {
        if at <= head {
            at
        } else if at >= from - tail {
            at + to - from
        } else {
            head
        }
    };
    let (start, end) = old.range();
    new.edit.set_selection(place(start), place(end));
    *body = new;
}

// --- Ответ Google -------------------------------------------------------------------------------

fn at<'a>(v: &'a Json, path: &str) -> Option<&'a Json> {
    path.split('.').try_fold(v, |v, key| v.get(key))
}

fn list<'a>(v: &'a Json, path: &str) -> impl Iterator<Item = &'a Json> {
    at(v, path).and_then(Json::as_array).into_iter().flatten()
}

fn int(v: &Json, path: &str) -> usize {
    at(v, path).and_then(Json::as_f64).unwrap_or(0.0) as usize
}

fn string(v: &Json, path: &str) -> String {
    at(v, path).and_then(Json::as_str).unwrap_or_default().to_owned()
}

fn font_size(style: &Json) -> Option<u16> {
    at(style, "fontSize.magnitude").and_then(Json::as_f64).map(|n| (n * 2.0).round() as u16).filter(|n| *n > 0)
}

fn font_name(style: &Json) -> Option<String> {
    at(style, "weightedFontFamily.fontFamily")
        .and_then(Json::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
}

fn read_look(style: &Json) -> Look {
    let on = |key: &str| at(style, key).and_then(Json::as_bool).unwrap_or(false);
    let color = at(style, "foregroundColor.color.rgbColor").map(|rgb| {
        let part =
            |key: &str| (rgb.get(key).and_then(Json::as_f64).unwrap_or(0.0).clamp(0.0, 1.0) * 255.0).round() as u8;
        format!("#{:02x}{:02x}{:02x}", part("red"), part("green"), part("blue"))
    });
    Look {
        bold: on("bold"),
        italic: on("italic"),
        underline: on("underline"),
        strike: on("strikethrough"),
        font: font_name(style),
        size: font_size(style),
        code: false,
        align: Align::Start,
        // Ссылки на заголовки и закладки того же документа здесь остаются обычным текстом.
        link: at(style, "link.url").and_then(Json::as_str).map(str::to_owned),
        color,
    }
}

/// Элемент абзаца, который не текст. Подпись должна объяснять, что на этом месте.
fn read_object(kind: &str, v: &Json) -> (String, String) {
    let named = |id: &str, label: String, spare: &str| {
        let label = label.replace(['\n', '\u{B}'], " ");
        let label = label.trim();
        (format!("{kind}:{}", string(v, id)), if label.is_empty() { spare.to_owned() } else { label.to_owned() })
    };
    match kind {
        "inlineObjectElement" => named("inlineObjectId", String::new(), tr!("Image")),
        "footnoteReference" => named("footnoteId", tr!("Footnote {}", string(v, "footnoteNumber")), tr!("Footnote")),
        "horizontalRule" => named("", String::new(), tr!("Horizontal line")),
        "pageBreak" => named("", String::new(), tr!("Page break")),
        "columnBreak" => named("", String::new(), tr!("Column break")),
        "equation" => named("", String::new(), tr!("Equation")),
        "autoText" => named("type", String::new(), tr!("Page number")),
        "person" => named("personId", string(v, "personProperties.name"), tr!("Person")),
        "richLink" => named("richLinkId", string(v, "richLinkProperties.title"), tr!("Link")),
        "dateElement" => named("dateId", string(v, "dateElementProperties.displayText"), tr!("Date")),
        _ => named("", String::new(), tr!("Item")),
    }
}

fn read_block(p: &Json, lists: Option<&Json>, empty: bool) -> Block {
    if let Some(bullet) = p.get("bullet") {
        let level = int(bullet, "nestingLevel");
        let levels =
            lists.and_then(|l| at(l.get(&string(bullet, "listId"))?, "listProperties.nestingLevels")?.as_array());
        let glyph = levels.and_then(|l| l.get(level)?.get("glyphType")?.as_str());
        let numbered = glyph.is_some_and(|g| !matches!(g, "NONE" | "GLYPH_TYPE_UNSPECIFIED"));
        let level = level.min(u8::MAX.into()) as u8;
        return if numbered { Block::Numbered(level) } else { Block::Bullet(level) }.normalize();
    }
    let border =
        |side: &str| at(p, &format!("paragraphStyle.{side}.width.magnitude")).and_then(Json::as_f64) > Some(0.0);
    match string(p, "paragraphStyle.namedStyleType").as_str() {
        "TITLE" => Block::Heading(1),
        "HEADING_1" => Block::Heading(2),
        "HEADING_2" | "SUBTITLE" => Block::Heading(3),
        "HEADING_3" => Block::Heading(4),
        "HEADING_4" => Block::Heading(5),
        "HEADING_5" | "HEADING_6" => Block::Heading(6),
        _ if at(p, "paragraphStyle.shading.backgroundColor.color.rgbColor").is_some() => Block::Code,
        _ if empty && border("borderBottom") => Block::Rule,
        _ if border("borderLeft") => Block::Quote,
        _ => Block::Paragraph,
    }
}

fn read_paragraph(p: &Json, lists: Option<&Json>, styles: &Styles, units: &mut Vec<Unit>) {
    let from = units.len();
    for e in list(p, "elements") {
        let len = int(e, "endIndex").saturating_sub(int(e, "startIndex"));
        if let Some(run) = e.get("textRun") {
            let content = string(run, "content");
            let content = content.strip_suffix('\n').unwrap_or(&content);
            if content.is_empty() {
                continue;
            }
            // Предложенную правку принимают или отклоняют в Google: здесь её не трогаем.
            let suggested = ["suggestedInsertionIds", "suggestedDeletionIds"];
            if let Some(ids) = suggested.iter().find_map(|k| run.get(k)) {
                let id = format!("suggestion:{ids}").replace('#', "");
                let label = tr!("Suggestion: {}", content.replace(['\n', '\u{B}'], " "));
                let len = content.encode_utf16().count();
                units.push(Unit::new(Kind::Object(Item { id, label, len })));
                continue;
            }
            let empty = Json::Null;
            let look = read_look(run.get("textStyle").unwrap_or(&empty));
            units.push(Unit { kind: Kind::Word(content.to_owned()), look });
        } else if let Some((kind, v)) =
            e.as_object().unwrap_or_default().iter().find(|(k, _)| k != "startIndex" && k != "endIndex")
        {
            let (id, label) = read_object(kind, v);
            units.push(Unit::new(Kind::Object(Item { id: id.replace('#', ""), label, len })));
        }
    }
    let block = read_block(p, lists, units.len() == from);

    let base = styles.of(block);
    for u in &mut units[from..] {
        let l = &mut u.look;
        l.font.take_if(|f| f.eq_ignore_ascii_case(&base.font));
        l.size.take_if(|s| *s == base.size);
        l.code = l.font.as_deref().is_some_and(|f| MONO_FONTS.contains(&f));
        l.font.take_if(|f| f == MONO);
    }
    let align = match string(p, "paragraphStyle.alignment").as_str() {
        "CENTER" => Align::Center,
        "END" => Align::End,
        "JUSTIFIED" => Align::Justify,
        _ => Align::Start,
    };
    units.push(Unit { kind: Kind::End(block), look: Look { align, ..Look::default() } });
}

fn read_tab(tab: &Json, revision: &str) -> Paper {
    let mut styles = Styles::default();
    for s in list(tab, "documentTab.namedStyles.styles") {
        let block = match string(s, "namedStyleType").as_str() {
            "NORMAL_TEXT" => Block::Paragraph,
            "TITLE" => Block::Heading(1),
            name => {
                let Some(level) =
                    name.strip_prefix("HEADING_").and_then(|l| l.parse::<u8>().ok()).filter(|l| (1..=5).contains(l))
                else {
                    continue;
                };
                Block::Heading(level + 1)
            }
        };
        if let Some(t) = s.get("textStyle") {
            styles.set(block, font_name(t), font_size(t));
            if block == Block::Paragraph {
                styles.set(Block::Quote, font_name(t), font_size(t));
            }
        }
    }
    let lists = at(tab, "documentTab.lists");
    let mut units = Vec::new();
    let mut start = 1;
    for (n, element) in list(tab, "documentTab.body.content").enumerate() {
        let len = int(element, "endIndex").saturating_sub(int(element, "startIndex"));
        let Some(p) = element.get("paragraph") else {
            if n == 0 && element.get("sectionBreak").is_some() {
                start = int(element, "endIndex");
                continue;
            }
            let (id, label) = if let Some(t) = element.get("table") {
                if let Some(table) = grids::read(t, len, lists, &styles) {
                    units.push(Unit::new(Kind::Table(Box::new(table))));
                    continue;
                }
                ("table", tr!("Table {} × {}", int(t, "rows"), int(t, "columns")))
            } else if element.get("tableOfContents").is_some() {
                ("contents", tr!("Table of contents").into())
            } else if element.get("sectionBreak").is_some() {
                ("section", tr!("Section break").into())
            } else {
                ("other", tr!("Item").into())
            };
            units.push(Unit::new(Kind::Lock(Item { id: id.into(), label, len })));
            continue;
        };
        read_paragraph(p, lists, &styles, &mut units);
    }
    // У заключительного пустого абзаца нет знака для выравнивания в TextEdit.
    if let Some((last, before)) = units.split_last_mut()
        && last.is_end()
        && before.last().is_none_or(|u| u.is_end() || u.is_lock() || u.is_table())
    {
        last.look.align = Align::Start;
    }
    Paper { revision: revision.to_owned(), start, styles, units: tidy(units) }
}

/// Все вкладки, включая вложенные.
fn tabs<'a>(v: &'a Json, key: &str, out: &mut Vec<&'a Json>) {
    for t in list(v, key) {
        out.push(t);
        tabs(t, "childTabs", out);
    }
}

fn fetch(api: &Api, file: &str) -> Result<Json, ApiError> {
    // В content нужны и незнакомые элементы: метки сохраняют их длину в UTF-16.
    // lists — словарь по произвольным идентификаторам, а не массив List.
    const TAB: &str = "tabProperties(tabId,title),documentTab(body.content,lists,\
                       namedStyles.styles(namedStyleType,textStyle(weightedFontFamily.fontFamily,fontSize.magnitude)))";
    // В интерфейсе Docs три уровня. Рекурсивной маски нет: оставляем последнюю
    // ветку childTabs целиком, чтобы не потерять более глубокие вкладки из API.
    let mask = format!("title,revisionId,tabs({TAB},childTabs({TAB},childTabs({TAB},childTabs)))");
    // Индексы для правок верны только в виде с предложениями внутри текста.
    let query = "includeTabsContent=true&suggestionsViewMode=SUGGESTIONS_INLINE";
    api.get(&format!("{}/v1/documents/{}?{query}&fields={}", api.hosts.docs, escape(file), escape(&mask)))
}

// --- Слияние ------------------------------------------------------------------------------------

fn pairs(a: &[Unit], b: &[Unit]) -> Vec<Option<usize>> {
    // Последний конец абзаца есть всегда, и у Google его нельзя удалить.
    match (a.split_last(), b.split_last()) {
        (Some((x, a)), Some((y, b))) if x.is_end() && y.is_end() => {
            let mut out = align(a, b, same, |u| !matches!(u.kind, Kind::Word(_)));
            out.push(Some(b.len()));
            out
        }
        _ => align(a, b, same, |u| !matches!(u.kind, Kind::Word(_))),
    }
}

/// Перед таблицей всегда стоит конец абзаца, и документ им же заканчивается.
fn settle(units: Vec<Unit>) -> Vec<Unit> {
    let mut out: Vec<Unit> = Vec::with_capacity(units.len() + 1);
    for u in units {
        if (u.is_lock() || u.is_table()) && out.last().is_none_or(|p| !p.is_end()) {
            out.push(Unit::new(Kind::End(Block::Paragraph)));
        }
        out.push(u);
    }
    if out.last().is_none_or(|u| !u.is_end()) {
        out.push(Unit::new(Kind::End(Block::Paragraph)));
    }
    tidy(out)
}

fn pick<T: PartialEq + Clone>(base: &T, ours: &T, theirs: &T) -> T {
    if ours == base { theirs.clone() } else { ours.clone() }
}

fn merge_unit(base: &Unit, ours: &Unit, theirs: &Unit) -> Unit {
    let (b, o, t) = (&base.look, &ours.look, &theirs.look);
    let look = Look {
        bold: pick(&b.bold, &o.bold, &t.bold),
        italic: pick(&b.italic, &o.italic, &t.italic),
        underline: pick(&b.underline, &o.underline, &t.underline),
        strike: pick(&b.strike, &o.strike, &t.strike),
        code: pick(&b.code, &o.code, &t.code),
        link: pick(&b.link, &o.link, &t.link),
        color: pick(&b.color, &o.color, &t.color),
        font: pick(&b.font, &o.font, &t.font),
        size: pick(&b.size, &o.size, &t.size),
        align: pick(&b.align, &o.align, &t.align),
    };
    let kind = match (&base.kind, &ours.kind) {
        (Kind::End(b), Kind::End(o)) if b != o => ours.kind.clone(),
        _ => theirs.kind.clone(),
    };
    Unit { kind, look }
}

/// Для каждого промежутка между частями `base` то, что в него вставили.
fn inserted(base: &[Unit], new: &[Unit], pairs: &[Option<usize>]) -> Vec<Range<usize>> {
    let mut out = vec![0..0; base.len() + 1];
    let (mut gap, mut from) = (0, 0);
    for (i, j) in pairs.iter().enumerate().filter_map(|(i, j)| Some((i, (*j)?))) {
        out[gap] = from..j;
        (gap, from) = (i + 1, j + 1);
    }
    out[gap] = from..new.len();
    out
}

/// Сводит правки обеих сторон. Если одно место переписали оба, остаются оба варианта: текст
/// важнее аккуратности, лишнее человек удалит сам.
fn merge(base: &[Unit], ours: &[Unit], theirs: &[Unit], side: Option<Side>) -> Result<Vec<Unit>, Vec<String>> {
    let (l, r) = (pairs(base, ours), pairs(base, theirs));
    let (li, ri) = (inserted(base, ours, &l), inserted(base, theirs, &r));
    let mut out = Vec::with_capacity(theirs.len());
    for i in 0..=base.len() {
        let (mine, other) = (&ours[li[i].clone()], &theirs[ri[i].clone()]);
        // Одинаковая вставка с обеих сторон это наша же правка, ответ на которую потерялся.
        if mine.len() == other.len() && mine.iter().zip(other).all(|(a, b)| a == b || grids::shell(a, b)) {
            out.extend_from_slice(mine);
        } else {
            out.extend_from_slice(other);
            out.extend_from_slice(mine);
        }
        let Some(b) = base.get(i) else { break };
        let (mine, other) = (l[i].map(|j| &ours[j]), r[i].map(|j| &theirs[j]));
        if let Kind::Table(t) = &b.kind {
            out.extend(grids::combine(t, mine, other, side)?);
        } else if let (Some(x), Some(y)) = (mine, other) {
            out.push(merge_unit(b, x, y));
        }
    }
    Ok(settle(out))
}

/// Приводит здешнюю версию к тому, что примет Google: возвращает на место особые элементы, которые
/// удалили здесь, убирает их копии и знаки, которые Google не хранит.
fn repair(base: &[Unit], new: &[Unit]) -> Vec<Unit> {
    let found = pairs(base, new);
    let gaps = inserted(base, new, &found);
    let mut out: Vec<Unit> = Vec::with_capacity(new.len());
    let mut from = 0;
    for i in 0..=base.len() {
        for u in new[gaps[i].clone()].iter().filter(|u| !u.is_pinned()) {
            let mut u = u.clone();
            if let Kind::Word(w) = &mut u.kind {
                w.retain(|c| !is_refused(c));
            }
            out.push(u);
        }
        let (Some(b), Some(pair)) = (base.get(i), found.get(i)) else { break };
        match pair {
            None if !b.is_pinned() => continue,
            None => {
                // В блоке кода метка превращается в простой текст: на его место и вернётся.
                let label = if let Kind::Object(item) = &b.kind { words(&item.label) } else { Vec::new() };
                let is = |w: &[Unit]| w.iter().zip(&label).all(|(u, l)| matches!(&u.kind, Kind::Word(w) if w == l));
                let text = (!label.is_empty()).then(|| out[from..].windows(label.len()).position(is)).flatten();
                match text {
                    Some(n) => drop(out.splice(from + n..from + n + label.len(), [b.clone()])),
                    None => out.push(b.clone()),
                }
                // Следующую метку ищем после этой, но текст перед ней мог остаться с того же промежутка.
                from = text.map_or(from, |n| from + n + 1);
                continue;
            }
            Some(_) if b.is_pinned() => out.push(b.clone()),
            Some(j) => out.push(new[*j].clone()),
        }
        from = out.len();
    }
    for u in &mut out {
        if let Kind::Table(t) = &mut u.kind {
            grids::clean(t);
        }
    }
    settle(out)
}

// --- Запросы ------------------------------------------------------------------------------------

/// Google выбрасывает эти знаки из вставленного текста, и дальше все индексы разошлись бы.
fn is_refused(c: char) -> bool {
    matches!(c as u32, 0..=8 | 0xC..=0x1F | 0xE000..=0xF8FF)
}

/// Пары частей для запросов. Особые элементы стоят в обеих версиях в одном порядке, поэтому ищем
/// совпадения между ними по кускам. Концы абзацев перед таблицами совпадают обязательно: их не удалить.
fn strict_pairs(base: &[Unit], new: &[Unit]) -> Vec<Option<usize>> {
    let mut out = Vec::with_capacity(base.len());
    let stop = |u: &Unit| u.is_pinned() || u.is_table();
    let (mut i, mut j) = (0, 0);
    loop {
        let a = base[i..].iter().position(stop).map_or(base.len(), |n| i + n);
        let b = new[j..].iter().position(stop).map_or(new.len(), |n| j + n);
        out.extend(pairs(&base[i..a], &new[j..b]).into_iter().map(|p| p.map(|p| p + j)));
        if a == base.len() || b == new.len() {
            out.resize(base.len(), None);
            return out;
        }
        out.push(Some(b));
        (i, j) = (a + 1, b + 1);
    }
}

fn positions(units: &[Unit], start: usize) -> Vec<usize> {
    let mut at = start;
    let mut out: Vec<usize> = units
        .iter()
        .map(|u| {
            at += u.len();
            at - u.len()
        })
        .collect();
    out.push(at);
    out
}

fn rgb(hex: &str) -> Option<Json> {
    let c = u32::from_str_radix(hex.trim_start_matches('#'), 16).ok()?;
    let part = |shift: u32| f64::from(c >> shift & 0xFF) / 255.0;
    Some(json!({ "color": { "rgbColor": { "red": part(16), "green": part(8), "blue": part(0) } } }))
}

const BLOCK_FIELDS: &str = "namedStyleType,borderLeft,borderBottom,shading,indentStart,indentFirstLine";

fn block_style(b: Block) -> Json {
    let name = match b {
        Block::Heading(1) => "TITLE".to_owned(),
        Block::Heading(l) => format!("HEADING_{}", l - 1),
        _ => "NORMAL_TEXT".into(),
    };
    let mut out = vec![("namedStyleType".to_owned(), Json::from(name))];
    let pt = |n: i64| json!({ "magnitude": n, "unit": "PT" });
    let border = |color: &str, width: i64, padding: i64| json!({ "color": rgb(color), "width": pt(width), "padding": pt(padding), "dashStyle": "SOLID" });
    match b {
        Block::Quote => {
            out.push(("borderLeft".into(), border("#9cc4f2", 3, 12)));
            out.push(("indentStart".into(), pt(18)));
            out.push(("indentFirstLine".into(), pt(18)));
        }
        Block::Rule => out.push(("borderBottom".into(), border("#c4c7cc", 1, 1))),
        Block::Code => out.push(("shading".into(), json!({ "backgroundColor": rgb("#f1f6fc") }))),
        _ => {}
    }
    Json::Object(out)
}

/// Поля маски и их значения. Поле без значения Google сбрасывает.
type Fields = Vec<(&'static str, Option<Json>)>;

/// Чем оформление отличается от прежнего. `again` повторяет и то, что должно было остаться:
/// смена стиля абзаца могла его сбросить. Ссылка идёт отдельно: Google при ней сам меняет цвет.
fn look_fields(old: &Look, new: &Look, again: bool) -> (Fields, Fields) {
    let mut link: Fields = Vec::new();
    let mut rest: Fields = Vec::new();
    let relinked = old.link != new.link;
    if relinked {
        link.push(("link", new.link.as_ref().map(|url| json!({ "url": url.clone() }))));
    }
    let mut flag = |name: &'static str, old: bool, new: bool| {
        if old != new || again && new {
            rest.push((name, new.then(|| true.into())));
        }
    };
    flag("bold", old.bold, new.bold);
    flag("italic", old.italic, new.italic);
    flag("strikethrough", old.strike, new.strike);
    // У ссылки подчёркивание своё.
    if new.link.is_none() {
        flag("underline", old.underline || relinked, new.underline);
    }
    let family = |l: &Look| l.font.clone().or_else(|| l.code.then(|| MONO.to_owned()));
    let font = family(new);
    if family(old) != font || again && font.is_some() {
        rest.push(("weightedFontFamily", font.map(|f| json!({ "fontFamily": f }))));
    }
    if old.size != new.size || again && new.size.is_some() {
        rest.push(("fontSize", new.size.map(|s| json!({"magnitude": f64::from(s) / 2.0, "unit": "PT"}))));
    }
    let fades = new.link.is_none() || old.link.is_some() && old.color.is_some();
    if old.color != new.color && (new.color.is_some() || fades)
        || new.color.is_some() && (again || relinked)
        || relinked && new.link.is_none()
    {
        // Ссылка без своего цвета возвращается к цвету ссылок, а не к чёрному.
        let spare = new.link.is_some().then_some(LINK_COLOR);
        rest.push(("foregroundColor", new.color.as_deref().or(spare).and_then(rgb)));
    }
    (link, rest)
}

struct Plan<'a> {
    tab: &'a str,
    requests: Vec<Json>,
}

impl Plan<'_> {
    fn add(&mut self, kind: &str, range: Range<usize>, more: Vec<(&str, Json)>) {
        let range = json!({ "startIndex": range.start as i64, "endIndex": range.end as i64, "tabId": self.tab });
        let mut body = vec![("range".to_owned(), range)];
        body.extend(more.into_iter().map(|(k, v)| (k.to_owned(), v)));
        self.requests.push(Json::Object(vec![(kind.to_owned(), Json::Object(body))]));
    }

    fn insert(&mut self, index: usize, text: String) {
        let place = json!({ "index": index as i64, "tabId": self.tab });
        self.requests.push(json!({ "insertText": { "location": place, "text": text } }));
    }

    fn style(&mut self, range: Range<usize>, fields: &Fields) {
        let mask: Vec<&str> = fields.iter().map(|(k, _)| *k).collect();
        let style = fields.iter().filter_map(|(k, v)| Some(((*k).to_owned(), v.clone()?))).collect();
        self.add("updateTextStyle", range, vec![("textStyle", Json::Object(style)), ("fields", mask.join(",").into())]);
    }
}

/// Абзац новой версии: его части, последняя из которых конец, и стиль, который у него сейчас в Google.
struct Para {
    units: Range<usize>,
    was: Option<Block>,
    block: Block,
    align: Align,
    previous: Option<Align>,
}

/// Правки, которые превращают `base` в `new`.
fn plan(base: &[Unit], new: &mut [Unit], start: usize, tab: &str) -> Option<Vec<Json>> {
    let mut plan = Plan { tab, requests: Vec::new() };
    let mut prepared;
    let (base, found) = if base.iter().chain(new.iter()).any(Unit::is_table) {
        prepared = base.to_vec();
        let found = grids::prepare(&mut plan, &mut prepared, new, start)?;
        (prepared.as_slice(), found)
    } else {
        (base, strict_pairs(base, new))
    };
    let mut from: Vec<Option<usize>> = vec![None; new.len()];
    for (i, j) in found.iter().enumerate().filter_map(|(i, j)| Some((i, (*j)?))) {
        from[j] = Some(i);
    }
    let origin = from;

    // Текст: с конца к началу, чтобы прежние индексы оставались верны.
    let old_at = positions(base, start);
    let (mut i, mut j) = (base.len(), new.len());
    let mut fresh: Vec<Range<usize>> = Vec::new();
    // Концы абзацев, к которым присоединился текст удалённых: какой у них стиль, теперь неизвестно.
    let mut merged = vec![false; base.len()];
    let mut next_end = 0;
    for k in (0..base.len()).rev() {
        if base[k].is_end() {
            let stays = found[k].is_some();
            if stays { next_end = k } else { merged[next_end] = true }
        }
    }
    while i > 0 || j > 0 {
        let (to_i, to_j) = (i, j);
        while j > 0 && origin[j - 1].is_none() {
            j -= 1;
        }
        let keep = if j > 0 { origin[j - 1].map_or(0, |o| o + 1) } else { 0 };
        i = keep;
        if i < to_i {
            plan.add("deleteContentRange", old_at[i]..old_at[to_i], Vec::new());
        }
        if j < to_j {
            let mut end = to_j;
            // insertTable сам создаёт перевод строки перед таблицей.
            while end > j {
                let table = new[j..end].iter().rposition(Unit::is_table).map(|k| j + k);
                let first = table.map_or(j, |k| k + 1);
                if first < end {
                    let text = new[first..end]
                        .iter()
                        .map(|u| if let Kind::Word(w) = &u.kind { w.as_str() } else { "\n" })
                        .collect();
                    plan.insert(old_at[i], text);
                    fresh.push(first..end);
                }
                let Some(k) = table else { break };
                if let Kind::Table(t) = &new[k].kind {
                    grids::insert(&mut plan, t, old_at[i]);
                }
                end = k - 1;
            }
        }
        // Совпавшие части пропускаем.
        while i > 0 && j > 0 && origin[j - 1] == Some(i - 1) {
            i -= 1;
            j -= 1;
        }
    }
    let at = positions(new, start);

    let mut paras = Vec::new();
    let mut first = 0;
    for (j, u) in new.iter().enumerate() {
        match u.kind {
            Kind::End(block) => {
                paras.push(Para { units: first..j + 1, was: None, block, align: u.look.align, previous: None });
                first = j + 1;
            }
            Kind::Lock(_) | Kind::Table(_) => first = j + 1,
            _ => {}
        }
    }
    // Вставленный абзац получает стиль того, внутрь которого он вставлен.
    let mut inherited = None;
    for p in paras.iter_mut().rev() {
        if let Some(o) = origin[p.units.end - 1]
            && let Kind::End(b) = base[o].kind
        {
            inherited = (!merged[o]).then_some((b, base[o].look.align));
        }
        p.was = inherited.map(|v| v.0);
        p.previous = inherited.map(|v| v.1);
    }

    // Стили абзацев. Соседние с одинаковой правкой идут одним запросом.
    let changed: Vec<&Para> = paras.iter().filter(|p| p.was != Some(p.block)).collect();
    let span = |g: &[&Para]| at[g[0].units.start]..at[g[g.len() - 1].units.end];
    let next_to = |a: &&Para, b: &&Para| a.units.end == b.units.start;
    let listed = |p: &&Para| p.was.is_none_or(Block::is_list);
    for g in changed.chunk_by(|a, b| next_to(a, b) && listed(a) == listed(b)).filter(|g| listed(&g[0])) {
        plan.add("deleteParagraphBullets", span(g), Vec::new());
    }
    let named = |p: &Para| if p.block.is_list() { Block::Paragraph } else { p.block };
    for g in changed.chunk_by(|a, b| next_to(a, b) && named(a) == named(b)) {
        let style = block_style(named(g[0]));
        plan.add("updateParagraphStyle", span(g), vec![("paragraphStyle", style), ("fields", BLOCK_FIELDS.into())]);
    }
    let numbered = |p: &Para| matches!(p.block, Block::Numbered(_));
    let is_list = |p: &&Para| p.block.is_list();
    for g in changed.chunk_by(|a, b| next_to(a, b) && is_list(a) == is_list(b) && numbered(a) == numbered(b)) {
        if !is_list(&g[0]) {
            continue;
        }
        // Уровень задают табуляции в начале абзаца. Google сам уберёт их в этом же запросе.
        let mut tabs = 0;
        for p in g.iter().rev() {
            let level = usize::from(p.block.list_level().unwrap_or(0));
            if level > 0 {
                plan.insert(at[p.units.start], "\t".repeat(level));
                tabs += level;
            }
        }
        let preset = if numbered(g[0]) { "NUMBERED_DECIMAL_ALPHA_ROMAN" } else { "BULLET_DISC_CIRCLE_SQUARE" };
        let range = span(g);
        plan.add("createParagraphBullets", range.start..range.end + tabs, vec![("bulletPreset", preset.into())]);
    }

    // Простое выравнивание не меняет ни отступы списка, ни именованный стиль.
    for p in &paras {
        if p.previous != Some(p.align) || p.was != Some(p.block) && p.align != Align::Start {
            let alignment = match p.align {
                Align::Start => "START",
                Align::Center => "CENTER",
                Align::End => "END",
                Align::Justify => "JUSTIFIED",
            };
            plan.add(
                "updateParagraphStyle",
                at[p.units.start]..at[p.units.end],
                vec![("paragraphStyle", json!({"alignment":alignment})), ("fields", "alignment".into())],
            );
        }
    }

    // Оформление текста. Вставленный перенял его у соседей, поэтому сначала всё сбрасываем.
    const ALL: [&str; 8] =
        ["bold", "italic", "underline", "strikethrough", "foregroundColor", "weightedFontFamily", "fontSize", "link"];
    for r in fresh.into_iter().rev().filter(|r| new[r.clone()].iter().any(|u| !u.is_end())) {
        plan.style(at[r.start]..at[r.end], &ALL.map(|f| (f, None)).to_vec());
    }
    let seen = |u: &Unit, b: Option<Block>| Look { code: u.look.code || b == Some(Block::Code), ..u.look.clone() };
    let old_blocks: Vec<Option<Block>> = {
        let mut block = None;
        let mut out: Vec<_> = base
            .iter()
            .rev()
            .map(|u| {
                if let Kind::End(b) = u.kind {
                    block = Some(b);
                }
                block
            })
            .collect();
        out.reverse();
        out
    };
    for first_pass in [true, false] {
        let mut run: Option<(Range<usize>, Fields)> = None;
        for p in &paras {
            for j in p.units.clone() {
                let mut need = Fields::new();
                if let Kind::Word(w) = &new[j].kind
                    && w != SOFT
                {
                    let now = seen(&new[j], Some(p.block));
                    let old = origin[j].map_or_else(Look::default, |o| seen(&base[o], old_blocks[o]));
                    let (link, rest) = look_fields(&old, &now, p.was != Some(p.block));
                    need = if first_pass { link } else { rest };
                }
                match &mut run {
                    Some((r, fields)) if *fields == need && r.end == at[j] => r.end = at[j + 1],
                    _ => {
                        if let Some((r, fields)) = run.take().filter(|(_, f)| !f.is_empty()) {
                            plan.style(r, &fields);
                        }
                        run = Some((at[j]..at[j + 1], need));
                    }
                }
            }
        }
        if let Some((r, fields)) = run.filter(|(_, f)| !f.is_empty()) {
            plan.style(r, &fields);
        }
    }
    Some(plan.requests)
}

impl Cloud<Text> for Paper {
    const MIME: &'static str = "application/vnd.google-apps.document";
    const PRODUCT: &'static str = "Google Docs";

    fn save(&self) -> Json {
        let mut out: Vec<Json> = Vec::new();
        let mut run: Option<(String, &Look)> = None;
        let look = |l: &Look| {
            json!([
                l.bold,
                l.italic,
                l.underline,
                l.strike,
                l.code,
                l.link.clone(),
                l.color.clone(),
                l.font.clone(),
                l.size.map(i64::from)
            ])
        };
        let word = |(text, l): (String, &Look)| {
            if *l == Look::default() { Json::from(text) } else { json!([text, look(l)]) }
        };
        for u in &self.units {
            if let (Kind::Word(w), Some((text, l))) = (&u.kind, &mut run)
                && **l == u.look
            {
                *text += w;
                continue;
            }
            out.extend(run.take().map(word));
            let item = |i: &Item| json!([i.id.clone(), i.label.clone(), i.len as i64]);
            match &u.kind {
                Kind::Word(w) => run = Some((w.clone(), &u.look)),
                Kind::End(b) => out.push(json!({ "end": [block_name(*b), u.look.align.name()] })),
                Kind::Table(t) => out.push(json!({ "table": t.save() })),
                Kind::Object(i) => out.push(json!({ "object": item(i) })),
                Kind::Lock(i) => out.push(json!({ "lock": item(i) })),
            }
        }
        out.extend(run.map(word));
        json!({ "revision": self.revision.clone(), "start": self.start as i64, "styles":self.styles.save(), "units": out })
    }

    fn load(v: &Json) -> Option<Self> {
        let mut units = Vec::new();
        for u in v.get("units")?.as_array()? {
            if let Some(text) = u.as_str() {
                units.push(Unit::new(Kind::Word(text.to_owned())));
            } else if let Some([text, look]) = u.as_array() {
                let [bold, italic, underline, strike, code, link, color, extra @ ..] = look.as_array()? else {
                    return None;
                };
                let look = Look {
                    bold: bold.as_bool()?,
                    italic: italic.as_bool()?,
                    underline: underline.as_bool()?,
                    strike: strike.as_bool()?,
                    code: code.as_bool()?,
                    link: link.as_str().map(str::to_owned),
                    color: color.as_str().map(str::to_owned),
                    font: extra.first().and_then(Json::as_str).map(str::to_owned),
                    size: extra.get(1).and_then(Json::as_u64).and_then(|n| n.try_into().ok()),
                    align: Align::Start,
                };
                units.push(Unit { kind: Kind::Word(text.as_str()?.to_owned()), look });
            } else {
                let [(kind, v)] = u.as_object()? else { return None };
                let item = || {
                    let [id, label, len] = v.as_array()? else { return None };
                    let len = len.as_f64()? as usize;
                    Some(Item { id: id.as_str()?.to_owned(), label: label.as_str()?.to_owned(), len })
                };
                if kind == "end"
                    && let Some([b, a]) = v.as_array()
                {
                    let look = Look { align: Align::parse(a.as_str()?)?, ..Look::default() };
                    units.push(Unit { kind: Kind::End(parse_block(b.as_str()?)?), look });
                    continue;
                }
                units.push(Unit::new(match kind.as_str() {
                    "table" => Kind::Table(Box::new(Table::load(v)?)),
                    "end" => Kind::End(parse_block(v.as_str()?)?),
                    "object" => Kind::Object(item()?),
                    "lock" => Kind::Lock(item()?),
                    _ => return None,
                }));
            }
        }
        Some(Self {
            revision: v.get("revision")?.as_str()?.to_owned(),
            start: int(v, "start"),
            styles: v.get("styles").and_then(Styles::load).unwrap_or_default(),
            units: tidy(units),
        })
    }

    fn url(file: &str, tab: &str) -> String {
        format!("https://docs.google.com/document/d/{}/edit?tab={}", escape(file), escape(tab))
    }

    fn create(api: &Api, title: &str) -> Result<String, ApiError> {
        let made =
            api.post(&format!("{}/v1/documents?fields=documentId", api.hosts.docs), &json!({ "title": title }))?;
        Ok(string(&made, "documentId"))
    }

    fn open(api: &Api, file: &str) -> Result<Opened<Self>, ApiError> {
        let doc = fetch(api, file)?;
        let mut found = Vec::new();
        tabs(&doc, "tabs", &mut found);
        let revision = string(&doc, "revisionId");
        let tabs = found
            .into_iter()
            .map(|t| {
                let state = read_tab(t, &revision);
                let pinned = state.units.iter().any(Unit::is_pinned);
                let note =
                    tr!("Complex tables, images and other special items appear as labels. Change them in Google Docs.");
                Tab {
                    id: string(t, "tabProperties.tabId"),
                    title: string(t, "tabProperties.title"),
                    notes: pinned.then(|| note.to_owned()).into_iter().collect(),
                    state,
                }
            })
            .collect();
        Ok(Opened { title: string(&doc, "title"), tabs })
    }

    fn pull(api: &Api, file: &str, tab: &str, have: &Self) -> Result<Pulled<Self>, ApiError> {
        let doc = fetch(api, file)?;
        let mut found = Vec::new();
        tabs(&doc, "tabs", &mut found);
        let t = found.into_iter().find(|t| string(t, "tabProperties.tabId") == tab).ok_or(ApiError::Missing)?;
        let state = Some(read_tab(t, &string(&doc, "revisionId"))).filter(|s| s != have);
        Ok(Pulled { title: string(&doc, "title"), tab: string(t, "tabProperties.title"), state })
    }

    fn push(&self, api: &Api, file: &str, requests: Vec<Json>) -> Result<(), ApiError> {
        // Пустой пакет — локальный отказ в edits. До сети он не доходит.
        if requests.is_empty() {
            return Err(ApiError::Refused(
                tr!("Change this table’s structure in Google Docs to keep its formatting.").into(),
            ));
        }
        let mut body = vec![("requests".to_owned(), Json::Array(requests))];
        // Смена структуры таблицы по устаревшим индексам могла бы затереть чужие ячейки.
        if !self.revision.is_empty() {
            body.push(("writeControl".into(), json!({ "requiredRevisionId": self.revision.clone() })));
        }
        let url = format!("{}/v1/documents/{}:batchUpdate?fields=documentId", api.hosts.docs, escape(file));
        api.post(&url, &Json::Object(body)).map(|_| ())
    }

    fn body(&self) -> Text {
        to_text(&self.units, &self.styles)
    }

    fn is_busy(body: &Text) -> bool {
        body.edit.is_composing()
            || body
                .active_cell()
                .and_then(|(id, at)| body.tables.get(id)?.cell(at))
                .is_some_and(|c| c.edit.is_composing())
    }

    fn merge(&self, remote: &Self, body: &mut Text, side: Option<Side>) -> Result<(), Vec<String>> {
        if self.units == remote.units && self.styles == remote.styles && !body.old {
            return Ok(());
        }
        let ours = of_text(body);
        // Прежний редактор не видел шрифтов и содержимого таблиц. Пока человек ничего
        // не менял, берём актуальный документ целиком. При одновременной правке старой
        // копии и оригинала не угадываем, к какому из новых фрагментов относится правка.
        if body.old && self.units != remote.units {
            if repair(&self.units, &ours) == self.units || side == Some(Side::Google) {
                put(body, &remote.units, &remote.styles);
                return Ok(());
            }
            if side.is_none() {
                return Err(vec![Self::PRODUCT.to_owned()]);
            }
        }
        let merged = merge(&self.units, &ours, &remote.units, side)?;
        // Без изменений документ не трогаем: вместе с ним пропала бы история отмены.
        if merged != ours || body.old || self.styles != remote.styles {
            put(body, &merged, &remote.styles);
        }
        Ok(())
    }

    fn edits(&self, tab: &str, body: &mut Text, put_back: &mut bool) -> Option<Edits<Self>> {
        let mut ours = of_text(body);
        if body.styles != self.styles {
            rebase(&mut ours, &body.styles, &self.styles);
        }
        let mut whole = repair(&self.units, &ours);
        let shown = to_text(&whole, &self.styles);
        // Текст сравниваем отдельно: метка таблицы могла оказаться в одной строке с соседним абзацем.
        if body.styles != self.styles || shown.edit.text != body.edit.text || of_text(&shown) != ours {
            let pinned = |units: &[Unit]| units.iter().filter(|u| u.is_pinned()).count();
            *put_back = pinned(&whole) > pinned(&ours);
            put(body, &whole, &self.styles);
        }
        if whole == self.units {
            return None;
        }
        let Some(requests) = plan(&self.units, &mut whole, self.start, tab) else {
            // None означало бы, что версия уже синхронизирована. Оставляем правки в редакторе
            // и сообщаем об отказе тем же путём, что и при отказе Google.
            return Some(Edits { requests: Vec::new(), after: self.clone(), shape: None });
        };
        let after = Self { units: whole, ..self.clone() };
        (!requests.is_empty()).then_some(Edits { requests, after, shape: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fake_google::docs::{File, Item as Thing};
    use rune::rune_json::parse_owned;
    use shelf::Body;

    struct Sync {
        api: Api,
        file: String,
        base: Paper,
        text: Text,
    }

    impl Sync {
        fn open(port: u16, file: &str) -> Self {
            let api = Api::local(port);
            let base = Paper::open(&api, file).unwrap().tabs.remove(0).state;
            Self { api, file: file.into(), text: base.body(), base }
        }

        fn pull(&mut self) -> bool {
            let Some(state) = Paper::pull(&self.api, &self.file, "t.0", &self.base).unwrap().state else {
                return false;
            };
            self.base.merge(&state, &mut self.text, None).unwrap();
            self.base = state;
            true
        }

        fn push(&mut self) -> Vec<Json> {
            let Some(e) = self.base.edits("t.0", &mut self.text, &mut false) else { return Vec::new() };
            let sent = e.requests.clone();
            if let Err(e) = self.base.push(&self.api, &self.file, e.requests) {
                panic!("{e:?}\nбыло: {:?}\nстало: {:?}", self.base.units, of_text(&self.text));
            }
            self.base = e.after;
            sent
        }

        /// Обмен, после которого обе стороны должны совпасть без повторной отправки.
        fn round(&mut self) {
            self.pull();
            let sent = self.push();
            let after = self.base.units.clone();
            self.pull();
            assert_eq!(self.base.units, after, "Google понял правки иначе: {sent:#?}");
            assert_eq!(self.push(), Vec::<Json>::new(), "после обмена отправлять нечего");
            assert!(!self.pull());
        }

        fn select(&mut self, part: &str) {
            let i = self.text.edit.text.find(part).unwrap();
            self.text.edit.set_selection(i, i + part.len());
        }
    }

    fn sample() -> (fake_google::Server, Sync) {
        let google = fake_google::start(0);
        google.lock(fake_google::Google::fill_with_samples);
        let sync = Sync::open(google.port, "brief");
        (google, sync)
    }

    fn change(google: &fake_google::Server, f: impl FnOnce(&mut File)) {
        google.lock(|g| f(g.docs.get_mut("brief").unwrap()));
    }

    fn seen(google: &fake_google::Server) -> String {
        google.lock(|g| g.docs["brief"].text())
    }

    #[test]
    fn narrow_tab_fields_keep_deep_children_and_their_suggestions() {
        let google = fake_google::start(0);
        google.lock(fake_google::Google::fill_with_samples);
        let mut children = Vec::<Json>::new();
        for level in (1..=4).rev() {
            children = vec![json!({
                "tabProperties": { "tabId": format!("t.{level}"), "title": format!("Level {level}") },
                "documentTab": {
                    "namedStyles": { "styles": [{ "namedStyleType": "NORMAL_TEXT", "textStyle": {
                        "weightedFontFamily": { "fontFamily": "Georgia" }, "fontSize": { "magnitude": 13 }
                    }}] },
                    "body": { "content": [{ "paragraph": { "elements": [
                        { "textRun": { "content": format!("Text {level} ") } },
                        { "textRun": { "content": "old\n", "suggestedDeletionIds": ["change"] } }
                    ] } }] }
                },
                "childTabs": children,
            })];
        }
        change(&google, |f| f.child_tabs = children);
        let api = Api::local(google.port);
        let opened = Paper::open(&api, "brief").unwrap();
        let tab = "tabProperties(tabId,title),documentTab(body.content,lists,\
                   namedStyles.styles(namedStyleType,textStyle(weightedFontFamily.fontFamily,fontSize.magnitude)))";
        assert_eq!(
            google.lock(|g| g.read_fields["documents.get"].clone()),
            format!("title,revisionId,tabs({tab},childTabs({tab},childTabs({tab},childTabs)))")
        );
        assert_eq!(opened.tabs.len(), 5);
        for (level, child) in opened.tabs.iter().enumerate().skip(1) {
            assert_eq!(child.id, format!("t.{level}"));
            assert_eq!(child.title, format!("Level {level}"));
            assert_eq!(child.state.body().edit.text, format!("Text {level} Suggestion: old"));
            let style = child.state.styles.of(Block::Paragraph);
            assert_eq!((style.font.as_str(), style.size), ("Georgia", 26));
        }
        let pulled = Paper::pull(&api, "brief", "t.4", &opened.tabs[0].state).unwrap();
        assert_eq!(pulled.state.as_ref(), Some(&opened.tabs[4].state));
    }

    #[test]
    fn a_google_document_opens_with_labels_for_special_items() {
        let (_google, mut s) = sample();
        assert_eq!(
            s.text.edit.text,
            "Studio brief\nThe room gets morning light. Image Paint comes first.\nTable 2 × 3\nNext steps\n\
             Measure the walls\nOrder lights 💡"
        );
        assert_eq!(s.text.edit.blocks()[0], Block::Heading(1));
        assert_eq!(s.text.edit.blocks()[3..], [Block::Heading(2), Block::Bullet(0), Block::Bullet(0)]);
        assert_eq!(s.push(), Vec::<Json>::new(), "открытие ничего не меняет");
        // Метки переживают запись на диск.
        let saved = parse_owned(&s.text.save().to_string()).unwrap();
        s.text = Text::load(&saved).unwrap();
        assert_eq!(s.push(), Vec::<Json>::new());
        assert_eq!(Paper::load(&parse_owned(&s.base.save().to_string()).unwrap()).unwrap(), s.base);
    }

    /// Подписи особых элементов переводятся, но сам документ от языка не меняется.
    #[test]
    fn labels_follow_the_language_and_nothing_is_sent() {
        let (_google, mut s) = sample();
        shelf::lang::in_russian(|| {
            assert!(s.pull());
            assert!(
                s.text.edit.text.contains("Изображение Paint") && s.text.edit.text.contains("\nТаблица 2 × 3\n"),
                "{}",
                s.text.edit.text
            );
            assert_eq!(s.push(), Vec::<Json>::new());
        });
        assert!(s.pull() && s.text.edit.text.contains("Image Paint"));
    }

    #[test]
    fn only_the_changed_word_is_sent() {
        let (google, mut s) = sample();
        s.select("morning");
        s.text.edit.insert("evening");
        let sent = s.push();
        assert_eq!(sent.len(), 3, "{sent:?}");
        assert!(seen(&google).contains("gets evening light. @ Paint"));
        s.pull();
        s.select("Paint");
        s.text.edit.toggle_mark(Mark::Bold);
        assert_eq!(s.push().len(), 1);
        s.round();
    }

    #[test]
    fn special_items_come_back_when_deleted_here() {
        let (google, mut s) = sample();
        let before = seen(&google);
        s.text.edit.set_selection(0, s.text.edit.text.len());
        s.text.edit.insert("Gone");
        s.round();
        let now = seen(&google);
        assert_eq!((now.matches('@').count(), now.matches('#').count()), (1, 1), "{before} → {now}");
        assert!(now.contains("Gone") && !now.contains("morning"));
        assert!(s.text.edit.text.contains("Image") && s.text.edit.text.contains("\nTable 2 × 3\n"));
    }

    #[test]
    fn edits_from_both_sides_are_combined() {
        let (google, mut s) = sample();
        s.select("Measure");
        s.text.edit.insert("Paint");
        let caret = s.text.edit.range().0;
        assert_eq!(&s.text.edit.text[caret - 5..caret], "Paint");
        change(&google, |f| f.replace("Studio", "Our big studio"));
        s.pull();
        let caret = s.text.edit.range().0;
        assert_eq!(&s.text.edit.text[caret - 5..caret], "Paint", "курсор остался у своего слова");
        s.round();
        let now = seen(&google);
        assert!(now.starts_with("Our big studio brief") && now.contains("Paint the walls"), "{now}");
        // Ответ на отправку потерялся: та же вставка не должна удвоиться.
        s.select("Paint the");
        s.text.edit.insert("Cover the");
        let old = s.base.clone();
        s.push();
        s.base = old;
        s.round();
        assert_eq!(seen(&google).matches("Cover").count(), 1);
    }

    #[test]
    fn a_stale_version_is_refused_and_sent_again() {
        let (google, mut s) = sample();
        s.select("Measure");
        s.text.edit.insert("Check");
        change(&google, |f| f.replace("Order", "Buy"));
        let e = s.base.edits("t.0", &mut s.text, &mut false).unwrap();
        assert!(matches!(s.base.push(&s.api, "brief", e.requests), Err(ApiError::Refused(_))));
        s.round();
        assert!(seen(&google).ends_with("Check the walls\nBuy lights 💡\n"));
    }

    #[test]
    fn links_and_suggestions_are_understood() {
        let (google, mut s) = sample();
        s.select("Paint");
        s.text.edit.set_link(Some("https://paint.example"));
        s.round();
        s.select("Paint");
        s.text.edit.set_color(Some("#c9342b"));
        s.round();
        s.select("Paint");
        s.text.edit.set_link(None);
        s.round();
        let run = json!({ "suggestedInsertionIds": ["s#1"], "content": "maybe", "textStyle": {} });
        change(&google, |f| f.place(3, Thing::Object(json!({ "textRun": run }), 5)));
        s.pull();
        assert!(s.text.edit.text.starts_with("StuSuggestion: maybedio"), "{}", s.text.edit.text);
        s.select("dio");
        s.text.edit.insert("dios");
        s.round();
    }

    #[test]
    fn samples_upload_whole_and_come_back_the_same() {
        let google = fake_google::start(0);
        let api = Api::local(google.port);
        for d in crate::samples::all(0) {
            let file = Paper::create(&api, &d.title).unwrap();
            let mut s = Sync::open(google.port, &file);
            s.text = Text::load(&d.save()).unwrap();
            let want = of_text(&s.text);
            assert!(s.push().len() < 200);
            s.round();
            assert_eq!(of_text(&s.text), want, "{}", d.title);
            assert_eq!(Sync::open(google.port, &file).base.units, want, "{}", d.title);
        }
    }

    #[test]
    fn fonts_sizes_and_alignment_round_trip_without_resetting_lists() {
        let (google, mut s) = sample();
        s.select("walls");
        face::change(&mut s.text.edit, |f| {
            f.font = Some("Georgia".into());
            f.color = Some(0x3377cc);
            f.size = Some(27);
        });
        face::set_align(&mut s.text.edit, Align::Justify);
        let sent = s.push();
        assert_eq!(sent.len(), 2);
        assert_eq!(string(&sent[0], "updateParagraphStyle.fields"), "alignment");
        assert_eq!(at(&sent[1], "updateTextStyle.textStyle.fontSize.magnitude").and_then(Json::as_f64), Some(13.5));
        s.round();
        let remote = Sync::open(google.port, "brief");
        assert_eq!(remote.base.units, s.base.units);
        assert_eq!(Paper::load(&parse_owned(&s.base.save().to_string()).unwrap()), Some(s.base.clone()));
        s.select("walls");
        face::change(&mut s.text.edit, |f| *f = Face::default());
        face::set_align(&mut s.text.edit, Align::Start);
        s.round();
    }

    fn with_table(s: &mut Sync) {
        s.select("Next steps");
        let mut t = table::of_plain(&[vec!["one 💡".into(), "two".into()], vec!["три\nчетыре".into(), String::new()]]);
        t.lined = false;
        t.widths = vec![95.5, 200.0];
        t.rows[0][0].fill = Some(0x99ffcc);
        t.rows[1][1].face = Face { font: Some("Georgia".into()), size: Some(25), align: Align::End, ..Face::default() };
        let e = &mut t.rows[0][1].edit;
        e.set_selection(0, 3);
        face::set_align(e, Align::Center);
        face::change(e, |f| {
            f.font = Some("Georgia".into());
            f.size = Some(30)
        });
        e.toggle_mark(Mark::Bold);
        s.text.insert_table(t);
        let made = s.push();
        assert!(made.iter().any(|r| r.get("insertTable").is_some()));
        assert!(!made.iter().any(|r| r.get("insertText").is_some()));
        s.round();
    }

    #[test]
    fn tables_insert_edit_resize_delete_and_save() {
        let (google, mut s) = sample();
        with_table(&mut s);
        assert_eq!(s.text.anchors().len(), 1);
        assert_eq!(Paper::load(&parse_owned(&s.base.save().to_string()).unwrap()), Some(s.base.clone()));
        // Эти свойства существуют только в Google. В редакторе им нет соответствия.
        change(&google, |f| {
            let Some(Thing::Cell(style)) = f.items.iter_mut().find(|i| matches!(i, Thing::Cell(_))) else { panic!() };
            style.insert("paddingLeft".into(), json!({"magnitude":17,"unit":"PT"}));
            style.insert("borderLeft".into(), json!({"color":{"color":{"rgbColor":{"red":0.5}}}}));
        });
        let mut s = Sync::open(google.port, "brief");
        let id = s.text.anchors()[0].1;
        let t = s.text.tables.get(id).unwrap();
        assert_eq!(t.rows[0][0].edit.text, "one 💡");
        assert_eq!(t.rows[0][0].fill, Some(0x99ffcc));
        assert_eq!(t.rows[1][1].face.size, Some(25));
        assert_eq!(t.widths, [95.5, 200.]);
        let id = s
            .text
            .change_table(id, |t| {
                t.rows[1][0].edit.set_caret(0);
                t.rows[1][0].edit.insert("five ");
            })
            .unwrap();
        let sent = s.push();
        assert_eq!(sent.len(), 2, "{sent:?}");
        assert_eq!(string(&sent[0], "insertText.text"), "five ");
        s.round();
        let id = s
            .text
            .change_table(id, |t| {
                t.insert_column(1, 0);
                t.insert_row(1, 0);
            })
            .unwrap();
        let sent = s.push();
        assert!(sent.iter().any(|r| r.get("insertTableRow").is_some()));
        assert!(sent.iter().any(|r| r.get("insertTableColumn").is_some()));
        assert!(!sent.iter().any(|r| r.get("deleteContentRange").is_some() || r.get("insertTable").is_some()));
        s.round();
        let id = s
            .text
            .change_table(id, |t| {
                t.remove_rows(1..2);
                t.remove_columns(1..2);
            })
            .unwrap();
        let sent = s.push();
        assert!(sent.iter().any(|r| r.get("deleteTableRow").is_some()));
        assert!(sent.iter().any(|r| r.get("deleteTableColumn").is_some()));
        s.round();
        change(&google, |f| {
            let Some(Thing::Cell(style)) = f.items.iter().find(|i| matches!(i, Thing::Cell(_))) else { panic!() };
            assert_eq!(int(&style["paddingLeft"], "magnitude"), 17);
            assert_eq!(at(&style["borderLeft"], "color.color.rgbColor.red").and_then(Json::as_f64), Some(0.5));
        });
        s.text.remove_table(id);
        s.round();
        assert!(Sync::open(google.port, "brief").text.anchors().is_empty());
    }

    #[test]
    fn simultaneous_edits_in_different_cells_are_combined() {
        let (google, mut a) = sample();
        with_table(&mut a);
        let mut b = Sync::open(google.port, "brief");
        a.text.change_table(a.text.anchors()[0].1, |t| t.rows[0][0].edit.insert("first "));
        b.text.change_table(b.text.anchors()[0].1, |t| t.rows[0][1].edit.insert("second "));
        a.round();
        b.round();
        a.round();
        let text = a.text.plain();
        assert!(text.contains("first ") && text.contains("second "), "{text}");
        assert_eq!(a.base, b.base);
        a.text.change_table(a.text.anchors()[0].1, |t| t.insert_row(1, 0));
        b.text.change_table(b.text.anchors()[0].1, |t| t.rows[0][1].edit.insert("third "));
        b.round();
        assert!(a.base.merge(&b.base, &mut a.text, None).is_err());
        a.base.merge(&b.base, &mut a.text, Some(Side::Google)).unwrap();
        assert_eq!(a.text.plain(), b.text.plain());
    }

    #[test]
    fn tables_at_the_start_and_next_to_each_other() {
        let google = fake_google::start(0);
        let file = Paper::create(&Api::local(google.port), "Tables").unwrap();
        let mut s = Sync::open(google.port, &file);
        let mut d = Draft::default();
        let mut t = Table::new(2, 2);
        t.rows[0][0].span = (1, 2);
        t.rows[0][1].span = (0, 0);
        t.rows[0][0].edit.insert("combined");
        d.table(t);
        d.table(table::of_plain(&[vec!["next".into()]]));
        s.text = d.body();
        s.push();
        s.round();
        let mut remote = Sync::open(google.port, &file);
        assert_eq!(remote.text.anchors().len(), 2);
        remote.text.change_table(remote.text.anchors()[0].1, |t| t.rows[1][1].edit.insert("last"));
        remote.round();
        s.round();
        assert!(s.text.plain().contains("last"));
    }

    #[test]
    fn editing_a_cell_between_insert_and_fill_cannot_be_overwritten() {
        let google = fake_google::start(0);
        let file = Paper::create(&Api::local(google.port), "Tables").unwrap();
        let mut s = Sync::open(google.port, &file);
        s.text.insert_table(table::of_plain(&[vec!["first".into(), String::new()]]));
        s.push();
        s.pull();
        let pending = s.base.edits("t.0", &mut s.text, &mut false).unwrap();
        let mut b = Sync::open(google.port, &file);
        b.text.change_table(b.text.anchors()[0].1, |t| t.rows[0][1].edit.insert("second"));
        b.round();
        assert!(matches!(s.base.push(&s.api, &file, pending.requests), Err(ApiError::Refused(_))));
        s.round();
        b.round();
        assert_eq!(s.base, b.base);
        assert!(b.text.plain().contains("first\nsecond"));
    }

    #[test]
    fn an_ambiguous_or_merged_resize_fails_locally_without_touching_the_document() {
        let google = fake_google::start(0);
        let file = Paper::create(&Api::local(google.port), "Tables").unwrap();
        for merged in [false, true] {
            let mut s = Sync::open(google.port, &file);
            let mut t = Table::new(2, 2);
            if merged {
                t.rows[0][0].span = (1, 2);
                t.rows[0][1].span = (0, 0);
            }
            s.text.insert_table(t);
            s.push();
            s.round();
            // После перезапуска одинаковые пустые строки без идентификаторов неразличимы.
            s.text = Text::load(&s.text.save()).unwrap();
            let id = s.text.anchors()[0].1;
            s.text.change_table(id, |t| t.insert_row(1, 0));
            let e = s.base.edits("t.0", &mut s.text, &mut false).unwrap();
            assert!(e.requests.is_empty());
            assert!(matches!(s.base.push(&s.api, &file, e.requests), Err(ApiError::Refused(_))));
            assert_eq!(s.base, Sync::open(google.port, &file).base);
            assert_eq!(s.text.tables.get(s.text.anchors()[0].1).unwrap().rows.len(), 3);
            s.text.remove_table(s.text.anchors()[0].1);
            s.round();
        }
    }

    #[test]
    fn named_styles_do_not_turn_into_explicit_overrides() {
        let style = json!({"weightedFontFamily":{"fontFamily":"Georgia"},"fontSize":{"unit":"PT","magnitude":13.5}});
        let p = json!({"paragraphStyle":{"alignment":"CENTER"}, "elements":[{"textRun":{"content":"body\n", "textStyle":style.clone()}}]});
        let tab = json!({"documentTab":{
            "namedStyles":{"styles":[{"namedStyleType":"NORMAL_TEXT", "textStyle":style}]},
            "body":{"content":[{"paragraph":p}]}
        }});
        let paper = read_tab(&tab, "r1");
        let mut body = paper.body();
        assert_eq!(body.styles.of(Block::Paragraph).font, "Georgia");
        assert_eq!(body.styles.of(Block::Paragraph).size, 27);
        assert_eq!(face::face_at(&body.edit, 0), Face { align: Align::Center, ..Face::default() });
        assert!(paper.edits("t.0", &mut body, &mut false).is_none());
        // В другом документе обычный шрифт иной: на этот раз его нужно записать явно.
        let google = fake_google::start(0);
        let file = Paper::create(&Api::local(google.port), "Fonts").unwrap();
        let mut s = Sync::open(google.port, &file);
        s.text = body;
        s.round();
        let remote = Sync::open(google.port, &file);
        let face = face::face_at(&remote.text.edit, 0);
        assert_eq!(face.font.as_deref(), Some("Georgia"));
        assert_eq!(face.size, Some(27));
        assert_eq!(face.align, Align::Center);
    }

    #[test]
    fn previous_save_with_a_table_label_cannot_overwrite_new_cells() {
        let base = Paper::load(&json!({"revision":"r1", "start":1, "units":[
            ["one",[true,false,false,false,false,null,null]], {"end":"paragraph"},
            {"lock":["table","Table 1 × 1",9]}, {"end":"paragraph"}
        ]}))
        .unwrap();
        let mut remote = base.clone();
        remote.units[2] = Unit::new(Kind::Table(Box::new(table::of_plain(&[vec!["cell".into()]]))));
        remote.units[0].look.font = Some("Georgia".into());
        let mut body = base.body();
        body.old = true;
        base.merge(&remote, &mut body, None).unwrap();
        assert!(!body.old);
        assert!(body.plain().contains("cell"));
        assert!(remote.edits("t.0", &mut body, &mut false).is_none());
        let mut changed = base.body();
        changed.old = true;
        changed.edit.set_caret(0);
        changed.edit.insert("edited ");
        assert!(base.merge(&remote, &mut changed, None).is_err());
        assert!(changed.plain().starts_with("edited "));
        base.merge(&remote, &mut changed, Some(Side::Mine)).unwrap();
        assert!(changed.plain().starts_with("edited ") && changed.plain().contains("cell"));
    }

    #[test]
    fn lost_response_after_insert_table_does_not_duplicate_the_table() {
        let google = fake_google::start(0);
        let file = Paper::create(&Api::local(google.port), "Tables").unwrap();
        let mut s = Sync::open(google.port, &file);
        s.text.insert_table(table::of_plain(&[vec!["text".into()]]));
        let old = s.base.clone();
        s.push();
        s.base = old;
        s.round();
        let remote = Sync::open(google.port, &file);
        assert_eq!(remote.text.anchors().len(), 1);
        assert_eq!(remote.text.plain().matches("text").count(), 1);
    }

    #[test]
    fn composed_characters_stay_whole() {
        assert_eq!(
            words("да-нет e\u{301}x 👩‍👩‍👧👍🏽 🇫🇮🇸🇪"),
            ["да", "-", "нет", " ", "e\u{301}", "x", " ", "👩‍👩‍👧", "👍🏽", " ", "🇫🇮", "🇸🇪"]
        );
    }

    /// Двое правят документ наугад, и каждая отправка проходит строгую проверку сервера.
    #[test]
    fn two_people_end_up_with_the_same_document() {
        let mut seed = 5_u32;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) as usize % n
        };
        for round in 0..150 {
            let (google, mut a) = sample();
            change(&google, |f| f.whim = round);
            let mut b = Sync::open(google.port, "brief");
            for _ in 0..4 {
                for s in [&mut a, &mut b] {
                    for _ in 0..next(4) {
                        let e = &mut s.text.edit;
                        let mut spot = || {
                            let mut i = next(e.text.len() + 1);
                            while !e.text.is_char_boundary(i) {
                                i -= 1;
                            }
                            i
                        };
                        let (from, to) = (spot(), spot());
                        let to = if next(3) == 0 { to } else { from };
                        e.set_selection(from, to);
                        match next(12) {
                            0 => e.insert("new "),
                            1 | 2 => e.insert("line\nnext"),
                            3 => e.insert("\n"),
                            4 => e.insert("🫐\u{1}"),
                            5 => e.toggle_mark(Mark::Bold),
                            6 => e.set_color(Some("#c9342b")),
                            7 => e.set_link(Some("https://a.example")),
                            8 => {
                                e.toggle_block([Block::Quote, Block::Code, Block::Heading(1 + next(6) as u8)][next(3)])
                            }
                            9 => e.toggle_block([Block::Bullet(0), Block::Numbered(1), Block::Bullet(2)][next(3)]),
                            10 => e.insert(""),
                            _ => e.undo(),
                        }
                    }
                }
                a.round();
                b.round();
                a.round();
                assert_eq!(a.base.units, b.base.units);
                assert_eq!(a.text.edit.text, b.text.edit.text);
            }
        }
    }
}
