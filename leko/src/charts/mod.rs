//! Диаграммы листа: место на сетке, описание и данные, которые берутся прямо из ячеек.
//!
//! Диаграмма хранит XML своей части файла. Ссылки в нём переписываются вместе с формулами, когда двигают
//! строки или переименовывают лист, а значения читаются из книги при каждом пересчёте.

pub mod code;
pub(crate) mod other;
pub mod scene;
pub mod spec;

use std::collections::HashMap;
use std::rc::Rc;

use rune::rune_json::{Value as Json, json};
use shelf::ooxml::{Node, Splices, esc, parse, retag};

use crate::format::{self, Format};
use crate::formula::{COLS, Pos, ROWS, Range, Value, sheet_prefix, sheet_ref};
use crate::layout::{Geo, ROW};
use crate::lines::{Axis as Lay, Op};
use crate::sheet::{Page, Sheet, WIDTH};
use spec::{ACCENTS, Axis, Caption, Datum, Kind, Legend, Plot, Scale, Series, Side, Source, Spec, Words};

/// Меньше этого диаграмму не ухватить мышью.
pub const LEAST: [f32; 2] = [60.0, 40.0];
/// Новая диаграмма, как в Excel: 5 на 3 дюйма.
pub const USUAL: [f32; 2] = [480.0, 288.0];
/// Последняя строка и последний столбец листа Excel: ссылки диаграмм бывают длиннее нашего листа.
const EXCEL: Pos = Pos { row: 1_048_575, col: 16_383 };

// ── Место ───────────────────────────────────────────────────────────────────────────────────────

/// Угол диаграммы: ячейка и отступ от её края.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Corner {
    pub at: Pos,
    pub dx: f32,
    pub dy: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Extent {
    To(Corner),
    Size([f32; 2]),
}

/// Что делает диаграмма, когда под ней двигают строки.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stick {
    /// Едет и растягивается вместе с ячейками.
    Both,
    /// Едет, но размер свой.
    Move,
    /// Остаётся на месте.
    Stay,
    /// Стоит на листе по координатам, без ячеек.
    Free,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub from: Corner,
    pub extent: Extent,
    pub stick: Stick,
}

/// Границы столбцов и строк листа. За последним столбцом сетка мысленно продолжается.
#[derive(Clone, Copy)]
pub struct Cells<'a>(&'a Page, Option<&'a Geo>);

impl<'a> Cells<'a> {
    /// В файле высоты строк известны без раскладки окна и переноса текста.
    pub fn page(page: &'a Page) -> Self {
        Self(page, None)
    }

    pub fn screen(page: &'a Page, geo: &'a Geo) -> Self {
        Self(page, Some(geo))
    }

    pub(crate) fn size(self, p: Pos) -> [f32; 2] {
        let width = self.0.widths.get(p.col).copied().unwrap_or(WIDTH);
        let height = self.0.layout.heights.get(&p.row).copied().unwrap_or(ROW);
        [width, height]
    }

    fn x(self, col: usize) -> f32 {
        let own = self.1.map_or_else(|| self.0.widths.iter().take(col).sum(), |g| g.col_x(col.min(COLS)));
        own + col.saturating_sub(COLS) as f32 * WIDTH
    }

    fn height(self, row: usize) -> f32 {
        if let Some(g) = self.1
            && row < ROWS
        {
            return g.row_h(row);
        }
        if self.0.layout.hidden.contains(&row) { 0. } else { self.0.layout.heights.get(&row).copied().unwrap_or(ROW) }
    }

    fn y(self, row: usize) -> f32 {
        if let Some(g) = self.1 {
            return g.row_y(row.min(ROWS)) + row.saturating_sub(ROWS) as f32 * ROW;
        }
        let l = &self.0.layout;
        let extra: f32 = l.heights.range(..row).filter(|(i, _)| !l.hidden.contains(i)).map(|(_, h)| h - ROW).sum();
        (row - l.hidden.range(..row).count()) as f32 * ROW + extra
    }

