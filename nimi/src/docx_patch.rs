//! Правки в чужом документе Word: меняются только затронутые абзацы, остальной файл остаётся
//! байт в байт. Картинки, сноски и поля страницы приложение не показывает, поэтому потерять их
//! молча нельзя: правка, которой они мешают, возвращает ошибку.

use std::collections::BTreeMap;
use std::ops::Range;

use shelf::diff::align;
use shelf::ooxml::{Splices, append, parse};
use shelf::tr;

use super::*;

fn locked() -> String {
    tr!("This change touches a field, equation, tracked change or nested table, and those can only be changed in Word.").to_owned()
}

fn hidden() -> String {
    tr!("This change would remove a picture, footnote, comment or page setting that Nimi doesn’t show.").to_owned()
}

fn unknown() -> String {
    tr!("This file is built in a way that can’t be changed safely.").to_owned()
}

const MAIN: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

/// Знак вместе с начертаниями: так сравниваются абзацы.
type Ch = (char, Vec<Mark>);

/// Кусок абзаца, который дал один элемент XML.
pub struct Seg {
    range: Range<usize>,
    /// Обычный текст, который можно разрезать. Остальное либо остаётся целиком, либо уходит.
    plain: bool,
    look: Option<Range<usize>>,
    /// Открывающий тег ссылки вокруг.
    wrap: Option<Range<usize>>,
    text: Vec<Ch>,
    precious: bool,
    /// Шрифт и размер, которые задаёт сам кусок.
    own: Look,
}

pub fn is_plain_run(n: &Node) -> bool {
    const KNOWN: [&str; 8] = ["rPr", "t", "tab", "br", "cr", "noBreakHyphen", "softHyphen", "lastRenderedPageBreak"];
    n.name == "r" && n.nodes().all(|c| KNOWN.contains(&c.name.as_str()) && !matches!(c.attr("type"), Some("page" | "column")))
}

/// То, чего в тексте не видно, а в файле терять нельзя.
fn is_precious(n: &Node) -> bool {
    const KINDS: [&str; 8] =
        ["drawing", "pict", "object", "AlternateContent", "footnoteReference", "endnoteReference", "sectPr", "commentReference"];
    KINDS.contains(&n.name.as_str()) || (n.name == "br" && matches!(n.attr("type"), Some("page" | "column"))) || n.nodes().any(is_precious)
}

fn chars(pieces: &[Piece]) -> Vec<Ch> {
    pieces.iter().flat_map(|(t, m)| t.chars().map(|c| (c, sorted(m.clone())))).collect()
}

fn sorted(mut marks: Vec<Mark>) -> Vec<Mark> {
    marks.sort_by_cached_key(|m| format!("{m:?}"));
    marks.dedup();
    marks
}

impl Seg {
    pub fn new(n: &Node, out: &[Piece], wrap: Option<Range<usize>>, own: Look) -> Self {
        Self {
            range: n.range.clone(),
            // Скрытый текст и команды полей приложение не показало: резать их нельзя.
            plain: is_plain_run(n) && !out.is_empty(),
            look: n.child("rPr").map(|r| r.range.clone()),
            wrap,
            text: chars(out),
            precious: is_precious(n),
            own,
        }
    }

    /// Начертания первого знака, какими они были бы в абзаце вида `block`.
    fn base(&self, was: Block, block: Block, styles: &Styles) -> Vec<Mark> {
        self.as_in(&self.text[0].1, was, block, styles)
    }

    fn as_in(&self, marks: &[Mark], was: Block, block: Block, styles: &Styles) -> Vec<Mark> {
        // Шрифт и размер, взятые из стиля абзаца, сменились вместе с ним.
        if styles.of(was) == styles.of(block) || was == Block::Code || block == Block::Code {
            return marks.to_vec();
        }
        let t = styles.of(block);
        let look =
            Look { font: self.own.font.clone().or_else(|| Some(t.font.clone())), size: self.own.size.or(Some(t.size)), ..Look::default() };
        let face = look.face(block, styles);
        sorted(face::with_face(marks, &Face { color: Face::of_marks(marks).color, ..face }))
    }
}

/// Место ячейки в файле.
pub struct Slot {
    pub range: Range<usize>,
    /// Столбец сетки, с которого она начинается.
    pub column: usize,
    pub units: Vec<Unit>,
}

#[derive(Default)]
pub struct Line {
    pub range: Range<usize>,
    pub cells: Vec<Slot>,
    /// Строка собрана не из одних ячеек.
    pub precious: bool,
}

/// Таблица в файле: строки и ячейки, как они записаны.
pub struct Grid {
    /// Описание столбцов.
    columns: Option<Range<usize>>,
    /// Ширина всей таблицы.
    width: Option<Range<usize>>,
    pub rows: Vec<Line>,
}

impl Grid {
    pub fn new(t: &Node, rows: usize) -> Self {
        let width = t.child("tblPr").and_then(|p| p.child("tblW")).filter(|w| w.attr("type") == Some("dxa"));
        Self {
            columns: t.child("tblGrid").map(|g| g.range.clone()),
            width: width.map(|w| w.range.clone()),
            rows: (0..rows).map(|_| Line::default()).collect(),
        }
    }
}

/// Абзац приложения вместе с мягкими переносами и место, откуда он взялся.
pub struct Unit {
    now: Para,
    range: Range<usize>,
    props: Option<Range<usize>>,
    /// `None` у формул, линеек и таблиц.
    segs: Option<Vec<Seg>>,
    grid: Option<Grid>,
    /// Таблица внутри ячейки: её здесь не меняют и не убирают.
    locked: bool,
    precious: bool,
}

