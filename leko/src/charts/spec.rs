//! Описание диаграммы: разбор `c:chartSpace` из файла Excel и запись такой же части.
//!
//! Описание хранится самим XML: так файл, созданный из документа, получает диаграмму со всем, чего мы не
//! показываем, а новая версия увидит больше без перечитывания файла.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use shelf::ooxml::{Node, esc, hex_color, parse};

/// Цвета рядов в новой книге Excel.
pub const ACCENTS: [u32; 6] = [0x4472C4, 0xED7D31, 0xA5A5A5, 0xFFC000, 0x5B9BD5, 0x70AD47];
/// Больше точек в кеше не бывает: столько строк на листе Excel.
const MOST: usize = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Bar,
    Line,
    Area,
    Pie,
    Doughnut,
    Scatter,
    Bubble,
    Radar,
    Stock,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stack {
    #[default]
    None,
    Sum,
    Percent,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Datum {
    Num(f64),
    Text(String),
}

/// Откуда берутся данные: ссылка на ячейки и то, что по ней увидел Excel в последний раз.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Source {
    pub f: Option<String>,
    pub code: Option<String>,
    /// Точки по порядку. Пусто, если ссылка читается: тогда важны сами ячейки.
    pub cache: Vec<Option<Datum>>,
    /// Внешние уровни подписей: год над кварталами.
    pub outer: Vec<Vec<Option<Datum>>>,
}

impl Source {
    pub fn is_empty(&self) -> bool {
        self.f.is_none() && self.cache.is_empty()
    }

    pub fn of(f: impl Into<String>) -> Self {
        Self { f: Some(f.into()), ..Self::default() }
    }
}

