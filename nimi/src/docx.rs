//! Чтение и запись документов Word (`.docx`).
//!
//! Чтение переносит то, что умеет показать приложение: заголовки, списки, цитаты, код, таблицы,
//! ссылки, начертания, шрифты и выравнивание. Формулы остаются текстом, об остальном сообщают замечания.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use rune::{Block, Mark, MarkRange, TextEdit};
use shelf::Imported;
use shelf::ooxml::{self, Child, Losses, Node, Package, Part, RELS, RelMap, esc, hex_color};
use shelf::tr;

use crate::draft::{Draft, LEVELS, Look, Piece, block_of_style, field_link, plain_name, safe_url, text_color};
use crate::face::{self, Align, Face};
use crate::table::{self, Cell, Table};
use crate::text::{Styles, Text, Type};

#[path = "docx_patch.rs"]
mod patch;

use patch::{Grid, Seg, Slot, Unit, is_plain_run};
pub use patch::{is_same, patch};

// ── Чтение: стили и списки ──────────────────────────────────────────────────────────────────────

/// Шрифты темы: заголовков и обычного текста.
#[derive(Default)]
struct Theme {
    major: Option<String>,
    minor: Option<String>,
}

impl Theme {
    fn read(root: &Node) -> Self {
        let face = |kind: &str| {
            let font = root.find(&["themeElements", "fontScheme", kind, "latin"])?.attr("typeface")?;
            Some(font.trim().to_owned()).filter(|f| !f.is_empty())
        };
        Self { major: face("majorFont"), minor: face("minorFont") }
    }

    fn font(&self, name: &str) -> Option<String> {
        if name.starts_with("major") { self.major.clone() } else { self.minor.clone() }
    }
}

fn look_of(rpr: Option<&Node>, theme: &Theme) -> Look {
    let Some(n) = rpr else { return Look::default() };
    // Кириллицу и прочие буквы вне латиницы Word берёт из `hAnsi`, но почти всегда шрифт один.
    let font = n.child("rFonts").and_then(|f| {
        let of = |theme_key: &str, key: &str| f.attr(theme_key).and_then(|t| theme.font(t)).or_else(|| f.attr(key).map(Into::into));
        of("asciiTheme", "ascii").or_else(|| of("hAnsiTheme", "hAnsi"))
    });
    Look {
        bold: n.flag("b"),
        italic: n.flag("i"),
        underline: n.flag("u"),
        strike: n.flag("strike").or_else(|| n.flag("dstrike")),
        code: None,
        hidden: n.flag("vanish"),
        color: n.val("color").map(|c| hex_color(c).and_then(text_color)),
        font,
        size: n.val("sz").and_then(half_points),
    }
}

fn half_points(s: &str) -> Option<u16> {
    s.parse::<f32>().ok().filter(|n| (1.0..=3276.0).contains(n)).map(|n| n.round() as u16)
}

/// Выравнивание абзаца. В тексте справа налево «left» значит начало строки, то есть правый край.
fn align_of(ppr: Option<&Node>) -> Option<Align> {
    let ppr = ppr?;
    let turned = ppr.flag("bidi") == Some(true);
    Some(match ppr.val("jc")? {
        "center" => Align::Center,
        "right" | "end" if !turned => Align::End,
        "left" | "start" if turned => Align::End,
        "both" | "distribute" | "lowKashida" | "mediumKashida" | "highKashida" | "thaiDistribute" => Align::Justify,
        _ => Align::Start,
    })
}

struct StyleDef {
    /// Встроенные стили называются по-английски в любой локализации Word, меняется только `id`.
    name: String,
    based_on: Option<String>,
    num: Option<String>,
    level: Option<u8>,
    outline: Option<u8>,
    align: Option<Align>,
    look: Look,
    /// Базовый стиль абзаца: начертания обычного текста задаёт приложение, из него берём шрифт.
    normal: bool,
    /// У таблицы этого стиля нарисованы границы.
    lined: bool,
}

/// Уровень списка: его вид и с какого числа он начинается.
#[derive(Clone, Copy, PartialEq)]
enum Bullet {
    None,
    Dot,
    Number(u32),
}

#[derive(Default)]
struct Lists {
    /// Общие описания: по ним Word ведёт счёт.
    abstracts: HashMap<String, Vec<(u8, Bullet)>>,
    /// Номер списка → общее описание и уровни, на которых счёт начинается заново.
    nums: HashMap<String, (String, Vec<(u8, u32)>)>,
}

impl Lists {
    fn read(root: &Node) -> Self {
        let mut out = Self::default();
        // Описание может отсылать к другому через имя стиля списка.
        let mut by_style: HashMap<&str, &str> = HashMap::new();
        let mut links: Vec<(&str, &str)> = Vec::new();
        for a in root.all("abstractNum") {
            let Some(id) = a.attr("abstractNumId") else { continue };
            if let Some(s) = a.val("styleLink") {
                by_style.insert(s, id);
            }
            if let Some(s) = a.val("numStyleLink") {
                links.push((id, s));
            }
            let levels = a.all("lvl").filter_map(|l| {
                let start = l.val("start").and_then(|s| s.parse().ok()).unwrap_or(1);
                let kind = match l.val("numFmt") {
                    Some("bullet") => Bullet::Dot,
                    Some("none") => Bullet::None,
                    _ => Bullet::Number(start),
                };
                Some((l.attr_as("ilvl")?, kind))
            });
            out.abstracts.insert(id.into(), levels.collect());
        }
        for (id, style) in links {
            if let Some(levels) = by_style.get(style).and_then(|a| out.abstracts.get(*a)).cloned() {
                out.abstracts.insert(id.into(), levels);
            }
        }
        for n in root.all("num") {
            let (Some(id), Some(a)) = (n.attr("numId"), n.val("abstractNumId")) else { continue };
            let restarts = n.all("lvlOverride").filter_map(|o| Some((o.attr_as("ilvl")?, o.val("startOverride")?.parse().ok()?))).collect();
            out.nums.insert(id.into(), (a.into(), restarts));
        }
        out
    }

