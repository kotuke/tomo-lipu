//! Команды помощника для форматированного текста.
//!
//! Абзацы считаются с единицы, мягкий перенос нового абзаца не начинает. Таблица занимает один
//! номер в документе. В каждой ячейке своя нумерация абзацев, тоже с единицы.

use std::ops::Range;

use rune::rune_json::{Value, json};
use rune::{Block, Mark, MarkRange, TextEdit};
use shelf::commands::{self, Args, Command, Commands, Content, Kind, Lit, MOST_CHARS, Param};
use shelf::words::link_url;

use crate::face::{self, Align, Face, Paragraph, paragraphs, recolor};
use crate::table::{self, ANCHOR};
use crate::text::{Styles, Text};

const FROM: Param = Param::must("from", Kind::Whole, "The first paragraph, starting at 1.");
const TO: Param = Param::may("to", Kind::Whole, "The last paragraph. The same as `from` if omitted.");
const TABLE: Param = Param::may("table", Kind::Whole, "The document paragraph number of a table, as returned by `read`.");
const ROW: Param =
    Param::may("row", Kind::Whole, "Cell row, starting at 1. Give table, row and column together to address paragraphs inside a cell.");
const COLUMN: Param = Param::may("column", Kind::Whole, "Cell column, starting at 1.");
const HTML: &str = "Simple HTML: h1–h3, p, ul, ol, li, blockquote, pre, hr, br, b, i, u, s, code, a and span with a color style. Use `style` for fonts, sizes and alignment.";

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
        about: "Read numbered paragraphs in HTML. Tables show their dimensions and a preview. Give table alone to list visible cells in row order, or table, row and column for a cell's paragraphs. Continue with from=next.",
        params: &[
            Param::may("from", Kind::Whole, "First paragraph (or visible cell when listing a table). Defaults to 1."),
            TABLE,
            ROW,
            COLUMN,
        ],
        edits: false,
    },
    Command { about: "Find text ignoring case, including in table cells. Returns paragraph numbers and cell addresses.", ..commands::FIND },
    Command {
        name: "replace",
        about: "Replace exact text within one line, preserving formatting. Searches the whole document including tables unless scoped to a table or cell. Requires a unique match unless `all` is true.",
        params: &[
            Param::must("find", Kind::Text, "The exact text to replace."),
            Param::must("with", Kind::Text, "The new text, without line breaks."),
            Param::may("all", Kind::Flag, "Replace every occurrence in scope."),
            TABLE,
            ROW,
            COLUMN,
        ],
        edits: true,
    },
    Command {
        name: "write",
        about: "Replace paragraphs in the document or a cell with new HTML. For a few words use `replace` to keep the formatting.",
        params: &[FROM, TO, Param::must("html", Kind::Text, HTML), TABLE, ROW, COLUMN],
        edits: true,
    },
    Command {
        name: "insert",
        about: "Add paragraphs in the document or a cell with html, OR insert a new table with rows, OR add rows to a table with table and rows.",
        params: &[
            Param::must("after", Kind::Whole, "The paragraph to add after, or row when adding rows to a table. 0 adds at the beginning."),
            Param::may("html", Kind::Text, HTML),
            Param::may(
                "rows",
                Kind::Cells,
                "Rectangular array of plain text cells. null means empty. Match the table width when adding rows.",
            ),
            TABLE,
            ROW,
            COLUMN,
        ],
        edits: true,
    },
    Command {
        name: "remove",
        about: "Delete document paragraphs (including entire tables), or paragraphs in one cell. With table alone, from and to specify rows to delete instead.",
        params: &[FROM, TO, TABLE, ROW, COLUMN],
        edits: true,
    },
    Command {
        name: "style",
        about: "Set paragraph style, alignment, font or size in the document or a cell. Omitted properties stay unchanged. To change only part of a paragraph, provide text and font or size.",
        params: &[
            FROM,
            TO,
            TABLE,
            ROW,
            COLUMN,
            Param::may("style", Kind::OneOf(&STYLE_NAMES), "The paragraph style."),
            Param::may("align", Kind::OneOf(&["left", "center", "right", "justify"]), "Paragraph alignment."),
            Param::may("font", Kind::Text, "Font family, or default for the paragraph style's font."),
            Param::may("size", Kind::Whole, "Size in points (1–1638), or 0 for the paragraph style's size."),
            Param::may("halfPoints", Kind::Whole, "Instead of size, use half points for fractional sizes (e.g. 21 for 10.5 pt)."),
            Param::may("text", Kind::Text, "Exact, unique text in a single paragraph. Only font and size can be applied this way."),
        ],
        edits: true,
    },
];

