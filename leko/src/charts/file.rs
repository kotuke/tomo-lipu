//! Диаграммы в файле Excel: рисунок листа, якоря, части с описаниями и связи между ними.

use std::collections::BTreeSet;

use shelf::ooxml::{Splices, append, parse, retag};

use super::*;
use crate::charts::spec::ACCENTS;
use crate::charts::{Cells as Grid, Chart, Corner, Extent, Place, Stick, id_of, portable};

/// Единиц DrawingML в точке экрана.
const EMU: f32 = 9525.0;
const DRAWING: &str = "xl/drawings/drawing";
const TYPES: &str = "[Content_Types].xml";
const CHART: &str = "http://schemas.openxmlformats.org/drawingml/2006/chart";
const DRAW: &str = "http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing";
const MAIN: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";

fn unknown() -> String {
    tr!("This file is built in a way that can’t be changed safely.").to_owned()
}

/// Размеры ячеек в файле. На экране строки выше, а столбцы шире, поэтому отступ внутри ячейки
/// переводится по доле её размера.
#[derive(Default)]
pub struct Sizes {
    /// Столбцы с первого по последний, считая с нуля, и их ширина.
    cols: Vec<(usize, usize, f32)>,
    rows: HashMap<usize, f32>,
    width: f32,
    height: f32,
}

impl Sizes {
    pub fn of(sheet: &Node) -> Self {
        let format = sheet.child("sheetFormatPr");
        let usual = |name: &str| format.and_then(|f| f.attr_as::<f32>(name)).filter(|v| *v > 0.0);
        let hidden = |n: &Node, v: f32| if is_on(n, "hidden") { 0.0 } else { v };
        let mut out = Self {
            width: usual("defaultColWidth").map_or(64.0, |w| w * DIGIT),
            height: usual("defaultRowHeight").unwrap_or(15.0) * 4.0 / 3.0,
            ..Self::default()
        };
        for c in sheet.child("cols").iter().flat_map(|c| c.all("col")) {
            if let (Some(min), Some(max)) = (c.attr_as::<usize>("min"), c.attr_as::<usize>("max")) {
                let w = c.attr_as::<f32>("width").map_or(out.width, |w| w * DIGIT);
                out.cols.push((min.max(1) - 1, max.max(1) - 1, hidden(c, w)));
            }
        }
        let mut row: usize = 0;
        for r in sheet.child("sheetData").iter().flat_map(|d| d.all("row")) {
            row = r.attr_as::<usize>("r").unwrap_or_else(|| row.saturating_add(1));
            let h = hidden(r, r.attr_as::<f32>("ht").map_or(out.height, |h| h * 4.0 / 3.0));
            if h != out.height {
                out.rows.insert(row.saturating_sub(1), h);
            }
        }
        out
    }

    fn cell(&self, p: Pos) -> [f32; 2] {
        let w = self.cols.iter().find(|(a, b, _)| (*a..=*b).contains(&p.col)).map_or(self.width, |c| c.2);
        [w, self.rows.get(&p.row).copied().unwrap_or(self.height)]
    }

    /// Отступ с экрана в файл (`true`) или обратно. У скрытых ячеек размера нет, и отступ остаётся как есть.
    fn slide(&self, c: Corner, page: &Page, out: bool) -> [f32; 2] {
        let (file, screen) = (self.cell(c.at), Grid::page(page).size(c.at));
        let one = |v: f32, file: f32, screen: f32| {
            let (from, to) = if out { (screen, file) } else { (file, screen) };
            if file <= 0.5 { v.min(screen) } else { (v / from).clamp(0.0, 1.0) * to }
        };
        [one(c.dx, file[0], screen[0]), one(c.dy, file[1], screen[1])]
    }
}

fn emu(n: Option<&Node>) -> f32 {
    n.and_then(|n| n.text().trim().parse::<f64>().ok()).map_or(0.0, |v| v as f32 / EMU)
}

fn corner(n: &Node, sizes: &Sizes, page: &Page) -> Option<Corner> {
    let place = |name: &str| n.child(name)?.text().trim().parse::<usize>().ok();
    let at = Pos::new(place("row")?, place("col")?);
    if at.row >= 1_048_576 || at.col >= 16_384 {
        return None;
    }
    let raw = Corner { at, dx: emu(n.child("colOff")).max(0.0), dy: emu(n.child("rowOff")).max(0.0) };
    let [dx, dy] = sizes.slide(raw, page, false);
    Some(Corner { dx, dy, ..raw })
}

