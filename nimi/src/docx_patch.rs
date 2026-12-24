//! Правки в чужом документе Word: меняются только затронутые абзацы, остальной файл остаётся
//! байт в байт. Картинки, таблицы, шрифты и поля страницы приложение не показывает, поэтому
//! потерять их молча нельзя: правка, которой они мешают, возвращает ошибку.

use std::collections::BTreeMap;
use std::ops::Range;

use shelf::diff::align;
use shelf::ooxml::{Splices, append, parse};
use shelf::tr;

use super::*;

fn locked() -> String {
    tr!("This change touches a table, field, equation or tracked change, and those can only be changed in Word.").to_owned()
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
}

pub fn is_plain_run(n: &Node) -> bool {
    const KNOWN: [&str; 8] = ["rPr", "t", "tab", "br", "cr", "noBreakHyphen", "softHyphen", "lastRenderedPageBreak"];
    n.name == "r"
        && n.nodes().all(|c| KNOWN.contains(&c.name.as_str()) && !matches!(c.attr("type"), Some("page" | "column")))
}

/// То, чего в тексте не видно, а в файле терять нельзя.
fn is_precious(n: &Node) -> bool {
    const KINDS: [&str; 8] =
        ["drawing", "pict", "object", "AlternateContent", "footnoteReference", "endnoteReference", "sectPr", "commentReference"];
    KINDS.contains(&n.name.as_str())
        || (n.name == "br" && matches!(n.attr("type"), Some("page" | "column")))
        || n.nodes().any(is_precious)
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
    pub fn new(n: &Node, out: &[Piece], wrap: Option<Range<usize>>) -> Self {
        Self {
            range: n.range.clone(),
            // Скрытый текст и команды полей приложение не показало: резать их нельзя.
            plain: is_plain_run(n) && !out.is_empty(),
            look: n.child("rPr").map(|r| r.range.clone()),
            wrap,
            text: chars(out),
            precious: is_precious(n),
        }
    }
}

/// Абзац приложения вместе с мягкими переносами и место, откуда он взялся.
pub struct Unit {
    block: Block,
    text: Vec<Ch>,
    range: Range<usize>,
    /// Таблица, если это её строка.
    pub outer: Range<usize>,
    props: Option<Range<usize>>,
    /// `None` у строк таблиц, формул и линеек: такой абзац можно только оставить или убрать.
    segs: Option<Vec<Seg>>,
    row: bool,
    precious: bool,
}

impl Unit {
    pub fn new(block: Block, n: &Node, out: &[Piece], segs: Option<Vec<Seg>>) -> Self {
        // В коде начертаний нет, их отбрасывает и само приложение.
        let mut text = chars(out);
        let mut segs = segs;
        if block == Block::Code {
            let all = segs.iter_mut().flatten().flat_map(|s| &mut s.text);
            text.iter_mut().chain(all).for_each(|(_, m)| m.clear());
        }
        Self {
            block,
            text,
            range: n.range.clone(),
            outer: n.range.clone(),
            props: n.child("pPr").map(|p| p.range.clone()),
            segs,
            row: n.name == "tr",
            precious: is_precious(n),
        }
    }
}

/// Абзацы документа в том же виде.
fn paragraphs(t: &Text) -> Vec<(Block, Vec<Ch>)> {
    let edit = &t.edit;
    let mut out: Vec<(Block, Vec<Ch>)> = Vec::new();
    for (i, p) in edit.paragraphs().into_iter().enumerate() {
        let here: Vec<&MarkRange> =
            edit.marks().iter().filter(|m| m.start < p.range.end && m.end > p.range.start).collect();
        let line = edit.text[p.range.clone()].char_indices().map(|(at, c)| {
            let at = p.range.start + at;
            (c, sorted(here.iter().filter(|m| m.start <= at && at < m.end).map(|m| m.mark.clone()).collect()))
        });
        match out.last_mut().filter(|_| i > 0 && p.soft_break) {
            Some((_, text)) => {
                text.push(('\n', Vec::new()));
                text.extend(line);
            }
            None => out.push((p.block, line.collect())),
        }
    }
    out
}

/// Совпадает ли то, что попадает в файл.
pub fn is_same(a: &Text, b: &Text) -> bool {
    let (a, b) = (paragraphs(a), paragraphs(b));
    a.len() == b.len() && a.iter().zip(&b).all(|(a, b)| a.0 == b.0 && same_text(&a.1, &b.1))
}

/// Начертания переноса строки не видны и в документе не хранятся.
fn same_text(a: &[Ch], b: &[Ch]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.0 == b.0 && (a.0 == '\n' || a.1 == b.1))
}