/// Сам текст абзаца без завершающего перевода строки.
fn body_range(p: &Paragraph, lines: usize) -> Range<usize> {
    p.range.start..p.range.end - usize::from(p.lines.end < lines)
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
            // Этот перевод строки станет последним знаком прежнего абзаца.
            if let Some((at, _)) = c.text.char_indices().next_back() {
                let end = Face { color: None, ..face::face_at(e, at) };
                n.marks.extend(end.mark().map(|m| MarkRange::new(0..1, m)));
            }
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
    // Даже после удаления всех следующих абзацев за таблицей должно остаться место для курсора.
    if c.text.ends_with(ANCHOR) && marks.iter().any(|m| m.end == c.text.len() && table::id_of(&m.mark).is_some()) {
        c.text.push('\n');
        c.blocks.push(Block::Paragraph);
    }
    if c.blocks.is_empty() {
        c.blocks.push(Block::Paragraph);
    }
    Content { text: c.text, marks, blocks: c.blocks, breaks }.put(e);
    e.set_selection(carets.0, carets.1);
}

/// Не позволяем HTML помощника создать метку существующей таблицы или подменить её текстом.
fn parse(html: &str) -> Result<Content, String> {
    if html.to_ascii_lowercase().contains("<table") {
        return Err("Use `insert` with rows to add a table.".into());
    }
    let e = Text::from_html(html).edit;
    if e.text.trim().is_empty() && !e.blocks().contains(&Block::Rule) {
        return Err("“html” has no text. To delete paragraphs, use `remove`.".into());
    }
    if e.text.contains(ANCHOR) {
        return Err("Table markers cannot be inserted as text.".into());
    }
    let mut c = Content::of(&e);
    c.marks.retain(|m| match &m.mark {
        Mark::Pill(_) => false,
        Mark::Link(url) => link_url(url).is_some(),
        _ => true,
    });
    Ok(c)
}

/// В запросах у таблицы номер абзаца, внутри программы — номер её текущей копии.
#[derive(Clone, Copy)]
enum Scope {
    Document,
    Table(u64),
    Cell(u64, (usize, usize)),
}

fn scope(t: &Text, args: &Args) -> Result<Scope, String> {
    let cell = (args.whole("row"), args.whole("column"));
    let Some(n) = args.whole("table") else {
        return if cell == (None, None) { Ok(Scope::Document) } else { Err("Give table, row and column together.".into()) };
    };
    let all = paragraphs(&t.edit);
    let at = n.checked_sub(1).and_then(|i| all.get(i)).map(|p| p.range.start);
    let (_, id) = t.anchors().into_iter().find(|(r, _)| Some(r.start) == at).ok_or_else(|| format!("Paragraph {n} is not a table."))?;
    let table = t.tables.get(id).unwrap();
    match cell {
        (None, None) => Ok(Scope::Table(id)),
        (Some(r), Some(c)) if (1..=table.rows.len()).contains(&r) && (1..=table.columns()).contains(&c) => {
            let at = (r - 1, c - 1);
            if table.rows[at.0][at.1].is_covered() {
                let (r, c) = table.owner(at);
                return Err(format!("Merged cell. Address row {}, column {}.", r + 1, c + 1));
            }
            Ok(Scope::Cell(id, at))
        }
        _ => Err(format!("Give both row (1–{}) and column (1–{}).", table.rows.len(), table.columns())),
    }
}

/// Таблица или абзацы постранично. Длинную ячейку всегда можно дочитать как отдельный текст.
fn page(key: &str, total: usize, args: &Args, items: impl Iterator<Item = Value>) -> Result<Value, String> {
    let from = args.whole("from").unwrap_or(1);
    if !(1..=total).contains(&from) {
        return Err(format!("There are {total} {key}."));
    }
    let (mut out, mut size) = (Vec::new(), 0);
    for v in items.skip(from - 1) {
        size += v.to_string().len();
        if size > MOST_CHARS && !out.is_empty() {
            break;
        }
        out.push(v);
    }
    let next = from + out.len();
    let mut result = json!({ "total": total });
    let fields = result.as_object_mut().unwrap();
    fields.push((key.into(), out.into()));
    if next <= total {
        fields.push(("next".into(), next.into()));
    }
    Ok(result)
}