fn pair(n: &Node, a: &str, b: &str) -> Option<[f32; 2]> {
    Some([n.attr_as::<f64>(a)? as f32 / EMU, n.attr_as::<f64>(b)? as f32 / EMU])
}

fn place(anchor: &Node, sizes: &Sizes, page: &Page) -> Option<Place> {
    let size = || pair(anchor.child("ext")?, "cx", "cy").map(Extent::Size);
    if anchor.name == "absoluteAnchor" {
        let [dx, dy] = pair(anchor.child("pos")?, "x", "y")?;
        return Some(Place { from: Corner { dx, dy, ..Corner::default() }, extent: size()?, stick: Stick::Free });
    }
    let from = corner(anchor.child("from")?, sizes, page)?;
    if anchor.name == "oneCellAnchor" {
        return Some(Place { from, extent: size()?, stick: Stick::Move });
    }
    let stick = match anchor.attr("editAs") {
        Some("oneCell") => Stick::Move,
        Some("absolute") => Stick::Stay,
        _ => Stick::Both,
    };
    Some(Place { from, extent: Extent::To(corner(anchor.child("to")?, sizes, page)?), stick })
}

/// Рамка с диаграммой внутри якоря.
struct Frame<'a> {
    /// Идентификатор связи с описанием.
    rel: &'a str,
    name: &'a str,
    about: &'a str,
    /// Место внутри якоря в долях, если диаграмма лежит в группе.
    share: Option<[f32; 4]>,
}

/// Находит диаграммы в якоре и считает всё остальное: картинки, фигуры, кнопки.
fn frames<'a>(n: &'a Node, share: Option<[f32; 4]>, out: &mut Vec<Frame<'a>>, other: &mut usize) {
    for c in n.nodes() {
        match c.name.as_str() {
            "graphicFrame" => {
                let rel = c.find(&["graphic", "graphicData"]).and_then(|g| g.child("chart")).and_then(|c| c.attr("id"));
                let about = c.find(&["nvGraphicFramePr", "cNvPr"]);
                let text = |key: &str| about.and_then(|a| a.attr(key)).unwrap_or_default();
                match rel {
                    Some(rel) => {
                        out.push(Frame { rel, name: text("name"), about: text("descr"), share: share.and_then(|s| inner(c.child("xfrm")?, s)) })
                    }
                    None => *other += 1,
                }
            }
            "pic" | "sp" | "cxnSp" | "contentPart" => *other += 1,
            "AlternateContent" => {
                // Новые диаграммы лежат в первом варианте, а запасной говорит, что их не видно.
                let (mut found, mut left) = (Vec::new(), 0);
                c.child("Choice").iter().for_each(|c| frames(c, share, &mut found, &mut left));
                if found.is_empty() {
                    let any = c.child("Fallback").filter(|f| f.nodes().next().is_some()).or(c.child("Choice"));
                    any.iter().for_each(|f| frames(f, share, out, other));
                } else {
                    out.append(&mut found);
                    *other += left;
                }
            }
            "grpSp" => {
                // Место в группе задано в её собственных координатах.
                let room = c.find(&["grpSpPr", "xfrm"]).and_then(|x| {
                    let ([x0, y0], [w, h]) = (pair(x.child("chOff")?, "x", "y")?, pair(x.child("chExt")?, "cx", "cy")?);
                    let own = share.map_or(Some([0.0, 0.0, 1.0, 1.0]), |s| inner(x, s))?;
                    (w > 0.0 && h > 0.0).then(|| [x0 - own[0] * w / own[2], y0 - own[1] * h / own[3], w / own[2], h / own[3]])
                });
                frames(c, room.or(share), out, other);
            }
            _ => {}
        }
    }
}

/// Доля рамки `x` в координатах `s`: начало и размер всего якоря.
fn inner(x: &Node, s: [f32; 4]) -> Option<[f32; 4]> {
    let ([a, b], [w, h]) = (pair(x.child("off")?, "x", "y")?, pair(x.child("ext")?, "cx", "cy")?);
    Some([(a - s[0]) / s[2], (b - s[1]) / s[3], (w / s[2]).max(1e-3), (h / s[3]).max(1e-3)])
}