    fn kind(&self, num: &str, level: u8) -> Option<Bullet> {
        let levels = self.abstracts.get(&self.nums.get(num)?.0)?;
        levels.iter().find(|(l, _)| *l == level).map(|(_, k)| *k)
    }
}

/// Сверяет номера пунктов: приложение ведёт счёт по-своему и после обычного абзаца начинает с 1.
#[derive(Default)]
struct Counting {
    word: HashMap<String, [Option<u32>; 10]>,
    seen: HashSet<String>,
    ours: [u32; LEVELS],
}

impl Counting {
    /// Учитывает абзац. `true`, если его номер в Word был другим.
    fn differs(&mut self, block: Block, source: Option<(&str, u8)>, lists: &Lists) -> bool {
        let Some(level) = block.list_level().map(usize::from) else {
            self.ours = [0; LEVELS];
            return false;
        };
        self.ours[level + 1..].fill(0);
        if !matches!(block, Block::Numbered(_)) {
            self.ours[level] = 0;
            return false;
        }
        self.ours[level] += 1;
        let Some((num, deep)) = source else { return false };
        let (Some((base, restarts)), Some(Bullet::Number(start))) = (lists.nums.get(num), lists.kind(num, deep)) else {
            return false;
        };
        let counts = self.word.entry(base.clone()).or_default();
        if self.seen.insert(num.into()) {
            for (l, start) in restarts {
                if let Some(c) = counts.get_mut(usize::from(*l)) {
                    *c = Some(start.saturating_sub(1));
                }
            }
        }
        let deep = usize::from(deep.min(8));
        counts[deep + 1..].fill(None);
        let n = counts[deep].map_or(start, |n| n.saturating_add(1));
        counts[deep] = Some(n);
        n != self.ours[level]
    }
}

// ── Чтение: текст ───────────────────────────────────────────────────────────────────────────────

/// Поле Word: команда, за ней видимый результат.
#[derive(Default)]
struct Field {
    command: String,
    result: bool,
    link: Option<String>,
}

struct Importer {
    styles: HashMap<String, StyleDef>,
    theme: Theme,
    /// Шрифт и размер, с которых начинаются все стили.
    base: Look,
    /// Стиль абзаца, у которого своего нет.
    normal: Option<String>,
    lists: Lists,
    rels: RelMap,
    fields: Vec<Field>,
    counting: Counting,
    /// В текущем абзаце встретилась горизонтальная линия.
    line: bool,
    /// Вид текущего абзаца: от него зависит, какой шрифт обычный.
    kind: Block,
    out: Draft,
    /// Откуда взялся каждый абзац. Собираем, только когда файл собираются править.
    units: Option<Vec<Unit>>,
    /// Сколько таблиц снаружи.
    deep: usize,
    too_large: bool,
}

fn deep_text(n: &Node, out: &mut String) {
    for c in &n.children {
        match c {
            Child::Node(c) if c.name == "t" => out.push_str(&c.text()),
            Child::Node(c) => deep_text(c, out),
            Child::Text(_) => {}
        }
    }
}

impl Importer {
    /// Стиль и все, на которых он основан, от ближайшего.
    fn chain<'a>(&'a self, id: Option<&'a str>) -> impl Iterator<Item = &'a StyleDef> {
        let first = id.and_then(|id| self.styles.get(id));
        // Предел спасает от стилей, основанных друг на друге по кругу.
        std::iter::successors(first, |s| self.styles.get(s.based_on.as_deref()?)).take(20)
    }

    /// Начертания, шрифт и размер стиля. `id` пуст у абзаца без стиля.
    fn paragraph_look(&self, id: Option<&str>) -> Look {
        let id = id.filter(|id| self.styles.contains_key(*id)).or(self.normal.as_deref());
        let mut look = self.style_look(id);
        look.font = look.font.or_else(|| self.base.font.clone());
        look.size = look.size.or(self.base.size);
        look
    }

    fn style_look(&self, id: Option<&str>) -> Look {
        let mut look = Look::default();
        for s in self.chain(id) {
            let own = if s.normal { Look { font: s.look.font.clone(), size: s.look.size, ..Look::default() } } else { s.look.clone() };
            look = look.over(&own);
            let code = ["code", "inlinecode", "htmlcode", "verbatimchar", "sourcetext"];
            if look.code.is_none() && code.contains(&s.name.as_str()) {
                look.code = Some(true);
            }
        }
        look
    }