impl Unit {
    pub fn new(block: Block, align: Align, n: &Node, out: &[Piece], segs: Option<Vec<Seg>>) -> Self {
        // В коде начертаний нет, их отбрасывает и само приложение.
        let mut text = chars(out);
        let mut segs = segs;
        if block == Block::Code {
            let all = segs.iter_mut().flatten().flat_map(|s| &mut s.text);
            text.iter_mut().chain(all).for_each(|(_, m)| m.clear());
        }
        Self {
            now: Para { block, align, text, table: None },
            range: n.range.clone(),
            props: n.child("pPr").map(|p| p.range.clone()),
            segs,
            grid: None,
            locked: false,
            precious: is_precious(n),
        }
    }

    pub fn table(n: &Node, table: Table, grid: Grid) -> Self {
        let now = Para { block: Block::Paragraph, align: Align::Start, text: Vec::new(), table: Some(table) };
        Self { now, range: n.range.clone(), props: None, segs: None, grid: Some(grid), locked: false, precious: is_precious(n) }
    }

    pub fn locked(n: &Node, line: &str) -> Self {
        let piece = [(line.to_owned(), Vec::new())];
        Self { locked: true, props: None, ..Self::new(Block::Paragraph, Align::Start, n, &piece, None) }
    }
}

/// Абзац документа: то, что попадает в файл.
#[derive(Clone, Debug, PartialEq)]
struct Para {
    block: Block,
    align: Align,
    text: Vec<Ch>,
    table: Option<Table>,
}

fn same_para(a: &Para, b: &Para) -> bool {
    a.block == b.block
        && a.align == b.align
        && match (&a.table, &b.table) {
            (Some(a), Some(b)) => same_table(a, b),
            (None, None) => same_text(&a.text, &b.text),
            _ => false,
        }
}

fn same_paras(a: &[Para], b: &[Para]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_para(a, b))
}

fn same_table(a: &Table, b: &Table) -> bool {
    a.rows.len() == b.rows.len()
        && a.columns() == b.columns()
        && a.widths.iter().zip(&b.widths).all(|(a, b)| (a - b).abs() < 0.2)
        && a.rows.iter().flatten().zip(b.rows.iter().flatten()).all(|(a, b)| same_cell(a, b))
}

fn same_cell(a: &Cell, b: &Cell) -> bool {
    a.span == b.span && (a.is_covered() || a.fill == b.fill && same_paras(&of_cell(a), &of_cell(b)))
}

/// Абзацы документа в том же виде.
fn paragraphs(t: &Text) -> Vec<Para> {
    of_edit(&t.edit, |id| t.tables.get(id).cloned())
}

fn of_cell(c: &Cell) -> Vec<Para> {
    let mut out = of_edit(&c.edit, |_| None);
    if let ([one], true) = (&mut out[..], c.edit.text.is_empty()) {
        one.align = c.face.align;
    }
    out
}

fn of_edit(edit: &TextEdit, table: impl Fn(u64) -> Option<Table>) -> Vec<Para> {
    let mut out: Vec<Para> = Vec::new();
    // Пометки идут по порядку начала, а кончиться раньше абзаца может любая.
    let mut open: Vec<(Range<usize>, Mark)> = Vec::new();
    let mut coming = edit.marks().iter().peekable();
    let aligns = face::paragraphs(edit);
    let mut hard = 0;
    for (i, p) in edit.paragraphs().into_iter().enumerate() {
        open.retain(|(r, _)| r.end > p.range.start);
        while let Some(m) = coming.next_if(|m| m.start < p.range.end) {
            open.extend(face::unaligned(&m.mark).map(|mark| (m.range(), mark)));
        }
        let here: Vec<&(Range<usize>, Mark)> = open.iter().filter(|(r, _)| r.start < p.range.end && r.end > p.range.start).collect();
        if let Some(t) = here.iter().find_map(|(_, m)| table::id_of(m)).and_then(&table) {
            out.push(Para { block: Block::Paragraph, align: Align::Start, text: Vec::new(), table: Some(t) });
            hard += 1;
            continue;
        }
        let line = edit.text[p.range.clone()].char_indices().map(|(at, c)| {
            let at = p.range.start + at;
            (c, sorted(here.iter().filter(|(r, _)| r.contains(&at)).map(|(_, m)| m.clone()).collect()))
        });
        match out.last_mut().filter(|_| i > 0 && p.soft_break) {
            Some(last) => {
                last.text.push(('\n', Vec::new()));
                last.text.extend(line);
            }
            None => {
                let shown = !matches!(p.block, Block::Code | Block::Rule);
                let align = aligns.get(hard).map(|a| a.align).filter(|_| shown).unwrap_or_default();
                out.push(Para { block: p.block, align, text: line.collect(), table: None });
                hard += 1;
            }
        }
    }
    out
}

/// Совпадает ли то, что попадает в файл.
pub fn is_same(a: &Text, b: &Text) -> bool {
    if a.old != b.old {
        let (old, new) = if a.old { (a, b) } else { (b, a) };
        return upgrade(old, new).is_ok_and(|p| same_paras(&p, &paragraphs(new)));
    }
    same_paras(&paragraphs(a), &paragraphs(b))
}