/// Какой новый абзац получился из какого старого: иначе вставка строки сверху переписала бы все ниже.
fn partners(old: &[Unit], new: &[(Block, Vec<Ch>)]) -> Vec<Option<usize>> {
    /// Больше сравнивать попарно долго, а документ уже переписан целиком.
    const MOST: usize = 40_000;
    let (n, m) = (old.len(), new.len());
    if n * m > MOST {
        return (0..n).map(|i| (i < m).then_some(i)).collect();
    }
    let alike = |u: &Unit, (block, text): &(Block, Vec<Ch>)| -> f32 {
        let same = |a: &&Ch, b: &&Ch| a.0 == b.0;
        let head = u.text.iter().zip(text).take_while(|(a, b)| same(a, b)).count();
        let most = u.text.len().min(text.len()) - head;
        let tail = u.text.iter().rev().zip(text.iter().rev()).take(most).take_while(|(a, b)| same(a, b)).count();
        let share = 2.0 * (head + tail) as f32 / (u.text.len() + text.len()).max(1) as f32;
        // Таблицу и формулу править нельзя, поэтому и менять их на соседний абзац незачем.
        if u.segs.is_none() { 0.0 } else { 0.01 + share + if u.block == *block { 0.005 } else { 0.0 } }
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
}

pub fn patch(now: &Text, original: Vec<u8>) -> Result<Vec<u8>, String> {
    let mut pkg = Package::open(original)?;
    if pkg.is_signed() {
        return Err(tr!("The file is digitally signed, and any change would break the signature.").into());
    }
    let im = import(&mut pkg, true)?;
    let settings = pkg.main().and_then(|m| pkg.rels(&m))?.into_iter().find(|r| r.kind == "settings" && !r.external);
    let settings = settings.map(|r| pkg.part(&r.target)).transpose()?.flatten();
    if settings.and_then(|s| Some(s.child("documentProtection")?.attr("enforcement")? != "0")).unwrap_or(false) {
        return Err(tr!("The document is protected from changes in Word.").into());
    }
    let was = im.units.unwrap_or_default();
    let now = paragraphs(now);
    let main = pkg.main()?;
    let xml = pkg.text(&main)?.ok_or_else(unknown)?;
    let root = parse(&xml)?;
    if !xml[root.range.start..root.inner.start].contains(&format!("xmlns:w=\"{MAIN}\"")) {
        return Err(unknown());
    }
    let rels = pkg.rels(&main)?;
    let mut p = Patcher { xml: &xml, pkg, main, rels, links: Vec::new(), changes: BTreeMap::new() };
    let mut edits = Splices::default();
    let left: Vec<(Block, &[Ch])> = was.iter().map(|u| (u.block, &u.text[..])).collect();
    let right: Vec<(Block, &[Ch])> = now.iter().map(|(b, t)| (*b, &t[..])).collect();
    let pairs = align(&left, &right, |a, b| a.0 == b.0 && same_text(a.1, b.1), |a| !a.1.is_empty());
    let (mut i, mut j) = (0, 0);
    while i < was.len() || j < now.len() {
        if i < was.len() && pairs[i] == Some(j) {
            (i, j) = (i + 1, j + 1);
            continue;
        }
        let gap = (i..was.len()).find(|i| pairs[*i].is_some()).unwrap_or(was.len());
        let end = pairs.get(gap).copied().flatten().unwrap_or(now.len());
        p.gap(&was, i..gap, &now[j..end], &mut edits)?;
        (i, j) = (gap, end);
    }
    p.finish(edits)
}

impl Patcher<'_> {
    /// Участок, который изменился: старые абзацы `old` стали новыми `new`.
    fn gap(&mut self, was: &[Unit], old: Range<usize>, new: &[(Block, Vec<Ch>)], edits: &mut Splices) -> Result<(), String> {
        let mut pairs = partners(&was[old.clone()], new).into_iter();
        let mut partner = vec![None; new.len()];
        for i in old.clone() {
            let u = &was[i];
            if let Some(j) = pairs.next().flatten() {
                partner[j] = Some(i);
                let (block, text) = &new[j];
                let segs = u.segs.as_ref().ok_or_else(locked)?;
                let props = self.props(u, *block, was, i)?;
                let body = self.runs(segs, text)?;
                // Открывающий тег хранит метки Word, по которым он узнаёт абзац.
                let open = self.xml[u.range.clone()].split_inclusive('>').next().unwrap_or("<w:p>");
                let open = open.trim_end_matches('>').trim_end_matches('/').trim_end();
                edits.replace(u.range.clone(), format!("{open}>{props}{body}</w:p>"));
            } else if u.row {
                return Err(locked());
            } else if u.precious {
                return Err(hidden());
            } else {
                edits.replace(u.range.clone(), "");
            }
        }
        // Новые абзацы встают за своим соседом сверху, но не внутрь таблицы.
        let mut above = old.start;
        let mut last = above.checked_sub(1).map(|i| was[i].block);
        for ((block, text), partner) in new.iter().zip(partner) {
            if let Some(i) = partner {
                above = i + 1;
                last = Some(*block);
                continue;
            }
            let before = above.checked_sub(1).map(|i| &was[i]);
            let at = match (before, was.get(above)) {
                (Some(b), Some(a)) if b.row && a.row && b.outer == a.outer => return Err(locked()),
                (Some(b), _) => b.outer.end,
                (None, Some(a)) => a.outer.start,
                (None, None) => return Err(unknown()),
            };
            let like = before.filter(|b| b.segs.is_some() && b.block == *block && last == Some(*block));
            let props = match like.and_then(|b| b.props.clone()) {
                // Граница раздела принадлежит только тому абзацу, за которым она стоит.
                Some(r) => self.without(r, &["sectPr", "pPrChange"])?,
                None if like.is_some() => String::new(),
                None => self.fresh(*block, was, above)?,
            };
            let look = like.and_then(|b| b.segs.as_ref()?.iter().rfind(|s| s.plain)?.look.clone());
            let look = look.map(|r| self.xml[r].to_owned()).unwrap_or_default();
            let mut body = String::new();
            let base = self.marks_of(like);
            let whole: Vec<(&Ch, &str, &[Mark])> = text.iter().map(|c| (c, look.as_str(), base.as_slice())).collect();
            self.write(&whole, &mut body)?;
            edits.insert(at, format!("<w:p>{props}{body}</w:p>"));
            last = Some(*block);
        }
        Ok(())
    }

    fn marks_of(&self, u: Option<&Unit>) -> Vec<Mark> {
        let seg = u.and_then(|u| u.segs.as_ref()?.iter().rfind(|s| s.plain));
        seg.and_then(|s| s.text.last()).map(|c| c.1.clone()).unwrap_or_default()
    }

    /// Абзац из старых кусков: нетронутые переносятся как есть, у остальных меняется только текст.
    fn runs(&mut self, segs: &[Seg], now: &[Ch]) -> Result<String, String> {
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
            base = s.text[0].1.clone();
        }
        for s in segs {
            let here = &pairs[from..from + s.text.len()];
            from += s.text.len();
            let raw = &self.xml[s.range.clone()];
            let wrap = s.wrap.clone().map(|r| &self.xml[r]);
            let kept: Vec<usize> = here.iter().flatten().copied().collect();
            let whole = kept.len() == here.len()
                && kept.windows(2).all(|w| w[0] + 1 == w[1])
                && kept.iter().zip(&s.text).all(|(j, c)| c.0 == '\n' || new[*j].1 == c.1);
            if s.text.is_empty() || (whole && !s.text.is_empty()) {
                if let Some(first) = kept.first() {
                    if *first > next {
                        close(&mut out, &mut open);
                        self.write(&tagged(&new[next..*first], &look, &base), &mut out)?;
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
                let own_base = s.text[0].1.clone();
                if let (Some(first), Some(last)) = (kept.first(), kept.last()) {
                    self.write(&tagged(&new[next..*first], &look, &base), &mut out)?;
                    self.write(&tagged(&new[*first..=*last], &own, &own_base), &mut out)?;
                    next = last + 1;
                }
                (look, base) = (own, own_base);
                continue;
            }
            if s.plain {
                look = s.look.clone().map(|r| self.xml[r].to_owned()).unwrap_or_default();
                base = s.text[0].1.clone();
            }
        }
        close(&mut out, &mut open);
        self.write(&tagged(&new[next..], &look, &base), &mut out)?;
        Ok(out)
    }

    /// Пишет знаки, собирая соседние с одинаковым видом. У каждого есть свойства, от которых
    /// он отталкивается, и начертания, которые эти свойства уже дают.
    fn write(&mut self, text: &[(&Ch, &str, &[Mark])], out: &mut String) -> Result<(), String> {
        for run in text.chunk_by(|a, b| a.0.1 == b.0.1 && a.1 == b.1 && a.2 == b.2) {
            let ((_, marks), look, base) = run[0];
            let look = restyle(look, base, marks)?;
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
    fn props(&mut self, u: &Unit, block: Block, was: &[Unit], at: usize) -> Result<String, String> {
        let raw = u.props.clone();
        if block == u.block {
            return Ok(raw.map(|r| self.xml[r].to_owned()).unwrap_or_default());
        }
        let new = self.fresh(block, was, at)?;
        let Some(raw) = raw else { return Ok(new) };
        // Списку стиль обычного абзаца не мешает, а начертание текста может держаться на нём.
        let stays = u.block == Block::Paragraph && block.list_level().is_some();
        let drop = ["numPr", "outlineLvl", "ind", "pBdr", "shd", "pPrChange", "pStyle"];
        let kept = self.without(raw, &drop[..drop.len() - usize::from(stays)])?;
        merge(&kept, &new)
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
            Block::Rule => {
                r#"<w:pPr><w:pBdr><w:bottom w:val="single" w:sz="6" w:space="1" w:color="D0D0D5"/></w:pBdr></w:pPr>"#.into()
            }
            Block::Bullet(level) | Block::Numbered(level) => {
                // Ближайший список того же вида сверху, иначе новый.
                let alike = |b: Block| matches!((b, block), (Block::Bullet(_), Block::Bullet(_)) | (Block::Numbered(_), Block::Numbered(_)));
                let mut above = was[..at.min(was.len())].iter().rev().take_while(|u| u.block.list_level().is_some());
                let near = above.find(|u| alike(u.block)).and_then(|u| u.props.clone());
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
        let found = root.all("style").find(|s| {
            s.attr("type").is_none_or(|t| t == "paragraph") && s.val("name").is_some_and(|n| alike(&plain_name(n)))
        });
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
        let free = |list: &str, attr: &str| {
            root.all(list).filter_map(|n| n.attr_as::<u32>(attr)).max().map_or(0, |n| n + 1).max(1)
        };
        let (kind, num) = (free("abstractNum", "abstractNumId"), free("num", "numId"));
        let ours = format!("<w:numbering xmlns:w=\"{MAIN}\">{}</w:numbering>", numbering_xml(&[]));
        let list = parse(&ours)?;
        let own = list.all("abstractNum").nth(usize::from(numbered)).ok_or_else(unknown)?;
        let own = ours[own.range.clone()]
            .replacen(&format!("w:abstractNumId=\"{}\"", u8::from(numbered)), &format!("w:abstractNumId=\"{kind}\""), 1);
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
        let xml = self.pkg.text(&path)?.unwrap_or_else(|| {
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#.into()
        });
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
        "spacing" | "w" | "kern" | "position" | "sz" | "szCs" | "highlight" => 12,
        "u" => 13,
        _ => 14,
    }
}

/// Свойства `look`, которые давали начертания `base`, с начертаниями `now`. Меняется только разница.
fn restyle(look: &str, base: &[Mark], now: &[Mark]) -> Result<String, String> {
    if base == now {
        return Ok(look.to_owned());
    }
    let wrapped = if look.is_empty() { "<w:rPr></w:rPr>" } else { look };
    let n = parse(wrapped)?;
    let mut parts: Vec<(u8, String)> =
        n.nodes().map(|c| (rank(&c.name), wrapped[c.range.clone()].to_owned())).collect();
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
    for (mark, tag, drop) in [
        (Mark::Bold, "b", &["b"][..]),
        (Mark::Italic, "i", &["i"]),
        (Mark::Strike, "strike", &["strike", "dstrike"]),
    ] {
        if has(base, &mark) != has(now, &mark) {
            let new = if has(now, &mark) { format!("<w:{tag}/>") } else { format!(r#"<w:{tag} w:val="0"/>"#) };
            put(drop, tag, Some(new));
        }
    }
    if has(base, &Mark::Underline) != has(now, &Mark::Underline) {
        let kind = if has(now, &Mark::Underline) { "single" } else { "none" };
        put(&["u"], "u", Some(format!(r#"<w:u w:val="{kind}"/>"#)));
    }
    if has(base, &Mark::Code) != has(now, &Mark::Code) {
        let font = r#"<w:rFonts w:ascii="Courier New" w:hAnsi="Courier New" w:cs="Courier New"/>"#;
        // Обычный шрифт документа вернётся сам, когда своего у текста не останется.
        put(&["rFonts"], "rFonts", has(now, &Mark::Code).then(|| font.to_owned()));
    }
    let color = |list: &[Mark]| list.iter().find_map(|m| if let Mark::Color(c) = m { Some(c.to_string()) } else { None });
    let link = |list: &[Mark]| list.iter().any(|m| matches!(m, Mark::Link(_)));
    if color(base) != color(now) || link(base) != link(now) {
        let hex = color(now).and_then(|c| hex_color(c.trim_start_matches('#')));
        let new = match hex {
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
        _ => 5,
    };
    let mut parts = Vec::new();
    for xml in [kept, new] {
        parts.extend(parse(xml)?.nodes().map(|c| (place(&c.name), xml[c.range.clone()].to_owned())));
    }
    parts.sort_by_key(|(p, _)| *p);
    Ok(format!("<w:pPr>{}</w:pPr>", parts.into_iter().map(|(_, x)| x).collect::<String>()))
}

#[cfg(test)]
#[path = "docx_patch_tests.rs"]
mod tests;
