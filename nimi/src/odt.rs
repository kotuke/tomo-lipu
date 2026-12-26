//! Чтение текстов OpenDocument (`.odt`): так сохраняют LibreOffice и OpenOffice.

use std::collections::{BTreeMap, HashMap};

use rune::Block;
use shelf::ooxml::{Child, Node, Package, hex_color};
use shelf::{Imported, tr};

use crate::draft::{Draft, Look, Numbers, Piece, block_of_style, safe_url, text_color};
use crate::face::{Align, Face};
use crate::table::{MOST, PAGE_WIDTH, Table};
use crate::text::Text;

struct Style {
    name: String,
    parent: Option<String>,
    list: Option<String>,
    outline: Option<u8>,
    border: bool,
    look: Look,
    scale: Option<f32>,
    align: Option<Align>,
}

/// Уровень списка: точка или счёт с числа.
type Level = Option<u32>;

fn points(length: &str) -> Option<f32> {
    let units = [("pt", 1.0), ("in", 72.0), ("cm", 72.0 / 2.54), ("mm", 72.0 / 25.4), ("pc", 12.0), ("px", 0.75)];
    let n = units.iter().find_map(|(unit, factor)| Some(length.strip_suffix(unit)?.trim().parse::<f32>().ok()? * factor))?;
    (n > 0.0 && n < 100_000.0).then_some(n)
}

fn half(n: f32) -> Option<u16> {
    let n = n.round() as u16;
    (1..=3276).contains(&n).then_some(n)
}

fn repeats(n: &Node, key: &str) -> Result<usize, String> {
    let count = n.attr(key).map_or(1, |s| s.parse().unwrap_or(usize::MAX));
    (1..=MOST).contains(&count).then_some(count).ok_or_else(large)
}

fn large() -> String {
    tr!("The file is too large.").to_owned()
}

#[derive(Default)]
struct Reader {
    /// По семейству и имени: у абзацев и букв имена свои.
    styles: BTreeMap<(bool, String), Style>,
    columns: HashMap<String, (Option<f32>, Option<f32>)>,
    cells: HashMap<String, (Option<u32>, bool)>,
    depth: usize,
    copied: usize,
    lists: HashMap<String, Vec<(u8, Level)>>,
    numbers: Numbers<String>,
    draft: Draft,
    /// Номер безымянного продолжения списка.
    list: usize,
}

pub fn read(mut pkg: Package) -> Result<Vec<Imported<Text>>, String> {
    if pkg.is_locked() {
        return Err(tr!("The file is password-protected.").into());
    }
    let bad = || tr!("The file isn’t an OpenDocument text.").to_owned();
    let root = pkg.part("content.xml")?.ok_or_else(bad)?;
    let body = root.find(&["body", "text"]).ok_or_else(bad)?;
    let mut r = Reader::default();
    let common = pkg.part("styles.xml")?;
    let mut fonts = HashMap::new();
    for part in common.iter().chain([&root]) {
        let faces = part.child("font-face-decls").into_iter().flat_map(|f| f.nodes());
        fonts.extend(faces.filter_map(|f| Some((f.attr("name")?, f.attr("font-family")?))));
        for group in ["styles", "automatic-styles"] {
            for s in part.child(group).iter().flat_map(|g| g.nodes()) {
                r.style(s, &fonts);
            }
        }
        for m in part.child("master-styles").iter().flat_map(|m| m.nodes()) {
            let edges = m.nodes().filter(|n| n.name.starts_with("header") || n.name.starts_with("footer"));
            let full = edges.filter(|n| has_text(n)).count();
            r.draft.lost.add("header or footer was left out.", "headers or footers were left out.", full);
        }
    }
    let base = r.look(false, Some("Standard"), Look::default());
    r.draft.styles.set(Block::Paragraph, base.font, base.size);
    for ((letters, key), style) in &r.styles {
        if !letters && let Some(b) = block_of_style(&style.name) {
            let look = r.look(false, Some(key), Look::default());
            r.draft.styles.set(b, look.font, look.size);
        }
    }
    r.blocks(body, &mut Vec::new())?;
    Ok(r.draft.trimmed().finish())
}