/// В старой копии строки таблицы были абзацами. Возвращаем исходную таблицу только при точном
/// совпадении: изменённую или удалённую строку нельзя надёжно отнести к конкретной ячейке.
fn upgrade(old: &Text, new: &Text) -> Result<Vec<Para>, String> {
    let mut now = paragraphs(old);
    let was = paragraphs(new);
    let mut start = 0;
    let plain = |p: &Para| p.text.iter().map(|c| c.0).collect::<String>();
    for p in &was {
        if let Some(t) = &p.table {
            let lines: Vec<_> = t
                .rows
                .iter()
                .map(|row| row.iter().filter(|c| !c.is_covered()).map(|c| c.edit.text.replace('\n', " ")).collect::<Vec<_>>().join(" | "))
                .collect();
            let mut hits = now[start..].windows(lines.len()).enumerate().filter(|(_, w)| w.iter().map(&plain).eq(lines.iter().cloned()));
            let i = start + hits.next().ok_or_else(locked)?.0;
            if hits.next().is_some() {
                return Err(locked());
            }
            now.splice(i..i + lines.len(), [p.clone()]);
            start = i + 1;
        }
    }
    if now.last().is_some_and(|p| p.table.is_some()) {
        now.push(Para { block: Block::Paragraph, align: Align::Start, text: Vec::new(), table: None });
    }
    let matches = align(&was, &now, |a, b| a.table == b.table && plain(a) == plain(b), |_| false);
    for (p, j) in was.iter().zip(matches) {
        if p.table.is_some() {
            continue;
        }
        let styled = p.align != Align::Start
            || p.text.iter().any(|(_, m)| {
                let f = Face::of_marks(m);
                f.font.is_some() || f.size.is_some()
            });
        let Some(j) = j else {
            if styled {
                return Err(unknown());
            } else {
                continue;
            }
        };
        let dest = &mut now[j];
        if dest.align == Align::Start {
            dest.align = p.align;
        }
        for ((_, a), (_, b)) in p.text.iter().zip(&mut dest.text) {
            let mut f = Face::of_marks(b);
            let src = Face::of_marks(a);
            f.font = f.font.or(src.font);
            f.size = f.size.or(src.size);
            *b = sorted(face::with_face(b, &f));
        }
    }
    Ok(now)
}

/// Начертания переноса строки не видны и в документе не хранятся.
fn same_text(a: &[Ch], b: &[Ch]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.0 == b.0 && (a.0 == '\n' || a.1 == b.1))
}

/// Какой новый абзац получился из какого старого: иначе вставка строки сверху переписала бы все ниже.
fn partners(old: &[Unit], new: &[Para]) -> Vec<Option<usize>> {
    /// Больше сравнивать попарно долго, а документ уже переписан целиком.
    const MOST: usize = 40_000;
    let (n, m) = (old.len(), new.len());
    if n * m > MOST {
        return (0..n).map(|i| (i < m && !old[i].locked && old[i].now.table.is_some() == new[i].table.is_some()).then_some(i)).collect();
    }
    let alike = |u: &Unit, p: &Para| -> f32 {
        if let (Some(a), Some(b)) = (&u.now.table, &p.table) {
            return 0.01 + if a.columns() == b.columns() { 1.0 } else { 0.3 };
        }
        let text = &p.text;
        let own = &u.now.text;
        let same = |a: &&Ch, b: &&Ch| a.0 == b.0;
        let head = own.iter().zip(text).take_while(|(a, b)| same(a, b)).count();
        let most = own.len().min(text.len()) - head;
        let tail = own.iter().rev().zip(text.iter().rev()).take(most).take_while(|(a, b)| same(a, b)).count();
        let share = 2.0 * (head + tail) as f32 / (own.len() + text.len()).max(1) as f32;
        // Формулу править нельзя, поэтому и менять её на соседний абзац незачем.
        if u.segs.is_none() || p.table.is_some() { 0.0 } else { 0.01 + share + if u.now.block == p.block { 0.005 } else { 0.0 } }
    };
    // Лучшая сумма сходства для хвостов, начинающихся с `i` и `j`.
    let mut best = vec![vec![0.0_f32; m + 1]; n + 1];
    let mut score = vec![vec![0.0_f32; m]; n];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            score[i][j] = alike(&old[i], &new[j]);
            best[i][j] = (score[i][j] + best[i + 1][j + 1]).max(best[i + 1][j]).max(best[i][j + 1]);
        }
    }
    let mut out = vec![None; n];
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if score[i][j] > 0.0 && best[i][j] == score[i][j] + best[i + 1][j + 1] {
            out[i] = Some(j);
            (i, j) = (i + 1, j + 1);
        } else if best[i][j] == best[i + 1][j] {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

struct Patcher<'a> {
    xml: &'a str,
    pkg: Package,
    main: String,
    rels: Vec<shelf::ooxml::Rel>,
    /// Новые внешние связи: ссылки.
    links: Vec<String>,
    changes: BTreeMap<String, Option<String>>,
    /// Стили и шрифты, с которыми файл прочитан.
    im: Importer,
}

pub fn patch(now: &Text, original: Vec<u8>) -> Result<Vec<u8>, String> {
    let mut now = if now.old {
        let fresh = read(original.clone())?.remove(0).body;
        upgrade(now, &fresh)?
    } else {
        paragraphs(now)
    };
    let mut pkg = Package::open(original)?;
    if pkg.is_signed() {
        return Err(tr!("The file is digitally signed, and any change would break the signature.").into());
    }
    let mut im = import(&mut pkg, true)?;
    let settings = pkg.main().and_then(|m| pkg.rels(&m))?.into_iter().find(|r| r.kind == "settings" && !r.external);
    let settings = settings.map(|r| pkg.part(&r.target)).transpose()?.flatten();
    if settings.and_then(|s| Some(s.child("documentProtection")?.attr("enforcement")? != "0")).unwrap_or(false) {
        return Err(tr!("The document is protected from changes in Word.").into());
    }
    let was = im.units.take().unwrap_or_default();

    // Пустой абзац, которым кончается файл, в документе не виден.
    let blank = |p: &Para| p.table.is_none() && p.block == Block::Paragraph && p.text.is_empty();
    if was.last().is_none_or(|u| u.grid.is_some()) && now.len() > 1 && now.last().is_some_and(blank) && now[now.len() - 2].table.is_some() {
        now.pop();
    }
    let main = pkg.main()?;
    let xml = pkg.text(&main)?.ok_or_else(unknown)?;
    let root = parse(&xml)?;
    if !xml[root.range.start..root.inner.start].contains(&format!("xmlns:w=\"{MAIN}\"")) {
        return Err(unknown());
    }
    let rels = pkg.rels(&main)?;
    let mut p = Patcher { xml: &xml, pkg, main, rels, links: Vec::new(), changes: BTreeMap::new(), im };
    let mut edits = Splices::default();
    p.body(&was, &now, &mut edits)?;
    p.finish(edits)
}