/// Надпись: своя, из ячейки или имя единственного ряда.
#[derive(Clone, Debug, PartialEq)]
pub enum Words {
    Auto,
    Own(String),
    Cell(Source),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Caption {
    pub words: Words,
    pub color: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Paint {
    #[default]
    Auto,
    None,
    /// Цвет и непрозрачность.
    Solid(u32, f32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Look {
    pub fill: Paint,
    pub line: Paint,
    pub width: Option<f32>,
    pub dashed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sign {
    None,
    Circle,
    Square,
    Diamond,
    Triangle,
    Cross,
    Plus,
    Star,
    Dash,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Marker {
    /// `None` значит «как обычно».
    pub sign: Option<Sign>,
    pub size: f32,
    pub look: Look,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Shown {
    pub value: bool,
    pub percent: bool,
    pub category: bool,
    pub series: bool,
}

impl Shown {
    pub fn any(self) -> bool {
        self.value || self.percent || self.category || self.series
    }
}

/// Подписи значений ряда.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Labels {
    pub shown: Shown,
    pub separator: Option<String>,
    pub place: Option<String>,
    pub code: Option<String>,
    pub color: Option<u32>,
    /// Точки со своей подписью. `None` значит, что подписи нет.
    pub own: BTreeMap<usize, Option<(Shown, Option<String>)>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PointLook {
    pub look: Look,
    pub marker: Option<Marker>,
    pub burst: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Trend {
    Linear,
    Exp,
    Log,
    Power,
    Poly(usize),
    Average(usize),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Series {
    pub idx: usize,
    pub name: Source,
    pub cats: Source,
    pub vals: Source,
    pub sizes: Source,
    pub look: Look,
    pub marker: Option<Marker>,
    pub smooth: bool,
    pub burst: f32,
    pub points: BTreeMap<usize, PointLook>,
    pub labels: Option<Labels>,
    pub trends: Vec<(Trend, Look)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Plot {
    pub kind: Kind,
    /// Полосы вправо, а не столбцы вверх.
    pub flat: bool,
    pub stack: Stack,
    pub series: Vec<Series>,
    pub axes: Vec<i64>,
    /// Промежуток между группами и нахлёст столбцов в долях ширины столбца.
    pub gap: f32,
    pub overlap: f32,
    /// Дыра кольца и поворот первого сектора.
    pub hole: f32,
    pub turn: f32,
    /// Каждая точка своим цветом.
    pub vary: bool,
    /// Линии с точками, у лепестковой закрашенная область, у точечной линии между точками.
    pub markers: bool,
    pub filled: bool,
    pub lines: bool,
    pub bubble: f32,
    pub labels: Option<Labels>,
    /// Черта от наибольшего значения к наименьшему и прямоугольник от первого ряда к последнему.
    pub high_low: bool,
    pub up_down: bool,
}

impl Plot {
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            flat: false,
            stack: Stack::None,
            series: Vec::new(),
            axes: Vec::new(),
            gap: 1.5,
            overlap: 0.0,
            hole: 0.5,
            turn: 0.0,
            vary: false,
            markers: false,
            filled: false,
            lines: true,
            bubble: 1.0,
            labels: None,
            high_low: false,
            up_down: false,
        }
    }

    pub fn is_round(&self) -> bool {
        matches!(self.kind, Kind::Pie | Kind::Doughnut)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scale {
    Category,
    Date,
    Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ticks {
    Near,
    Low,
    High,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cross {
    Auto,
    Min,
    Max,
    At(f64),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Axis {
    pub id: i64,
    pub scale: Scale,
    pub side: Side,
    pub hidden: bool,
    pub reversed: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub major: Option<f64>,
    pub log: Option<f64>,
    pub grid: bool,
    pub title: Option<Caption>,
    pub code: Option<String>,
    /// Формат берётся у ячеек.
    pub linked: bool,
    pub ticks: Ticks,
    pub skip: Option<usize>,
    pub cross: i64,
    pub crosses: Cross,
    pub unit: Option<f64>,
    /// Точки стоят на делениях, а не между ними.
    pub on_ticks: bool,
}

impl Axis {
    pub fn new(id: i64, scale: Scale, side: Side, cross: i64) -> Self {
        Self {
            id,
            scale,
            side,
            hidden: false,
            reversed: false,
            min: None,
            max: None,
            major: None,
            log: None,
            grid: false,
            title: None,
            code: None,
            linked: true,
            ticks: Ticks::Near,
            skip: None,
            cross,
            crosses: Cross::Auto,
            unit: None,
            on_ticks: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Legend {
    pub side: Side,
    pub hidden: Vec<usize>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Blanks {
    #[default]
    Gap,
    Zero,
    Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    pub title: Option<Caption>,
    pub plots: Vec<Plot>,
    pub axes: Vec<Axis>,
    pub legend: Option<Legend>,
    pub look: Look,
    pub inside: Look,
    /// Номер готового стиля Excel: от него зависят цвета, которых в файле нет.
    pub style: u32,
    pub blanks: Blanks,
    /// Вид, который здесь не нарисовать.
    pub other: Option<String>,
}

impl Default for Spec {
    fn default() -> Self {
        Self {
            title: None,
            plots: Vec::new(),
            axes: Vec::new(),
            legend: None,
            look: Look::default(),
            inside: Look::default(),
            style: 2,
            blanks: Blanks::Gap,
            other: None,
        }
    }
}

impl Spec {
    pub fn axis(&self, id: i64) -> Option<&Axis> {
        self.axes.iter().find(|a| a.id == id)
    }

    pub fn sources(&self) -> impl Iterator<Item = &Source> {
        self.plots.iter().flat_map(|p| &p.series).flat_map(|s| [&s.name, &s.cats, &s.vals, &s.sizes])
    }
}

// ── Чтение ──────────────────────────────────────────────────────────────────────────────────────

/// `mc:AlternateContent` раскрываем: берём то, что понимает любой читатель.
pub fn plain(n: &Node) -> impl Iterator<Item = &Node> {
    n.nodes().flat_map(|c| {
        let inner = (c.name == "AlternateContent").then(|| c.child("Fallback").or(c.child("Choice"))).flatten();
        let own = (c.name != "AlternateContent").then_some(c);
        own.into_iter().chain(inner.into_iter().flat_map(Node::nodes))
    })
}

fn sub<'a>(n: &'a Node, name: &str) -> Option<&'a Node> {
    plain(n).find(|c| c.name == name)
}

fn val<'a>(n: &'a Node, name: &str) -> Option<&'a str> {
    sub(n, name)?.attr("val")
}

fn num(n: &Node, name: &str) -> Option<f64> {
    val(n, name)?.trim().trim_end_matches('%').parse().ok().filter(|n: &f64| n.is_finite())
}

/// Переключатель: элемент без `val` включён, а без самого элемента действует `usual`.
fn flag(n: &Node, name: &str, usual: bool) -> bool {
    sub(n, name).map_or(usual, |c| !matches!(c.attr("val"), Some("0" | "false")))
}

pub fn hsl(rgb: u32) -> [f32; 3] {
    let [r, g, b] = [16, 8, 0].map(|s| (rgb >> s & 0xFF) as f32 / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let (l, d) = ((max + min) / 2.0, max - min);
    if d == 0.0 {
        return [0.0, 0.0, l];
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    [h / 6.0, s, l]
}

pub fn from_hsl([h, s, l]: [f32; 3]) -> u32 {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h * 6.0).rem_euclid(2.0) - 1.0).abs());
    let (r, g, b) = match (h * 6.0).rem_euclid(6.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [r, g, b].iter().fold(0, |out, v| out << 8 | ((v + l - c / 2.0).clamp(0.0, 1.0) * 255.0).round() as u32)
}

/// Смешивает цвет с другим, в долях от второго.
pub fn mix(a: u32, b: u32, t: f32) -> u32 {
    [16, 8, 0].iter().fold(0, |out, s| {
        let (x, y) = ((a >> s & 0xFF) as f32, (b >> s & 0xFF) as f32);
        out << 8 | (x + (y - x) * t).round() as u32
    })
}

/// Цвет темы по имени. Порядок цветов как в книге: светлый и тёмный переставлены парами.
pub fn theme_color(name: &str, theme: &[u32]) -> Option<u32> {
    const OFFICE: [u32; 12] =
        [0xFFFFFF, 0x000000, 0xE7E6E6, 0x44546A, ACCENTS[0], ACCENTS[1], ACCENTS[2], ACCENTS[3], ACCENTS[4], ACCENTS[5], 0x0563C1, 0x954F72];
    let i = match name {
        "bg1" | "lt1" => 0,
        "tx1" | "dk1" => 1,
        "bg2" | "lt2" => 2,
        "tx2" | "dk2" => 3,
        "hlink" => 10,
        "folHlink" => 11,
        _ => 3 + name.strip_prefix("accent")?.parse::<usize>().ok().filter(|n| (1..=6).contains(n))?,
    };
    theme.get(i).or(OFFICE.get(i)).copied()
}

/// Цвет и его непрозрачность из `solidFill` и подобных.
fn color(n: &Node, theme: &[u32]) -> Option<(u32, f32)> {
    let c = n.nodes().find(|c| c.name.ends_with("Clr"))?;
    let part = |name: &str, most: f32| c.attr_as::<f32>(name).map(|v| (v / most).clamp(0.0, 1.0));
    let mut rgb = match c.name.as_str() {
        "srgbClr" => hex_color(c.attr("val")?)?,
        "sysClr" => c.attr("lastClr").and_then(hex_color).unwrap_or(if c.attr("val") == Some("window") { 0xFFFFFF } else { 0 }),
        "schemeClr" => theme_color(c.attr("val")?, theme)?,
        "hslClr" => from_hsl([part("hue", 21_600_000.0)?, part("sat", 100_000.0)?, part("lum", 100_000.0)?]),
        "scrgbClr" => [part("r", 100_000.0)?, part("g", 100_000.0)?, part("b", 100_000.0)?]
            .iter()
            .fold(0, |out, v| out << 8 | (v.powf(1.0 / 2.2) * 255.0).round() as u32),
        "prstClr" => match c.attr("val")? {
            "white" => 0xFFFFFF,
            "red" => 0xFF0000,
            "green" => 0x008000,
            "blue" => 0x0000FF,
            "yellow" => 0xFFFF00,
            "orange" => 0xFFA500,
            "gray" | "grey" => 0x808080,
            "purple" => 0x800080,
            _ => 0,
        },
        _ => return None,
    };
    let mut alpha = 1.0;
    for m in c.nodes() {
        let Some(v) = m.attr_as::<f32>("val").map(|v| v / 100_000.0) else { continue };
        let mut change = |i: usize, f: &dyn Fn(f32) -> f32| {
            let mut c = hsl(rgb);
            c[i] = f(c[i]).clamp(0.0, 1.0);
            rgb = from_hsl(c);
        };
        match m.name.as_str() {
            "lumMod" => change(2, &|l| l * v),
            "lumOff" => change(2, &|l| l + v),
            "satMod" => change(1, &|s| s * v),
            "tint" => rgb = mix(0xFFFFFF, rgb, v.clamp(0.0, 1.0)),
            "shade" => rgb = mix(0, rgb, v.clamp(0.0, 1.0)),
            "alpha" => alpha = v.clamp(0.0, 1.0),
            _ => {}
        }
    }
    Some((rgb, alpha))
}

fn paint(n: &Node, theme: &[u32]) -> Paint {
    for c in n.nodes() {
        let solid = |c: &Node| color(c, theme).map_or(Paint::Auto, |(c, a)| Paint::Solid(c, a));
        match c.name.as_str() {
            "noFill" => return Paint::None,
            "solidFill" => return solid(c),
            "pattFill" => return c.child("fgClr").map_or(Paint::Auto, solid),
            "gradFill" => {
                // Переход заменяем средним цветом: ряд остаётся узнаваемым.
                let stops: Vec<(u32, f32)> = c.child("gsLst").iter().flat_map(|l| l.nodes()).filter_map(|s| color(s, theme)).collect();
                let (Some(a), Some(b)) = (stops.first(), stops.last()) else { return Paint::Auto };
                return Paint::Solid(mix(a.0, b.0, 0.5), (a.1 + b.1) / 2.0);
            }
            _ => {}
        }
    }
    Paint::Auto
}

fn look(n: &Node, theme: &[u32]) -> Look {
    let Some(sp) = sub(n, "spPr") else { return Look::default() };
    let line = sp.child("ln");
    Look {
        fill: paint(sp, theme),
        line: line.map_or(Paint::Auto, |l| paint(l, theme)),
        width: line.and_then(|l| l.attr_as::<f32>("w")).map(|w| w / 9525.0),
        dashed: line.and_then(|l| l.child("prstDash")).is_some_and(|d| d.attr("val") != Some("solid")),
    }
}

/// Весь текст надписи: абзацы с новой строки, куски абзаца подряд.
fn rich(n: &Node) -> String {
    let line =
        |p: &Node| p.nodes().filter(|r| matches!(r.name.as_str(), "r" | "fld")).filter_map(|r| r.child("t")).map(Node::text).collect::<String>();
    n.all("p").map(line).collect::<Vec<_>>().join("\n").trim().to_owned()
}

/// Цвет текста, если он задан.
fn ink(n: &Node, theme: &[u32]) -> Option<u32> {
    fn find(n: &Node) -> Option<&Node> {
        n.nodes()
            .find_map(|c| if matches!(c.name.as_str(), "defRPr" | "rPr") && c.child("solidFill").is_some() { c.child("solidFill") } else { find(c) })
    }
    color(find(n)?, theme).map(|(c, _)| c)
}

fn points(cache: &Node, text: bool) -> Vec<Option<Datum>> {
    let mut out: Vec<Option<Datum>> = Vec::new();
    let count = num(cache, "ptCount").map_or(0, |n| (n as usize).min(MOST));
    for p in cache.all("pt") {
        let (Some(i), Some(v)) = (p.attr_as::<usize>("idx").filter(|i| *i < MOST), p.child("v").map(Node::text)) else { continue };
        if out.len() <= i {
            out.resize(i + 1, None);
        }
        out[i] = if text { Some(Datum::Text(v)) } else { v.trim().parse::<f64>().ok().filter(|v| v.is_finite()).map(Datum::Num) };
    }
    if !out.is_empty() && out.len() < count {
        out.resize(count, None);
    }
    out
}

fn source(n: Option<&Node>) -> Source {
    let Some(n) = n else { return Source::default() };
    if let Some(v) = n.child("v") {
        return Source { cache: vec![Some(Datum::Text(v.text()))], ..Source::default() };
    }
    let Some(r) = n.nodes().find(|c| c.name.ends_with("Ref") || c.name.ends_with("Lit")) else { return Source::default() };
    let text = r.name.contains("str") || r.name.contains("Str");
    let f = r.child("f").map(Node::text).map(|f| f.trim().trim_start_matches('=').to_owned()).filter(|f| !f.is_empty());
    let cache = if r.name.ends_with("Lit") { Some(r) } else { r.nodes().find(|c| c.name.ends_with("Cache")) };
    let Some(cache) = cache else { return Source { f, ..Source::default() } };
    let mut levels = cache.all("lvl").map(|l| points(l, true)).collect::<Vec<_>>().into_iter();
    let own = if r.name == "multiLvlStrRef" { levels.next().unwrap_or_default() } else { points(cache, text) };
    let code = cache.child("formatCode").map(Node::text).filter(|c| !c.is_empty());
    Source { f, code, cache: own, outer: levels.collect() }
}

fn caption(n: Option<&Node>, theme: &[u32]) -> Option<Caption> {
    let n = n?;
    let words = match n.child("tx") {
        None => Words::Auto,
        Some(tx) => match tx.child("rich").map(rich) {
            Some(t) => Words::Own(t),
            None => Words::Cell(source(Some(tx))),
        },
    };
    Some(Caption { words, color: ink(n, theme) })
}

fn marker(n: &Node, theme: &[u32]) -> Marker {
    let sign = val(n, "symbol").and_then(|s| {
        Some(match s {
            "none" => Sign::None,
            "square" => Sign::Square,
            "diamond" => Sign::Diamond,
            "triangle" => Sign::Triangle,
            "x" => Sign::Cross,
            "plus" => Sign::Plus,
            "star" => Sign::Star,
            "dash" => Sign::Dash,
            "circle" | "dot" | "picture" => Sign::Circle,
            _ => return None,
        })
    });
    Marker { sign, size: num(n, "size").map_or(6.0, |s| (s as f32 * 4.0 / 3.0).clamp(3.0, 40.0)), look: look(n, theme) }
}

fn shown(n: &Node, usual: Shown) -> Shown {
    Shown {
        value: flag(n, "showVal", usual.value),
        percent: flag(n, "showPercent", usual.percent),
        category: flag(n, "showCatName", usual.category),
        series: flag(n, "showSerName", usual.series),
    }
}

fn labels(n: Option<&Node>, theme: &[u32]) -> Option<Labels> {
    let n = n?;
    if flag(n, "delete", false) {
        return Some(Labels::default());
    }
    let all = shown(n, Shown::default());
    let own = n.all("dLbl").filter_map(|l| {
        let i = num(l, "idx")? as usize;
        if flag(l, "delete", false) {
            return Some((i, None));
        }
        let text = l.child("tx").and_then(|t| t.child("rich")).map(rich).filter(|t| !t.is_empty());
        Some((i, Some((shown(l, all), text))))
    });
    let code = sub(n, "numFmt").filter(|f| f.attr("sourceLinked") != Some("1")).and_then(|f| f.attr("formatCode"));
    Some(Labels {
        shown: all,
        separator: sub(n, "separator").map(Node::text),
        place: val(n, "dLblPos").map(Into::into),
        code: code.map(Into::into),
        color: ink(n, theme),
        own: own.collect(),
    })
}

fn trend(n: &Node, theme: &[u32]) -> Option<(Trend, Look)> {
    let size = |name: &str| num(n, name).map_or(2, |v| (v as usize).clamp(2, 255));
    let kind = match val(n, "trendlineType")? {
        "linear" => Trend::Linear,
        "exp" => Trend::Exp,
        "log" => Trend::Log,
        "power" => Trend::Power,
        "poly" => Trend::Poly(size("order").min(6)),
        "movingAvg" => Trend::Average(size("period")),
        _ => return None,
    };
    Some((kind, look(n, theme)))
}

fn series(n: &Node, at: usize, theme: &[u32]) -> Series {
    let point = |p: &Node| {
        let look = PointLook {
            look: look(p, theme),
            marker: p.child("marker").map(|m| marker(m, theme)),
            burst: num(p, "explosion").unwrap_or(0.0) as f32 / 100.0,
        };
        Some((num(p, "idx")? as usize, look))
    };
    Series {
        idx: num(n, "idx").map_or(at, |i| i as u32 as usize),
        name: source(n.child("tx")),
        cats: source(n.child("cat").or(n.child("xVal"))),
        vals: source(n.child("val").or(n.child("yVal"))),
        sizes: source(n.child("bubbleSize")),
        look: look(n, theme),
        marker: n.child("marker").map(|m| marker(m, theme)),
        smooth: sub(n, "smooth").is_some() && flag(n, "smooth", false),
        burst: num(n, "explosion").unwrap_or(0.0) as f32 / 100.0,
        points: n.all("dPt").filter_map(point).collect(),
        labels: labels(n.child("dLbls"), theme),
        trends: n.all("trendline").filter_map(|t| trend(t, theme)).collect(),
    }
}

/// Название вида, который мы не рисуем.
fn strange(name: &str) -> Option<&'static str> {
    Some(match name {
        "surfaceChart" | "surface3DChart" => "surface",
        n if n.ends_with("Chart") => "other",
        _ => return None,
    })
}

fn plot(n: &Node, theme: &[u32]) -> Option<Plot> {
    let kind = match n.name.as_str() {
        "barChart" | "bar3DChart" => Kind::Bar,
        "lineChart" | "line3DChart" => Kind::Line,
        "areaChart" | "area3DChart" => Kind::Area,
        "pieChart" | "pie3DChart" | "ofPieChart" => Kind::Pie,
        "doughnutChart" => Kind::Doughnut,
        "scatterChart" => Kind::Scatter,
        "bubbleChart" => Kind::Bubble,
        "radarChart" => Kind::Radar,
        "stockChart" => Kind::Stock,
        _ => return None,
    };
    let share = |name: &str, usual: f32| num(n, name).map_or(usual, |v| v as f32 / 100.0);
    let mut order: Vec<(f64, Series)> = n.all("ser").enumerate().map(|(i, s)| (num(s, "order").unwrap_or(i as f64), series(s, i, theme))).collect();
    order.sort_by(|a, b| a.0.total_cmp(&b.0));
    let style = val(n, "scatterStyle").or(val(n, "radarStyle")).unwrap_or_default().to_owned();
    let stack = match val(n, "grouping") {
        Some("stacked") => Stack::Sum,
        Some("percentStacked") => Stack::Percent,
        _ => Stack::None,
    };
    Some(Plot {
        flat: val(n, "barDir") == Some("bar"),
        stack,
        series: order.into_iter().map(|(_, s)| s).collect(),
        axes: n.all("axId").filter_map(|a| a.attr_as("val")).collect(),
        gap: share("gapWidth", 1.5).clamp(0.0, 5.0),
        overlap: share("overlap", if stack == Stack::None { 0.0 } else { 1.0 }).clamp(-1.0, 1.0),
        hole: share("holeSize", 0.5).clamp(0.1, 0.9),
        turn: num(n, "firstSliceAng").unwrap_or(0.0) as f32,
        vary: flag(n, "varyColors", matches!(kind, Kind::Pie | Kind::Doughnut)),
        markers: match kind {
            Kind::Radar => style == "marker",
            Kind::Line => sub(n, "marker").is_some() && flag(n, "marker", true),
            _ => true,
        },
        filled: style == "filled",
        lines: !matches!(style.as_str(), "marker" | "none"),
        bubble: share("bubbleScale", 1.0).clamp(0.05, 3.0),
        labels: labels(n.child("dLbls"), theme),
        high_low: n.child("hiLowLines").is_some() || kind == Kind::Stock,
        up_down: n.child("upDownBars").is_some(),
        ..Plot::new(kind)
    })
}

fn axis(n: &Node, theme: &[u32]) -> Option<Axis> {
    let scale = match n.name.as_str() {
        "valAx" => Scale::Value,
        "dateAx" => Scale::Date,
        "catAx" | "serAx" => Scale::Category,
        _ => return None,
    };
    let side = match val(n, "axPos") {
        Some("l") => Side::Left,
        Some("r") => Side::Right,
        Some("t") => Side::Top,
        _ => Side::Bottom,
    };
    let scaling = n.child("scaling");
    let bound = |name: &str| scaling.and_then(|s| num(s, name));
    let format = n.child("numFmt");
    let unit = n.child("dispUnits").and_then(|u| {
        num(u, "custUnit").or_else(|| {
            Some(match val(u, "builtInUnit")? {
                "hundreds" => 1e2,
                "thousands" => 1e3,
                "tenThousands" => 1e4,
                "hundredThousands" => 1e5,
                "millions" => 1e6,
                "tenMillions" => 1e7,
                "hundredMillions" => 1e8,
                "billions" => 1e9,
                "trillions" => 1e12,
                _ => return None,
            })
        })
    });
    Some(Axis {
        id: num(n, "axId")? as i64,
        scale,
        side,
        hidden: flag(n, "delete", false),
        reversed: scaling.and_then(|s| val(s, "orientation")) == Some("maxMin"),
        min: bound("min"),
        max: bound("max"),
        major: num(n, "majorUnit").filter(|v| *v > 0.0),
        log: bound("logBase").filter(|b| *b > 1.0),
        grid: n.child("majorGridlines").is_some_and(|g| look(g, theme).line != Paint::None),
        title: caption(n.child("title"), theme),
        code: format.and_then(|f| f.attr("formatCode")).map(Into::into),
        linked: format.is_none_or(|f| matches!(f.attr("sourceLinked"), Some("1" | "true"))),
        ticks: match val(n, "tickLblPos") {
            Some("low") => Ticks::Low,
            Some("high") => Ticks::High,
            Some("none") => Ticks::None,
            _ => Ticks::Near,
        },
        skip: num(n, "tickLblSkip").map(|v| v as usize).filter(|n| *n > 0),
        cross: num(n, "crossAx").unwrap_or(0.0) as i64,
        crosses: match (val(n, "crosses"), num(n, "crossesAt")) {
            (_, Some(v)) => Cross::At(v),
            (Some("max"), _) => Cross::Max,
            (Some("min"), _) => Cross::Min,
            _ => Cross::Auto,
        },
        unit: unit.filter(|u| *u > 0.0),
        on_ticks: val(n, "crossBetween") == Some("midCat"),
    })
}

/// Разбирает часть с диаграммой. `theme` это цвета книги.
pub fn read(xml: &str, theme: &[u32]) -> Result<Spec, String> {
    let root = parse(xml)?;
    let unknown = |name: &str| Spec { other: Some(name.into()), ..Spec::default() };
    let Some(chart) = root.child("chart").filter(|_| root.name == "chartSpace") else { return Ok(unknown("other")) };
    let Some(area) = chart.child("plotArea") else {
        // Новые виды: водопад, воронка, дерево.
        return Ok(unknown("other"));
    };
    if root.child("chartData").is_some() || area.child("plotAreaRegion").is_some() {
        let kind = area.child("plotAreaRegion").and_then(|r| r.child("series")).and_then(|s| s.attr("layoutId"));
        let title = chart.child("title").and_then(|t| t.child("tx")).map(|t| match t.child("rich") {
            Some(r) => rich(r),
            None => t.child("txData").and_then(|d| d.child("v")).map(Node::text).unwrap_or_default(),
        });
        let title = title.filter(|t| !t.is_empty()).map(|t| Caption { words: Words::Own(t), color: None });
        return Ok(Spec { title, ..unknown(kind.unwrap_or("other")) });
    }
    let plots: Vec<Plot> = plain(area).filter_map(|n| plot(n, theme)).collect();
    if plots.is_empty() {
        let name = plain(area).find_map(|n| strange(&n.name));
        return Ok(unknown(name.unwrap_or("other")));
    }
    let title = caption(chart.child("title"), theme);
    let removed = chart.child("autoTitleDeleted").is_some() && flag(chart, "autoTitleDeleted", false);
    let single = plots.len() == 1 && plots[0].series.len() == 1 && !plots[0].series[0].name.is_empty();
    // Единственный ряд Excel подписывает сам, если заголовок не убрали.
    let title = title.or_else(|| (single && !removed).then_some(Caption { words: Words::Auto, color: None }));
    let legend = chart.child("legend").map(|l| Legend {
        side: match val(l, "legendPos") {
            Some("l") => Side::Left,
            Some("t") => Side::Top,
            Some("b") => Side::Bottom,
            _ => Side::Right,
        },
        hidden: l.all("legendEntry").filter(|e| flag(e, "delete", false)).filter_map(|e| Some(num(e, "idx")? as usize)).collect(),
    });
    let style = plain(&root).find(|n| n.name == "style").and_then(|s| s.attr_as::<u32>("val"));
    Ok(Spec {
        title,
        axes: plain(area).filter_map(|n| axis(n, theme)).collect(),
        plots,
        legend,
        look: look(&root, theme),
        inside: look(area, theme),
        style: style.map_or(2, |s| if s > 100 { s - 100 } else { s }),
        blanks: match val(chart, "dispBlanksAs") {
            Some("zero") => Blanks::Zero,
            Some("span") => Blanks::Span,
            _ => Blanks::Gap,
        },
        other: None,
    })
}

// ── Запись ──────────────────────────────────────────────────────────────────────────────────────

fn cached(d: &[Option<Datum>], code: Option<&str>) -> String {
    let mut out = code.map_or(String::new(), |c| format!("<c:formatCode>{}</c:formatCode>", esc(c)));
    let _ = write!(out, r#"<c:ptCount val="{}"/>"#, d.len());
    for (i, d) in d.iter().enumerate() {
        let v = match d {
            Some(Datum::Num(n)) => n.to_string(),
            Some(Datum::Text(t)) => esc(t),
            None => continue,
        };
        let _ = write!(out, r#"<c:pt idx="{i}"><c:v>{v}</c:v></c:pt>"#);
    }
    out
}

impl Source {
    /// Числа это или подписи, решает сам источник.
    fn xml(&self, tag: &str) -> String {
        if self.is_empty() {
            return String::new();
        }
        let text = tag == "tx" || self.cache.iter().flatten().any(|d| matches!(d, Datum::Text(_))) || self.cache.is_empty() && tag == "cat";
        let kind = if text { "str" } else { "num" };
        let inside = match &self.f {
            Some(f) => {
                let cache = if self.cache.is_empty() {
                    String::new()
                } else {
                    format!("<c:{kind}Cache>{}</c:{kind}Cache>", cached(&self.cache, self.code.as_deref()))
                };
                format!("<c:{kind}Ref><c:f>{}</c:f>{cache}</c:{kind}Ref>", esc(f))
            }
            None if tag == "tx" => match self.cache.first() {
                Some(Some(Datum::Text(t))) => format!("<c:v>{}</c:v>", esc(t)),
                _ => return String::new(),
            },
            None => format!("<c:{kind}Lit>{}</c:{kind}Lit>", cached(&self.cache, self.code.as_deref())),
        };
        format!("<c:{tag}>{inside}</c:{tag}>")
    }
}

fn title_xml(c: &Caption) -> String {
    let tx = match &c.words {
        Words::Auto => String::new(),
        Words::Own(t) => {
            let lines: String = t.lines().map(|l| format!(r#"<a:p><a:r><a:rPr lang="en-US"/><a:t>{}</a:t></a:r></a:p>"#, esc(l))).collect();
            format!("<c:tx><c:rich><a:bodyPr/><a:lstStyle/>{lines}</c:rich></c:tx>")
        }
        Words::Cell(s) => s.xml("tx"),
    };
    format!(r#"<c:title>{tx}<c:overlay val="0"/></c:title>"#)
}

fn look_xml(l: &Look) -> String {
    let fill = |p: Paint| match p {
        Paint::Auto => String::new(),
        Paint::None => "<a:noFill/>".into(),
        Paint::Solid(c, a) if a < 1.0 => {
            format!(r#"<a:solidFill><a:srgbClr val="{c:06X}"><a:alpha val="{}"/></a:srgbClr></a:solidFill>"#, (a * 100_000.0) as u32)
        }
        Paint::Solid(c, _) => format!(r#"<a:solidFill><a:srgbClr val="{c:06X}"/></a:solidFill>"#),
    };
    if *l == Look::default() {
        return String::new();
    }
    let line = if l.line == Paint::Auto && l.width.is_none() {
        String::new()
    } else {
        let w = l.width.map_or(String::new(), |w| format!(r#" w="{}""#, (w * 9525.0) as u32));
        format!("<a:ln{w}>{}</a:ln>", fill(l.line))
    };
    format!("<c:spPr>{}{line}</c:spPr>", fill(l.fill))
}

fn side(s: Side) -> &'static str {
    match s {
        Side::Left => "l",
        Side::Right => "r",
        Side::Top => "t",
        Side::Bottom => "b",
    }
}

impl Spec {
    /// Часть с диаграммой для файла: столбцы, линии, области, круг, кольцо, точки. `None`, если
    /// такой вид мы только показываем.
    pub fn xml(&self) -> Option<String> {
        let mut plots = String::new();
        for p in &self.plots {
            let name = match p.kind {
                Kind::Bar => "barChart",
                Kind::Line => "lineChart",
                Kind::Area => "areaChart",
                Kind::Pie => "pieChart",
                Kind::Doughnut => "doughnutChart",
                Kind::Scatter => "scatterChart",
                Kind::Bubble => "bubbleChart",
                Kind::Radar => "radarChart",
                Kind::Stock => return None,
            };
            let _ = write!(plots, "<c:{name}>");
            let grouping = match p.stack {
                Stack::None if p.kind == Kind::Bar => "clustered",
                Stack::None => "standard",
                Stack::Sum => "stacked",
                Stack::Percent => "percentStacked",
            };
            if p.kind == Kind::Bar {
                let _ = write!(plots, r#"<c:barDir val="{}"/>"#, if p.flat { "bar" } else { "col" });
            }
            match p.kind {
                Kind::Bar | Kind::Line | Kind::Area => {
                    let _ = write!(plots, r#"<c:grouping val="{grouping}"/>"#);
                }
                Kind::Scatter => plots += r#"<c:scatterStyle val="lineMarker"/>"#,
                Kind::Radar => {
                    let _ = write!(plots, r#"<c:radarStyle val="{}"/>"#, if p.filled { "filled" } else { "standard" });
                }
                _ => {}
            }
            let _ = write!(plots, r#"<c:varyColors val="{}"/>"#, u8::from(p.vary));
            let points = matches!(p.kind, Kind::Scatter | Kind::Bubble);
            for (i, s) in p.series.iter().enumerate() {
                let _ = write!(plots, r#"<c:ser><c:idx val="{}"/><c:order val="{i}"/>{}{}"#, s.idx, s.name.xml("tx"), look_xml(&s.look));
                if matches!(p.kind, Kind::Line | Kind::Scatter | Kind::Radar) && !p.markers {
                    plots += r#"<c:marker><c:symbol val="none"/></c:marker>"#;
                }
                for (at, l) in &s.points {
                    let _ = write!(plots, r#"<c:dPt><c:idx val="{at}"/><c:bubble3D val="0"/>{}</c:dPt>"#, look_xml(&l.look));
                }
                if let Some(l) = s.labels.as_ref().or(p.labels.as_ref()).filter(|l| l.shown.any()) {
                    let on = |v: bool| u8::from(v);
                    let _ = write!(
                        plots,
                        r#"<c:dLbls><c:showLegendKey val="0"/><c:showVal val="{}"/><c:showCatName val="{}"/><c:showSerName val="{}"/><c:showPercent val="{}"/><c:showBubbleSize val="0"/></c:dLbls>"#,
                        on(l.shown.value),
                        on(l.shown.category),
                        on(l.shown.series),
                        on(l.shown.percent)
                    );
                }
                plots += &s.cats.xml(if points { "xVal" } else { "cat" });
                plots += &s.vals.xml(if points { "yVal" } else { "val" });
                if p.kind == Kind::Bubble {
                    plots += &s.sizes.xml("bubbleSize");
                }
                if matches!(p.kind, Kind::Line | Kind::Scatter) {
                    let _ = write!(plots, r#"<c:smooth val="{}"/>"#, u8::from(s.smooth));
                }
                plots += "</c:ser>";
            }
            match p.kind {
                Kind::Bar => {
                    let _ = write!(plots, r#"<c:gapWidth val="{}"/>"#, (p.gap * 100.0).round());
                    if p.overlap != 0.0 {
                        let _ = write!(plots, r#"<c:overlap val="{}"/>"#, (p.overlap * 100.0).round());
                    }
                }
                Kind::Line => plots += r#"<c:marker val="1"/>"#,
                Kind::Pie => {
                    let _ = write!(plots, r#"<c:firstSliceAng val="{}"/>"#, p.turn.round());
                }
                Kind::Doughnut => {
                    let _ = write!(plots, r#"<c:firstSliceAng val="{}"/><c:holeSize val="{}"/>"#, p.turn.round(), (p.hole * 100.0).round());
                }
                _ => {}
            }
            for id in &p.axes {
                let _ = write!(plots, r#"<c:axId val="{id}"/>"#);
            }
            let _ = write!(plots, "</c:{name}>");
        }
        let mut axes = String::new();
        for a in &self.axes {
            let name = if a.scale == Scale::Value { "valAx" } else { "catAx" };
            let _ = write!(axes, r#"<c:{name}><c:axId val="{}"/><c:scaling>"#, a.id);
            let _ = write!(axes, r#"<c:orientation val="{}"/>"#, if a.reversed { "maxMin" } else { "minMax" });
            for (tag, v) in [("max", a.max), ("min", a.min)] {
                if let Some(v) = v {
                    let _ = write!(axes, r#"<c:{tag} val="{v}"/>"#);
                }
            }
            let _ = write!(axes, r#"</c:scaling><c:delete val="{}"/><c:axPos val="{}"/>"#, u8::from(a.hidden), side(a.side));
            if a.grid {
                axes += r#"<c:majorGridlines><c:spPr><a:ln w="9525"><a:solidFill><a:srgbClr val="D9D9D9"/></a:solidFill></a:ln></c:spPr></c:majorGridlines>"#;
            }
            axes += &a.title.as_ref().map_or(String::new(), title_xml);
            let _ = write!(axes, r#"<c:numFmt formatCode="{}" sourceLinked="{}"/>"#, esc(a.code.as_deref().unwrap_or("General")), u8::from(a.linked));
            let _ =
                write!(axes, r#"<c:majorTickMark val="none"/><c:minorTickMark val="none"/><c:tickLblPos val="low"/><c:crossAx val="{}"/>"#, a.cross);
            axes += if a.crosses == Cross::Max { r#"<c:crosses val="max"/>"# } else { r#"<c:crosses val="autoZero"/>"# };
            if a.scale == Scale::Value {
                axes += if a.on_ticks { r#"<c:crossBetween val="midCat"/>"# } else { r#"<c:crossBetween val="between"/>"# };
            } else {
                axes += r#"<c:auto val="1"/><c:lblAlgn val="ctr"/><c:lblOffset val="100"/><c:noMultiLvlLbl val="0"/>"#;
            }
            let _ = write!(axes, "</c:{name}>");
        }
        let legend = self
            .legend
            .as_ref()
            .map_or(String::new(), |l| format!(r#"<c:legend><c:legendPos val="{}"/><c:overlay val="0"/></c:legend>"#, side(l.side)));
        let title = self.title.as_ref().map_or(String::new(), title_xml);
        Some(format!(
            concat!(
                r#"<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">"#,
                r#"<c:roundedCorners val="0"/><c:chart>{}<c:autoTitleDeleted val="{}"/><c:plotArea><c:layout/>{}{}</c:plotArea>{}<c:plotVisOnly val="1"/><c:dispBlanksAs val="gap"/></c:chart>{}</c:chartSpace>"#
            ),
            title,
            u8::from(self.title.is_none()),
            plots,
            axes,
            legend,
            look_xml(&self.look),
        ))
    }
}