    fn corner(self, x: f32, y: f32) -> Corner {
        let col = if x >= self.x(COLS) {
            COLS.saturating_add(((x - self.x(COLS)) / WIDTH) as usize)
        } else if let Some(g) = self.1 {
            g.col_at(x)
        } else {
            let mut right = 0.;
            self.0
                .widths
                .iter()
                .position(|w| {
                    right += w;
                    x < right
                })
                .unwrap_or(COLS)
        }
        .min(EXCEL.col);
        let row = if y >= self.y(ROWS) {
            ROWS.saturating_add(((y - self.y(ROWS)) / ROW) as usize)
        } else if let Some(g) = self.1 {
            g.row_at(y)
        } else {
            let (mut lo, mut hi) = (0, ROWS);
            while hi - lo > 1 {
                let mid = (hi + lo) / 2;
                if self.y(mid) <= y {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            lo
        }
        .min(EXCEL.row);
        Corner { at: Pos::new(row, col), dx: (x - self.x(col)).max(0.0).round(), dy: (y - self.y(row)).max(0.0).round() }
    }

    fn point(self, c: Corner) -> [f32; 2] {
        [self.x(c.at.col) + c.dx.min(self.size(c.at)[0]), self.y(c.at.row) + c.dy.min(self.height(c.at.row))]
    }
}

impl Corner {
    /// Новое место. Удалённую строку заменяет та, что встала на её место.
    fn shifted(self, op: Op) -> Self {
        let i = op.axis.of(self.at);
        match op.moved(i) {
            Some(to) => Self { at: op.axis.with(self.at, to), ..self },
            None if op.axis == Lay::Rows => Self { at: op.axis.with(self.at, op.at), dy: 0.0, ..self },
            None => Self { at: op.axis.with(self.at, op.at), dx: 0.0, ..self },
        }
    }
}

impl Place {
    /// Прямоугольник на сетке: слева, сверху, ширина, высота.
    pub fn rect(&self, cells: Cells) -> [f32; 4] {
        let [x, y] = if self.stick == Stick::Free { [self.from.dx, self.from.dy] } else { cells.point(self.from) };
        let [w, h] = match self.extent {
            Extent::Size(s) => s,
            Extent::To(c) => {
                let [r, b] = cells.point(c);
                [r - x, b - y]
            }
        };
        [x, y, w.max(LEAST[0]), h.max(LEAST[1])]
    }

    /// То же крепление на новом месте.
    pub fn at(&self, [x, y, w, h]: [f32; 4], cells: Cells) -> Self {
        let from = if self.stick == Stick::Free { Corner { at: Pos::default(), dx: x.round(), dy: y.round() } } else { cells.corner(x, y) };
        let extent = match self.extent {
            Extent::Size(_) => Extent::Size([w.round(), h.round()]),
            Extent::To(_) => Extent::To(cells.corner(x + w, y + h)),
        };
        Self { from, extent, stick: self.stick }
    }

    /// Новая диаграмма держится за ячейки, как в Excel.
    pub fn new(rect: [f32; 4], cells: Cells) -> Self {
        Self { from: Corner::default(), extent: Extent::To(Corner::default()), stick: Stick::Both }.at(rect, cells)
    }

    /// Место после вставки или удаления строк. Файл Excel сдвигается по этому же правилу.
    pub fn shifted(&self, op: Op) -> Self {
        if matches!(self.stick, Stick::Stay | Stick::Free) {
            return *self;
        }
        let from = self.from.shifted(op);
        let extent = match self.extent {
            Extent::To(to) if self.stick == Stick::Move => {
                let (was, now) = (op.axis.of(self.from.at), op.axis.of(from.at));
                Extent::To(Corner { at: op.axis.with(to.at, now + op.axis.of(to.at).saturating_sub(was)), ..to })
            }
            Extent::To(to) => {
                let to = to.shifted(op);
                Extent::To(if op.axis.of(to.at) < op.axis.of(from.at) { Corner { at: op.axis.with(to.at, op.axis.of(from.at)), ..to } } else { to })
            }
            size => size,
        };
        Self { from, extent, ..*self }
    }

    /// Одно ли это место с точностью до округления в файле.
    pub fn is_near(&self, other: &Self) -> bool {
        let near = |a: Corner, b: Corner| a.at == b.at && (a.dx - b.dx).abs() < 0.6 && (a.dy - b.dy).abs() < 0.6;
        let extent = match (self.extent, other.extent) {
            (Extent::To(a), Extent::To(b)) => near(a, b),
            (Extent::Size(a), Extent::Size(b)) => a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.6),
            _ => false,
        };
        extent && self.stick == other.stick && near(self.from, other.from)
    }

    fn save(&self) -> Json {
        let corner = |c: Corner| [c.at.col as f64, f64::from(c.dx), c.at.row as f64, f64::from(c.dy)].map(Json::from).to_vec();
        let stick = match self.stick {
            Stick::Both => "both",
            Stick::Move => "move",
            Stick::Stay => "stay",
            Stick::Free => "free",
        };
        match self.extent {
            Extent::Size(s) => json!({ "stick": stick, "from": corner(self.from), "size": s.map(|v| Json::from(f64::from(v))).to_vec() }),
            Extent::To(c) => json!({ "stick": stick, "from": corner(self.from), "to": corner(c) }),
        }
    }

    fn load(v: &Json) -> Option<Self> {
        let numbers = |v: &Json| v.as_array()?.iter().map(Json::as_f64).collect::<Option<Vec<f64>>>();
        let corner = |v: &Json| match numbers(v)?[..] {
            [col, dx, row, dy] => Some(Corner { at: Pos::new(row as usize, col as usize), dx: dx as f32, dy: dy as f32 }),
            _ => None,
        };
        let stick = match v.get("stick")?.as_str()? {
            "both" => Stick::Both,
            "move" => Stick::Move,
            "stay" => Stick::Stay,
            "free" => Stick::Free,
            _ => return None,
        };
        let extent = match (v.get("to"), v.get("size")) {
            (Some(to), _) => Extent::To(corner(to)?),
            (_, Some(size)) => match numbers(size)?[..] {
                [w, h] => Extent::Size([w as f32, h as f32]),
                _ => return None,
            },
            _ => return None,
        };
        Some(Self { from: corner(v.get("from")?)?, extent, stick })
    }
}

// ── Диаграмма ───────────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub struct Chart {
    /// Путь части в файле Excel. Он не меняется, пока файл правим мы, поэтому по нему диаграммы здесь и
    /// в файле узнают друг друга. Новая диаграмма сама придумывает себе путь.
    pub key: String,
    pub name: String,
    /// Описание для незрячих, если его записали в файл.
    pub about: String,
    pub place: Place,
    /// Стоит внутри группы или в файле, где двигать её мы не умеем.
    pub fixed: bool,
    pub accents: [u32; 6],
    xml: Rc<str>,
    spec: Rc<Spec>,
}