impl Patcher<'_> {
    /// Абзацы документа или одной ячейки.
    fn body(&mut self, was: &[Unit], now: &[Para], edits: &mut Splices) -> Result<(), String> {
        let left: Vec<&Para> = was.iter().map(|u| &u.now).collect();
        let right: Vec<&Para> = now.iter().collect();
        let pairs = align(&left, &right, |a, b| same_para(a, b), |a| !a.text.is_empty());
        let (mut i, mut j) = (0, 0);
        while i < was.len() || j < now.len() {
            if i < was.len() && pairs[i] == Some(j) {
                (i, j) = (i + 1, j + 1);
                continue;
            }
            let gap = (i..was.len()).find(|i| pairs[*i].is_some()).unwrap_or(was.len());
            let end = pairs.get(gap).copied().flatten().unwrap_or(now.len());
            self.gap(was, i..gap, &now[j..end], edits)?;
            (i, j) = (gap, end);
        }
        Ok(())
    }

    /// Участок, который изменился: старые абзацы `old` стали новыми `new`.
    fn gap(&mut self, was: &[Unit], old: Range<usize>, new: &[Para], edits: &mut Splices) -> Result<(), String> {
        let mut pairs = partners(&was[old.clone()], new).into_iter();
        let mut partner = vec![None; new.len()];
        for i in old.clone() {
            let u = &was[i];
            if let Some(j) = pairs.next().flatten() {
                partner[j] = Some(i);
                let p = &new[j];
                if let (Some(grid), Some(old), Some(new)) = (&u.grid, &u.now.table, &p.table) {
                    self.table(grid, old, new, edits)?;
                    continue;
                }
                let segs = u.segs.as_ref().ok_or_else(locked)?;
                let props = self.props(u, p, was, i)?;
                let body = self.runs(segs, &p.text, u.now.block, p.block)?;
                // Открывающий тег хранит метки Word, по которым он узнаёт абзац.
                let open = self.xml[u.range.clone()].split_inclusive('>').next().unwrap_or("<w:p>");
                let open = open.trim_end_matches('>').trim_end_matches('/').trim_end();
                edits.replace(u.range.clone(), format!("{open}>{props}{body}</w:p>"));
            } else if u.locked {
                return Err(locked());
            } else if u.precious {
                return Err(hidden());
            } else {
                edits.replace(u.range.clone(), "");
            }
        }
        // Новые абзацы встают за своим соседом сверху.
        let mut above = old.start;
        let mut last = above.checked_sub(1).map(|i| was[i].now.block);
        for (p, partner) in new.iter().zip(partner) {
            if let Some(i) = partner {
                above = i + 1;
                last = Some(p.block);
                continue;
            }
            let before = above.checked_sub(1).map(|i| &was[i]);
            let at = match (before, was.get(above)) {
                // Обе строки из одной таблицы внутри ячейки.
                (Some(b), Some(a)) if b.range == a.range => return Err(locked()),
                (Some(b), _) => b.range.end,
                (None, Some(a)) => a.range.start,
                (None, None) => return Err(unknown()),
            };
            let like = before.filter(|b| b.segs.is_some() && b.now.block == p.block && last == Some(p.block));
            let xml = self.new_para(p, like, was, above)?;
            edits.insert(at, xml);
            last = Some(p.block);
        }
        Ok(())
    }

    /// Новый абзац. Вид он берёт у соседа `like`, а без него у стиля.
    fn new_para(&mut self, p: &Para, like: Option<&Unit>, was: &[Unit], at: usize) -> Result<String, String> {
        if let Some(t) = &p.table {
            return self.new_table(t);
        }
        let props = match like.and_then(|b| b.props.clone()) {
            // Граница раздела принадлежит только тому абзацу, за которым она стоит.
            Some(r) => self.without(r, &["sectPr", "pPrChange"])?,
            None if like.is_some() => String::new(),
            None => self.fresh(p.block, was, at)?,
        };
        let props = self.aligned(&props, p)?;
        let look = like.and_then(|b| b.segs.as_ref()?.iter().rfind(|s| s.plain)?.look.clone());
        let look = look.map(|r| self.xml[r].to_owned()).unwrap_or_default();
        let base = self.marks_of(like);
        let whole: Vec<(&Ch, &str, &[Mark])> = p.text.iter().map(|c| (c, look.as_str(), base.as_slice())).collect();
        let mut body = String::new();
        self.write(&whole, p.block, &mut body)?;
        Ok(format!("<w:p>{props}{body}</w:p>"))
    }

    fn marks_of(&self, u: Option<&Unit>) -> Vec<Mark> {
        let seg = u.and_then(|u| u.segs.as_ref()?.iter().rfind(|s| s.plain));
        seg.and_then(|s| s.text.last()).map(|c| c.1.clone()).unwrap_or_default()
    }

    /// Дописывает выравнивание, если стиль и прежние свойства дают другое.
    fn aligned(&self, props: &str, p: &Para) -> Result<String, String> {
        if matches!(p.block, Block::Code | Block::Rule) {
            return Ok(props.to_owned());
        }
        let node = if props.is_empty() { None } else { Some(parse(props)?) };
        let id = node.as_ref().and_then(|n| n.val("pStyle")).or(self.im.normal.as_deref());
        let styled = self.im.chain(id).find_map(|s| s.align);
        if align_of(node.as_ref()).or(styled).unwrap_or_default() == p.align {
            return Ok(props.to_owned());
        }
        let turned = node.as_ref().is_some_and(|n| n.flag("bidi") == Some(true));
        let value = match p.align {
            Align::Center => "center",
            Align::Justify => "both",
            Align::Start if !turned => "left",
            Align::End if turned => "left",
            _ => "right",
        };
        let kept = match node.as_ref().and_then(|n| n.child("jc")) {
            Some(jc) => {
                let mut e = Splices::default();
                e.replace(jc.range.clone(), "");
                e.apply(props)?
            }
            None => props.to_owned(),
        };
        let kept = if kept.is_empty() { "<w:pPr></w:pPr>".to_owned() } else { kept };
        merge(&kept, &format!(r#"<w:pPr><w:jc w:val="{value}"/></w:pPr>"#))
    }

    /// Абзац из старых кусков: нетронутые переносятся как есть, у остальных меняется только текст.
    fn runs(&mut self, segs: &[Seg], now: &[Ch], old_block: Block, block: Block) -> Result<String, String> {
        let types = self.im.out.styles.clone();
        let was: Vec<&Ch> = segs.iter().flat_map(|s| &s.text).collect();
        let new: Vec<&Ch> = now.iter().collect();
        // Сначала ищем знаки, у которых не изменилось и начертание.
        let same = |a: &&Ch, b: &&Ch| a.0 == b.0;
        let pairs = align(&was, &new, same, |c| c.0.is_alphanumeric());
        let mut out = String::new();
        let mut from = 0;
        let mut next = 0;
        let mut look = String::new();
        let mut base: Vec<Mark> = Vec::new();
        let mut open: Option<&str> = None;
        let first = segs.iter().find(|s| s.plain);
        if let Some(s) = first {
            look = s.look.clone().map(|r| self.xml[r].to_owned()).unwrap_or_default();
            base = s.base(old_block, block, &types);
        }
        for s in segs {
            let here = &pairs[from..from + s.text.len()];
            from += s.text.len();
            let raw = &self.xml[s.range.clone()];
            let wrap = s.wrap.clone().map(|r| &self.xml[r]);
            let kept: Vec<usize> = here.iter().flatten().copied().collect();
            let whole = kept.len() == here.len()
                && kept.windows(2).all(|w| w[0] + 1 == w[1])
                && kept.iter().zip(&s.text).all(|(j, c)| c.0 == '\n' || new[*j].1 == s.as_in(&c.1, old_block, block, &types));
            if s.text.is_empty() || (whole && !s.text.is_empty()) {
                if let Some(first) = kept.first() {
                    if *first > next {
                        close(&mut out, &mut open);
                        self.write(&tagged(&new[next..*first], &look, &base), block, &mut out)?;
                    }
                    next = first + kept.len();
                }
                if open != wrap {
                    close(&mut out, &mut open);
                    out += wrap.unwrap_or_default();
                    open = wrap;
                }
                out += raw;
            } else if !s.plain {
                if !kept.is_empty() {
                    return Err(locked());
                }
                if s.precious {
                    return Err(hidden());
                }
            } else {
                close(&mut out, &mut open);
                let own = s.look.clone().map(|r| self.xml[r].to_owned()).unwrap_or_default();
                let own_base = s.base(old_block, block, &types);
                if let (Some(first), Some(last)) = (kept.first(), kept.last()) {
                    self.write(&tagged(&new[next..*first], &look, &base), block, &mut out)?;
                    self.write(&tagged(&new[*first..=*last], &own, &own_base), block, &mut out)?;
                    next = last + 1;
                }
                (look, base) = (own, own_base);
                continue;
            }
            if s.plain {
                look = s.look.clone().map(|r| self.xml[r].to_owned()).unwrap_or_default();
                base = s.base(old_block, block, &types);
            }
        }
        close(&mut out, &mut open);
        self.write(&tagged(&new[next..], &look, &base), block, &mut out)?;
        Ok(out)
    }

    /// Пишет знаки, собирая соседние с одинаковым видом. У каждого есть свойства, от которых
    /// он отталкивается, и начертания, которые эти свойства уже дают.
    fn write(&mut self, text: &[(&Ch, &str, &[Mark])], block: Block, out: &mut String) -> Result<(), String> {
        for run in text.chunk_by(|a, b| a.0.1 == b.0.1 && a.1 == b.1 && a.2 == b.2) {
            let ((_, marks), look, base) = run[0];
            let look = restyle(look, base, marks, self.im.out.styles.of(block))?;
            let _ = write!(out, "{}", {
                let mut body = String::new();
                let mut plain = String::new();
                for ((c, _), ..) in run {
                    let tag = match c {
                        '\t' => "<w:tab/>",
                        '\n' => "<w:br/>",
                        c => {
                            plain.push(*c);
                            continue;
                        }
                    };
                    flush(&mut plain, &mut body);
                    body += tag;
                }
                flush(&mut plain, &mut body);
                let run = format!("<w:r>{look}{body}</w:r>");
                match marks.iter().find_map(|m| if let Mark::Link(url) = m { Some(url.to_string()) } else { None }) {
                    Some(url) => {
                        let id = self.link(&url);
                        format!(r#"<w:hyperlink xmlns:r="{RELS}" r:id="{id}" w:history="1">{run}</w:hyperlink>"#)
                    }
                    None => run,
                }
            });
        }
        Ok(())
    }

    fn link(&mut self, url: &str) -> String {
        if let Some(r) = self.rels.iter().find(|r| r.external && r.kind == "hyperlink" && r.target == url) {
            return r.id.clone();
        }
        let i = self.links.iter().position(|l| l == url).unwrap_or_else(|| {
            self.links.push(url.to_owned());
            self.links.len() - 1
        });
        self.fresh_id("nimiLink", i)
    }

    fn fresh_id(&self, name: &str, i: usize) -> String {
        // Прошлое сохранение уже могло занять такие имена.
        let taken = self.rels.iter().filter(|r| r.id.starts_with(name)).count();
        format!("{name}{}", taken + i + 1)
    }

    /// Свойства абзаца, у которого остался прежний файл, но, возможно, сменился вид.
    fn props(&mut self, u: &Unit, p: &Para, was: &[Unit], at: usize) -> Result<String, String> {
        let (raw, block) = (u.props.clone(), p.block);
        if block == u.now.block {
            let props = raw.map(|r| self.xml[r].to_owned()).unwrap_or_default();
            return if u.now.align == p.align { Ok(props) } else { self.aligned(&props, p) };
        }
        let new = self.fresh(block, was, at)?;
        let Some(raw) = raw else { return self.aligned(&new, p) };
        // Списку стиль обычного абзаца не мешает, а начертание текста может держаться на нём.
        let stays = u.now.block == Block::Paragraph && block.list_level().is_some();
        let drop = ["numPr", "outlineLvl", "ind", "pBdr", "shd", "pPrChange", "pStyle"];
        let kept = self.without(raw, &drop[..drop.len() - usize::from(stays)])?;
        self.aligned(&merge(&kept, &new)?, p)
    }

    fn without(&self, range: Range<usize>, names: &[&str]) -> Result<String, String> {
        let xml = &self.xml[range];
        let n = parse(xml)?;
        let mut e = Splices::default();
        for c in n.nodes().filter(|c| names.contains(&c.name.as_str())) {
            e.replace(c.range.clone(), "");
        }
        e.apply(xml)
    }

    /// Свойства нового абзаца: стиль ищем в самом документе, а чего в нём нет, дописываем.
    fn fresh(&mut self, block: Block, was: &[Unit], at: usize) -> Result<String, String> {
        Ok(match block {
            Block::Paragraph => String::new(),
            Block::Heading(l) => self.styled(&format!("heading{l}"), &format!("Heading{l}"))?,
            Block::Quote => self.styled("quote", "Quote")?,
            Block::Code => self.styled("code", "Code")?,
            Block::Rule => r#"<w:pPr><w:pBdr><w:bottom w:val="single" w:sz="6" w:space="1" w:color="D0D0D5"/></w:pBdr></w:pPr>"#.into(),
            Block::Bullet(level) | Block::Numbered(level) => {
                // Ближайший список того же вида сверху, иначе новый.
                let alike =
                    |b: Block| matches!((b, block), (Block::Bullet(_), Block::Bullet(_)) | (Block::Numbered(_), Block::Numbered(_)));
                let mut above = was[..at.min(was.len())].iter().rev().take_while(|u| u.now.block.list_level().is_some());
                let near = above.find(|u| alike(u.now.block)).and_then(|u| u.props.clone());
                let num = near.map(|r| parse(&self.xml[r])).transpose()?;
                let num = num.as_ref().and_then(|p| p.child("numPr")?.val("numId")).map(ToOwned::to_owned);
                let num = match num {
                    Some(n) => n,
                    None => self.list(matches!(block, Block::Numbered(_)))?,
                };
                format!(r#"<w:pPr><w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="{num}"/></w:numPr></w:pPr>"#)
            }
        })
    }

    /// Часть вместе с правками, уже сделанными в этот раз.
    fn part(&mut self, kind: &str) -> Result<Option<(String, String)>, String> {
        let Some(r) = self.rels.iter().find(|r| r.kind == kind && !r.external) else { return Ok(None) };
        let path = r.target.clone();
        let text = match self.changes.get(&path) {
            Some(Some(t)) => Some(t.clone()),
            _ => self.pkg.text(&path)?,
        };
        Ok(text.map(|t| (path, t)))
    }

    fn styled(&mut self, name: &str, id: &str) -> Result<String, String> {
        let (path, xml) = self.part("styles")?.ok_or_else(unknown)?;
        let root = parse(&xml)?;
        let alike = |n: &str| n == name || (name == "code" && matches!(n, "sourcecode" | "htmlpreformatted"));
        let found = root
            .all("style")
            .find(|s| s.attr("type").is_none_or(|t| t == "paragraph") && s.val("name").is_some_and(|n| alike(&plain_name(n))));
        let id = match found.and_then(|s| s.attr("styleId")) {
            Some(id) => id.to_owned(),
            None => {
                let ours = format!("<w:styles xmlns:w=\"{MAIN}\">{}</w:styles>", styles_xml());
                let list = parse(&ours)?;
                let own = list.all("style").find(|s| s.attr("styleId") == Some(id)).ok_or_else(unknown)?;
                // Основа у стиля своя в каждом документе, на языке автора.
                let normal = root.all("style").find(|s| s.attr("default").is_some() && s.attr("type") == Some("paragraph"));
                let normal = normal.and_then(|s| s.attr("styleId")).unwrap_or("Normal");
                let new = format!("Nimi{id}");
                let own = ours[own.range.clone()]
                    .replace(&format!("w:styleId=\"{id}\""), &format!("w:styleId=\"{new}\""))
                    .replace("w:val=\"Normal\"", &format!("w:val=\"{}\"", esc(normal)));
                let mut e = Splices::default();
                append(&xml, &root, &own, &mut e);
                let changed = e.apply(&xml)?;
                self.changes.insert(path, Some(changed));
                new
            }
        };
        Ok(format!(r#"<w:pPr><w:pStyle w:val="{}"/></w:pPr>"#, esc(&id)))
    }

    /// Заводит новый список и отдаёт его номер.
    fn list(&mut self, numbered: bool) -> Result<String, String> {
        if self.part("numbering")?.is_none() {
            let path = format!("{}/numbering.xml", self.main.rsplit_once('/').map_or("", |(f, _)| f));
            let path = path.trim_start_matches('/').to_owned();
            self.changes.insert(path.clone(), Some(format!("<w:numbering xmlns:w=\"{MAIN}\"></w:numbering>")));
            let id = self.fresh_id("nimiLists", 0);
            self.rels.push(shelf::ooxml::Rel { id, kind: "numbering".into(), target: path, external: false });
        }
        let (path, xml) = self.part("numbering")?.ok_or_else(unknown)?;
        let root = parse(&xml)?;
        let free = |list: &str, attr: &str| root.all(list).filter_map(|n| n.attr_as::<u32>(attr)).max().map_or(0, |n| n + 1).max(1);
        let (kind, num) = (free("abstractNum", "abstractNumId"), free("num", "numId"));
        let ours = format!("<w:numbering xmlns:w=\"{MAIN}\">{}</w:numbering>", numbering_xml(&[]));
        let list = parse(&ours)?;
        let own = list.all("abstractNum").nth(usize::from(numbered)).ok_or_else(unknown)?;
        let own = ours[own.range.clone()].replacen(
            &format!("w:abstractNumId=\"{}\"", u8::from(numbered)),
            &format!("w:abstractNumId=\"{kind}\""),
            1,
        );
        let mut e = Splices::default();
        // Схема требует сначала все описания, потом все списки.
        let first = root.nodes().find(|n| n.name == "num" || n.name == "numIdMacAtCleanup");
        let line = format!(r#"<w:num w:numId="{num}"><w:abstractNumId w:val="{kind}"/></w:num>"#);
        match (first, root.all("num").last()) {
            (Some(f), Some(l)) => {
                e.insert(f.range.start, own);
                e.insert(l.range.end, line);
            }
            (Some(f), None) => e.insert(f.range.start, own + &line),
            _ => append(&xml, &root, &(own + &line), &mut e),
        }
        let changed = e.apply(&xml)?;
        self.changes.insert(path, Some(changed));
        Ok(num.to_string())
    }

    fn finish(mut self, edits: Splices) -> Result<Vec<u8>, String> {
        let text = edits.apply(self.xml)?;
        // Плохой XML Word не откроет вовсе, поэтому проверяем до записи.
        parse(&text)?;
        self.changes.insert(self.main.clone(), Some(text));
        let mut rels = String::new();
        for (i, url) in self.links.iter().enumerate() {
            let id = self.fresh_id("nimiLink", i);
            let _ = write!(rels, r#"<Relationship Id="{id}" Type="{RELS}/hyperlink" Target="{}" TargetMode="External"/>"#, esc(url));
        }
        let lists = self.rels.iter().find(|r| r.id.starts_with("nimiLists") && self.changes.contains_key(&r.target));
        let lists = lists.map(|r| (r.id.clone(), r.target.clone()));
        let (folder, file) = self.main.rsplit_once('/').unwrap_or(("", &self.main));
        let path = format!("{folder}/_rels/{file}.rels").trim_start_matches('/').to_owned();
        let xml = self
            .pkg
            .text(&path)?
            .unwrap_or_else(|| r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#.into());
        // Часть со списками, заведённая в прошлый раз, в связях уже есть.
        if let Some((id, target)) = lists.filter(|(id, _)| !xml.contains(&format!("\"{id}\""))) {
            let _ = write!(rels, r#"<Relationship Id="{id}" Type="{RELS}/numbering" Target="/{target}"/>"#);
            let types = "[Content_Types].xml";
            let list = self.pkg.text(types)?.ok_or_else(unknown)?;
            let kind = "application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml";
            let line = format!(r#"<Override PartName="/{target}" ContentType="{kind}"/>"#);
            let mut e = Splices::default();
            append(&list, &parse(&list)?, &line, &mut e);
            self.changes.insert(types.into(), Some(e.apply(&list)?));
        }
        if !rels.is_empty() {
            let mut e = Splices::default();
            append(&xml, &parse(&xml)?, &rels, &mut e);
            self.changes.insert(path, Some(e.apply(&xml)?));
        }
        self.pkg.rebuild(self.changes)
    }
}

fn close(out: &mut String, open: &mut Option<&str>) {
    if open.take().is_some() {
        *out += "</w:hyperlink>";
    }
}

fn flush(plain: &mut String, body: &mut String) {
    if !plain.is_empty() {
        let _ = write!(body, r#"<w:t xml:space="preserve">{}</w:t>"#, esc(plain));
        plain.clear();
    }
}

fn tagged<'a>(text: &[&'a Ch], look: &'a str, base: &'a [Mark]) -> Vec<(&'a Ch, &'a str, &'a [Mark])> {
    text.iter().map(|c| (*c, look, base)).collect()
}

/// Порядок свойств текста задан схемой. Чего здесь нет, стоит между `vanish` и `color` или после `u`.
fn rank(name: &str) -> u8 {
    match name {
        "rStyle" => 0,
        "rFonts" => 1,
        "b" => 2,
        "bCs" => 3,
        "i" => 4,
        "iCs" => 5,
        "caps" => 6,
        "smallCaps" => 7,
        "strike" => 8,
        "dstrike" => 9,
        "outline" | "shadow" | "emboss" | "imprint" | "noProof" | "snapToGrid" | "vanish" | "webHidden" => 10,
        "color" => 11,
        "spacing" => 12,
        "w" => 13,
        "kern" => 14,
        "position" => 15,
        "sz" => 16,
        "szCs" => 17,
        "highlight" => 18,
        "u" => 19,
        _ => 20,
    }
}

/// Свойства `look`, которые давали начертания `base`, с начертаниями `now`. Меняется только разница.
/// `usual` это шрифт и размер стиля: к ним возвращается текст, у которого своих больше нет.
fn restyle(look: &str, base: &[Mark], now: &[Mark], usual: &Type) -> Result<String, String> {
    if base == now {
        return Ok(look.to_owned());
    }
    let wrapped = if look.is_empty() { "<w:rPr></w:rPr>" } else { look };
    let n = parse(wrapped)?;
    let mut parts: Vec<(u8, String)> = n.nodes().map(|c| (rank(&c.name), wrapped[c.range.clone()].to_owned())).collect();
    let mut names: Vec<String> = n.nodes().map(|c| c.name.clone()).collect();
    let mut put = |drop: &[&str], name: &str, new: Option<String>| {
        for i in (0..names.len()).rev().filter(|i| drop.contains(&names[*i].as_str())).collect::<Vec<_>>() {
            names.remove(i);
            parts.remove(i);
        }
        if let Some(new) = new {
            names.push(name.into());
            parts.push((rank(name), new));
        }
    };
    let has = |list: &[Mark], m: &Mark| list.contains(m);
    for (mark, tag, drop) in [(Mark::Bold, "b", &["b"][..]), (Mark::Italic, "i", &["i"]), (Mark::Strike, "strike", &["strike", "dstrike"])]
    {
        if has(base, &mark) != has(now, &mark) {
            let new = if has(now, &mark) { format!("<w:{tag}/>") } else { format!(r#"<w:{tag} w:val="0"/>"#) };
            put(drop, tag, Some(new));
        }
    }
    if has(base, &Mark::Underline) != has(now, &Mark::Underline) {
        let kind = if has(now, &Mark::Underline) { "single" } else { "none" };
        put(&["u"], "u", Some(format!(r#"<w:u w:val="{kind}"/>"#)));
    }
    let (old, new) = (Face::of_marks(base), Face::of_marks(now));
    let code = has(now, &Mark::Code);
    if has(base, &Mark::Code) != code || old.font != new.font {
        let font = new.font.as_deref().unwrap_or(if code { "Courier New" } else { &usual.font });
        let font = esc(font);
        put(&["rFonts"], "rFonts", Some(format!(r#"<w:rFonts w:ascii="{font}" w:hAnsi="{font}" w:cs="{font}"/>"#)));
        if !code && has(base, &Mark::Code) {
            put(&["rStyle"], "rStyle", None);
        }
    }
    if old.size != new.size {
        let size = new.size.unwrap_or(usual.size);
        put(&["sz"], "sz", Some(format!(r#"<w:sz w:val="{size}"/>"#)));
        put(&["szCs"], "szCs", Some(format!(r#"<w:szCs w:val="{size}"/>"#)));
    }
    let link = |list: &[Mark]| list.iter().any(|m| matches!(m, Mark::Link(_)));
    if old.color != new.color || link(base) != link(now) {
        let new = match new.color {
            Some(c) => format!("{c:06X}"),
            None if link(now) => "2F7DE1".into(),
            None => "auto".into(),
        };
        put(&["color"], "color", Some(format!(r#"<w:color w:val="{new}"/>"#)));
    }
    if link(base) != link(now) {
        let on = link(now) || has(now, &Mark::Underline);
        put(&["u", "rStyle"], "u", Some(format!(r#"<w:u w:val="{}"/>"#, if on { "single" } else { "none" })));
    }
    parts.sort_by_key(|(r, _)| *r);
    let body: String = parts.into_iter().map(|(_, x)| x).collect();
    Ok(if body.is_empty() { body } else { format!("<w:rPr>{body}</w:rPr>") })
}

/// Соединяет свойства абзаца: стиль, списки и рамка из `new`, остальное из `kept`.
fn merge(kept: &str, new: &str) -> Result<String, String> {
    if new.is_empty() {
        return Ok(kept.to_owned());
    }
    let place = |name: &str| match name {
        "pStyle" => 0,
        "keepNext" | "keepLines" | "pageBreakBefore" | "framePr" | "widowControl" => 1,
        "numPr" => 2,
        "suppressLineNumbers" => 3,
        "pBdr" => 4,
        // Дальше по схеме идут отступы, строки и прочее, что само стоит по порядку.
        "jc" => 6,
        "textDirection" | "textAlignment" | "textboxTightWrap" | "outlineLvl" | "divId" | "cnfStyle" => 7,
        "rPr" => 8,
        "sectPr" => 9,
        "pPrChange" => 10,
        _ => 5,
    };
    let mut parts = Vec::new();
    for xml in [kept, new] {
        parts.extend(parse(xml)?.nodes().map(|c| (place(&c.name), xml[c.range.clone()].to_owned())));
    }
    parts.sort_by_key(|(p, _)| *p);
    Ok(format!("<w:pPr>{}</w:pPr>", parts.into_iter().map(|(_, x)| x).collect::<String>()))
}

#[path = "docx_grid.rs"]
pub(super) mod grid;

#[cfg(test)]
#[path = "docx_patch_tests.rs"]
mod tests;