fn has_text(n: &Node) -> bool {
    n.children.iter().any(|c| match c {
        Child::Text(t) => t.contains(char::is_alphanumeric),
        Child::Node(n) => has_text(n),
    })
}

/// LibreOffice прячет знаки имени за `_20_`.
fn readable(name: &str) -> String {
    let mut out = String::new();
    let mut rest = name;
    while let Some(at) = rest.find('_') {
        out += &rest[..at];
        let tail = &rest[at + 1..];
        let code = tail.split_once('_').and_then(|(hex, after)| Some((char::from_u32(u32::from_str_radix(hex, 16).ok()?)?, after)));
        match code {
            Some((c, after)) => {
                out.push(c);
                rest = after;
            }
            None => {
                out.push('_');
                rest = tail;
            }
        }
    }
    out + rest
}

impl Reader {
    fn style(&mut self, s: &Node, fonts: &HashMap<&str, &str>) {
        let name = match s.attr("name") {
            Some(n) => n,
            None if s.name == "default-style" => "",
            None => return,
        };
        if matches!(s.name.as_str(), "list-style" | "outline-style") {
            let levels = s.nodes().filter_map(|l| {
                let level = l.attr_as::<u8>("level")?.checked_sub(1)?;
                Some(match l.name.as_str() {
                    "list-level-style-number" => {
                        // Уровень без формата номера виден как обычный отступ.
                        l.attr("num-format").filter(|f| !f.is_empty())?;
                        (level, Some(l.attr_as("start-value").unwrap_or(1)))
                    }
                    _ => (level, None),
                })
            });
            self.lists.insert(name.to_owned(), levels.collect());
            return;
        }
        let letters = match s.attr("family") {
            Some("text") => true,
            Some("paragraph") => false,
            Some("table-column") => {
                if let Some(p) = s.child("table-column-properties") {
                    let width = p.attr("column-width").and_then(points);
                    let share = p
                        .attr("rel-column-width")
                        .and_then(|v| v.strip_suffix('*')?.parse::<f32>().ok())
                        .filter(|s| *s > 0.0 && s.is_finite());
                    self.columns.insert(name.into(), (width, share));
                }
                return;
            }
            Some("table-cell") => {
                if let Some(p) = s.child("table-cell-properties") {
                    let fill = p.attr("background-color").and_then(|s| hex_color(s.trim_start_matches('#')));
                    let lined = ["border", "border-top", "border-bottom", "border-left", "border-right"]
                        .iter()
                        .any(|k| p.attr(k).is_some_and(|s| s != "none"));
                    self.cells.insert(name.into(), (fill, lined));
                }
                return;
            }
            _ => return,
        };
        let t = s.child("text-properties");
        let get = |key: &str| t.and_then(|t| t.attr(key));
        let font = get("font-name").and_then(|f| fonts.get(f).copied()).or_else(|| get("font-family")).or_else(|| get("font-name"));
        let font =
            font.and_then(|f| f.split(',').next()).map(|f| f.trim_matches([' ', '\'', '"'])).filter(|f| !f.is_empty() && f.len() <= 256);
        let line = |key: &str| get(key).map(|v| v != "none");
        let look = Look {
            bold: get("font-weight").map(|w| w == "bold" || w.parse::<u32>().is_ok_and(|w| w >= 600)),
            italic: get("font-style").map(|v| v != "normal"),
            underline: line("text-underline-style"),
            strike: line("text-line-through-style").or_else(|| line("text-line-through-type")),
            code: None,
            font: font.map(Into::into),
            size: get("font-size").and_then(points).and_then(|n| half(n * 2.0)),
            hidden: get("display").map(|v| v == "none"),
            color: get("color").map(|c| hex_color(c.trim_start_matches('#')).and_then(text_color)),
        };
        let p = s.child("paragraph-properties");
        let edge = |key: &str| p.and_then(|p| p.attr(key)).is_some_and(|v| v != "none");
        let style = Style {
            name: readable(s.attr("display-name").unwrap_or(name)),
            parent: s.attr("parent-style-name").map(Into::into),
            list: s.attr("list-style-name").filter(|l| !l.is_empty()).map(Into::into),
            outline: s.attr_as("default-outline-level"),
            border: edge("border-bottom") || edge("border-top"),
            scale: get("font-size").and_then(|s| s.strip_suffix('%')?.parse::<f32>().ok()).map(|n| n / 100.0),
            align: p.and_then(|p| match p.attr("text-align")? {
                "start" => Some(Align::Start),
                "end" => Some(Align::End),
                name => Align::parse(name),
            }),
            look,
        };
        self.styles.insert((letters, name.to_owned()), style);
    }