/// Цвета рядов из темы книги.
pub fn accents(theme: &[u32]) -> [u32; 6] {
    std::array::from_fn(|i| theme.get(4 + i).copied().unwrap_or(ACCENTS[i]))
}

/// Диаграммы листа. `sheet` это разобранный лист, `page` уже знает ширину столбцов.
pub fn read(pkg: &mut Package, path: &str, sheet: &Node, page: &Page, theme: &[u32], lost: &mut Losses) -> Result<Vec<Chart>, String> {
    let rels = pkg.rels(path)?;
    let id = sheet.child("drawing").and_then(|n| n.attr("id"));
    let Some(drawing) = rels.iter().find(|r| r.kind == "drawing" && !r.external && id.is_none_or(|id| r.id == id)) else { return Ok(Vec::new()) };
    let Some(root) = pkg.part(&drawing.target)? else { return Ok(Vec::new()) };
    let parts = pkg.rels(&drawing.target)?;
    let sizes = Sizes::of(sheet);
    let mut out: Vec<Chart> = Vec::new();
    let mut other = 0;
    for (top, anchor) in anchors(&root) {
        let mut found = Vec::new();
        frames(anchor, None, &mut found, &mut other);
        let Some(place) = place(anchor, &sizes, page) else {
            other += found.len();
            continue;
        };
        let grouped = found.len() > 1 || anchor.child("grpSp").is_some();
        for f in found {
            let Some(rel) = parts.iter().find(|r| r.id == f.rel && !r.external) else {
                other += 1;
                continue;
            };
            let here = match f.share {
                Some([x, y, w, h]) if grouped => {
                    let [left, top, wide, high] = place.rect(Grid::page(page));
                    Place { stick: place.stick, ..Place::new([left + x * wide, top + y * high, w * wide, h * high], Grid::page(page)) }
                }
                _ => place,
            };
            // Две рамки могут показывать одно описание, а узнаём мы их по нему.
            let twin = out.iter().filter(|c| c.key.split('#').next() == Some(rel.target.as_str())).count();
            let key = if twin == 0 { rel.target.clone() } else { format!("{}#{twin}", rel.target) };
            let xml = pkg.text(&rel.target)?.unwrap_or_default();
            let chart = portable(&xml, theme).and_then(|xml| Chart::new(key.clone(), xml, accents(theme), here));
            let mut chart = chart.unwrap_or_else(|_| Chart::strange(key, "other", None, here));
            chart.name = f.name.to_owned();
            chart.about = f.about.to_owned();
            if twin > 0 {
                for other in out.iter_mut().filter(|c| c.key == rel.target) {
                    other.fixed = true;
                }
            }
            chart.fixed = grouped || twin > 0 || rel.kind != "chart" || top.name == "AlternateContent" || !rel.target.starts_with("xl/charts/");
            out.push(chart);
        }
    }
    lost.add("image or shape was left out.", "images or shapes were left out.", other);
    Ok(out)
}

// ── Правка ──────────────────────────────────────────────────────────────────────────────────────

/// Одинаковы ли диаграммы двух листов для файла. Описание здесь короче, чем там, и не сравнивается.
pub fn same(a: &Page, b: &Page) -> bool {
    let known = |c: &Chart, other: &[Chart]| other.iter().any(|o| o.key == c.key && (o.fixed || c.fixed || o.place.is_near(&c.place)));
    a.charts.len() == b.charts.len() && a.charts.iter().all(|c| known(c, &b.charts))
}

/// Якоря рисунка вместе с тем, что занимает место в файле: якорь бывает завёрнут в `AlternateContent`.
fn anchors(root: &Node) -> Vec<(&Node, &Node)> {
    root.nodes()
        .flat_map(|top| if top.name.ends_with("Anchor") { vec![(top, top)] } else { plain_in(top).into_iter().map(|a| (top, a)).collect() })
        .collect()
}

fn plain_in(top: &Node) -> Vec<&Node> {
    top.child("Choice").or(top.child("Fallback")).iter().flat_map(|c| c.nodes()).filter(|n| n.name.ends_with("Anchor")).collect()
}

fn path_of(key: &str) -> &str {
    key.split('#').next().unwrap_or(key)
}

fn rels_of(path: &str) -> String {
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    format!("{dir}/_rels/{name}.rels")
}