    /// Вид абзаца и, для списков, номер списка с уровнем.
    fn block(&self, ppr: Option<&Node>) -> (Block, Option<(String, u8)>) {
        let id = ppr.and_then(|p| p.val("pStyle"));
        let mut names: Vec<String> = self.chain(id).map(|s| s.name.clone()).collect();
        // Стиль без описания: Word узнаёт встроенные стили и так.
        if names.is_empty() {
            names.extend(id.map(plain_name));
        }
        for name in &names {
            let heading = name.strip_prefix("heading").and_then(|n| n.parse::<u8>().ok());
            match (name.as_str(), heading) {
                (_, Some(l)) => return (Block::Heading(l).normalize(), None),
                ("title", _) => return (Block::Heading(1), None),
                ("code" | "sourcecode" | "htmlpreformatted", _) => return (Block::Code, None),
                _ => {}
            }
        }
        let outline = ppr.and_then(|p| p.val("outlineLvl")?.parse().ok());
        if let Some(l) = outline.or_else(|| self.chain(id).find_map(|s| s.outline)).filter(|l| *l < 9) {
            return (Block::Heading(l + 1).normalize(), None);
        }
        let direct = ppr.and_then(|p| p.child("numPr"));
        let num = direct.and_then(|n| n.val("numId").map(ToOwned::to_owned)).or_else(|| self.chain(id).find_map(|s| s.num.clone()));
        // «List Bullet 2» это второй уровень, хотя в самом списке он записан первым.
        let named = names.iter().find_map(|n| {
            let (kind, rest) = n
                .strip_prefix("listbullet")
                .map(|r| (Block::Bullet(0), r))
                .or_else(|| n.strip_prefix("listnumber").map(|r| (Block::Numbered(0), r)))?;
            let level = if rest.is_empty() { 1 } else { rest.parse::<u8>().ok()? };
            Some((kind, level.saturating_sub(1)))
        });
        let level = direct.and_then(|n| n.val("ilvl")?.parse::<u8>().ok());
        let level = level.or_else(|| self.chain(id).find_map(|s| s.level)).unwrap_or(0);
        if let Some(num) = num {
            let shown = level.max(named.map_or(0, |(_, l)| l));
            let source = Some((num.clone(), level));
            match self.lists.kind(&num, level) {
                Some(Bullet::Dot) => return (Block::Bullet(shown).normalize(), source),
                Some(Bullet::Number(_)) => return (Block::Numbered(shown).normalize(), source),
                _ => {}
            }
        } else if let Some((kind, level)) = named {
            return (kind.with_level(level), None);
        }
        let quote = names.iter().any(|n| matches!(n.as_str(), "quote" | "intensequote" | "blocktext"));
        (if quote { Block::Quote } else { Block::Paragraph }, None)
    }

    fn body(&mut self, n: &Node) {
        for c in n.nodes() {
            match c.name.as_str() {
                "p" => self.paragraph(c),
                "tbl" => {
                    let (t, grid) = self.table(c);
                    self.counting.ours = [0; LEVELS];
                    if self.deep > 0 {
                        // Внутри ячейки таблица остаётся строками, и править её здесь нельзя.
                        for line in self.out.nested(&t) {
                            self.units.iter_mut().for_each(|u| u.push(Unit::locked(c, &line)));
                        }
                    } else {
                        if let Some(units) = &mut self.units {
                            units.push(Unit::table(c, t.clone(), grid));
                        }
                        self.out.table(t);
                    }
                }
                "sdt" | "sdtContent" | "customXml" | "ins" | "moveTo" => self.body(c),
                "AlternateContent" => self.object(c),
                "oMathPara" | "oMath" => {
                    let mut out = Vec::new();
                    self.equation(c, &mut out);
                    self.note(Block::Paragraph, Align::Start, c, &out, None);
                    self.out.push(Block::Paragraph, Face::default(), out);
                }
                _ => {}
            }
        }
    }

    fn paragraph(&mut self, p: &Node) {
        let ppr = p.child("pPr");
        let (mut block, source) = self.block(ppr);
        let id = ppr.and_then(|p| p.val("pStyle"));
        let align = align_of(ppr).or_else(|| self.chain(id.or(self.normal.as_deref())).find_map(|s| s.align)).unwrap_or_default();
        let mut look = self.paragraph_look(id);
        // Начертание заголовков, цитат и кода приложение задаёт само.
        if !matches!(block, Block::Paragraph | Block::Bullet(_) | Block::Numbered(_)) {
            look = Look { font: look.font, size: look.size, ..Look::default() };
        }
        let mut out = Vec::new();
        self.line = false;
        let mut segs = Vec::new();
        self.kind = block;
        self.segments(p, &look, &mut out, &mut segs);
        let edge = ppr.and_then(|p| p.child("pBdr")).is_some_and(|b| {
            b.nodes().any(|n| matches!(n.name.as_str(), "top" | "bottom" | "between") && !matches!(n.attr("val"), Some("nil" | "none")))
        });
        if (edge || self.line) && out.iter().all(|(t, _)| t.trim().is_empty()) {
            block = Block::Rule;
            out.clear();
        }
        let align = if matches!(block, Block::Rule | Block::Code) { Align::Start } else { align };
        self.note(block, align, p, &out, (block != Block::Rule).then_some(segs));
        let source = source.as_ref().map(|(n, l)| (n.as_str(), *l));
        if self.counting.differs(block, source, &self.lists) {
            self.out.lost.add("list number changed.", "list numbers changed.", 1);
        }
        let mark = look_of(ppr.and_then(|p| p.child("rPr")), &self.theme).over(&look);
        let end = Face { align, ..mark.face(block, &self.out.styles) };
        self.out.push(block, end, out);
    }