impl PartialEq for Chart {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key && self.place == other.place && self.xml == other.xml && self.name == other.name && self.fixed == other.fixed
    }
}

/// Что вставляет кнопка на панели.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Column,
    Bar,
    Line,
    Area,
    Pie,
    Doughnut,
    Scatter,
}

impl What {
    pub const ALL: [Self; 7] = [Self::Column, Self::Bar, Self::Line, Self::Area, Self::Pie, Self::Doughnut, Self::Scatter];

    pub fn name(self) -> &'static str {
        match self {
            Self::Column => "Column chart",
            Self::Bar => "Bar chart",
            Self::Line => "Line chart",
            Self::Area => "Area chart",
            Self::Pie => "Pie chart",
            Self::Doughnut => "Doughnut chart",
            Self::Scatter => "Scatter chart",
        }
    }
}

/// Путь части, под которым диаграмма с таким номером лежит в файле.
pub fn key_of(id: u32) -> String {
    format!("xl/charts/chart{id}.xml")
}

/// Номер из пути, если путь придумали мы или в нём обычное имя.
pub fn id_of(key: &str) -> Option<u32> {
    key.strip_prefix("xl/charts/chart")?.strip_suffix(".xml")?.parse().ok()
}

impl Chart {
    pub fn new(key: String, xml: String, accents: [u32; 6], place: Place) -> Result<Self, String> {
        let spec = Rc::new(spec::read(&xml, &[])?);
        Ok(Self { key, name: String::new(), about: String::new(), place, fixed: false, accents, xml: xml.into(), spec })
    }

    /// Диаграмма вида, который здесь не нарисовать: известны только его имя и место.
    pub fn strange(key: String, kind: &str, title: Option<String>, place: Place) -> Self {
        let title = title.map(|t| Caption { words: Words::Own(t), color: None });
        let spec = Spec { other: Some(kind.into()), title, ..Spec::default() };
        Self { key, name: String::new(), about: String::new(), place, fixed: false, accents: ACCENTS, xml: "".into(), spec: Rc::new(spec) }
    }

    pub fn spec(&self) -> &Rc<Spec> {
        &self.spec
    }

    pub fn xml(&self) -> &str {
        &self.xml
    }