    fn chain<'a>(&'a self, letters: bool, name: Option<&str>) -> impl Iterator<Item = &'a Style> {
        let first = name.and_then(|n| self.styles.get(&(letters, n.to_owned())));
        std::iter::successors(first, move |s| self.styles.get(&(letters, s.parent.clone()?))).take(20)
    }

    fn look(&self, letters: bool, name: Option<&str>, mut base: Look) -> Look {
        let styles: Vec<_> = self.chain(letters, name).chain(self.styles.get(&(letters, String::new()))).collect();
        for s in styles.into_iter().rev() {
            if let Some(scale) = s.scale {
                let size = base.size.unwrap_or(self.draft.styles.of(Block::Paragraph).size);
                base.size = half(f32::from(size) * scale);
            }
            base = s.look.clone().over(&base);
        }
        base
    }

    /// Абзацы, списки и таблицы. `lists` это открытые списки снаружи внутрь: имя стиля и номер списка.
    fn blocks(&mut self, n: &Node, lists: &mut Vec<(Option<String>, String)>) -> Result<(), String> {
        n.nodes().try_for_each(|c| self.element(c, lists))
    }

    fn element(&mut self, c: &Node, lists: &mut Vec<(Option<String>, String)>) -> Result<(), String> {
        match c.name.as_str() {
            "h" | "p" => self.paragraph(c, None),
            "list" => self.items(c, lists)?,
            "table" => self.table(c)?,
            "tracked-changes" => {
                let n = c.nodes().count();
                self.draft.lost.add("tracked change was accepted.", "tracked changes were accepted.", n);
            }
            "section" | "index-body" | "index-title" | "table-of-content" | "illustration-index" | "table-index" | "object-index"
            | "user-index" | "alphabetical-index" | "bibliography" => self.blocks(c, lists)?,
            "frame" | "custom-shape" | "rect" | "line" | "g" | "control" => self.object(c),
            _ => {}
        }
        Ok(())
    }

    fn items(&mut self, list: &Node, lists: &mut Vec<(Option<String>, String)>) -> Result<(), String> {
        let style = list.attr("style-name").map(ToOwned::to_owned).or_else(|| lists.last().and_then(|l| l.0.clone()));
        let id = match lists.first() {
            Some((_, id)) => id.clone(),
            // Список с тем же стилем и пометкой «продолжить» считает дальше.
            None if list.attr("continue-numbering") == Some("true") || list.attr("continue-list").is_some() => {
                format!("{}#{}", style.as_deref().unwrap_or_default(), self.list)
            }
            None => {
                self.list += 1;
                format!("{}#{}", style.as_deref().unwrap_or_default(), self.list)
            }
        };
        lists.push((style, id));
        for item in list.nodes() {
            let mut first = item.name == "list-item";
            for c in item.nodes() {
                match c.name.as_str() {
                    "p" | "h" => {
                        let depth = lists.len() as u8 - 1;
                        // Второй абзац пункта это его продолжение, своего знака у него нет.
                        let place = std::mem::take(&mut first).then(|| (lists.last().cloned().unwrap_or_default(), depth));
                        self.paragraph(c, place);
                    }
                    "list" => self.items(c, lists)?,
                    _ => self.element(c, lists)?,
                }
            }
        }
        lists.pop();
        Ok(())
    }

    fn paragraph(&mut self, p: &Node, place: Option<((Option<String>, String), u8)>) {
        let name = p.attr("style-name");
        let named = self.chain(false, name).find_map(|s| block_of_style(&s.name)).or_else(|| block_of_style(&readable(name?)));
        let outline = self.chain(false, name).find_map(|s| s.outline).filter(|l| *l > 0);
        let mut number = None;
        let block = if p.name == "h" {
            Block::Heading(p.attr_as("outline-level").or(outline).unwrap_or(1)).normalize()
        } else if let Some(b) = named.filter(|b| b.is_heading() || *b == Block::Code) {
            b
        } else if let Some(((style, id), depth)) = place {
            let style = style.or_else(|| self.chain(false, name).find_map(|s| s.list.clone()));
            let level = style.and_then(|s| self.lists.get(&s)?.iter().find(|(l, _)| *l == depth).map(|(_, k)| *k));
            match level {
                Some(Some(start)) => {
                    number = Some(self.numbers.next(id, depth, start));
                    Block::Numbered(depth).normalize()
                }
                Some(None) => Block::Bullet(depth).normalize(),
                None => named.unwrap_or(Block::Paragraph),
            }
        } else {
            named.unwrap_or(Block::Paragraph)
        };
        let look = self.look(false, name, Look::default());
        let mut end = look.face(block, &self.draft.styles);
        end.align = self.chain(false, name).chain(self.styles.get(&(false, String::new()))).find_map(|s| s.align).unwrap_or_default();
        let mut out = Vec::new();
        let mut spaced = true;
        self.inline(p, block, &look, None, &mut out, &mut spaced);
        let bordered = self.chain(false, name).any(|s| s.border);
        if bordered && out.iter().all(|(t, _)| t.trim().is_empty()) {
            return self.draft.paragraph(Block::Rule, None, Face::default(), Vec::new());
        }
        self.draft.paragraph(block, number, end, out);
    }

    fn table(&mut self, t: &Node) -> Result<(), String> {
        if self.depth >= 20 {
            return Err(large());
        }
        self.depth += 1;
        let mut parts = Vec::new();
        table_parts(t, &mut parts);
        let mut columns = Vec::new();
        let mut rows = Vec::new();
        let mut lined = false;
        let mut count = 0;
        for part in parts {
            if part.name == "table-column" {
                let n = repeats(part, "number-columns-repeated")?;
                if columns.len() + n > MOST {
                    return Err(large());
                }
                let width = self.columns.get(part.attr("style-name").unwrap_or_default()).copied().unwrap_or_default();
                columns.extend(std::iter::repeat_n(width, n));
                continue;
            }
            let copies = repeats(part, "number-rows-repeated")?;
            if rows.len() + copies > MOST {
                return Err(large());
            }
            let mut row = Vec::new();
            // Закрытые места восстановит Table::checked из размеров видимых ячеек.
            for c in part.all("table-cell") {
                let n = repeats(c, "number-columns-repeated")?;
                count += n * copies;
                if count > MOST {
                    return Err(large());
                }
                let outer = self.draft.cell();
                self.blocks(c, &mut Vec::new())?;
                let mut cell = self.draft.end_cell(outer);
                let name = c.attr("style-name").or_else(|| part.attr("default-cell-style-name")).unwrap_or_default();
                if let Some(&(fill, border)) = self.cells.get(name) {
                    cell.fill = fill.filter(|f| *f != 0xFF_FFFF);
                    lined |= border;
                }
                cell.span = (repeats(c, "number-rows-spanned")?, repeats(c, "number-columns-spanned")?);
                // Лимит на распаковку повторов: одна строка может хранить целую книгу.
                let bytes = cell.edit.text.len() + std::mem::size_of_val(cell.edit.marks());
                self.copied += (n * copies - 1) * bytes;
                if self.copied > 128 << 20 {
                    return Err(large());
                }
                row.extend(std::iter::repeat_n(cell, n));
            }
            rows.extend(std::iter::repeat_n(row, copies));
        }
        self.depth -= 1;
        let total: f32 = columns.iter().filter_map(|c| c.1).sum();
        let widths =
            columns.into_iter().map(|(width, share)| width.unwrap_or_else(|| share.map_or(0.0, |s| PAGE_WIDTH * (s / total)))).collect();
        let table = Table::checked(widths, rows, lined).ok_or_else(large)?;
        if self.depth > 0 {
            self.draft.nested(&table);
        } else {
            self.draft.table(table);
        }
        Ok(())
    }

    /// `spaced` помнит, что перед текстом уже стоит пробел: подряд идущие пробелы в XML это один.
    fn inline(&mut self, n: &Node, block: Block, look: &Look, link: Option<&str>, out: &mut Vec<Piece>, spaced: &mut bool) {
        for c in &n.children {
            let c = match c {
                Child::Text(t) => {
                    let mut text = String::new();
                    for ch in t.chars() {
                        let blank = matches!(ch, ' ' | '\t' | '\n' | '\r');
                        if !(blank && *spaced) {
                            text.push(if blank { ' ' } else { ch });
                        }
                        *spaced = blank;
                    }
                    self.put(block, text, look, link, out);
                    continue;
                }
                Child::Node(c) => c,
            };
            match c.name.as_str() {
                "span" => {
                    let own = self.look(true, c.attr("style-name"), look.clone());
                    self.inline(c, block, &own, link, out, spaced);
                }
                "a" => {
                    let href = c.attr("href").unwrap_or_default();
                    let url = safe_url(href);
                    if url.is_none() && !href.starts_with('#') {
                        self.draft.lost.add("link became plain text.", "links became plain text.", 1);
                    }
                    self.inline(c, block, look, url.as_deref().or(link), out, spaced);
                }
                "s" => {
                    let n = c.attr_as::<usize>("c").unwrap_or(1).min(1000);
                    self.put(block, " ".repeat(n), look, link, out);
                    *spaced = false;
                }
                "tab" => {
                    self.put(block, "\t".into(), look, link, out);
                    *spaced = false;
                }
                "line-break" => {
                    self.put(block, "\n".into(), look, link, out);
                    *spaced = true;
                }
                "note" => self.draft.lost.add("footnote was left out.", "footnotes were left out.", 1),
                "annotation" => self.draft.lost.add("comment was left out.", "comments were left out.", 1),
                "frame" | "custom-shape" | "rect" | "line" | "g" | "control" => self.object(c),
                "annotation-end" | "ruby-text" | "soft-page-break" | "change" | "change-start" | "change-end" => {}
                _ => self.inline(c, block, look, link, out, spaced),
            }
        }
    }

    fn put(&self, block: Block, text: String, look: &Look, link: Option<&str>, out: &mut Vec<Piece>) {
        if !text.is_empty() && look.hidden != Some(true) {
            out.push((text, look.marks(link, block, &self.draft.styles)));
        }
    }

    fn object(&mut self, n: &Node) {
        if n.name != "line" && n.contains("text-box") {
            self.draft.lost.add("text box was left out.", "text boxes were left out.", 1);
        } else {
            self.draft.lost.add("image or object was left out.", "images or objects were left out.", 1);
        }
    }
}

fn table_parts<'a>(t: &'a Node, out: &mut Vec<&'a Node>) {
    for n in t.nodes() {
        match n.name.as_str() {
            "table-column" | "table-row" => out.push(n),
            "table-header-columns" | "table-columns" | "table-column-group" | "table-header-rows" | "table-rows" | "table-row-group" => {
                table_parts(n, out)
            }
            _ => {}
        }
    }
}