    /// Таблица и места её ячеек в файле.
    fn table(&mut self, t: &Node) -> (Table, Grid) {
        let pr = t.child("tblPr");
        let bordered = |n: &Node| n.nodes().any(|b| !matches!(b.attr("val"), None | Some("nil" | "none")));
        let own = pr.and_then(|p| p.child("tblBorders"));
        let styled = || self.chain(pr.and_then(|p| p.val("tblStyle"))).any(|s| s.lined);
        let mut lined = own.map_or_else(styled, bordered);
        let widths = t.child("tblGrid").into_iter().flat_map(|g| g.all("gridCol")).map(|c| c.attr_as::<f32>("w").unwrap_or(0.0) / 20.0);
        let widths: Vec<f32> = widths.collect();
        let mut rows = Vec::new();
        fn collect<'a>(n: &'a Node, name: &str, out: &mut Vec<&'a Node>) {
            for c in n.nodes() {
                match c.name.as_str() {
                    k if k == name => out.push(c),
                    "sdt" | "sdtContent" | "customXml" | "ins" => collect(c, name, out),
                    _ => {}
                }
            }
        }
        collect(t, "tr", &mut rows);
        let mut grid = Grid::new(t, rows.len());
        let mut lines: Vec<Vec<Cell>> = Vec::with_capacity(rows.len());
        // Столбец → ячейка сверху, которая может тянуться вниз: строка, номер в ней, ширина.
        let mut open: HashMap<usize, (usize, usize, usize)> = HashMap::new();
        for (r, row) in rows.iter().enumerate() {
            let skip = row.find(&["trPr"]).and_then(|p| p.val("gridBefore")?.parse::<usize>().ok()).unwrap_or(0).min(100);
            let mut at = skip;
            let mut line = Vec::new();
            if skip > 0 {
                line.push(Cell { span: (1, skip), ..Cell::default() });
            }
            let mut cells = Vec::new();
            collect(row, "tc", &mut cells);
            grid.rows[r].range = row.range.clone();
            const USUAL: [&str; 5] = ["tc", "trPr", "tblPrEx", "bookmarkStart", "bookmarkEnd"];
            grid.rows[r].precious = !row.nodes().all(|n| USUAL.contains(&n.name.as_str()));
            let above = std::mem::take(&mut open);
            for tc in cells {
                let pr = tc.child("tcPr");
                let right = pr.and_then(|p| p.val("gridSpan")?.parse::<usize>().ok()).unwrap_or(1).clamp(1, 1000);
                let merge = pr.and_then(|p| p.child("vMerge")).map(|m| m.attr("val") == Some("restart"));
                lined |= pr.and_then(|p| p.child("tcBorders")).is_some_and(bordered);
                let owner = above.get(&at).filter(|o| merge == Some(false) && o.2 == right).copied();
                let mut cell = self.cell(tc, &mut grid.rows[r].cells, at);
                match owner {
                    Some((up, i, _)) => {
                        lines[up][i].span.0 += 1;
                        open.insert(at, (up, i, right));
                    }
                    None => {
                        if merge.is_some() {
                            open.insert(at, (r, line.len(), right));
                        }
                        cell.fill = pr.and_then(|p| p.child("shd")?.attr("fill")).and_then(hex_color).filter(|f| *f != 0xFF_FFFF);
                        cell.span = (1, right);
                        line.push(cell);
                    }
                }
                at += right;
            }
            lines.push(line);
        }
        let t = Table::checked(widths, lines, lined).unwrap_or_else(|| {
            self.too_large = true;
            Table::new(1, 1)
        });
        (t, grid)
    }

    fn cell(&mut self, tc: &Node, slots: &mut Vec<Slot>, column: usize) -> Cell {
        let units = self.units.as_mut().map(std::mem::take);
        let outer = self.out.cell();
        let fields = std::mem::take(&mut self.fields);
        self.counting.ours = [0; LEVELS];
        self.deep += 1;
        self.body(tc);
        self.deep -= 1;
        self.fields = fields;
        let cell = self.out.end_cell(outer);
        let own = std::mem::replace(&mut self.units, units).unwrap_or_default();
        slots.push(Slot { range: tc.range.clone(), column, units: own });
        cell
    }

    fn note(&mut self, block: Block, align: Align, n: &Node, out: &[Piece], segs: Option<Vec<Seg>>) {
        if let Some(units) = &mut self.units {
            units.push(Unit::new(block, align, n, out, segs));
        }
    }

    /// Содержимое абзаца. `segs` запоминает, какой кусок XML дал какой текст.
    fn segments(&mut self, p: &Node, look: &Look, out: &mut Vec<Piece>, segs: &mut Vec<Seg>) {
        if self.units.is_none() {
            return self.inline(p, look, None, out);
        }
        for c in p.nodes().filter(|c| c.name != "pPr") {
            if c.name == "hyperlink" && c.nodes().all(is_plain_run) {
                let url = self.link(c);
                for r in c.nodes() {
                    let from = out.len();
                    self.run(r, look, url.as_deref(), out);
                    segs.push(Seg::new(r, &out[from..], Some(c.range.start..c.inner.start), self.own_look(r)));
                }
            } else {
                let from = out.len();
                self.inline_one(c, look, None, out);
                segs.push(Seg::new(c, &out[from..], None, self.own_look(c)));
            }
        }
    }

    /// Шрифт и размер, которые задал сам кусок, а не стиль абзаца.
    fn own_look(&self, r: &Node) -> Look {
        let rpr = r.child("rPr");
        look_of(rpr, &self.theme).over(&self.style_look(rpr.and_then(|p| p.val("rStyle"))))
    }

    /// Адрес ссылки. `None`, если открывать такой не стоит.
    fn link(&mut self, c: &Node) -> Option<String> {
        let rel = c.attr("id").and_then(|id| self.rels.get(id));
        let url = rel.and_then(|r| safe_url(&r.target)).map(|u| match c.attr("anchor") {
            Some(a) if !u.contains('#') => format!("{u}#{a}"),
            _ => u,
        });
        if rel.is_some() && url.is_none() {
            self.out.lost.add("link became plain text.", "links became plain text.", 1);
        }
        url
    }

    fn inline(&mut self, n: &Node, look: &Look, link: Option<&str>, out: &mut Vec<Piece>) {
        for c in n.nodes() {
            self.inline_one(c, look, link, out);
        }
    }

    fn inline_one(&mut self, c: &Node, look: &Look, link: Option<&str>, out: &mut Vec<Piece>) {
        match c.name.as_str() {
            "r" => self.run(c, look, link, out),
            "hyperlink" => {
                let url = self.link(c);
                self.inline(c, look, url.as_deref().or(link), out);
            }
            "ins" | "moveTo" => {
                self.tracked();
                self.inline(c, look, link, out);
            }
            "del" | "moveFrom" => self.tracked(),
            "smartTag" | "customXml" | "sdt" | "sdtContent" | "fldSimple" | "dir" | "bdo" => {
                self.inline(c, look, link, out);
            }
            "oMath" | "oMathPara" => self.equation(c, out),
            "AlternateContent" => self.object(c),
            _ => {}
        }
    }

    fn tracked(&mut self) {
        self.out.lost.add("tracked change was accepted.", "tracked changes were accepted.", 1);
    }

    fn equation(&mut self, n: &Node, out: &mut Vec<Piece>) {
        let mut text = String::new();
        deep_text(n, &mut text);
        out.push((text, Vec::new()));
        self.out.lost.add("equation became plain text.", "equations became plain text.", 1);
    }

    fn object(&mut self, n: &Node) {
        fn is_line(n: &Node) -> bool {
            matches!(n.attr("hr"), Some("t" | "true" | "1")) || n.nodes().any(is_line)
        }
        if is_line(n) {
            self.line = true;
        } else if n.contains("txbxContent") {
            self.out.lost.add("text box was left out.", "text boxes were left out.", 1);
        } else {
            self.out.lost.add("image or object was left out.", "images or objects were left out.", 1);
        }
    }

    fn run(&mut self, r: &Node, look: &Look, link: Option<&str>, out: &mut Vec<Piece>) {
        let look = self.own_look(r).over(look);
        let mut text = String::new();
        for c in r.nodes() {
            match c.name.as_str() {
                "fldChar" => {
                    // Текст до границы поля ещё без ссылки, после неё уже со ссылкой.
                    self.emit(&mut text, &look, link, out);
                    match c.attr("fldCharType") {
                        Some("begin") => self.fields.push(Field::default()),
                        Some("separate") => {
                            if let Some(f) = self.fields.last_mut() {
                                f.result = true;
                                f.link = field_link(&f.command);
                            }
                        }
                        Some("end") => {
                            self.fields.pop();
                        }
                        _ => {}
                    }
                }
                "instrText" => {
                    if let Some(f) = self.fields.last_mut() {
                        f.command += &c.text();
                    }
                }
                "t" => {
                    let t = c.text().replace(['\n', '\r', '\t'], " ");
                    // Крайние пробелы Word считает оформлением XML, пока не сказано иное.
                    text += if c.attr("space") == Some("preserve") { &t } else { t.trim() };
                }
                "tab" | "ptab" => text.push('\t'),
                "br" if matches!(c.attr("type"), Some("page" | "column")) => {}
                "br" | "cr" => text.push('\n'),
                "noBreakHyphen" => text.push('\u{2011}'),
                "softHyphen" => text.push('\u{ad}'),
                "sym" => {
                    // Знаки из шрифтов вроде Wingdings без своего шрифта прочесть нельзя.
                    let ch = c.attr("char").and_then(|h| char::from_u32(u32::from_str_radix(h, 16).ok()?));
                    match ch.filter(|c| !('\u{e000}'..='\u{f8ff}').contains(c) && !c.is_control()) {
                        Some(c) => text.push(c),
                        None => self.out.lost.add("symbol was left out.", "symbols were left out.", 1),
                    }
                }
                "drawing" | "pict" | "object" | "AlternateContent" => self.object(c),
                "footnoteReference" | "endnoteReference" => {
                    self.out.lost.add("footnote was left out.", "footnotes were left out.", 1);
                }
                "commentReference" => self.out.lost.add("comment was left out.", "comments were left out.", 1),
                _ => {}
            }
        }
        self.emit(&mut text, &look, link, out);
    }

    fn emit(&self, text: &mut String, look: &Look, link: Option<&str>, out: &mut Vec<Piece>) {
        let text = std::mem::take(text);
        if text.is_empty() || look.hidden == Some(true) || self.fields.iter().any(|f| !f.result) {
            return;
        }
        let link = link.or_else(|| self.fields.iter().rev().find_map(|f| f.link.as_deref()));
        out.push((text, look.marks(link, self.kind, &self.out.styles)));
    }
}