    /// Вид словами: для подписи и для помощника.
    pub fn kind(&self) -> &'static str {
        if let Some(other) = &self.spec.other {
            return match other.as_str() {
                "waterfall" => "Waterfall chart",
                "funnel" => "Funnel chart",
                "treemap" => "Treemap chart",
                "sunburst" => "Sunburst chart",
                "clusteredColumn" => "Histogram",
                "boxWhisker" => "Box and whisker chart",
                "regionMap" => "Map chart",
                "surface" => "Surface chart",
                _ => "Chart",
            };
        }
        let mut kinds: Vec<&'static str> = self
            .spec
            .plots
            .iter()
            .map(|p| match p.kind {
                Kind::Bar if p.flat => "Bar chart",
                Kind::Bar => "Column chart",
                Kind::Line => "Line chart",
                Kind::Area => "Area chart",
                Kind::Pie => "Pie chart",
                Kind::Doughnut => "Doughnut chart",
                Kind::Scatter => "Scatter chart",
                Kind::Bubble => "Bubble chart",
                Kind::Radar => "Radar chart",
                Kind::Stock => "Stock chart",
            })
            .collect();
        kinds.dedup();
        if let [one] = kinds[..] { one } else { "Combination chart" }
    }

    /// Та же диаграмма с другими ссылками. `None`, если ни одна не изменилась.
    fn with_refs(&self, change: impl Fn(&str) -> String) -> Option<Self> {
        fn walk(n: &Node, f: &dyn Fn(&str) -> String, e: &mut Splices) {
            if n.name == "f" && n.nodes().next().is_none() {
                let old = n.text();
                let new = f(&old);
                if new != old {
                    e.replace(n.inner.clone(), esc(&new));
                }
            }
            n.nodes().for_each(|c| walk(c, f, e));
        }
        let mut e = Splices::default();
        walk(&parse(&self.xml).ok()?, &change, &mut e);
        if e.is_empty() {
            return None;
        }
        let xml = e.apply(&self.xml).ok()?;
        let spec = Rc::new(spec::read(&xml, &[]).ok()?);
        Some(Self { xml: xml.into(), spec, ..self.clone() })
    }

    /// Переписывает ссылки на лист `sheet` (строчными) после вставки или удаления на нём.
    pub fn reline(&mut self, sheet: &str, op: Op) -> bool {
        self.accept(self.with_refs(|f| crate::lines::reline(f, sheet, false, op, EXCEL)))
    }

    fn accept(&mut self, new: Option<Self>) -> bool {
        let any = new.is_some();
        if let Some(c) = new {
            *self = c;
        }
        any
    }

    pub fn rename(&mut self, old: &str, new: &str) -> bool {
        self.accept(self.with_refs(|f| crate::formula::rename_sheet(f, old, new)))
    }

    pub fn save(&self) -> Json {
        let mut out = vec![("key".to_owned(), Json::from(self.key.as_str())), ("place".to_owned(), self.place.save())];
        let mut put = |key: &str, v: Json| out.push((key.to_owned(), v));
        if !self.name.is_empty() {
            put("name", self.name.as_str().into());
        }
        if !self.about.is_empty() {
            put("about", self.about.as_str().into());
        }
        if self.fixed {
            put("fixed", true.into());
        }
        if self.accents != ACCENTS {
            put("accents", self.accents.iter().map(|c| format!("{c:06x}").into()).collect::<Vec<Json>>().into());
        }
        if self.xml.is_empty() {
            put("strange", self.spec.other.as_deref().unwrap_or("other").into());
            if let Some(Caption { words: Words::Own(t), .. }) = &self.spec.title {
                put("title", t.as_str().into());
            }
        } else {
            put("xml", (&*self.xml).into());
        }
        Json::Object(out.into_iter().collect())
    }

    pub fn load(v: &Json) -> Option<Self> {
        let text = |key: &str| v.get(key).and_then(Json::as_str).unwrap_or_default().to_owned();
        let key = v.get("key")?.as_str()?.to_owned();
        let place = Place::load(v.get("place")?)?;
        let mut accents = ACCENTS;
        for (a, c) in accents.iter_mut().zip(v.get("accents").and_then(Json::as_array).into_iter().flatten()) {
            *a = u32::from_str_radix(c.as_str()?, 16).ok()?;
        }
        let chart = match v.get("strange") {
            Some(kind) => Self::strange(key, kind.as_str()?, Some(text("title")).filter(|t| !t.is_empty()), place),
            None => Self::new(key, v.get("xml")?.as_str()?.to_owned(), accents, place).ok()?,
        };
        let fixed = v.get("fixed").and_then(Json::as_bool).unwrap_or(false);
        Some(Self { name: text("name"), about: text("about"), fixed, ..chart })
    }
}

// ── Ссылки ──────────────────────────────────────────────────────────────────────────────────────

/// Прямоугольники, на которые смотрит ссылка: `Лист!$A$1:$A$5` или несколько таких в скобках. `None`,
/// если среди них есть то, чего на наших листах нет.
pub fn areas(f: &str) -> Option<Vec<(String, Range)>> {
    let f = f.trim().trim_start_matches('=');
    let f = f.strip_prefix('(').and_then(|f| f.strip_suffix(')')).unwrap_or(f);
    let mut out = Vec::new();
    let mut rest = f;
    while !rest.is_empty() {
        let (name, len) = sheet_prefix(rest)?;
        rest = &rest[len..];
        let end = rest.find(',').unwrap_or(rest.len());
        let (a, b) = rest[..end].split_once(':').unwrap_or((&rest[..end], &rest[..end]));
        let (a, b) = (address(a)?, address(b)?);
        if b.row >= ROWS || b.col >= COLS || a.row >= ROWS || a.col >= COLS {
            return None;
        }
        out.push((name, Range::new(a, b)));
        rest = rest[end..].trim_start_matches(',').trim_start();
    }
    (!out.is_empty()).then_some(out)
}

fn address(s: &str) -> Option<Pos> {
    let s = s.trim().replace('$', "");
    let split = s.find(|c: char| c.is_ascii_digit())?;
    let (letters, row) = s.split_at(split);
    if !(1..=3).contains(&letters.len()) || !letters.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let col = letters.bytes().fold(0, |n, b| n * 26 + usize::from(b.to_ascii_uppercase() - b'A') + 1);
    Some(Pos::new(row.parse::<usize>().ok()?.checked_sub(1)?, col - 1))
}

/// Ссылка на диапазон так, как её пишет Excel.
fn link(page: &Page, r: Range) -> String {
    let cell = |p: Pos| format!("${}${}", column(p.col), p.row + 1);
    let r = if r.is_single() { cell(r.lo) } else { format!("{}:{}", cell(r.lo), cell(r.hi)) };
    format!("{}!{r}", sheet_ref(&page.name))
}

fn column(mut c: usize) -> String {
    let mut name = String::new();
    loop {
        name.insert(0, char::from(b'A' + (c % 26) as u8));
        if c < 26 {
            return name;
        }
        c = c / 26 - 1;
    }
}

// ── Данные ──────────────────────────────────────────────────────────────────────────────────────

/// Как показать число ряда.
#[derive(Clone, Debug, PartialEq)]
pub enum Look {
    Cell(Format),
    Code(String),
}

impl Look {
    pub fn show(&self, v: f64) -> String {
        match self {
            Self::Cell(f) => format::number(v, *f),
            Self::Code(c) => code::show(c, v),
        }
    }