fn read(t: &Text, scope: Scope, args: &Args) -> Result<Value, String> {
    let cell = match scope {
        Scope::Table(id) => {
            let table = t.tables.get(id).unwrap();
            let items = table.cells().map(|((r, c), cell)| {
                let text: String = cell.edit.text.chars().take(500).collect();
                let cut = text.len() < cell.edit.text.len();
                let mut v = json!({ "row": r + 1, "column": c + 1, "text": text });
                let fields = v.as_object_mut().unwrap();
                if cell.span != (1, 1) {
                    fields.push(("span".into(), json!([cell.span.0, cell.span.1])));
                }
                if cut {
                    fields.push(("truncated".into(), true.into()));
                }
                v
            });
            return page("cells", table.cells().count(), args, items);
        }
        Scope::Cell(id, at) => t.tables.get(id).unwrap().cell(at),
        Scope::Document => None,
    };
    let e = cell.map_or(&t.edit, |c| &c.edit);
    let all = paragraphs(e);
    let anchors = table::anchors(e);
    let blocks = e.blocks();
    let items = all.iter().enumerate().map(|(i, p)| {
        let n = i + 1;
        if let Ok(index) = anchors.binary_search_by_key(&p.range.start, |(r, _)| r.start)
            && let Some(table) = t.tables.get(anchors[index].1)
        {
            let preview: Vec<Value> = table.cells().take(6).map(|(_, c)| c.edit.text.chars().take(60).collect::<String>().into()).collect();
            return json!({ "n": n, "table": n, "rows": table.rows.len(), "columns": table.columns(), "preview": preview });
        }
        let block = blocks[p.lines.start];
        let range = body_range(p, blocks.len());
        let html = if block == Block::Rule {
            "<hr>".to_owned()
        } else if range.is_empty() {
            format!("<p data-style=\"{}\"></p>", crate::text::block_name(block))
        } else {
            face::html_range(e, range)
        };
        let base = t.styles.of(block);
        let spare = cell.filter(|c| c.edit.text.is_empty()).map(|c| &c.face);
        let align = spare.map_or(p.align, |f| f.align);
        let font = spare.and_then(|f| f.font.as_ref()).unwrap_or(&base.font);
        let size = spare.and_then(|f| f.size).unwrap_or(base.size);
        json!({ "n": n, "html": html, "align": align.name(), "baseFont": font.as_str(), "baseSize": f64::from(size) / 2.0 })
    });
    page("paragraphs", all.len(), args, items)
}

/// Поиск общий с остальными редакторами. Вместо служебной строки метки ищем в её ячейках.
fn find(t: &Text, args: &Args) -> Result<Value, String> {
    let mut anchors = t.anchors().into_iter().peekable();
    let total = t.edit.blocks().len();
    let mut lines = Vec::new();
    for (i, p) in paragraphs(&t.edit).iter().enumerate() {
        if let Some((_, id)) = anchors.next_if(|(r, _)| r.start == p.range.start) {
            for ((r, c), cell) in t.tables.get(id).unwrap().cells() {
                let total = cell.edit.blocks().len();
                for (j, inner) in paragraphs(&cell.edit).iter().enumerate() {
                    lines.push((&cell.edit.text[body_range(inner, total)], j + 1, Some((i + 1, r + 1, c + 1))));
                }
            }
        } else {
            lines.push((&t.edit.text[body_range(p, total)], i + 1, None));
        }
    }
    let mut out = commands::find(lines.iter().map(|l| l.0), args)?;
    for hit in out.get_mut("matches").and_then(Value::as_array_mut).into_iter().flatten() {
        let number = hit.get_mut("n").unwrap();
        let (_, n, at) = lines[number.as_u64().unwrap() as usize - 1];
        *number = n.into();
        if let Some((table, row, column)) = at {
            let fields = hit.as_object_mut().unwrap();
            fields.push(("table".into(), table.into()));
            fields.push(("row".into(), row.into()));
            fields.push(("column".into(), column.into()));
        }
    }
    Ok(out)
}