pub fn read(bytes: Vec<u8>) -> Result<Vec<Imported<Text>>, String> {
    let im = import(&mut Package::open(bytes)?, false)?;
    Ok(im.out.finish())
}

fn import(pkg: &mut Package, units: bool) -> Result<Importer, String> {
    let main = pkg.main()?;
    let root = pkg.part(&main)?.filter(|n| n.name == "document").ok_or(tr!("The file isn’t a Word document."))?;
    let rels = pkg.rels(&main)?;
    let mut part = |kind: &str| match rels.iter().find(|r| r.kind == kind && !r.external) {
        Some(r) => pkg.part(&r.target),
        None => Ok(None),
    };
    let theme = part("theme")?.map(|t| Theme::read(&t)).unwrap_or_default();
    let sheet = part("styles")?;
    let styles = sheet.as_ref().map(|s| read_styles(s, &theme)).unwrap_or_default();
    let lists = part("numbering")?.map(|n| Lists::read(&n)).unwrap_or_default();
    let mut lost = Losses::default();
    for r in rels.iter().filter(|r| matches!(r.kind.as_str(), "header" | "footer")) {
        let mut text = String::new();
        if let Some(n) = pkg.part(&r.target)? {
            deep_text(&n, &mut text);
        }
        let n = usize::from(!text.trim().is_empty());
        lost.add("header or footer was left out.", "headers or footers were left out.", n);
    }
    let first = sheet
        .as_ref()
        .and_then(|s| s.all("style").find(|s| s.attr("default").is_some_and(|d| d != "0") && s.attr("type") == Some("paragraph")));
    let defaults = sheet.as_ref().and_then(|s| s.find(&["docDefaults", "rPrDefault", "rPr"]));
    // Чего в файле не сказано, Word берёт из своих умолчаний: Times New Roman, 10.
    let base = look_of(defaults, &theme).over(&Look { font: Some("Times New Roman".into()), size: Some(20), ..Look::default() });
    let mut im = Importer {
        styles,
        theme,
        base,
        normal: first.and_then(|s| s.attr("styleId")).map(Into::into),
        lists,
        rels: ooxml::by_id(rels),
        fields: Vec::new(),
        counting: Counting::default(),
        line: false,
        kind: Block::Paragraph,
        out: Draft { lost, ..Draft::default() },
        units: units.then(Vec::new),
        deep: 0,
        too_large: false,
    };
    im.out.styles = im.types();
    im.body(root.child("body").ok_or(tr!("The document has no text."))?);
    if im.too_large {
        return Err(tr!("The file is too large.").into());
    }
    Ok(im)
}