    pub fn dated(&self) -> bool {
        match self {
            Self::Cell(f) => f.has_date(),
            Self::Code(c) => code::dated(c),
        }
    }

    fn is_plain(&self) -> bool {
        match self {
            Self::Cell(f) => *f == Format::General,
            Self::Code(c) => c.eq_ignore_ascii_case("general"),
        }
    }
}

/// Прочитанный источник: числа, тексты и вид чисел.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Read {
    pub nums: Vec<Option<f64>>,
    pub texts: Vec<String>,
    /// Все непустые значения числа.
    pub numeric: bool,
    pub look: Option<Look>,
}

/// Ряд с живыми значениями.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub name: String,
    pub cats: Rc<Read>,
    pub vals: Rc<Read>,
    pub sizes: Rc<Read>,
}

/// Всё, что диаграмма берёт из ячеек.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Data {
    pub title: Option<String>,
    pub plots: Vec<Vec<Line>>,
    /// Названия осей в том порядке, в каком оси описаны.
    pub axes: Vec<Option<String>>,
}

/// Ряды нескольких диаграмм часто ссылаются на одни и те же тысячи ячеек.
#[derive(Default)]
pub(crate) struct Reads(HashMap<(String, bool, Option<String>), Rc<Read>>);

struct Reader<'a> {
    sheet: &'a Sheet,
    seen: &'a mut Reads,
}

impl Reader<'_> {
    fn page(&self, name: &str) -> Option<&Page> {
        let lower = name.to_lowercase();
        self.sheet.pages().iter().find(|p| p.name.to_lowercase() == lower)
    }

    /// `words` просит ещё и показанный текст ячеек.
    fn live(&self, s: &Source, words: bool) -> Option<Read> {
        let mut out = Read { numeric: true, ..Read::default() };
        let found = areas(s.f.as_deref()?)?;
        // Несколько столбцов подписей это уровни: год слева, квартал справа.
        let levels = match found.as_slice() {
            [(_, r)] => {
                let (rows, cols) = (r.hi.row - r.lo.row, r.hi.col - r.lo.col);
                if rows == 0 || cols == 0 { None } else { Some(rows >= cols) }
            }
            _ => None,
        };
        for (name, r) in found {
            let page = self.page(&name)?;
            let cells: Vec<Pos> = match levels {
                Some(true) => (r.lo.row..=r.hi.row).map(|i| Pos::new(i, r.hi.col)).collect(),
                Some(false) => (r.lo.col..=r.hi.col).map(|i| Pos::new(r.hi.row, i)).collect(),
                None => r.cells().collect(),
            };
            for p in cells {
                let mut text = if words { page.display(p) } else { String::new() };
                let outer = |q: Pos| {
                    let t = page.display(q);
                    if t.is_empty() { String::new() } else { format!("\n{t}") }
                };
                match levels {
                    Some(true) => text += &(r.lo.col..r.hi.col).rev().map(|c| outer(Pos::new(p.row, c))).collect::<String>(),
                    Some(false) => text += &(r.lo.row..r.hi.row).rev().map(|i| outer(Pos::new(i, p.col))).collect::<String>(),
                    None => {}
                }
                let look = page.style(p).format;
                let n = match page.value(p) {
                    Value::Num(n) => Some(n),
                    Value::Empty => None,
                    _ => {
                        out.numeric = false;
                        None
                    }
                };
                if n.is_some() && out.look.is_none() {
                    out.look = Some(Look::Cell(look));
                }
                out.nums.push(n);
                if words {
                    out.texts.push(text);
                }
            }
        }
        out.numeric &= levels.is_none() && out.nums.iter().any(Option::is_some);
        // Своего вида у ячеек нет, а Excel показывал формат, которого мы не знаем.
        if let Some(code) = s.code.as_ref().filter(|_| out.look.as_ref().is_none_or(Look::is_plain)) {
            out.look = Some(Look::Code(code.clone()));
        }
        Some(out)
    }

    fn cached(s: &Source) -> Read {
        let look = Look::Code(s.code.clone().unwrap_or_else(|| "General".into()));
        let nums: Vec<Option<f64>> = s.cache.iter().map(|d| if let Some(Datum::Num(n)) = d { Some(*n) } else { None }).collect();
        let level = |i: usize| {
            let part = |l: &Vec<Option<Datum>>| if let Some(Some(Datum::Text(t))) = l.get(i) { format!("\n{t}") } else { String::new() };
            s.outer.iter().map(part).collect::<String>()
        };
        let texts = s.cache.iter().enumerate().map(|(i, d)| match d {
            Some(Datum::Num(n)) => look.show(*n),
            Some(Datum::Text(t)) => t.clone() + &level(i),
            None => String::new(),
        });
        let numeric = s.cache.iter().all(|d| !matches!(d, Some(Datum::Text(_)))) && nums.iter().any(Option::is_some);
        Read { texts: texts.collect(), nums, numeric, look: Some(look) }
    }

    fn read(&mut self, s: &Source, words: bool) -> Rc<Read> {
        let Some(f) = &s.f else { return Rc::new(Self::cached(s)) };
        let key = (f.clone(), words, s.code.clone());
        if let Some(r) = self.seen.0.get(&key) {
            return r.clone();
        }
        // Кеш файла индивидуален: у двух внешних ссылок с одинаковым текстом бывают разные точки.
        let Some(live) = self.live(s, words) else { return Rc::new(Self::cached(s)) };
        let read = Rc::new(live);
        if self.seen.0.len() >= 256 {
            self.seen.0.clear();
        }
        self.seen.0.insert(key, read.clone());
        read
    }

    fn words(&mut self, c: &Caption) -> Option<String> {
        let text = match &c.words {
            Words::Own(t) => t.clone(),
            Words::Cell(s) => self.read(s, true).texts.join(" "),
            Words::Auto => return None,
        };
        Some(text.trim().to_owned()).filter(|t| !t.is_empty())
    }
}