/// Число совпадений проверяем сразу по всему документу, до первой правки. Нельзя заменить в
/// начале текста, а потом обнаружить ещё одно совпадение в последней ячейке.
fn replace(t: &mut Text, scope: Scope, args: &Args) -> Result<Value, String> {
    let what = args.text("find").unwrap_or_default();
    let with = args.text("with").unwrap_or_default();
    if what.is_empty() || [what, with].iter().any(|s| s.contains(['\n', '\r']) || s.contains(ANCHOR)) {
        return Err("Give non-empty “find” and no line breaks or table markers in either text.".into());
    }
    let body = if matches!(scope, Scope::Document) { t.edit.text.matches(what).count() } else { 0 };
    let mut count = body;
    let mut tables = Vec::new();
    for (_, id) in t.anchors() {
        let mut hits = Vec::new();
        for (at, cell) in t.tables.get(id).unwrap().cells() {
            let wanted = match scope {
                Scope::Document => true,
                Scope::Table(i) => i == id,
                Scope::Cell(i, pos) => i == id && pos == at,
            };
            if wanted {
                let n = cell.edit.text.matches(what).count();
                if n > 0 {
                    count += n;
                    hits.push(at);
                }
            }
        }
        if !hits.is_empty() {
            tables.push((id, hits));
        }
    }
    match count {
        0 => return Err("This exact text is not in the requested scope.".into()),
        n if n > 1 && args.flag("all") != Some(true) => {
            return Err(format!("This text occurs {n} times. Give a longer piece, specify a cell or set “all”."));
        }
        _ => {}
    }
    // Сначала готовим копии. Смена меток всех таблиц и правка текста — один шаг отмены.
    let mut changed = Vec::new();
    for (id, hits) in tables {
        let original = t.tables.get(id).unwrap();
        let mut table = original.clone();
        for (r, c) in hits {
            let cell = &mut table.rows[r][c];
            cell.face = cell.last_face();
            commands::replace(&mut cell.edit, args)?;
            cell.edit.clear_history();
        }
        if &table != original {
            changed.push((id, table));
        }
    }
    t.edit.undo_group(|e| -> Result<(), String> {
        if body > 0 {
            commands::replace(e, args)?;
        }
        for (id, table) in changed {
            crate::settle::swap(e, id, t.tables.add(table));
        }
        Ok(())
    })?;
    Ok(json!({ "replaced": count }))
}

fn style(e: &mut TextEdit, styles: &Styles, spare: Option<&mut Face>, picked: &[Paragraph], args: &Args) -> Result<(), String> {
    let block = args.text("style").and_then(|name| STYLES.iter().find(|(n, _)| *n == name).map(|(_, b)| *b));
    let align = args.text("align").and_then(Align::parse);
    let font = args.text("font").map(str::trim);
    if font.is_some_and(|f| f.is_empty() || f.len() > 255 || f.chars().any(char::is_control)) {
        return Err("Give a font family such as Arial.".into());
    }
    let size = match (args.whole("size"), args.whole("halfPoints")) {
        (None, None) => None,
        (Some(n @ 0..=1638), None) => Some((n * 2) as u16),
        (None, Some(n @ 2..=3276)) => Some(n as u16),
        _ => return Err("Give either size in points (1–1638, 0 to reset) or halfPoints (2–3276).".into()),
    };
    if block.is_none() && align.is_none() && font.is_none() && size.is_none() {
        return Err("Specify a style, alignment, font or size.".into());
    }
    let part = if let Some(text) = args.text("text") {
        if picked.len() != 1 || block.is_some() || align.is_some() || text.is_empty() {
            return Err("Use “text” only with font or size and one paragraph.".into());
        }
        let r = body_range(&picked[0], e.blocks().len());
        let body = &e.text[r.clone()];
        let Some(i) = body.find(text).filter(|i| body.rfind(text) == Some(*i)) else {
            return Err("The exact text must occur once in this paragraph.".into());
        };
        Some(r.start + i..r.start + i + text.len())
    } else {
        None
    };
    let mut blocks = e.blocks().to_vec();
    if let Some(b) = block {
        let lines = picked[0].lines.start..picked[picked.len() - 1].lines.end;
        blocks[lines].iter_mut().filter(|line| **line != Block::Rule).for_each(|line| *line = b);
    }
    let mut marks = e.marks().to_vec();
    let mut spare = spare;
    // Один проход по пометкам на группу одинаковых абзацев, а не на каждый абзац документа.
    let kind = |p: &Paragraph| blocks[p.lines.start];
    for group in picked.chunk_by(|a, b| kind(a) == kind(b)) {
        if align.is_none() && font.is_none() && size.is_none() {
            break;
        }
        let b = kind(&group[0]);
        if b == Block::Rule {
            continue;
        }
        // В блоке кода поле ввода удаляет все пометки, включая шрифт и выравнивание.
        if b == Block::Code {
            return Err("Code paragraphs use a fixed font, size and alignment. Change the paragraph style first.".into());
        }
        let range = group[0].range.start..group[group.len() - 1].range.end;
        let base = styles.of(b);
        let change = |f: &mut Face| {
            if let Some(a) = align {
                f.align = a;
            }
            if let Some(font) = font {
                f.font = (!font.eq_ignore_ascii_case("default") && !font.eq_ignore_ascii_case(&base.font)).then(|| font.to_owned());
            }
            if let Some(size) = size {
                f.size = (size != 0 && size != base.size).then_some(size);
            }
        };
        if e.text.is_empty()
            && let Some(face) = spare.as_deref_mut()
        {
            change(face);
        } else if !range.is_empty() {
            recolor(&mut marks, part.clone().unwrap_or(range), change);
        } else if picked.len() == 1 {
            return Err("Write text in the empty final paragraph before setting its formatting.".into());
        }
    }
    e.finish_composition();
    e.undo_group(|e| {
        e.set_blocks(blocks);
        e.set_marks(marks);
        if font.is_some() && e.marks().iter().any(|m| m.mark == Mark::Code) {
            // Как в панели шрифтов: выбранное семейство заменяет моноширинное начертание.
            let (a, b) = e.range();
            let r = part.unwrap_or(picked[0].range.start..picked[picked.len() - 1].range.end);
            e.set_selection(r.start, r.end);
            e.remove_mark(&Mark::Code);
            e.set_selection(a, b);
        }
    });
    Ok(())
}