impl Importer {
    /// Шрифт и размер абзацев каждого вида. Стиля, которого в файле нет, при записи добавит приложение.
    fn types(&self) -> Styles {
        let mut out = Styles::default();
        let normal = self.paragraph_look(None);
        let blocks = (1..=6).map(Block::Heading).chain([Block::Quote, Block::Code]);
        out.set(Block::Paragraph, normal.font.clone(), normal.size);
        for b in blocks {
            // «Название» и «Заголовок 1» в приложении одно и то же, но обычный из них второй.
            let named = |s: &&StyleDef| !s.lined && block_of_style(&s.name) == Some(b);
            let all: Vec<(&String, &StyleDef)> = self.styles.iter().filter(|(_, s)| named(s)).collect();
            let best = all.into_iter().min_by_key(|(id, s)| (s.name == "title", s.name == "intensequote", s.name.len(), (*id).clone()));
            match best {
                Some((id, _)) => {
                    let look = self.paragraph_look(Some(id));
                    out.set(b, look.font, look.size);
                }
                None if b != Block::Code => {
                    let size = (b == Block::Quote).then_some(normal.size).flatten();
                    out.set(b, normal.font.clone(), size);
                }
                None => {}
            }
        }
        // Моноширинный шрифт в тексте узнаём по самому шрифту, и свой у него тот, что пишет приложение.
        out.set(Block::Code, Some("Courier New".into()), None);
        out
    }
}

fn read_styles(root: &Node, theme: &Theme) -> HashMap<String, StyleDef> {
    let read = |s: &Node| {
        let ppr = s.child("pPr");
        let num = ppr.and_then(|p| p.child("numPr"));
        let def = StyleDef {
            name: plain_name(s.val("name")?),
            based_on: s.val("basedOn").map(Into::into),
            num: num.and_then(|n| n.val("numId")).map(Into::into),
            level: num.and_then(|n| n.val("ilvl")?.parse().ok()),
            outline: ppr.and_then(|p| p.val("outlineLvl")?.parse().ok()),
            align: align_of(ppr),
            look: look_of(s.child("rPr"), theme),
            normal: s.attr("default").is_some(),
            lined: s
                .find(&["tblPr", "tblBorders"])
                .is_some_and(|b| b.nodes().any(|b| !matches!(b.attr("val"), None | Some("nil" | "none")))),
        };
        Some((s.attr("styleId")?.to_owned(), def))
    };
    root.all("style").filter_map(read).collect()
}

// ── Запись ──────────────────────────────────────────────────────────────────────────────────────

const BULLETS: i32 = 1;

#[derive(Default)]
struct Exporter {
    body: String,
    links: Vec<String>,
    /// Уровни, для которых заведены нумерованные списки: каждый начинает счёт заново.
    restarts: Vec<usize>,
    /// Текущий нумерованный список на каждом уровне.
    running: [Option<usize>; LEVELS],
}

impl Exporter {
    fn list(&mut self, block: Block) -> Option<(u8, i32)> {
        let level = block.list_level()?.min(rune::MAX_LIST_LEVEL);
        let l = usize::from(level);
        self.running[l + 1..].fill(None);
        if let Block::Bullet(_) = block {
            self.running[l] = None;
            return Some((level, BULLETS));
        }
        let n = *self.running[l].get_or_insert_with(|| {
            self.restarts.push(l);
            self.restarts.len()
        });
        Some((level, BULLETS + n as i32))
    }