impl Data {
    /// Читает данные диаграммы из книги, а чего в ней нет, берёт из файла.
    pub fn of(chart: &Chart, sheet: &Sheet) -> Self {
        Self::shared(chart, sheet, &mut Reads::default())
    }

    pub(crate) fn shared(chart: &Chart, sheet: &Sheet, seen: &mut Reads) -> Self {
        let mut r = Reader { sheet, seen };
        let spec = chart.spec();
        let mut plots: Vec<Vec<Line>> = Vec::new();
        let mut first: Option<Rc<Read>> = None;
        for p in &spec.plots {
            let mut lines = Vec::new();
            for s in &p.series {
                let name = if s.name.is_empty() { String::new() } else { r.read(&s.name, true).texts.join(" ").replace('\n', " ") };
                let name = if name.trim().is_empty() { shelf::tr!("Series {}", s.idx + 1) } else { name };
                let own = r.read(&s.cats, true);
                // Подписи часто записаны только у первого ряда.
                let cats = if s.cats.is_empty() && !matches!(p.kind, Kind::Scatter | Kind::Bubble) { first.clone().unwrap_or(own) } else { own };
                if !cats.texts.is_empty() && first.is_none() {
                    first = Some(cats.clone());
                }
                lines.push(Line { name, cats, vals: r.read(&s.vals, false), sizes: r.read(&s.sizes, false) });
            }
            plots.push(lines);
        }
        let title = spec.title.as_ref().and_then(|t| match t.words {
            Words::Auto => match plots.as_slice() {
                [lines] if lines.len() == 1 => Some(lines[0].name.clone()),
                _ => None,
            },
            _ => r.words(t),
        });
        let axes = spec.axes.iter().map(|a| a.title.as_ref().and_then(|t| r.words(t))).collect();
        Self { title, plots, axes }
    }
}

/// Готовит XML к жизни без своей книги: цвета темы становятся обычными, связи с другими частями уходят.
pub fn portable(xml: &str, theme: &[u32]) -> Result<String, String> {
    fn walk(n: &Node, xml: &str, theme: &[u32], e: &mut Splices) {
        if matches!(n.name.as_str(), "externalData" | "userShapes" | "clrMapOvr" | "extLst") && !(n.name == "extLst" && keeps(n)) {
            return e.replace(n.range.clone(), "");
        }
        if n.name == "schemeClr"
            && let Some(c) = n.attr("val").and_then(|v| spec::theme_color(v, theme))
        {
            let open = &xml[n.range.start..n.inner.start];
            let name = open[1..].split(|c: char| c.is_whitespace() || c == '>' || c == '/').next().unwrap_or_default();
            let new = name.replace("schemeClr", "srgbClr");
            let tag = retag(open, &[("val", Some(&format!("{c:06X}")))]);
            e.replace(n.range.start..n.inner.start, tag.replacen(name, &new, 1));
            if n.inner.end < n.range.end && n.inner.start != n.range.end {
                e.replace(n.inner.end..n.range.end, format!("</{new}>"));
            }
        }
        n.nodes().for_each(|c| walk(c, xml, theme, e));
    }
    // Подписи из ячеек лежат в расширении, остальные расширения нам ни к чему.
    fn keeps(n: &Node) -> bool {
        n.contains("datalabelsRange")
    }
    let mut e = Splices::default();
    let root = parse(xml)?;
    walk(&root, xml, theme, &mut e);
    let start = root.range.start;
    e.replace(0..start, "");
    e.apply(xml)
}

// ── Новая диаграмма ─────────────────────────────────────────────────────────────────────────────

/// Блок заполненных ячеек вокруг `r`: так одной ячейки достаточно, чтобы понять, что рисовать.
fn block(page: &Page, r: Range) -> Range {
    let full = |p: Pos| !page.input(p).is_empty();
    let mut r = r;
    loop {
        let was = r;
        let row = |i: usize| (r.lo.col..=r.hi.col).any(|c| full(Pos::new(i, c)));
        let (top, bottom) = (r.lo.row > 0 && row(r.lo.row - 1), r.hi.row + 1 < ROWS && row(r.hi.row + 1));
        r.lo.row -= usize::from(top);
        r.hi.row += usize::from(bottom);
        let col = |i: usize| (r.lo.row..=r.hi.row).any(|c| full(Pos::new(c, i)));
        let (left, right) = (r.lo.col > 0 && col(r.lo.col - 1), r.hi.col + 1 < COLS && col(r.hi.col + 1));
        r.lo.col -= usize::from(left);
        r.hi.col += usize::from(right);
        if r == was {
            return r;
        }
    }
}