fn insertion(e: &TextEdit, all: &[Paragraph], args: &Args) -> Result<Range<usize>, String> {
    let after = args.whole("after").unwrap_or(0);
    if after > all.len() {
        return Err(format!("There are {} paragraphs.", all.len()));
    }
    // В пустом документе единственный абзац занимает место будущего текста.
    let at = if after == 0 { 0 } else { all[after - 1].lines.end };
    Ok(if e.text.is_empty() && e.blocks() == [Block::Paragraph] { 0..1 } else { at..at })
}

/// Абзацы документа и ячейки правим одинаково. У пустой ячейки есть ещё вид будущего текста.
fn edit(e: &mut TextEdit, styles: &Styles, spare: Option<&mut Face>, name: &str, args: &Args) -> Result<Value, String> {
    let all = paragraphs(e);
    let picked = &all[args.span(all.len())?];
    let lines = picked[0].lines.start..picked[picked.len() - 1].lines.end;
    let range = picked[0].range.start..picked[picked.len() - 1].range.end;
    if matches!(name, "write" | "style") && table::anchors(e).iter().any(|(r, _)| range.contains(&r.start)) {
        return Err("Address a cell using table, row and column. To delete a table, use `remove`.".into());
    }
    match name {
        "write" | "insert" => {
            let lines = if name == "insert" { insertion(e, &all, args)? } else { lines };
            let html = args.text("html").ok_or("Give html or rows.")?;
            // Не теряем оформление на круге read → write: HTML не описывает все свойства файла.
            if name == "write"
                && picked.len() == 1
                && !html.is_empty()
                && html == face::html_range(e, body_range(&picked[0], e.blocks().len()))
            {
                return Ok(json!({ "total": all.len() }));
            }
            let mut new = parse(html)?;
            if e.text.is_empty()
                && let Some(f) = spare
            {
                recolor(&mut new.marks, 0..new.text.len(), |m| *m = Face { color: m.color, ..f.clone() });
            }
            splice(e, lines, Some(new));
        }
        "remove" => splice(e, lines, None),
        "style" => style(e, styles, spare, picked, args)?,
        _ => return Err(format!("There is no command “{name}”.")),
    }
    Ok(json!({ "total": paragraphs(e).len() }))
}

fn rows(args: &Args) -> Result<Vec<Vec<String>>, String> {
    if args.text("html").is_some() {
        return Err("Give html or rows, not both.".into());
    }
    let rows: Vec<_> = args.rows("rows").collect();
    let width = rows.first().map_or(0, |r| r.len());
    if width == 0 || rows.len().saturating_mul(width) > table::MOST || rows.iter().any(|r| r.len() != width) {
        return Err(format!("Give a rectangular array of 1 to {} cells.", table::MOST));
    }
    let text = |cell: &Value| match cell {
        Value::Null => Ok(String::new()),
        Value::String(s) if s.contains(ANCHOR) => Err("Table markers cannot be inserted as text.".into()),
        Value::String(s) => Ok(s.replace("\r\n", "\n").replace('\r', "\n")),
        v => Ok(v.to_string()),
    };
    rows.into_iter().map(|r| r.iter().map(text).collect()).collect()
}

