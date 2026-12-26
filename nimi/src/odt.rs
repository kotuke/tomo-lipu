//! Чтение текстов OpenDocument (`.odt`): так сохраняют LibreOffice и OpenOffice.

use std::collections::HashMap;

use rune::Block;
use shelf::ooxml::{Child, Node, Package, hex_color};
use shelf::{Imported, tr};

use crate::draft::{Draft, Look, Numbers, Piece, block_of_style, is_monospaced, safe_url, text_color};
use crate::text::Text;

struct Style {
    name: String,
    parent: Option<String>,
    list: Option<String>,
    outline: Option<u8>,
    border: bool,
    look: Look,
}

/// Уровень списка: точка или счёт с числа.
type Level = Option<u32>;

struct Reader {
    /// По семейству и имени: у абзацев и букв имена свои.
    styles: HashMap<(bool, String), Style>,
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
    let mut r = Reader { styles: HashMap::new(), lists: HashMap::new(), numbers: Numbers::default(), draft: Draft::default(), list: 0 };
    let common = pkg.part("styles.xml")?;
    for part in common.iter().chain([&root]) {
        let fonts: HashMap<&str, &str> =
            part.child("font-face-decls").iter().flat_map(|f| f.nodes()).filter_map(|f| Some((f.attr("name")?, f.attr("font-family")?))).collect();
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
    r.blocks(body, &mut Vec::new());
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
        let Some(name) = s.attr("name") else { return };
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
            _ => return,
        };
        let t = s.child("text-properties");
        let get = |key: &str| t.and_then(|t| t.attr(key));
        let font = get("font-name").and_then(|f| fonts.get(f).copied()).or_else(|| get("font-family"));
        let line = |key: &str| get(key).map(|v| v != "none");
        let look = Look {
            bold: get("font-weight").map(|w| w == "bold" || w.parse::<u32>().is_ok_and(|w| w >= 600)),
            italic: get("font-style").map(|v| v != "normal"),
            underline: line("text-underline-style"),
            strike: line("text-line-through-style").or_else(|| line("text-line-through-type")),
            code: font.map(is_monospaced),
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
            look,
        };
        self.styles.insert((letters, name.to_owned()), style);
    }

    fn chain<'a>(&'a self, letters: bool, name: Option<&str>) -> impl Iterator<Item = &'a Style> {
        let first = name.and_then(|n| self.styles.get(&(letters, n.to_owned())));
        std::iter::successors(first, move |s| self.styles.get(&(letters, s.parent.clone()?))).take(20)
    }

    /// Базовый стиль абзаца это и есть обычный текст: его вид задаёт приложение.
    fn look(&self, letters: bool, name: Option<&str>) -> Look {
        let own = self.chain(letters, name).filter(|s| letters || s.parent.is_some());
        own.fold(Look::default(), |look, s| look.over(&s.look))
    }

    /// Абзацы, списки и таблицы. `lists` это открытые списки снаружи внутрь: имя стиля и номер списка.
    fn blocks(&mut self, n: &Node, lists: &mut Vec<(Option<String>, String)>) {
        n.nodes().for_each(|c| self.element(c, lists));
    }

    fn element(&mut self, c: &Node, lists: &mut Vec<(Option<String>, String)>) {
        match c.name.as_str() {
            "h" | "p" => self.paragraph(c, None),
            "list" => self.items(c, lists),
            "table" => {
                self.draft.table();
                self.rows(c);
            }
            "tracked-changes" => {
                let n = c.nodes().count();
                self.draft.lost.add("tracked change was accepted.", "tracked changes were accepted.", n);
            }
            "section" | "index-body" | "index-title" | "table-of-content" | "illustration-index" | "table-index" | "object-index"
            | "user-index" | "alphabetical-index" | "bibliography" => self.blocks(c, lists),
            "frame" | "custom-shape" | "rect" | "line" | "g" | "control" => self.object(c),
            _ => {}
        }
    }

    fn items(&mut self, list: &Node, lists: &mut Vec<(Option<String>, String)>) {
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
                    "list" => self.items(c, lists),
                    _ => self.element(c, lists),
                }
            }
        }
        lists.pop();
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
        let look = self.look(false, name);
        let mut out = Vec::new();
        let mut spaced = true;
        self.inline(p, &look, None, &mut out, &mut spaced);
        let bordered = self.chain(false, name).any(|s| s.border);
        if bordered && out.iter().all(|(t, _)| t.trim().is_empty()) {
            return self.draft.paragraph(Block::Rule, None, Vec::new());
        }
        self.draft.paragraph(block, number, out);
    }

    fn rows(&mut self, t: &Node) {
        for r in t.nodes() {
            match r.name.as_str() {
                "table-row" => {
                    let cells = r.nodes().filter(|c| c.name == "table-cell").map(|c| {
                        let mut out = Vec::new();
                        self.cell(c, &mut out);
                        out
                    });
                    let cells = cells.collect();
                    self.draft.row(cells);
                }
                "table-header-rows" | "table-rows" | "table-row-group" => self.rows(r),
                _ => {}
            }
        }
    }

    fn cell(&mut self, n: &Node, out: &mut Vec<Piece>) {
        for c in n.nodes() {
            match c.name.as_str() {
                "p" | "h" => {
                    if !out.is_empty() {
                        out.push((" ".into(), Vec::new()));
                    }
                    let look = self.look(false, c.attr("style-name"));
                    self.inline(c, &look, None, out, &mut true);
                }
                "list" | "list-item" | "list-header" | "section" | "table" | "table-row" | "table-cell" | "table-header-rows" => {
                    self.cell(c, out);
                }
                _ => {}
            }
        }
    }

    /// `spaced` помнит, что перед текстом уже стоит пробел: подряд идущие пробелы в XML это один.
    fn inline(&mut self, n: &Node, look: &Look, link: Option<&str>, out: &mut Vec<Piece>, spaced: &mut bool) {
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
                    self.put(text, look, link, out);
                    continue;
                }
                Child::Node(c) => c,
            };
            match c.name.as_str() {
                "span" => {
                    let own = self.look(true, c.attr("style-name")).over(look);
                    self.inline(c, &own, link, out, spaced);
                }
                "a" => {
                    let href = c.attr("href").unwrap_or_default();
                    let url = safe_url(href);
                    if url.is_none() && !href.starts_with('#') {
                        self.draft.lost.add("link became plain text.", "links became plain text.", 1);
                    }
                    self.inline(c, look, url.as_deref().or(link), out, spaced);
                }
                "s" => {
                    let n = c.attr_as::<usize>("c").unwrap_or(1).min(1000);
                    self.put(" ".repeat(n), look, link, out);
                    *spaced = false;
                }
                "tab" => {
                    self.put("\t".into(), look, link, out);
                    *spaced = false;
                }
                "line-break" => {
                    self.put("\n".into(), look, link, out);
                    *spaced = true;
                }
                "note" => self.draft.lost.add("footnote was left out.", "footnotes were left out.", 1),
                "annotation" => self.draft.lost.add("comment was left out.", "comments were left out.", 1),
                "frame" | "custom-shape" | "rect" | "line" | "g" | "control" => self.object(c),
                "annotation-end" | "ruby-text" | "soft-page-break" | "change" | "change-start" | "change-end" => {}
                _ => self.inline(c, look, link, out, spaced),
            }
        }
    }

    fn put(&self, text: String, look: &Look, link: Option<&str>, out: &mut Vec<Piece>) {
        if !text.is_empty() && look.hidden != Some(true) {
            out.push((text, look.marks(link)));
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