/// Диаграмма по диапазону: шапка даёт имена рядов, первый столбец подписи. `None`, если чисел нет.
pub fn from_range(page: &Page, r: Range, what: What) -> Option<Spec> {
    let r = if r.is_single() { block(page, r) } else { r };
    // Пустые края выделения ничего не добавляют.
    let full = |p: Pos| !page.input(p).is_empty();
    let rows: Vec<usize> = (r.lo.row..=r.hi.row).filter(|i| (r.lo.col..=r.hi.col).any(|c| full(Pos::new(*i, c)))).collect();
    let cols: Vec<usize> = (r.lo.col..=r.hi.col).filter(|i| (r.lo.row..=r.hi.row).any(|c| full(Pos::new(c, *i)))).collect();
    let r = Range::new(Pos::new(*rows.first()?, *cols.first()?), Pos::new(*rows.last()?, *cols.last()?));
    let num = |p: Pos| matches!(page.value(p), Value::Num(_)) && !page.style(p).format.has_date();
    let (height, width) = (r.hi.row - r.lo.row + 1, r.hi.col - r.lo.col + 1);
    // Шапка это строка без чисел над числами. У таблицы по годам она из чисел, но угол над подписями пуст.
    let corner = !full(r.lo) && height > 1 && width > 1;
    let head = height > 1 && (corner || (r.lo.col..=r.hi.col).all(|c| !num(Pos::new(r.lo.row, c))));
    let top = r.lo.row + usize::from(head);
    let scatter = what == What::Scatter && width > 1;
    let labels = width > 1 && (corner || scatter || (top..=r.hi.row).all(|i| !num(Pos::new(i, r.lo.col))) && full(Pos::new(top, r.lo.col)));
    let left = r.lo.col + usize::from(labels);
    let body = Range::new(Pos::new(top, left), r.hi);
    // Рядов обычно меньше, чем точек.
    let tall = scatter || body.hi.row - body.lo.row >= body.hi.col - body.lo.col;
    let cell = |p: Pos| link(page, Range::new(p, p));
    let line = |i: usize| {
        let (vals, name, cats) = if tall {
            let c = body.lo.col + i;
            (
                Range::new(Pos::new(top, c), Pos::new(r.hi.row, c)),
                head.then(|| Pos::new(r.lo.row, c)),
                labels.then(|| Range::new(Pos::new(top, r.lo.col), Pos::new(r.hi.row, r.lo.col))),
            )
        } else {
            let row = body.lo.row + i;
            (
                Range::new(Pos::new(row, left), Pos::new(row, r.hi.col)),
                labels.then(|| Pos::new(row, r.lo.col)),
                head.then(|| Range::new(Pos::new(r.lo.row, left), Pos::new(r.lo.row, r.hi.col))),
            )
        };
        vals.cells().any(num).then(|| Series {
            idx: i,
            name: name.filter(|p| full(*p)).map(|p| Source::of(cell(p))).unwrap_or_default(),
            cats: cats.map(|c| Source::of(link(page, c))).unwrap_or_default(),
            vals: Source::of(link(page, vals)),
            ..Series::default()
        })
    };
    let count = if tall { body.hi.col - body.lo.col } else { body.hi.row - body.lo.row } + 1;
    let mut series: Vec<Series> = (0..count).filter_map(line).collect();
    let round = matches!(what, What::Pie | What::Doughnut);
    if round {
        // Круг показывает один ряд.
        series.truncate(1);
    }
    series.truncate(255);
    series.iter_mut().enumerate().for_each(|(i, s)| s.idx = i);
    let single = series.len() == 1;
    let title = series.first().filter(|s| single && !s.name.is_empty()).map(|s| Caption { words: Words::Cell(s.name.clone()), color: None });
    let mut plot = Plot {
        series,
        ..Plot::new(match what {
            What::Column | What::Bar => Kind::Bar,
            What::Line => Kind::Line,
            What::Area => Kind::Area,
            What::Pie => Kind::Pie,
            What::Doughnut => Kind::Doughnut,
            What::Scatter => Kind::Scatter,
        })
    };
    if plot.series.is_empty() {
        return None;
    }
    plot.flat = what == What::Bar;
    plot.vary = round;
    plot.hole = 0.6;
    if plot.kind == Kind::Bar {
        plot.gap = 0.8;
    }
    plot.markers = matches!(what, What::Scatter);
    let mut axes = Vec::new();
    if !round {
        plot.axes = vec![1, 2];
        let (first, second) = if plot.flat { (Side::Left, Side::Bottom) } else { (Side::Bottom, Side::Left) };
        let cat = if scatter { Scale::Value } else { Scale::Category };
        // Полосы Excel кладёт снизу вверх, а таблицу читают сверху вниз.
        axes.push(Axis { reversed: plot.flat, ..Axis::new(1, cat, first, 2) });
        axes.push(Axis {
            grid: true,
            on_ticks: what == What::Area,
            crosses: if plot.flat { spec::Cross::Max } else { spec::Cross::Auto },
            ..Axis::new(2, Scale::Value, second, 1)
        });
    }
    let legend = (round || !single).then(|| Legend { side: if round { Side::Right } else { Side::Bottom }, hidden: Vec::new() });
    Some(Spec { title, plots: vec![plot], axes, legend, ..Spec::default() })
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

/// Обновляет кеш для программ, которые не пересчитывают диаграммы сами. У непонятных ссылок
/// оставляем исходные точки и формулу: в имени может быть адрес внешней книги.
pub(crate) fn filled(xml: &str, sheet: &Sheet, rename: &dyn Fn(&str) -> String) -> Result<String, String> {
    caches(xml, sheet, Some(rename), None)
}

/// Для правки исходного файла читаем ссылки из него самого. У прежней книги уже сдвинуты
/// ячейки, поэтому после вставки или удаления нужно сверять точки даже при тех же значениях.
pub(crate) fn refreshed(xml: &str, sheet: &Sheet, was: &Sheet) -> Result<String, String> {
    caches(xml, sheet, None, Some(was))
}

fn caches(xml: &str, sheet: &Sheet, rename: Option<&dyn Fn(&str) -> String>, was: Option<&Sheet>) -> Result<String, String> {
    let reader = Reader { sheet, seen: &mut Reads::default() };
    let mut e = Splices::default();
    let root = parse(xml)?;
    let mut queue = vec![&root];
    while let Some(n) = queue.pop() {
        queue.extend(n.nodes());
        let kind = match n.name.as_str() {
            "numRef" => "numCache",
            "strRef" => "strCache",
            _ => continue,
        };
        let Some(f) = n.child("f") else { continue };
        let numeric = kind == "numCache";
        let source = Source::of(f.text());
        let Some(data) = reader.live(&source, !numeric) else { continue };
        if let Some(was) = was {
            let moved = areas(&f.text()).is_some_and(|parts| parts.iter().any(|(name, _)| reader.page(name).is_some_and(|p| !p.ops().is_empty())));
            let old = Reader { sheet: was, seen: &mut Reads::default() };
            if !moved && old.live(&source, !numeric).is_some_and(|prev| if numeric { prev.nums == data.nums } else { prev.texts == data.texts }) {
                continue;
            }
        }
        if let Some(rename) = rename {
            e.replace(f.inner.clone(), esc(&rename(&f.text())));
        }
        let head = &xml[n.range.start + 1..n.inner.start];
        let prefix = head.split(&n.name).next().unwrap_or_default();
        let value = |i: usize| {
            if numeric { data.nums[i].map(|v| v.to_string()) } else { Some(esc(&data.texts[i])) }
        };
        let count = data.nums.len();
        let points = |range: std::ops::Range<usize>| {
            range.filter_map(|i| Some(format!(r#"<{prefix}pt idx="{i}"><{prefix}v>{}</{prefix}v></{prefix}pt>"#, value(i)?))).collect::<String>()
        };
        let size = format!(r#"<{prefix}ptCount val="{count}"/>"#);
        let Some(cache) = n.child(kind) else {
            e.insert(f.range.end, format!("<{prefix}{kind}>{size}{}</{prefix}{kind}>", points(0..count)));
            continue;
        };
        if cache.inner.start == cache.range.end {
            shelf::ooxml::append(xml, cache, &(size + &points(0..count)), &mut e);
            continue;
        }
        // Оставляем на месте formatCode, расширения и оформление отдельных точек.
        let end = cache.child("extLst").map_or(cache.inner.end, |n| n.range.start);
        if let Some(pt) = cache.child("ptCount") {
            if pt.attr_as::<usize>("val") != Some(count) {
                let tag = pt.range.start..pt.inner.start;
                e.replace(tag.clone(), retag(&xml[tag], &[("val", Some(&count.to_string()))]));
            }
        } else {
            e.insert(cache.child("pt").map_or(end, |p| p.range.start), size);
        }
        // Встречаются кеши с пропусками и точки не по порядку. Индекс, а не позиция
        // в XML, определяет, к какой ячейке относится точка.
        let mut seen = vec![false; count];
        for pt in cache.all("pt") {
            let Some(i) = pt.attr_as::<usize>("idx") else { continue };
            let Some(text) = (i < count).then(|| value(i)).flatten() else {
                e.replace(pt.range.clone(), "");
                continue;
            };
            seen[i] = true;
            let tag = format!("<{prefix}v>{text}</{prefix}v>");
            match pt.child("v") {
                None => shelf::ooxml::append(xml, pt, &tag, &mut e),
                Some(v) if v.inner.start == v.range.end => e.replace(v.range.clone(), tag),
                Some(v) if xml[v.inner.clone()] != text => e.replace(v.inner.clone(), text),
                _ => {}
            }
        }
        let more: String = (0..count).filter(|i| !seen[*i]).map(|i| points(i..i + 1)).collect();
        if !more.is_empty() {
            e.insert(end, more);
        }
    }
    e.apply(xml)
}