    fn paragraph(&mut self, block: Block, align: Align) {
        let list = self.list(block);
        if list.is_none() {
            self.running = [None; LEVELS];
        }
        self.body += "<w:p>";
        let _ = match (block, list) {
            (_, Some((level, num))) => write!(
                self.body,
                r#"<w:pPr><w:pStyle w:val="ListParagraph"/><w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="{num}"/></w:numPr></w:pPr>"#
            ),
            (Block::Heading(l), _) => write!(self.body, r#"<w:pPr><w:pStyle w:val="Heading{l}"/></w:pPr>"#),
            (Block::Quote, _) => write!(self.body, r#"<w:pPr><w:pStyle w:val="Quote"/></w:pPr>"#),
            (Block::Code, _) => write!(self.body, r#"<w:pPr><w:pStyle w:val="Code"/></w:pPr>"#),
            (Block::Rule, _) => {
                write!(self.body, r#"<w:pPr><w:pBdr><w:bottom w:val="single" w:sz="6" w:space="1" w:color="D0D0D5"/></w:pBdr></w:pPr>"#)
            }
            _ => Ok(()),
        };
        if align != Align::Start {
            if self.body.ends_with("</w:pPr>") {
                self.body.truncate(self.body.len() - 8);
            } else {
                self.body += "<w:pPr>";
            }
            let name = if align == Align::Justify { "both" } else { align.name() };
            let _ = write!(self.body, r#"<w:jc w:val="{name}"/></w:pPr>"#);
        }
    }

    fn run(&mut self, text: &str, marks: &[&Mark]) {
        let mut link = None;
        let face = marks.iter().find_map(|m| Face::of_mark(m)).unwrap_or_default();
        let has = |m: &Mark| marks.contains(&m);
        for m in marks {
            if let Mark::Link(url) = m {
                link = Some(url.to_string());
            }
        }
        // Порядок свойств задан схемой, другой Word считает повреждением.
        let mut look = String::new();
        match (link.is_some(), has(&Mark::Code)) {
            (true, false) => look += r#"<w:rStyle w:val="Hyperlink"/>"#,
            (true, true) if face.font.is_some() => look += r#"<w:rStyle w:val="Hyperlink"/>"#,
            (true, true) => {
                look += r#"<w:rStyle w:val="Hyperlink"/><w:rFonts w:ascii="Courier New" w:hAnsi="Courier New" w:cs="Courier New"/>"#;
            }
            (false, true) => look += r#"<w:rStyle w:val="InlineCode"/>"#,
            (false, false) => {}
        }
        if let Some(font) = face.font {
            let font = esc(&font);
            let _ = write!(look, r#"<w:rFonts w:ascii="{font}" w:hAnsi="{font}" w:cs="{font}"/>"#);
        }
        for (mark, tag) in [(Mark::Bold, "<w:b/>"), (Mark::Italic, "<w:i/>"), (Mark::Strike, "<w:strike/>")] {
            if has(&mark) {
                look += tag;
            }
        }
        if let Some(c) = face.color {
            let _ = write!(look, r#"<w:color w:val="{c:06X}"/>"#);
        }
        if let Some(size) = face.size {
            let _ = write!(look, r#"<w:sz w:val="{size}"/><w:szCs w:val="{size}"/>"#);
        }
        if has(&Mark::Underline) {
            look += r#"<w:u w:val="single"/>"#;
        }
        if !look.is_empty() {
            look = format!("<w:rPr>{look}</w:rPr>");
        }
        let text: Vec<String> = text
            .split('\t')
            .map(|t| if t.is_empty() { String::new() } else { format!(r#"<w:t xml:space="preserve">{}</w:t>"#, esc(t)) })
            .collect();
        let run = format!("<w:r>{look}{}</w:r>", text.join("<w:tab/>"));
        match link {
            Some(url) => {
                let i = self.links.iter().position(|l| *l == url).unwrap_or_else(|| {
                    self.links.push(url);
                    self.links.len() - 1
                });
                let _ = write!(self.body, r#"<w:hyperlink r:id="link{i}" w:history="1">{run}</w:hyperlink>"#);
            }
            None => self.body += &run,
        }
    }
}

impl Exporter {
    fn content(&mut self, edit: &TextEdit, tables: Option<&table::Tables>, empty: Align) -> Result<(), String> {
        self.running = [None; LEVELS];
        let mut open = false;
        let all = face::paragraphs(edit);
        let mut hard = 0;
        let anchors = table::anchors(edit);
        for (i, p) in edit.paragraphs().into_iter().enumerate() {
            let ex = &mut *self;
            if i > 0 && p.soft_break && open {
                ex.body += "<w:r><w:br/></w:r>";
            } else {
                if open {
                    ex.body += "</w:p>";
                }
                let align = if edit.text.is_empty() { empty } else { all[hard].align };
                hard += 1;
                if let Some(t) = anchors.iter().find(|(r, _)| *r == p.range).and_then(|(_, id)| tables?.get(*id)) {
                    let xml = patch::grid::render(t, |c| {
                        let outer = std::mem::take(&mut ex.body);
                        ex.content(&c.edit, None, c.face.align)?;
                        Ok(std::mem::replace(&mut ex.body, outer))
                    })?;
                    ex.body += &xml;
                    ex.running = [None; LEVELS];
                    open = false;
                    continue;
                }
                ex.paragraph(p.block, align);
                open = true;
            }
            let here: Vec<&MarkRange> = edit.marks().iter().filter(|m| m.start < p.range.end && m.end > p.range.start).collect();
            let mut cuts = vec![p.range.start, p.range.end];
            cuts.extend(here.iter().flat_map(|m| [m.start, m.end]).filter(|c| p.range.contains(c)));
            cuts.sort_unstable();
            cuts.dedup();
            for w in cuts.windows(2) {
                let marks: Vec<&Mark> = here.iter().filter(|m| m.start <= w[0] && m.end >= w[1]).map(|m| &m.mark).collect();
                ex.run(&edit.text[w[0]..w[1]], &marks);
            }
        }
        if open {
            self.body += "</w:p>";
        }
        Ok(())
    }
}

pub fn write(text: &Text) -> Result<Vec<u8>, String> {
    let mut ex = Exporter::default();
    ex.content(&text.edit, Some(&text.tables), Align::Start)?;
    const NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    let kind = |s: &str| format!("application/vnd.openxmlformats-officedocument.wordprocessingml.{s}+xml");
    let kinds = [kind("document.main"), kind("styles"), kind("numbering")];
    let mut rels = format!(
        r#"<Relationship Id="rId1" Type="{RELS}/styles" Target="styles.xml"/><Relationship Id="rId2" Type="{RELS}/numbering" Target="numbering.xml"/>"#
    );
    for (i, url) in ex.links.iter().enumerate() {
        let _ = write!(rels, r#"<Relationship Id="link{i}" Type="{RELS}/hyperlink" Target="{}" TargetMode="External"/>"#, esc(url));
    }
    let parts = [
        Part {
            path: "word/document.xml",
            content_type: &kinds[0],
            // Лист A4 с полями в 2,5 см.
            xml: format!(
                r#"<w:document xmlns:w="{NS}" xmlns:r="{RELS}"><w:body>{}<w:sectPr><w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="1418" w:right="1418" w:bottom="1418" w:left="1418" w:header="709" w:footer="709" w:gutter="0"/></w:sectPr></w:body></w:document>"#,
                ex.body
            ),
        },
        Part {
            path: "word/styles.xml",
            content_type: &kinds[1],
            xml: format!(r#"<w:styles xmlns:w="{NS}">{}</w:styles>"#, styles_for(&text.styles)?),
        },
        Part {
            path: "word/numbering.xml",
            content_type: &kinds[2],
            xml: format!(r#"<w:numbering xmlns:w="{NS}">{}</w:numbering>"#, numbering_xml(&ex.restarts)),
        },
    ];
    ooxml::build(&parts, &rels)
}

/// При экспорте копии переносим шрифты исходного документа, а не только отличия от них.
fn styles_for(styles: &Styles) -> Result<String, String> {
    let raw = styles_xml();
    if *styles == Styles::default() {
        return Ok(raw);
    }
    let xml = format!("<root>{raw}</root>");
    let root = ooxml::parse(&xml)?;
    let mut edits = ooxml::Splices::default();
    for n in root.all("style").filter(|n| n.attr("type") == Some("paragraph")) {
        let Some(pr) = n.child("rPr") else { continue };
        let block = n.val("name").and_then(block_of_style).unwrap_or(Block::Paragraph);
        let t = styles.of(block);
        let font = esc(&t.font);
        let size = t.size;
        let mut look = format!(r#"<w:rPr><w:rFonts w:ascii="{font}" w:hAnsi="{font}" w:cs="{font}"/>"#);
        for part in pr.nodes().filter(|p| !matches!(p.name.as_str(), "rFonts" | "sz" | "szCs")) {
            look += &xml[part.range.clone()];
        }
        let _ = write!(look, r#"<w:sz w:val="{size}"/><w:szCs w:val="{size}"/></w:rPr>"#);
        edits.replace(pr.range.clone(), look);
    }
    let out = edits.apply(&xml)?;
    Ok(out[6..out.len() - 7].to_string())
}

fn styles_xml() -> String {
    let mut out = String::from(concat!(
        r#"<w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Arial" w:hAnsi="Arial" w:eastAsia="Arial" w:cs="Arial"/><w:sz w:val="22"/><w:szCs w:val="22"/></w:rPr></w:rPrDefault>"#,
        r#"<w:pPrDefault><w:pPr><w:spacing w:after="120" w:line="276" w:lineRule="auto"/></w:pPr></w:pPrDefault></w:docDefaults>"#,
        r#"<w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:qFormat/><w:rPr><w:rFonts w:ascii="Arial" w:hAnsi="Arial" w:eastAsia="Arial" w:cs="Arial"/></w:rPr></w:style>"#,
        r#"<w:style w:type="character" w:default="1" w:styleId="DefaultParagraphFont"><w:name w:val="Default Paragraph Font"/></w:style>"#,
        r#"<w:style w:type="paragraph" w:styleId="ListParagraph"><w:name w:val="List Paragraph"/><w:basedOn w:val="Normal"/><w:qFormat/><w:pPr><w:spacing w:after="60"/><w:ind w:left="720"/></w:pPr></w:style>"#,
        r#"<w:style w:type="paragraph" w:styleId="Quote"><w:name w:val="Quote"/><w:basedOn w:val="Normal"/><w:qFormat/><w:pPr><w:pBdr><w:left w:val="single" w:sz="18" w:space="10" w:color="D0D0D5"/></w:pBdr><w:ind w:left="360"/></w:pPr><w:rPr><w:color w:val="48484A"/></w:rPr></w:style>"#,
        r#"<w:style w:type="paragraph" w:customStyle="1" w:styleId="Code"><w:name w:val="Code"/><w:basedOn w:val="Normal"/><w:qFormat/><w:pPr><w:shd w:val="clear" w:color="auto" w:fill="F4F4F6"/><w:spacing w:after="0"/></w:pPr><w:rPr><w:rFonts w:ascii="Courier New" w:hAnsi="Courier New" w:cs="Courier New"/><w:sz w:val="20"/></w:rPr></w:style>"#,
        r#"<w:style w:type="character" w:customStyle="1" w:styleId="InlineCode"><w:name w:val="Inline Code"/><w:rPr><w:rFonts w:ascii="Courier New" w:hAnsi="Courier New" w:cs="Courier New"/><w:shd w:val="clear" w:color="auto" w:fill="F4F4F6"/></w:rPr></w:style>"#,
        r#"<w:style w:type="character" w:styleId="Hyperlink"><w:name w:val="Hyperlink"/><w:rPr><w:color w:val="2F7DE1"/><w:u w:val="single"/></w:rPr></w:style>"#,
    ));
    for (i, size) in [40, 28, 24, 22, 22, 22].iter().enumerate() {
        let _ = write!(
            out,
            r#"<w:style w:type="paragraph" w:styleId="Heading{0}"><w:name w:val="heading {0}"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:keepNext/><w:spacing w:before="240" w:after="80"/><w:outlineLvl w:val="{i}"/></w:pPr><w:rPr><w:b/><w:sz w:val="{size}"/></w:rPr></w:style>"#,
            i + 1
        );
    }
    out
}

fn numbering_xml(restarts: &[usize]) -> String {
    let levels = |number: bool| -> String {
        (0..LEVELS)
            .map(|l| {
                let (format, text) =
                    if number { ("decimal", format!("%{}.", l + 1)) } else { ("bullet", ["•", "◦", "▪", "•"][l].into()) };
                format!(
                    r#"<w:lvl w:ilvl="{l}"><w:start w:val="1"/><w:numFmt w:val="{format}"/><w:lvlText w:val="{text}"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="{}" w:hanging="360"/></w:pPr></w:lvl>"#,
                    720 * (l + 1)
                )
            })
            .collect()
    };
    let mut out = String::new();
    for (id, number) in [(0, false), (1, true)] {
        let _ = write!(
            out,
            r#"<w:abstractNum w:abstractNumId="{id}"><w:multiLevelType w:val="hybridMultilevel"/>{}</w:abstractNum>"#,
            levels(number)
        );
    }
    let _ = write!(out, r#"<w:num w:numId="{BULLETS}"><w:abstractNumId w:val="0"/></w:num>"#);
    for (i, level) in restarts.iter().enumerate() {
        let _ = write!(
            out,
            r#"<w:num w:numId="{}"><w:abstractNumId w:val="1"/><w:lvlOverride w:ilvl="{level}"><w:startOverride w:val="1"/></w:lvlOverride></w:num>"#,
            BULLETS + 1 + i as i32
        );
    }
    out
}

#[cfg(test)]
#[path = "docx_tests.rs"]
mod tests;