fn corner_xml(c: Corner, sizes: &Sizes, page: &Page) -> [(&'static str, i64); 4] {
    let [dx, dy] = sizes.slide(c, page, true);
    let units = |v: f32| (f64::from(v) * f64::from(EMU)).round() as i64;
    [("col", c.at.col as i64), ("colOff", units(dx)), ("row", c.at.row as i64), ("rowOff", units(dy))]
}

/// Ставит якорь на новое место. Вид якоря остаётся прежним.
fn move_anchor(a: &Node, xml: &str, to: Place, sizes: &Sizes, page: &Page, e: &mut Splices) -> Result<(), String> {
    let mut corner = |name: &str, c: Corner| {
        let n = a.child(name).ok_or_else(unknown)?;
        for (key, v) in corner_xml(c, sizes, page) {
            let n = n.child(key).ok_or_else(unknown)?;
            if n.inner.start == n.range.end {
                return Err(unknown());
            }
            e.replace(n.inner.clone(), v.to_string());
        }
        Ok(())
    };
    if to.stick != Stick::Free {
        corner("from", to.from)?;
    }
    if let Extent::To(c) = to.extent {
        corner("to", c)?;
    }
    let mut attrs = |name: &str, set: [(&str, f32); 2]| {
        let n = a.child(name).ok_or_else(unknown)?;
        let set = set.map(|(k, v)| (k, ((f64::from(v) * f64::from(EMU)).round() as i64).to_string()));
        let tag = n.range.start..n.inner.start;
        e.replace(tag.clone(), retag(&xml[tag], &[(set[0].0, Some(&set[0].1)), (set[1].0, Some(&set[1].1))]));
        Ok::<_, String>(())
    };
    if to.stick == Stick::Free {
        attrs("pos", [("x", to.from.dx), ("y", to.from.dy)])?;
    }
    if let Extent::Size([w, h]) = to.extent {
        attrs("ext", [("cx", w), ("cy", h)])?;
    }
    Ok(())
}

/// Якорь новой диаграммы.
fn anchor_xml(c: &Chart, rel: &str, id: usize, sizes: &Sizes, page: &Page) -> String {
    let corner = |name: &str, c: Corner| {
        let inside: String = corner_xml(c, sizes, page).iter().map(|(k, v)| format!("<xdr:{k}>{v}</xdr:{k}>")).collect();
        format!("<xdr:{name}>{inside}</xdr:{name}>")
    };
    let units = |v: f32| (f64::from(v) * f64::from(EMU)).round() as i64;
    let size = |[w, h]: [f32; 2]| format!(r#"<xdr:ext cx="{}" cy="{}"/>"#, units(w), units(h));
    let (tag, attr, place) = match (c.place.stick, c.place.extent) {
        (Stick::Free, Extent::Size(s)) => {
            ("absoluteAnchor", "", format!(r#"<xdr:pos x="{}" y="{}"/>{}"#, units(c.place.from.dx), units(c.place.from.dy), size(s)))
        }
        (_, Extent::Size(s)) => ("oneCellAnchor", "", corner("from", c.place.from) + &size(s)),
        (stick, Extent::To(to)) => {
            let attr = match stick {
                Stick::Move => r#" editAs="oneCell""#,
                Stick::Stay => r#" editAs="absolute""#,
                _ => "",
            };
            ("twoCellAnchor", attr, corner("from", c.place.from) + &corner("to", to))
        }
    };
    let name = if c.name.is_empty() { format!("Chart {id}") } else { c.name.clone() };
    let about = if c.about.is_empty() { String::new() } else { format!(r#" descr="{}""#, esc(&c.about)) };
    format!(
        concat!(
            r#"<xdr:{0} xmlns:xdr="{1}" xmlns:a="{2}"{3}>{4}<xdr:graphicFrame macro=""><xdr:nvGraphicFramePr><xdr:cNvPr id="{5}" name="{6}"{7}/><xdr:cNvGraphicFramePr/></xdr:nvGraphicFramePr>"#,
            r#"<xdr:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/></xdr:xfrm><a:graphic><a:graphicData uri="{8}"><c:chart xmlns:c="{8}" xmlns:r="{9}" r:id="{10}"/></a:graphicData></a:graphic></xdr:graphicFrame><xdr:clientData/></xdr:{0}>"#
        ),
        tag,
        DRAW,
        MAIN,
        attr,
        place,
        id,
        esc(&name),
        about,
        CHART,
        RELS,
        rel
    )
}

fn chart_kind() -> &'static str {
    "application/vnd.openxmlformats-officedocument.drawingml.chart+xml"
}

fn drawing_kind() -> &'static str {
    "application/vnd.openxmlformats-officedocument.drawing+xml"
}

/// Описание для файла: со значениями, чтобы его показали и программы, которые сами ячеек не читают.
fn chart_xml(c: &Chart, sheet: &Sheet, names: &Names) -> Result<String, String> {
    crate::charts::filled(c.xml(), sheet, &|f| names.refs(f))
}

/// Приводит диаграммы одного листа файла к здешним. Меняются только якоря тех, что двигали, а части
/// удалённых уходят вместе со связями.
pub fn patch(now: &Page, was: &Page, book: &Sheet, names: &Names, mut file: Opened) -> Result<Vec<u8>, String> {
    let at = file.sheets(&mut Losses::default()).into_iter().find(|s| s.id == was.id).ok_or_else(unknown)?;
    let sheet_xml = file.pkg.text(&at.path)?.ok_or_else(unknown)?;
    let sheet = parse(&sheet_xml)?;
    if let Some(p) = sheet.child("sheetProtection")
        && is_on(p, "sheet")
        && p.attr("objects").is_none_or(|_| is_on(p, "objects"))
    {
        return Err(tr!("The sheet is protected from changes in Excel.").into());
    }
    let sizes = Sizes::of(&sheet);
    let mut changes: BTreeMap<String, Option<String>> = BTreeMap::new();
    let types_xml = file.pkg.text(TYPES)?.ok_or_else(unknown)?;
    let types_root = parse(&types_xml)?;
    let mut types = Splices::default();
    let head = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
    let blank = format!(r#"{head}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"></Relationships>"#);

    let mut drawings = file.pkg.rels(&at.path)?.into_iter().filter(|r| r.kind == "drawing" && !r.external);
    let drawing = drawings.next();
    // Нельзя выбрать чужой рисунок, если связи расходятся с разметкой листа.
    let id = sheet.child("drawing").and_then(|n| n.attr("id"));
    if drawings.next().is_some() || id != drawing.as_ref().map(|r| r.id.as_str()) {
        return Err(unknown());
    }
    let paths: BTreeSet<_> = file.pkg.paths().into_iter().collect();
    let path = match &drawing {
        Some(d) => d.target.clone(),
        None => (1..).map(|n| format!("{DRAWING}{n}.xml")).find(|p| !paths.contains(p)).ok_or_else(unknown)?,
    };
    if drawing.is_none() {
        let own = rels_of(&at.path);
        let xml = file.pkg.text(&own)?.unwrap_or_else(|| blank.clone());
        let root = parse(&xml)?;
        let id = free_id(&root);
        let mut e = Splices::default();
        append(&xml, &root, &format!(r#"<Relationship Id="{id}" Type="{RELS}/drawing" Target="/{path}"/>"#), &mut e);
        changes.insert(own, Some(e.apply(&xml)?));
        /// Что в листе стоит после рисунка: порядок Excel проверяет.
        const AFTER: [&str; 9] =
            ["legacyDrawing", "legacyDrawingHF", "drawingHF", "picture", "oleObjects", "controls", "webPublishItems", "tableParts", "extLst"];
        if !sheet_xml[sheet.range.clone()].starts_with("<worksheet") {
            return Err(unknown());
        }
        let mut e = Splices::default();
        let tag = format!(r#"<drawing xmlns:r="{RELS}" r:id="{id}"/>"#);
        match sheet.nodes().find(|n| AFTER.contains(&n.name.as_str())) {
            Some(n) => e.insert(n.range.start, tag),
            None => append(&sheet_xml, &sheet, &tag, &mut e),
        }
        changes.insert(at.path.clone(), Some(e.apply(&sheet_xml)?));
        append(&types_xml, &types_root, &format!(r#"<Override PartName="/{path}" ContentType="{}"/>"#, drawing_kind()), &mut types);
    }
    let xml = match &drawing {
        Some(_) => file.pkg.text(&path)?.ok_or_else(unknown)?,
        None => format!(r#"{head}<xdr:wsDr xmlns:xdr="{DRAW}" xmlns:a="{MAIN}"></xdr:wsDr>"#),
    };
    let root = parse(&xml)?;
    let rels_path = rels_of(&path);
    let rels_xml = file.pkg.text(&rels_path)?.unwrap_or(blank);
    let rels_root = parse(&rels_xml)?;
    let parts = file.pkg.rels(&path)?;
    let (mut e, mut rels) = (Splices::default(), Splices::default());

    let key = |a: &Node| {
        let (mut found, mut other) = (Vec::new(), 0);
        frames(a, None, &mut found, &mut other);
        let rel = found.first().filter(|_| found.len() == 1 && other == 0)?.rel;
        parts.iter().find(|r| r.id == rel).map(|r| (r.id.clone(), r.target.clone()))
    };
    let mut gone: Vec<String> = Vec::new();
    let mut detached = BTreeSet::new();
    let all = anchors(&root);
    for old in &was.charts {
        let new = now.charts.iter().find(|c| c.key == old.key);
        if new.is_some_and(|c| c.fixed || old.fixed || c.place.is_near(&old.place)) {
            continue;
        }
        if old.fixed {
            return Err(unknown());
        }
        let found = all.iter().filter_map(|(top, a)| Some((*top, *a, key(a)?))).find(|(_, _, (_, t))| *t == old.key);
        let (top, anchor, (id, target)) =
            found.ok_or_else(|| tr!("This chart is part of a group, which can only be changed in Excel.").to_owned())?;
        match new {
            Some(c) => move_anchor(anchor, &xml, c.place, &sizes, now, &mut e)?,
            None => {
                e.replace(top.range.clone(), "");
                rels_root.all("Relationship").filter(|n| n.attr("Id") == Some(&id)).for_each(|n| rels.replace(n.range.clone(), ""));
                detached.insert(id);
                gone.push(target);
            }
        }
    }
    // Удалённая диаграмма уносит свои цвета и стили, если ими не пользуется никто ещё.
    if !gone.is_empty() {
        let mut used: BTreeSet<String> = BTreeSet::new();
        for owner in paths.iter().filter(|p| !p.contains("_rels/") && paths.contains(&rels_of(p))) {
            if gone.contains(owner) {
                continue;
            }
            let own = file.pkg.rels(owner)?.into_iter().filter(|r| !r.external);
            // Сам рисунок на удалённое больше не ссылается.
            used.extend(own.filter(|r| *owner != path || !detached.contains(&r.id)).map(|r| r.target));
        }
        let mut drop = gone.clone();
        for g in gone.iter().filter(|g| !used.contains(*g)) {
            drop.extend(
                file.pkg
                    .rels(g)?
                    .into_iter()
                    .filter(|r| !r.external && matches!(r.kind.as_str(), "chartStyle" | "chartColorStyle") && r.target.starts_with("xl/charts/"))
                    .map(|r| r.target),
            );
        }
        for p in drop.into_iter().filter(|p| !used.contains(p)).collect::<BTreeSet<_>>() {
            let part = format!("/{p}");
            types_root.all("Override").filter(|n| n.attr("PartName") == Some(&part)).for_each(|n| types.replace(n.range.clone(), ""));
            let own = rels_of(&p);
            if paths.contains(&own) {
                changes.insert(own, None);
            }
            changes.insert(p, None);
        }
    }
    let mut id = biggest(&root);
    let mut fresh = Vec::new();
    for c in now.charts.iter().filter(|c| !was.charts.iter().any(|o| o.key == c.key)) {
        let part = path_of(&c.key);
        // Не трогаем части, занятые диаграммами скрытых листов или другими объектами.
        if c.xml().is_empty() || id_of(part).is_none() || file.pkg.has(part) || changes.contains_key(part) {
            return Err(unknown());
        }
        id = id.checked_add(1).ok_or_else(unknown)?;
        let rel = format!("rIdChart{}", id_of(part).unwrap_or(0));
        if rels_root.all("Relationship").any(|n| n.attr("Id") == Some(&rel)) {
            return Err(unknown());
        }
        append(&rels_xml, &rels_root, &format!(r#"<Relationship Id="{rel}" Type="{RELS}/chart" Target="/{part}"/>"#), &mut rels);
        fresh.push(anchor_xml(c, &rel, id, &sizes, now));
        let named = format!("/{part}");
        if !types_root.all("Override").any(|n| n.attr("PartName") == Some(&named)) {
            append(&types_xml, &types_root, &format!(r#"<Override PartName="{named}" ContentType="{}"/>"#, chart_kind()), &mut types);
        }
        changes.insert(part.to_owned(), Some(head.to_owned() + &chart_xml(c, book, names)?));
    }
    if !fresh.is_empty() {
        append(&xml, &root, &fresh.concat(), &mut e);
    }
    for (path, xml, e) in [(path, &xml, e), (rels_path, &rels_xml, rels), (TYPES.to_owned(), &types_xml, types)] {
        let text = e.apply(xml)?;
        parse(&text)?;
        if drawing.is_none() || text != *xml {
            changes.insert(path, Some(text));
        }
    }
    file.pkg.rebuild(changes)
}

/// Данные могут находиться на другом листе. Обновляем кеши одним проходом после всех правок,
/// даже если ни одна из диаграмм не сдвинулась.
pub fn refresh(bytes: Vec<u8>, now: &Sheet, was: &Sheet) -> Result<Vec<u8>, String> {
    let paths: BTreeSet<_> = was
        .pages()
        .iter()
        .flat_map(|p| &p.charts)
        .filter(|c| c.key.starts_with("xl/charts/") && !c.xml().is_empty() && c.spec().other.is_none())
        .map(|c| c.key.as_str())
        .collect();
    if paths.is_empty() {
        return Ok(bytes);
    }
    let mut file = Package::open(bytes.clone())?;
    let mut changes = BTreeMap::new();
    for path in paths {
        let Some(xml) = file.text(path)? else { continue };
        let updated = crate::charts::refreshed(&xml, now, was)?;
        if updated != xml {
            parse(&updated)?;
            changes.insert(path.to_owned(), Some(updated));
        }
    }
    if changes.is_empty() { Ok(bytes) } else { file.rebuild(changes) }
}

fn free_id(rels: &Node) -> String {
    let taken = |id: &str| rels.all("Relationship").any(|n| n.attr("Id") == Some(id));
    (1..).map(|n| format!("rId{n}")).find(|id| !taken(id)).unwrap_or_default()
}

/// Наибольший номер фигуры в рисунке.
fn biggest(n: &Node) -> usize {
    let own = if n.name == "cNvPr" { n.attr_as("id").unwrap_or(0) } else { 0 };
    n.nodes().map(biggest).fold(own.max(1), usize::max)
}

// ── Новый файл ──────────────────────────────────────────────────────────────────────────────────

const REL_TYPE: &str = "application/vnd.openxmlformats-package.relationships+xml";

/// Путь, тип и содержимое части.
pub type Made = (String, &'static str, String);

/// Рисунок листа номер `n` со всеми диаграммами. Номера частей продолжают `next`.
pub fn write(page: &Page, n: usize, book: &Sheet, names: &Names, next: &mut u32) -> Result<Vec<Made>, String> {
    let sizes = Sizes {
        width: 64.0,
        height: 20.0,
        rows: page.layout.heights.iter().map(|(r, h)| (*r, *h)).collect(),
        cols: page.widths.iter().enumerate().map(|(i, w)| (i, i, *w)).collect(),
    };
    let link = |list: &str| format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{list}</Relationships>"#);
    let (mut anchors, mut rels, mut out) = (String::new(), String::new(), Vec::new());
    for (i, c) in page.charts.iter().filter(|c| !c.xml().is_empty()).enumerate() {
        *next += 1;
        let path = format!("xl/charts/chart{next}.xml");
        let rel = format!("rId{}", i + 1);
        anchors += &anchor_xml(c, &rel, i + 2, &sizes, page);
        let _ = write!(rels, r#"<Relationship Id="{rel}" Type="{RELS}/chart" Target="/{path}"/>"#);
        out.push((path, chart_kind(), chart_xml(c, book, names)?));
    }
    if !out.is_empty() {
        let path = format!("{DRAWING}{n}.xml");
        out.push((rels_of(&path), REL_TYPE, link(&rels)));
        out.push((
            rels_of(&format!("xl/worksheets/sheet{n}.xml")),
            REL_TYPE,
            link(&format!(r#"<Relationship Id="rId1" Type="{RELS}/drawing" Target="/{path}"/>"#)),
        ));
        out.push((path, drawing_kind(), format!(r#"<xdr:wsDr xmlns:xdr="{DRAW}" xmlns:a="{MAIN}">{anchors}</xdr:wsDr>"#)));
    }
    Ok(out)
}