fn insert_table(t: &mut Text, args: &Args) -> Result<Value, String> {
    let all = paragraphs(&t.edit);
    let lines = insertion(&t.edit, &all, args)?;
    let table = all.iter().take_while(|p| p.lines.start < lines.start).count() + 1;
    let id = t.tables.add(table::of_plain(&rows(args)?));
    let new = Content { text: ANCHOR.into(), marks: vec![table::anchor(0, id)], blocks: vec![Block::Paragraph], breaks: Vec::new() };
    splice(&mut t.edit, lines, Some(new));
    Ok(json!({ "table": table, "total": paragraphs(&t.edit).len() }))
}

fn edit_rows(t: &mut Text, id: u64, name: &str, args: &Args) -> Result<Value, String> {
    let table = t.tables.get(id).unwrap();
    let total = table.rows.len();
    match name {
        "insert" => {
            let at = args.whole("after").unwrap_or(0);
            let rows = rows(args)?;
            let n = rows.len();
            if at > total || rows[0].len() != table.columns() {
                return Err(format!("This table has {total} rows and {} columns.", table.columns()));
            }
            if (total + n) * table.columns() > table::MOST {
                return Err(format!("A table can have at most {} cells.", table::MOST));
            }
            // Нельзя молча потерять текст, попавший под объединённую ячейку.
            if table.cells().any(|((r, _), cell)| r < at && at < r + cell.span.0) {
                return Err("Insert before or after the merged cell, not through it.".into());
            }
            t.change_table(id, |table| {
                // Одну строку строит сама таблица, остальные получат её оформление.
                table.insert_row(at, at.saturating_sub(1));
                let blank = table.rows[at].clone();
                let added = rows.into_iter().map(|row| {
                    let mut cells = blank.clone();
                    for (cell, text) in cells.iter_mut().zip(row) {
                        if !text.is_empty() {
                            if let Some(mark) = cell.face.mark() {
                                cell.edit.set_mark(mark);
                            }
                            cell.edit.insert(&text);
                            cell.edit.clear_history();
                        }
                    }
                    cells
                });
                table.rows.splice(at..at + 1, added);
            });
            Ok(json!({ "rows": total + n }))
        }
        "remove" => {
            let gone = args.span(total)?;
            let left = total - gone.len();
            if left == 0 {
                return Err("To delete the whole table, remove its document paragraph without specifying table.".into());
            }
            t.change_table(id, |table| {
                table.remove_rows(gone);
            });
            Ok(json!({ "rows": left }))
        }
        _ => Err("Specify row and column to edit paragraphs inside a cell.".into()),
    }
}

impl Commands for Text {
    type Mark = Content;
    type Place = Range<usize>;

    fn commands() -> &'static [Command] {
        &ALL
    }

    fn perform(&mut self, name: &str, args: &Args) -> Result<Value, String> {
        match name {
            "read" => return read(self, scope(self, args)?, args),
            "find" => return find(self, args),
            _ => self.leave_cell(),
        }
        let scope = scope(self, args)?;
        let has_rows = args.rows("rows").next().is_some();
        let answer = match scope {
            _ if name == "replace" => replace(self, scope, args),
            Scope::Table(id) => edit_rows(self, id, name, args),
            Scope::Document if has_rows => insert_table(self, args),
            Scope::Document => edit(&mut self.edit, &self.styles, None, name, args),
            Scope::Cell(_, _) if has_rows => Err("A cell cannot contain another table.".into()),
            Scope::Cell(id, (r, c)) => {
                let mut cell = self.tables.get(id).unwrap().rows[r][c].clone();
                cell.face = cell.last_face();
                let answer = edit(&mut cell.edit, &self.styles, Some(&mut cell.face), name, args)?;
                cell.edit.clear_history();
                self.change_table(id, |table| table.rows[r][c] = cell);
                Ok(answer)
            }
        }?;
        // Помощник уже перенёс оформление и метки: это не набор с клавиатуры.
        *self.desk = Default::default();
        Ok(answer)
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
#[path = "commands_tests.rs"]
mod tests;
