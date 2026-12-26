//! Раскладка диаграммы: из описания, данных и размера получаются фигуры и надписи.
//!
//! Длинные ряды прореживаются до ширины графика: лишние точки не видны, а рисовать их дорого.

use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI, TAU};

use rune::Color;
use rune::shape::{LineCap, Shape};
use shelf::ui::font;

use super::spec::{self, Axis, Blanks, Cross, Kind, Labels, Marker, Paint, Plot, Scale, Series, Shown, Side, Sign, Spec, Stack, Ticks, Trend};
use super::{Data, Line, Look, Read, code};
use crate::format::{Format, serial_of};

const INK: u32 = 0x1D1D1F;
const MUTED: u32 = 0x6E6E73;
const GRID: u32 = 0xE9E9ED;
const AXIS: u32 = 0xC9C9CF;
/// Высота строки мелких надписей.
const TEXT: f32 = 15.0;
const SMALL: f32 = 11.0;
const PAD: f32 = 12.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lean {
    Start,
    Center,
    End,
}

/// Надпись в своём прямоугольнике. Поворот идёт вокруг его середины.
#[derive(Clone, Debug)]
pub struct Label {
    pub text: String,
    pub rect: [f32; 4],
    pub size: f32,
    pub weight: f32,
    pub color: Color,
    pub lean: Lean,
    pub turn: f32,
}

/// Нарисованная точка ряда: по ней находится подсказка.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mark {
    pub rect: [f32; 4],
    /// Попадать нужно не точно, а рядом.
    pub dot: bool,
    pub plot: usize,
    pub series: usize,
    pub point: usize,
}

type Slice = ([f32; 2], [f32; 2], [f32; 2], Mark);

#[derive(Default)]
pub struct Scene {
    pub shape: Shape,
    pub labels: Vec<Label>,
    pub marks: Vec<Mark>,
    /// Секторы круга: середина, радиусы и углы.
    pub slices: Vec<Slice>,
    /// Цвет текста: на тёмном фоне он светлый.
    ink: u32,
    muted: u32,
    grid: u32,
    /// Занятые подписями места.
    taken: Vec<[f32; 4]>,
}

/// Что показать у точки под указателем.
#[derive(Clone, Debug, PartialEq)]
pub struct Tip {
    pub at: [f32; 2],
    pub title: String,
    pub name: String,
    pub value: String,
    pub color: Color,
    pub mark: Mark,
}

pub fn width(s: &str, size: f32, weight: f32) -> f32 {
    rune::text::measure(s, &[], font(size, weight).features("'tnum' 1"), None).0.ceil()
}

fn hits(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}

/// Тёмный ли это цвет, чтобы писать по нему белым.
fn dark(c: u32) -> bool {
    let [r, g, b] = [16, 8, 0].map(|s| (c >> s & 0xFF) as f32);
    0.299 * r + 0.587 * g + 0.114 * b < 150.0
}

impl Scene {
    fn draw(&mut self, f: impl FnOnce(Shape) -> Shape) {
        self.shape = f(std::mem::take(&mut self.shape));
    }

    fn line(&mut self, a: [f32; 2], b: [f32; 2], w: f32, c: Color) {
        self.draw(|s| s.segment(a, b, w, LineCap::Butt, c));
    }

    fn rect(&mut self, r: [f32; 4], c: Color) {
        self.draw(|s| s.rect(r, c));
    }

    fn put(&mut self, text: impl Into<String>, rect: [f32; 4], lean: Lean, color: u32) {
        self.labels.push(Label { text: text.into(), rect, size: SMALL, weight: 400.0, color: Color::srgb(color), lean, turn: 0.0 });
    }
}

// ── Цвета ───────────────────────────────────────────────────────────────────────────────────────

/// Цвет ряда номер `i` из `n`, если в файле он не задан.
fn automatic(style: u32, accents: &[u32; 6], i: usize, n: usize) -> u32 {
    // Готовые стили идут восьмёрками: серый, разноцветный и шесть одноцветных.
    let look = (style.max(1) - 1) % 8;
    if look == 1 {
        let c = accents[i % 6];
        let step = |m: f32, o: f32| {
            let mut c = spec::hsl(c);
            c[2] = (c[2] * m + o).clamp(0.0, 1.0);
            spec::from_hsl(c)
        };
        return match i / 6 % 9 {
            0 => c,
            1 => step(0.6, 0.0),
            2 => step(0.8, 0.2),
            3 => step(0.8, 0.0),
            4 => step(0.6, 0.4),
            5 => step(0.5, 0.0),
            6 => step(0.7, 0.3),
            7 => step(0.7, 0.0),
            _ => step(0.5, 0.5),
        };
    }
    let base = if look == 0 { 0x595959 } else { accents[look as usize - 2] };
    let t = -0.7 + 1.4 * (i + 1) as f32 / (n + 1) as f32;
    if t < 0.0 { spec::mix(base, 0, -t) } else { spec::mix(base, 0xFFFFFF, t) }
}

struct Painter<'a> {
    spec: &'a Spec,
    accents: &'a [u32; 6],
    count: usize,
}

impl Painter<'_> {
    fn auto(&self, i: usize, n: usize) -> u32 {
        automatic(self.spec.style, self.accents, i, n)
    }

    /// Заливка столбца, сектора или области. `None`, если её убрали.
    fn fill(&self, p: &Plot, s: &Series, point: usize, points: usize) -> Option<(u32, f32)> {
        let own = s.points.get(&point).map(|l| l.look.fill);
        match own.filter(|f| *f != Paint::Auto).unwrap_or(s.look.fill) {
            Paint::Solid(c, a) => Some((c, a)),
            Paint::None => None,
            Paint::Auto if point != usize::MAX && self.varies(p) => Some((self.auto(point, points), 1.0)),
            Paint::Auto => Some((self.auto(s.idx, self.count), 1.0)),
        }
    }

    /// Разноцветными бывают точки только единственного ряда и секторы.
    fn varies(&self, p: &Plot) -> bool {
        p.vary && (p.is_round() || p.series.len() == 1)
    }

    fn stroke(&self, s: &Series) -> Option<(u32, f32)> {
        match s.look.line {
            Paint::Solid(c, a) => Some((c, a)),
            Paint::None => None,
            Paint::Auto => Some((self.auto(s.idx, self.count), 1.0)),
        }
    }

    /// Каким цветом ряд узнают в легенде.
    fn main(&self, p: &Plot, s: &Series, point: usize, points: usize) -> u32 {
        let marker = s.marker.map(|m| m.look.fill);
        let first = if matches!(p.kind, Kind::Line | Kind::Scatter | Kind::Stock) || p.kind == Kind::Radar && !p.filled {
            self.stroke(s).or(if let Some(Paint::Solid(c, a)) = marker { Some((c, a)) } else { None })
        } else {
            self.fill(p, s, point, points)
        };
        first.or(self.stroke(s).filter(|_| s.look.line != Paint::Auto)).map_or(self.auto(s.idx, self.count), |c| c.0)
    }
}

fn paint(c: (u32, f32)) -> Color {
    Color::srgb(c.0).alpha(c.1)
}

// ── Шкалы ───────────────────────────────────────────────────────────────────────────────────────

/// Шкала значений.
#[derive(Clone, Debug)]
struct Values {
    min: f64,
    max: f64,
    step: f64,
    log: Option<f64>,
    reversed: bool,
    look: Look,
    unit: f64,
}

/// Ближайший сверху круглый шаг: 1, 2 или 5 с нулями.
fn round_step(rough: f64) -> f64 {
    let power = 10_f64.powf(rough.log10().floor());
    let m = rough / power;
    power
        * if m <= 1.0 + 1e-9 {
            1.0
        } else if m <= 2.0 + 1e-9 {
            2.0
        } else if m <= 5.0 + 1e-9 {
            5.0
        } else {
            10.0
        }
}

impl Values {
    /// `lo` и `hi` это крайние значения данных, `lines` сколько делений помещается.
    fn new(axis: &Axis, lo: f64, hi: f64, lines: f64, percent: bool, look: Look) -> Self {
        let unit = axis.unit.unwrap_or(1.0);
        let base = Self { min: 0.0, max: 1.0, step: 0.2, log: axis.log, reversed: axis.reversed, look, unit };
        if let Some(b) = axis.log {
            let floor = if lo > 0.0 { lo } else { 1.0 };
            let min = axis.min.filter(|m| *m > 0.0).unwrap_or_else(|| b.powf((floor.ln() / b.ln()).floor()));
            let max = axis.max.filter(|m| *m > min).unwrap_or_else(|| b.powf((hi.max(floor).ln() / b.ln()).ceil()));
            return Self { min, max: if max > min { max } else { min * b }, step: b, ..base };
        }
        let (lo, hi) = if lo.is_finite() && hi.is_finite() { (lo, hi) } else { (0.0, 1.0) };
        let (mut min, mut max) = if percent {
            (if lo < 0.0 { -1.0 } else { 0.0 }, if hi > 0.0 { 1.0 } else { 0.0 })
        } else {
            // Правило Excel: ось начинается с нуля, если значения не слишком близки друг к другу.
            let spread = hi - lo;
            let near = |a: f64, b: f64| spread > 0.0 && spread / b.abs().max(a.abs()) <= 1.0 / 6.0;
            let low = if lo >= 0.0 { if near(lo, hi) { lo - spread / 2.0 } else { 0.0 } } else { lo };
            let high = if hi <= 0.0 { if near(lo, hi) { hi + spread / 2.0 } else { 0.0 } } else { hi };
            let room = 0.05 * (high - low);
            (if lo < 0.0 { low - room } else { low }, if hi > 0.0 { high + room } else { high })
        };
        min = axis.min.unwrap_or(min);
        max = axis.max.unwrap_or(max);
        if max <= min {
            (min, max) = if axis.max.is_some() && axis.min.is_none() { (max - 1.0, max) } else { (min, min + 1.0) };
        }
        let step = axis.major.filter(|s| (max - min) / s <= 200.0).unwrap_or_else(|| round_step((max - min) / lines.max(1.0)));
        if axis.min.is_none() && !percent {
            min = (min / step + 1e-9).floor() * step;
        }
        if axis.max.is_none() && !percent {
            max = (max / step - 1e-9).ceil() * step;
        }
        if !min.is_finite() || !max.is_finite() || !step.is_finite() || max <= min || step <= 0.0 {
            return base;
        }
        Self { min, max, step, ..base }
    }

    fn at(&self, v: f64) -> f32 {
        let t = match self.log {
            Some(_) if v <= 0.0 => 0.0,
            Some(_) => (v / self.min).ln() / (self.max / self.min).ln(),
            None => (v - self.min) / (self.max - self.min),
        };
        let t = t.clamp(-0.02, 1.02) as f32;
        if self.reversed { 1.0 - t } else { t }
    }

    fn ticks(&self) -> Vec<f64> {
        let mut out = Vec::new();
        if self.log.is_some() {
            let mut v = self.min;
            while v <= self.max * (1.0 + 1e-9) && out.len() < 60 {
                out.push(v);
                v *= self.step;
            }
            // Делений может быть больше, чем места.
            while out.len() > 10 {
                out = out.into_iter().step_by(2).collect();
            }
            return out;
        }
        let first = self.min / self.step;
        // Деления круглые, даже когда ось начинается не с круглого числа.
        let from = if (first - first.round()).abs() < 1e-6 { first.round() } else { 0.0 };
        for i in 0..=400 {
            let v = if from == 0.0 && first != 0.0 { self.min + self.step * f64::from(i) } else { (from + f64::from(i)) * self.step };
            if v > self.max + self.step * 1e-6 {
                break;
            }
            out.push(v);
        }
        out
    }

    fn show(&self, v: f64) -> String {
        let v = v / self.unit;
        if let Look::Cell(f @ (Format::Number | Format::Currency(_))) = self.look {
            // Копейки на оси не нужны, пока деления целые.
            let whole = self.log.is_none() && (self.step / self.unit).fract().abs() < 1e-9 && (self.min / self.unit).fract().abs() < 1e-9;
            let text = crate::format::number(v, f);
            return if whole { text.replacen(".00", "", 1).replacen(",00", "", 1) } else { text };
        }
        if self.look == Look::Cell(Format::General) || matches!(&self.look, Look::Code(c) if c.eq_ignore_ascii_case("general")) {
            return general(v);
        }
        self.look.show(v)
    }
}

/// Обычное число на оси: с разрядами, но без хвоста погрешности.
fn general(v: f64) -> String {
    if v != 0.0 && (v.abs() >= 1e12 || v.abs() < 1e-6) {
        return code::show("0.##E+0", v);
    }
    code::show(if v.abs() >= 10_000.0 { "#,##0.######" } else { "0.######" }, v)
}

/// Ось подписей: сколько мест и на каком из них стоит каждая точка.
struct Slots {
    /// Место точки. У дат оно пропорционально времени.
    place: Vec<f64>,
    count: f64,
    between: bool,
    reversed: bool,
    /// Подписи: место и текст.
    ticks: Vec<(f64, String)>,
    dates: bool,
    stride: usize,
}

impl Slots {
    fn at(&self, i: usize) -> f32 {
        self.along(self.place.get(i).copied().unwrap_or(i as f64))
    }

    fn along(&self, place: f64) -> f32 {
        let t = if self.between || self.count <= 1.0 { (place + 0.5) / self.count.max(1.0) } else { place / (self.count - 1.0) };
        if self.reversed { 1.0 - t as f32 } else { t as f32 }
    }

    /// Доля оси на одно место.
    fn band(&self) -> f32 {
        1.0 / if self.between { self.count.max(1.0) } else { (self.count - 1.0).max(1.0) } as f32
    }

    fn new(axis: &Axis, cats: &Read, n: usize, between: bool) -> Self {
        let own = axis.code.as_ref().filter(|c| !axis.linked && !c.eq_ignore_ascii_case("general"));
        let look = own.map(|c| Look::Code(c.clone())).or(cats.look.clone()).unwrap_or(Look::Cell(Format::General));
        let filled: Vec<f64> = cats.nums.iter().flatten().copied().collect();
        if axis.scale == Scale::Date && cats.numeric && filled.len() > 1 && filled.len() * 2 >= cats.nums.len() {
            return Self::dated(axis, cats, n, between, &look);
        }
        let text = |i: usize| match (own, cats.nums.get(i).copied().flatten()) {
            (Some(c), Some(v)) => code::show(c, v),
            _ if cats.texts.is_empty() => (i + 1).to_string(),
            _ => cats.texts.get(i).cloned().unwrap_or_default(),
        };
        // Ось длинного ряда вмещает лишь десятки подписей. Не форматируем тысячи невидимых.
        let stride = n.div_ceil(512).max(1);
        Self {
            stride,
            place: Vec::new(),
            count: n as f64,
            between,
            reversed: axis.reversed,
            ticks: (0..n).step_by(stride).map(|i| (i as f64, text(i))).collect(),
            dates: false,
        }
    }

    fn dated(axis: &Axis, cats: &Read, n: usize, between: bool, look: &Look) -> Self {
        let civil = |v: f64| crate::format::civil(v).unwrap_or((1900, 1, 1));
        let mut sorted: Vec<f64> = cats.nums.iter().flatten().copied().collect();
        sorted.sort_by(f64::total_cmp);
        sorted.dedup();
        let gap = sorted.windows(2).map(|w| w[1] - w[0]).fold(f64::INFINITY, f64::min);
        // Шаг данных: годы, месяцы или дни. Месяцы разной длины стоят через равные промежутки.
        let months = |v: f64| {
            let (y, m, _) = civil(v);
            (y * 12 + m) as f64
        };
        let unit: Box<dyn Fn(f64) -> f64> = if gap >= 365.0 {
            Box::new(move |v| civil(v).0 as f64)
        } else if gap >= 28.0 {
            Box::new(months)
        } else {
            Box::new(|v: f64| v.floor())
        };
        let first = unit(sorted[0]);
        let last = unit(sorted[sorted.len() - 1]);
        let place = (0..n).map(|i| cats.nums.get(i).copied().flatten().map_or(-1e9, |v| unit(v) - first)).collect();
        let serial = |u: f64| {
            let u = u as i64;
            let days = if gap >= 365.0 {
                serial_of(u, 1, 1)
            } else if gap >= 28.0 {
                serial_of((u - 1).div_euclid(12), (u - 1).rem_euclid(12) + 1, 1)
            } else {
                return u as f64;
            };
            days as f64
        };
        let count = last - first + 1.0;
        let step = (count / 400.0).ceil().max(1.0) as usize;
        let ticks = (0..count as usize).step_by(step).map(|i| (i as f64, look.show(serial(first + i as f64)))).collect();
        Self { place, count, between, reversed: axis.reversed, ticks, stride: step, dates: true }
    }
}

/// Прямоугольник графика. У полос вправо ось подписей стоит вертикально.
#[derive(Clone, Copy)]
struct Field {
    rect: [f32; 4],
    flat: bool,
}

impl Field {
    /// Доля оси подписей и доля оси значений в точку окна.
    fn point(&self, c: f32, v: f32) -> [f32; 2] {
        let [x, y, w, h] = self.rect;
        if self.flat { [x + v * w, y + h - c * h] } else { [x + c * w, y + h - v * h] }
    }

    /// Длина оси подписей и оси значений.
    fn long(&self) -> f32 {
        if self.flat { self.rect[3] } else { self.rect[2] }
    }

    fn high(&self) -> f32 {
        if self.flat { self.rect[2] } else { self.rect[3] }
    }

    fn bar(&self, c0: f32, c1: f32, v0: f32, v1: f32) -> [f32; 4] {
        let (a, b) = (self.point(c0, v0.clamp(0.0, 1.0)), self.point(c1, v1.clamp(0.0, 1.0)));
        [a[0].min(b[0]), a[1].min(b[1]), (a[0] - b[0]).abs(), (a[1] - b[1]).abs()]
    }
}

/// Пара осей и графики на ней.
struct Pair<'a> {
    cat: Axis,
    val: Axis,
    plots: Vec<(usize, &'a Plot)>,
}

fn pairs(spec: &Spec) -> Vec<Pair<'_>> {
    let mut out: Vec<Pair> = Vec::new();
    for (i, p) in spec.plots.iter().enumerate().filter(|(_, p)| !p.is_round() && p.kind != Kind::Radar) {
        let own: Vec<&Axis> = p.axes.iter().filter_map(|id| spec.axis(*id)).collect();
        let points = matches!(p.kind, Kind::Scatter | Kind::Bubble);
        let across = |a: &&&Axis| if points { matches!(a.side, Side::Bottom | Side::Top) } else { a.scale != Scale::Value };
        let cat = own.iter().find(across).or(own.first().filter(|_| points));
        let val = own.iter().find(|a| a.scale == Scale::Value && cat.is_none_or(|c| c.id != a.id));
        let hidden = |id, scale, side, cross| Axis { hidden: true, ..Axis::new(id, scale, side, cross) };
        let cat = cat.map_or_else(|| hidden(-1, if points { Scale::Value } else { Scale::Category }, Side::Bottom, -2), |a| (**a).clone());
        let val = val.map_or_else(|| hidden(-2, Scale::Value, Side::Left, -1), |a| (**a).clone());
        match out.iter_mut().find(|x| x.val.id == val.id && x.cat.id == cat.id) {
            Some(x) => x.plots.push((i, p)),
            None => out.push(Pair { cat, val, plots: vec![(i, p)] }),
        }
    }
    out
}

/// Высота точки ряда после укладки: от чего и до чего.
struct Heap {
    /// По рядам графика, по точкам: низ и верх. `None` там, где значения нет.
    spans: Vec<Vec<Option<(f64, f64)>>>,
}

fn heap(p: &Plot, lines: &[Line], blanks: Blanks) -> Heap {
    let n = lines.iter().map(|l| l.vals.nums.len()).max().unwrap_or(0);
    let value = |l: &Line, i: usize| match l.vals.nums.get(i).copied().flatten() {
        None if blanks == Blanks::Zero || p.stack != Stack::None && p.kind != Kind::Bar => (i < n).then_some(0.0),
        v => v,
    };
    if p.stack == Stack::None {
        let spans = lines.iter().map(|l| (0..n).map(|i| value(l, i).map(|v| (0.0, v))).collect()).collect();
        return Heap { spans };
    }
    let mut spans: Vec<Vec<Option<(f64, f64)>>> = vec![Vec::with_capacity(n); lines.len()];
    for i in 0..n {
        let total: f64 = if p.stack == Stack::Percent { lines.iter().filter_map(|l| value(l, i)).map(f64::abs).sum() } else { 1.0 };
        let (mut up, mut down) = (0.0, 0.0);
        for (s, l) in lines.iter().enumerate() {
            let v = value(l, i).map(|v| if total == 0.0 { 0.0 } else { v / total });
            spans[s].push(v.map(|v| {
                // Столбцы копятся в обе стороны от нуля, а линии и области просто складываются.
                let to = if v < 0.0 && p.kind == Kind::Bar { &mut down } else { &mut up };
                let from = *to;
                *to += v;
                (from, *to)
            }));
        }
    }
    Heap { spans }
}

/// Прореживает точки линии: в каждой колонке пикселей остаются крайние.
fn thin(points: Vec<(usize, [f32; 2])>, long: f32) -> Vec<(usize, [f32; 2])> {
    if points.len() as f32 <= long * 3.0 {
        return points;
    }
    let mut out: Vec<(usize, [f32; 2])> = Vec::new();
    for group in points.chunk_by(|a, b| a.1[0].floor() == b.1[0].floor()) {
        let by = |a: &&(usize, [f32; 2]), b: &&(usize, [f32; 2])| a.1[1].total_cmp(&b.1[1]);
        let (Some(low), Some(high)) = (group.iter().min_by(by), group.iter().max_by(by)) else { continue };
        let mut picked = vec![group[0], *low, *high, group[group.len() - 1]];
        picked.sort_by_key(|p| p.0);
        picked.dedup_by_key(|p| p.0);
        out.extend(picked);
    }
    out
}

/// Плавная кривая через точки.
fn curve(points: &[[f32; 2]]) -> Vec<[f32; 2]> {
    if points.len() < 3 || points.len() > 600 {
        return points.to_vec();
    }
    let mut out = vec![points[0]];
    for i in 0..points.len() - 1 {
        let p = |k: usize| points[k.min(points.len() - 1)];
        let (a, b, c, d) = (p(i.saturating_sub(1)), p(i), p(i + 1), p(i + 2));
        for t in 1..=8 {
            let t = t as f32 / 8.0;
            let axis = |k: usize| {
                let (m0, m1) = ((c[k] - a[k]) / 2.0, (d[k] - b[k]) / 2.0);
                let (t2, t3) = (t * t, t * t * t);
                b[k] * (2.0 * t3 - 3.0 * t2 + 1.0) + m0 * (t3 - 2.0 * t2 + t) + c[k] * (3.0 * t2 - 2.0 * t3) + m1 * (t3 - t2)
            };
            out.push([axis(0), axis(1)]);
        }
    }
    out
}

fn dashes(points: &[[f32; 2]], on: f32, off: f32) -> Vec<Vec<[f32; 2]>> {
    let total: f32 = points.windows(2).map(|w| rune::shape::dist(w[0], w[1])).sum();
    let count = (total / (on + off)).ceil().min(2000.0) as usize;
    (0..count).map(|i| rune::shape::slice(points, i as f32 * (on + off), i as f32 * (on + off) + on)).filter(|p| p.len() > 1).collect()
}

/// Линия тренда: значения в заданных местах.
fn trended(kind: Trend, points: &[(f64, f64)]) -> Option<Vec<(f64, f64)>> {
    if let Trend::Average(n) = kind {
        return Some(points.windows(n).map(|w| (w[n - 1].0, w.iter().map(|p| p.1).sum::<f64>() / n as f64)).collect())
            .filter(|v: &Vec<_>| !v.is_empty());
    }
    let (lx, ly) = (matches!(kind, Trend::Log | Trend::Power), matches!(kind, Trend::Exp | Trend::Power));
    let fits = |p: &&(f64, f64)| (!lx || p.0 > 0.0) && (!ly || p.1 > 0.0);
    let own: Vec<(f64, f64)> = points.iter().filter(fits).map(|(x, y)| (if lx { x.ln() } else { *x }, if ly { y.ln() } else { *y })).collect();
    let size = if let Trend::Poly(n) = kind { n + 1 } else { 2 };
    if own.len() < size {
        return None;
    }
    // Сдвиг к середине спасает точность на датах и годах.
    let (min, max) = own.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| (a.min(p.0), b.max(p.0)));
    let (mid, half) = ((min + max) / 2.0, ((max - min) / 2.0).max(1e-300));
    let mut m = vec![vec![0.0; size + 1]; size];
    for (x, y) in &own {
        let x = (x - mid) / half;
        for (r, row) in m.iter_mut().enumerate() {
            for (c, cell) in row.iter_mut().enumerate().take(size) {
                *cell += x.powi((r + c) as i32);
            }
            row[size] += y * x.powi(r as i32);
        }
    }
    for i in 0..size {
        let best = (i..size).max_by(|a, b| m[*a][i].abs().total_cmp(&m[*b][i].abs()))?;
        m.swap(i, best);
        if m[i][i].abs() < 1e-12 {
            return None;
        }
        for r in 0..size {
            if r != i {
                let k = m[r][i] / m[i][i];
                let pivot = m[i].clone();
                m[r].iter_mut().zip(&pivot).for_each(|(a, b)| *a -= k * b);
            }
        }
    }
    let first = points.iter().filter(fits).map(|p| p.0).fold(f64::INFINITY, f64::min);
    let last = points.iter().filter(fits).map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
    let at = |x: f64| {
        let t = ((if lx { x.ln() } else { x }) - mid) / half;
        let y = (0..size).map(|i| m[i][size] / m[i][i] * t.powi(i as i32)).sum::<f64>();
        if ly { y.exp() } else { y }
    };
    Some((0..=60).map(|i| first + (last - first) * f64::from(i) / 60.0).map(|x| (x, at(x))).collect())
}

// ── Сборка ──────────────────────────────────────────────────────────────────────────────────────

/// Строка легенды: имя, цвет и вид знака.
struct Entry {
    name: String,
    color: u32,
    sign: Sign,
    line: bool,
}

pub fn build(spec: &Spec, data: &Data, accents: &[u32; 6], w: f32, h: f32) -> Scene {
    let back = if let Paint::Solid(c, a) = spec.look.fill { if a > 0.5 { c } else { 0xFFFFFF } } else { 0xFFFFFF };
    let night = dark(back);
    let mut s = if night {
        Scene { ink: 0xF5F5F7, muted: 0xC7C7CC, grid: spec::mix(back, 0xFFFFFF, 0.18), ..Scene::default() }
    } else {
        Scene { ink: INK, muted: MUTED, grid: if back == 0xFFFFFF { GRID } else { spec::mix(back, 0, 0.1) }, ..Scene::default() }
    };
    let count = spec.plots.iter().flat_map(|p| &p.series).map(|s| s.idx + 1).max().unwrap_or(0);
    let painter = Painter { spec, accents, count };
    let mut area = [PAD, PAD, (w - 2.0 * PAD).max(10.0), (h - 2.0 * PAD).max(10.0)];
    if let Some(t) = data.title.as_ref() {
        let color = spec.title.as_ref().and_then(|t| t.color).unwrap_or(s.ink);
        let small = h < 170.0;
        let (size, line) = if small { (12.0, 16.0) } else { (14.0, 19.0) };
        let lines: f32 = t.lines().map(|l| (width(l, size, 600.0) / area[2]).ceil().max(1.0)).sum::<f32>().min(if small { 1.0 } else { 2.0 });
        s.labels.push(Label {
            text: t.clone(),
            rect: [area[0], area[1] - 2.0, area[2], line * lines],
            size,
            weight: 600.0,
            color: Color::srgb(color),
            lean: Lean::Center,
            turn: 0.0,
        });
        let used = line * lines + 6.0;
        area = [area[0], area[1] + used, area[2], (area[3] - used).max(10.0)];
    }
    legend(&mut s, spec, data, &painter, &mut area);
    let radar = spec.plots.iter().any(|p| p.kind == Kind::Radar);
    if spec.plots.iter().any(Plot::is_round) {
        round(&mut s, spec, data, &painter, area);
    } else if radar {
        web(&mut s, spec, data, &painter, area);
    } else {
        cartesian(&mut s, spec, data, &painter, area);
    }
    s
}

fn legend(s: &mut Scene, spec: &Spec, data: &Data, painter: &Painter, area: &mut [f32; 4]) {
    let Some(l) = &spec.legend else { return };
    let mut all: Vec<(usize, Entry)> = Vec::new();
    for (p, lines) in spec.plots.iter().zip(&data.plots) {
        let line = matches!(p.kind, Kind::Line | Kind::Scatter | Kind::Stock) || p.kind == Kind::Radar && !p.filled;
        let first = p.series.first().zip(lines.first());
        if let Some((ser, l)) = first.filter(|_| painter.varies(p)) {
            let n = l.vals.nums.len().max(l.cats.texts.len());
            let name = |i: usize| l.cats.texts.get(i).filter(|t| !t.is_empty()).cloned().unwrap_or_else(|| (i + 1).to_string());
            all.extend(
                (0..n.min(200))
                    .map(|i| (i, Entry { name: name(i).replace('\n', " "), color: painter.main(p, ser, i, n), sign: Sign::Square, line: false })),
            );
        } else {
            let base = all.len();
            let entry = |(i, (ser, l)): (usize, (&Series, &Line))| {
                let bare = p.kind == Kind::Scatter && (!p.lines || ser.look.line == Paint::None);
                let sign = if line { sign(p, ser, i) } else { Sign::Square };
                (base + i, Entry { name: l.name.clone(), color: painter.main(p, ser, 0, 1), sign, line: line && !bare })
            };
            let mut own: Vec<(usize, Entry)> = p.series.iter().zip(lines).enumerate().map(entry).collect();
            // Столбик легенды идёт в том же порядке, в каком ряды лежат друг на друге.
            if p.stack != Stack::None && !p.flat && matches!(l.side, Side::Left | Side::Right) {
                own.reverse();
            }
            all.extend(own);
        }
    }
    all.retain(|(i, _)| !l.hidden.contains(i));
    if all.is_empty() || area[2] < 90.0 || area[3] < 70.0 {
        return;
    }
    let (ink, muted) = (s.ink, s.muted);
    let sample = |s: &mut Scene, e: &Entry, x: f32, y: f32| {
        let c = Color::srgb(e.color);
        if e.line {
            s.draw(|s| s.segment([x, y], [x + 16.0, y], 2.0, LineCap::Round, c));
        }
        if e.sign == Sign::Square && !e.line {
            s.draw(|s| s.rounded_rect([x + 3.0, y - 5.0, 10.0, 10.0], 2.5, c));
        } else {
            token(s, e.sign, [x + 8.0, y], 6.0, c, None);
        }
    };
    let wide = |e: &Entry| 20.0 + width(&e.name, SMALL, 400.0) + 2.0;
    if matches!(l.side, Side::Left | Side::Right) {
        let most = (area[2] * 0.36).max(60.0);
        let w = all.iter().map(|(_, e)| wide(e)).fold(0.0, f32::max).min(most);
        let row = 18.0;
        let fits = ((area[3] / row) as usize).max(1);
        let over = all.len() > fits;
        let shown = if over { fits - 1 } else { all.len() };
        let x = if l.side == Side::Left { area[0] } else { area[0] + area[2] - w };
        let mut y = area[1] + ((area[3] - row * (shown + usize::from(over)) as f32) / 2.0).max(0.0);
        for (_, e) in &all[..shown] {
            sample(s, e, x, y + row / 2.0);
            s.put(e.name.clone(), [x + 20.0, y + 1.0, w - 20.0, TEXT], Lean::Start, ink);
            y += row;
        }
        if over {
            s.put(format!("+{}", all.len() - shown), [x + 20.0, y + 1.0, w - 20.0, TEXT], Lean::Start, muted);
        }
        let used = w + 14.0;
        *area = [if l.side == Side::Left { area[0] + used } else { area[0] }, area[1], area[2] - used, area[3]];
        return;
    }
    // Сверху и снизу имена идут строками.
    let (row, gap) = (18.0, 14.0);
    let mut rows: Vec<(f32, Vec<(&Entry, f32)>)> = vec![(0.0, Vec::new())];
    for (_, e) in &all {
        let w = wide(e).min(area[2]);
        let last = rows.len() - 1;
        let line = &mut rows[last];
        if !line.1.is_empty() && line.0 + gap + w > area[2] {
            rows.push((w, vec![(e, w)]));
        } else {
            line.0 += w + if line.1.is_empty() { 0.0 } else { gap };
            line.1.push((e, w));
        }
    }
    let most = ((area[3] * 0.3 / row) as usize).max(1);
    let hidden: usize = rows.iter().skip(most).map(|r| r.1.len()).sum();
    rows.truncate(most);
    let height = rows.len() as f32 * row;
    let mut y = if l.side == Side::Top { area[1] } else { area[1] + area[3] - height + 4.0 };
    for (i, (total, list)) in rows.iter().enumerate() {
        let mut x = area[0] + (area[2] - total) / 2.0;
        for (e, w) in list {
            sample(s, e, x, y + row / 2.0);
            s.put(e.name.clone(), [x + 20.0, y + 1.0, w - 20.0, TEXT], Lean::Start, ink);
            x += w + gap;
        }
        if hidden > 0 && i + 1 == rows.len() && x + 24.0 < area[0] + area[2] {
            s.put(format!("+{hidden}"), [x, y + 1.0, 30.0, TEXT], Lean::Start, muted);
        }
        y += row;
    }
    let used = height + 6.0;
    *area = [area[0], if l.side == Side::Top { area[1] + used } else { area[1] }, area[2], area[3] - used];
}

/// Знак точек ряда: заданный или тот, что Excel поставил бы сам.
fn sign(p: &Plot, s: &Series, i: usize) -> Sign {
    match s.marker.and_then(|m| m.sign) {
        Some(s) => s,
        None if s.marker.is_none() && !p.markers => Sign::None,
        None if p.kind == Kind::Stock => Sign::None,
        // На чёрно-белой бумаге Excel различает ряды знаками, а здесь хватает цвета.
        None => [Sign::Circle, Sign::Square, Sign::Triangle, Sign::Diamond][if p.series.len() > 6 { i % 4 } else { 0 }],
    }
}

fn token(s: &mut Scene, sign: Sign, [x, y]: [f32; 2], size: f32, c: Color, rim: Option<Color>) {
    let r = size / 2.0;
    let poly = |points: Vec<[f32; 2]>| {
        move |s: Shape| {
            if let Some(rim) = rim { s.fill(points.clone(), c).stroke_with(points, true, 1.0, LineCap::Round, rim) } else { s.fill(points, c) }
        }
    };
    let cross = |lines: Vec<[[f32; 2]; 2]>| move |s: Shape| lines.into_iter().fold(s, |s, [a, b]| s.segment(a, b, 1.5, LineCap::Round, c));
    match sign {
        Sign::None => {}
        Sign::Circle => s.draw(|s| {
            let s = if let Some(rim) = rim { s.rounded_rect([x - r - 1.0, y - r - 1.0, size + 2.0, size + 2.0], r + 1.0, rim) } else { s };
            s.rounded_rect([x - r, y - r, size, size], r, c)
        }),
        Sign::Square => s.draw(poly(vec![[x - r, y - r], [x + r, y - r], [x + r, y + r], [x - r, y + r]])),
        Sign::Diamond => s.draw(poly(vec![[x, y - r * 1.2], [x + r * 1.2, y], [x, y + r * 1.2], [x - r * 1.2, y]])),
        Sign::Triangle => s.draw(poly(vec![[x, y - r * 1.1], [x + r * 1.1, y + r], [x - r * 1.1, y + r]])),
        Sign::Dash => s.rect([x - r, y - 1.0, size, 2.0], c),
        Sign::Cross => s.draw(cross(vec![[[x - r, y - r], [x + r, y + r]], [[x + r, y - r], [x - r, y + r]]])),
        Sign::Plus => s.draw(cross(vec![[[x - r, y], [x + r, y]], [[x, y - r], [x, y + r]]])),
        Sign::Star => s.draw(cross(vec![[[x - r, y - r], [x + r, y + r]], [[x + r, y - r], [x - r, y + r]], [[x, y - r], [x, y + r]]])),
    }
}

/// Готовая к рисованию пара осей.
struct Ready<'a> {
    pair: &'a Pair<'a>,
    slots: Option<Slots>,
    /// Шкала X у точечных.
    across: Option<Values>,
    heaps: Vec<Heap>,
    range: (f64, f64),
    percent: bool,
    look: Look,
}

fn span(values: impl Iterator<Item = f64>) -> (f64, f64) {
    values.filter(|v| v.is_finite()).fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| (a.min(v), b.max(v)))
}

fn axis_look(a: &Axis, cells: Option<&Look>, percent: bool) -> Look {
    let plain = |c: &&String| !c.eq_ignore_ascii_case("general");
    match a.code.as_ref().filter(|c| !a.linked || percent && plain(c)) {
        Some(c) => Look::Code(c.clone()),
        None if percent => Look::Code("0%".into()),
        // Вид ячеек, а если он обычный, то код, который Excel записал у оси.
        None => match cells {
            Some(l) if !l.is_plain() => l.clone(),
            _ => a.code.as_ref().filter(plain).map_or(Look::Cell(Format::General), |c| Look::Code(c.clone())),
        },
    }
}

/// Где X у точки точечного графика.
fn abscissa(l: &Line, i: usize) -> Option<f64> {
    if l.cats.numeric { l.cats.nums.get(i).copied().flatten() } else { Some((i + 1) as f64) }
}

fn cartesian(s: &mut Scene, spec: &Spec, data: &Data, painter: &Painter, area: [f32; 4]) {
    let pairs = pairs(spec);
    if pairs.is_empty() {
        return;
    }
    let flat = pairs[0].plots.iter().any(|(_, p)| p.flat);
    let mut ready: Vec<Ready> = Vec::new();
    // Оси подписей у пар общие: места считаются по самому длинному ряду.
    let points = |p: &Plot| matches!(p.kind, Kind::Scatter | Kind::Bubble);
    let n = pairs
        .iter()
        .flat_map(|x| &x.plots)
        .filter(|(_, p)| !points(p))
        .flat_map(|(i, _)| &data.plots[*i])
        .map(|l| l.vals.nums.len().max(l.cats.texts.len()))
        .max()
        .unwrap_or(0);
    let bars = pairs.iter().flat_map(|x| &x.plots).any(|(_, p)| matches!(p.kind, Kind::Bar | Kind::Stock));
    for pair in &pairs {
        let heaps: Vec<Heap> = pair.plots.iter().map(|(i, p)| heap(p, &data.plots[*i], spec.blanks)).collect();
        let ends = |h: &Heap, p: &Plot| {
            let based = p.stack != Stack::None;
            h.spans.iter().flatten().flatten().flat_map(|(a, b)| [if based { *a } else { *b }, *b]).collect::<Vec<_>>()
        };
        let range = span(pair.plots.iter().zip(&heaps).flat_map(|((_, p), h)| ends(h, p)));
        let percent = pair.plots.iter().any(|(_, p)| p.stack == Stack::Percent);
        let cells = pair.plots.iter().flat_map(|(i, _)| &data.plots[*i]).find_map(|l| l.vals.look.as_ref());
        let scatter = pair.plots.iter().any(|(_, p)| points(p));
        let slots = (!scatter).then(|| {
            let blank = Read::default();
            let cats = pair.plots.iter().flat_map(|(i, _)| &data.plots[*i]).map(|l| &*l.cats).find(|c| !c.texts.is_empty());
            let cats = cats.or_else(|| data.plots.iter().flatten().map(|l| &*l.cats).find(|c| !c.texts.is_empty())).unwrap_or(&blank);
            Slots::new(&pair.cat, cats, n, bars || !pair.val.on_ticks)
        });
        let across = scatter.then(|| {
            let lines = || pair.plots.iter().flat_map(|(i, _)| &data.plots[*i]);
            let (mut lo, mut hi) =
                span(lines().flat_map(|l| (0..l.vals.nums.len()).filter(|i| l.vals.nums[*i].is_some()).filter_map(|i| abscissa(l, i))));
            if pair.plots.iter().any(|(_, p)| p.kind == Kind::Bubble) {
                // Пузырям у края нужно место.
                let room = (hi - lo) * 0.12;
                (lo, hi) = (lo - room, hi + room);
            }
            let look = axis_look(&pair.cat, lines().find_map(|l| l.cats.look.as_ref().filter(|_| l.cats.numeric)), false);
            Values::new(&pair.cat, lo, hi, f64::from(area[2] / 70.0), false, look)
        });
        ready.push(Ready { pair, slots, across, heaps, range, percent, look: axis_look(&pair.val, cells, percent) });
    }

    // Названия осей забирают место первыми.
    let mut inner = area;
    let title = |id: i64| spec.axes.iter().position(|a| a.id == id && !a.hidden).and_then(|i| data.axes.get(i)?.clone());
    let mut named: Vec<(Side, String)> = Vec::new();
    let mut edges: Vec<(Side, Side)> = Vec::new();
    for (i, r) in ready.iter().enumerate() {
        let at_end = |own: &Axis, other: &Axis| (own.crosses == Cross::Max) ^ other.reversed ^ (own.ticks == Ticks::High);
        let mut val = if at_end(&r.pair.val, &r.pair.cat) {
            if flat { Side::Top } else { Side::Right }
        } else if flat {
            Side::Bottom
        } else {
            Side::Left
        };
        let mut cat = if at_end(&r.pair.cat, &r.pair.val) && r.pair.cat.ticks != Ticks::Low {
            if flat { Side::Right } else { Side::Top }
        } else if flat {
            Side::Left
        } else {
            Side::Bottom
        };
        if i > 0 {
            // Вторая ось стоит напротив первой.
            let other = |s: Side| match s {
                Side::Left => Side::Right,
                Side::Right => Side::Left,
                Side::Top => Side::Bottom,
                Side::Bottom => Side::Top,
            };
            (cat, val) = (other(edges[0].0), other(edges[0].1));
        }
        edges.push((cat, val));
        named.extend(title(r.pair.cat.id).map(|t| (cat, t)));
        named.extend(title(r.pair.val.id).map(|t| (val, t)));
    }
    let muted = s.muted;
    let mut names: Vec<(Side, String, [f32; 4])> = Vec::new();
    for (side, t) in named {
        let room = TEXT + 5.0;
        if inner[2] < 120.0 || inner[3] < 90.0 {
            continue;
        }
        let r = inner;
        let (rect, rest) = match side {
            Side::Left => ([r[0], r[1], room, r[3]], [r[0] + room, r[1], r[2] - room, r[3]]),
            Side::Right => ([r[0] + r[2] - room, r[1], room, r[3]], [r[0], r[1], r[2] - room, r[3]]),
            Side::Top => ([r[0], r[1], r[2], room], [r[0], r[1] + room, r[2], r[3] - room]),
            Side::Bottom => ([r[0], r[1] + r[3] - room, r[2], room], [r[0], r[1], r[2], r[3] - room]),
        };
        inner = rest;
        names.push((side, t, rect));
    }

    // Подписи осей. Сколько делений поместится, зависит от высоты, а высота от подписей внизу.
    let scale = |r: &Ready, long: f32| {
        let lines = f64::from(if flat { long / 64.0 } else { long / 34.0 }).clamp(2.0, 12.0);
        Values::new(&r.pair.val, r.range.0, r.range.1, lines, r.percent, r.look.clone())
    };
    let mut field = Field { rect: inner, flat };
    let mut foot = [0.0_f32; 4]; // слева, сверху, справа, снизу
    let mut tilt: Vec<Tilt> = ready.iter().map(|_| Tilt::Flat(1)).collect();
    for _ in 0..3 {
        let [x, y, w, h] = inner;
        let mut next = [2.0_f32, 6.0, 2.0, 2.0];
        for (i, r) in ready.iter().enumerate() {
            let mut take = |side: Side, v: f32| {
                let k = match side {
                    Side::Left => 0,
                    Side::Top => 1,
                    Side::Right => 2,
                    Side::Bottom => 3,
                };
                next[k] = next[k].max(v);
            };
            if !r.pair.val.hidden && r.pair.val.ticks != Ticks::None {
                let v = scale(r, field.high());
                let wide = v.ticks().iter().map(|t| width(&v.show(*t), SMALL, 400.0)).fold(0.0, f32::max);
                if flat {
                    take(edges[i].1, TEXT + 5.0);
                    take(Side::Right, wide / 2.0);
                } else {
                    take(edges[i].1, wide.min(w * 0.3) + 8.0);
                }
            }
            if r.pair.cat.hidden || r.pair.cat.ticks == Ticks::None {
                continue;
            }
            if let Some(a) = &r.across {
                take(edges[i].0, TEXT + 5.0);
                take(Side::Right, a.ticks().last().map_or(0.0, |t| width(&a.show(*t), SMALL, 400.0) / 2.0));
            } else if let Some(slots) = &r.slots {
                if flat {
                    let wide = slots.ticks.iter().take(500).flat_map(|(_, t)| t.lines()).map(|t| width(t, SMALL, 400.0)).fold(0.0, f32::max);
                    take(edges[i].0, wide.min(w * 0.34) + 8.0);
                } else {
                    let (t, high) = Tilt::pick(slots, &r.pair.cat, field.rect[2], h);
                    tilt[i] = t;
                    take(edges[i].0, high + 5.0);
                }
            }
        }
        if next == foot {
            break;
        }
        foot = next;
        field.rect = [x + foot[0], y + foot[1], (w - foot[0] - foot[2]).max(8.0), (h - foot[1] - foot[3]).max(8.0)];
    }
    if let Paint::Solid(c, a) = spec.inside.fill {
        s.rect(field.rect, Color::srgb(c).alpha(a));
    }
    for (side, t, rect) in names {
        // Название стоит против середины графика, а не всей рамки.
        let (turn, rect) = match side {
            Side::Left | Side::Right => {
                let (cx, cy, long) = (rect[0] + rect[2] / 2.0, field.rect[1] + field.rect[3] / 2.0, field.rect[3]);
                (if side == Side::Left { -FRAC_PI_2 } else { FRAC_PI_2 }, [cx - long / 2.0, cy - TEXT / 2.0, long, TEXT])
            }
            _ => (0.0, [field.rect[0], rect[1] + 2.0, field.rect[2], TEXT]),
        };
        s.labels.push(Label { text: t.replace('\n', " "), rect, size: SMALL, weight: 500.0, color: Color::srgb(muted), lean: Lean::Center, turn });
    }

    let values: Vec<Values> = ready.iter().map(|r| scale(r, field.high())).collect();
    let grid = Color::srgb(s.grid);
    for (i, r) in ready.iter().enumerate() {
        grid_lines(s, r, &values[i], &field, grid);
    }
    for (i, r) in ready.iter().enumerate() {
        value_labels(s, r, &values[i], &field, edges[i].1);
        if let Some(a) = &r.across {
            across_labels(s, r, a, &field, edges[i].0);
        } else if let Some(slots) = &r.slots {
            slot_labels(s, r, slots, &tilt[i], &field, edges[i].0);
        }
    }
    // Области под столбцами, столбцы под линиями.
    let rank = |k: Kind| match k {
        Kind::Area => 0,
        Kind::Bar => 1,
        Kind::Bubble => 2,
        _ => 3,
    };
    let mut order: Vec<(u8, usize, usize)> =
        ready.iter().enumerate().flat_map(|(i, r)| r.pair.plots.iter().enumerate().map(move |(k, (_, p))| (rank(p.kind), i, k))).collect();
    order.sort();
    for (_, i, k) in &order {
        let r = &ready[*i];
        let (at, p) = r.pair.plots[*k];
        let cx = Drawing { p, at, lines: &data.plots[at], heap: &r.heaps[*k], values: &values[*i], field: &field, painter, blanks: spec.blanks };
        match (p.kind, &r.slots, &r.across) {
            (Kind::Bar, Some(slots), _) => cx.bars(s, slots),
            (Kind::Area, Some(slots), _) => cx.areas(s, slots),
            (Kind::Line, Some(slots), _) => cx.lines(s, slots),
            (Kind::Stock, Some(slots), _) => cx.stock(s, slots),
            (Kind::Bubble, _, Some(x)) => cx.bubbles(s, x),
            (Kind::Scatter, _, Some(x)) => cx.scatter(s, x),
            _ => {}
        }
    }
    // Ось подписей проходит через ноль и видна поверх столбцов.
    for (i, r) in ready.iter().enumerate().filter(|(_, r)| !r.pair.cat.hidden) {
        if i > 0 {
            break;
        }
        let v = &values[i];
        let zero = match r.pair.cat.crosses {
            Cross::At(v) => v,
            Cross::Max => v.max,
            Cross::Min => v.min,
            Cross::Auto => 0.0,
        };
        let at = v.at(zero.clamp(v.min, v.max));
        s.line(field.point(0.0, at), field.point(1.0, at), 1.0, Color::srgb(if s.ink == INK { AXIS } else { s.muted }));
    }
}

fn grid_lines(s: &mut Scene, r: &Ready, v: &Values, field: &Field, c: Color) {
    if r.pair.val.grid {
        for t in v.ticks() {
            let at = v.at(t);
            s.line(field.point(0.0, at), field.point(1.0, at), 1.0, c);
        }
    }
    if r.pair.cat.grid {
        if let Some(a) = &r.across {
            for t in a.ticks() {
                s.line(field.point(a.at(t), 0.0), field.point(a.at(t), 1.0), 1.0, c);
            }
        } else if let Some(slots) = r.slots.as_ref().filter(|s| s.count * 4.0 < f64::from(field.long())) {
            let shift = if slots.between { 0.5 } else { 0.0 };
            for i in 0..=slots.count as usize {
                let at = slots.along(i as f64 - shift);
                if (-0.001..=1.001).contains(&at) {
                    s.line(field.point(at, 0.0), field.point(at, 1.0), 1.0, c);
                }
            }
        }
    }
}

fn value_labels(s: &mut Scene, r: &Ready, v: &Values, field: &Field, side: Side) {
    if r.pair.val.hidden || r.pair.val.ticks == Ticks::None {
        return;
    }
    let muted = s.muted;
    let [x, y, w, h] = field.rect;
    let mut last = f32::NEG_INFINITY;
    for t in v.ticks() {
        let p = field.point(0.0, v.at(t));
        let text = v.show(t);
        match side {
            Side::Left => s.put(text, [x - 206.0, p[1] - TEXT / 2.0, 200.0, TEXT], Lean::End, muted),
            Side::Right => s.put(text, [x + w + 6.0, p[1] - TEXT / 2.0, 200.0, TEXT], Lean::Start, muted),
            _ => {
                let wide = width(&text, SMALL, 400.0) + 2.0;
                let left = p[0] - wide / 2.0;
                if v.reversed || left >= last + 6.0 {
                    let top = if side == Side::Top { y - TEXT - 4.0 } else { y + h + 4.0 };
                    s.put(text, [left, top, wide, TEXT], Lean::Center, muted);
                    last = left + wide;
                }
            }
        }
    }
}

fn across_labels(s: &mut Scene, r: &Ready, a: &Values, field: &Field, side: Side) {
    if r.pair.cat.hidden || r.pair.cat.ticks == Ticks::None {
        return;
    }
    let muted = s.muted;
    let top = if side == Side::Top { field.rect[1] - TEXT - 4.0 } else { field.rect[1] + field.rect[3] + 4.0 };
    let ticks = a.ticks();
    let wide = ticks.iter().map(|t| width(&a.show(*t), SMALL, 400.0)).fold(0.0, f32::max) + 8.0;
    let skip = (wide * ticks.len() as f32 / field.rect[2]).ceil().max(1.0) as usize;
    for t in ticks.into_iter().step_by(skip) {
        s.put(a.show(t), [field.point(a.at(t), 0.0)[0] - wide / 2.0, top, wide, TEXT], Lean::Center, muted);
    }
}

/// Как лежат подписи под столбцами.
enum Tilt {
    /// Прямо, в несколько строк.
    Flat(usize),
    /// Наклонно, с этой длиной.
    Slant(f32),
    /// Прямо, но каждая такая-то.
    Every(usize),
}

impl Tilt {
    /// Выбирает расклад и говорит, сколько места ему нужно внизу.
    fn pick(slots: &Slots, axis: &Axis, long: f32, high: f32) -> (Self, f32) {
        let band = long * slots.band();
        let own = |t: &str| t.lines().map(|l| width(l, SMALL, 400.0)).fold(0.0, f32::max);
        // На тысяче подписей мерить каждую незачем: длинную видно по числу знаков.
        let mut texts: Vec<&str> = slots.ticks.iter().map(|(_, t)| t.as_str()).collect();
        texts.sort_by_key(|t| std::cmp::Reverse(t.chars().count()));
        texts.truncate(24);
        let widest = texts.iter().map(|t| own(t)).fold(0.0, f32::max);
        let lines = texts.iter().map(|t| t.lines().count()).max().unwrap_or(1).clamp(1, 3);
        let step = axis.skip.unwrap_or(1);
        if widest + 6.0 <= band * step as f32 {
            return (if step > 1 { Self::Every(step) } else { Self::Flat(lines) }, TEXT * lines as f32);
        }
        if step == 1 && !slots.dates {
            // Длинные названия переносятся по словам, если каждое слово помещается.
            let words = texts.iter().flat_map(|t| t.split_whitespace()).map(|w| width(w, SMALL, 400.0)).fold(0.0, f32::max);
            let need = texts.iter().map(|t| t.lines().map(|l| (width(l, SMALL, 400.0) * 1.15 / band).ceil()).sum::<f32>()).fold(1.0, f32::max);
            if words + 4.0 <= band && need <= 3.0 {
                return (Self::Flat(need as usize), TEXT * need);
            }
            let short = slots.ticks.iter().all(|(_, t)| t.chars().count() <= 5);
            if band >= 13.0 && !short && lines == 1 {
                let length = widest.min(110.0).min(high * 0.42);
                return (Self::Slant(length), length * FRAC_PI_4.sin() + TEXT * 0.7);
            }
        }
        let lines = lines.min(2);
        let every = ((widest.min(120.0) + 10.0) / band).ceil().max(step as f32) as usize;
        (Self::Every(every.max(1)), TEXT * lines as f32)
    }
}

fn slot_labels(s: &mut Scene, r: &Ready, slots: &Slots, tilt: &Tilt, field: &Field, side: Side) {
    if r.pair.cat.hidden || r.pair.cat.ticks == Ticks::None {
        return;
    }
    let muted = s.muted;
    let [x, y, w, h] = field.rect;
    let band = field.long() * slots.band();
    if field.flat {
        let every = r.pair.cat.skip.unwrap_or(1).max((TEXT / band).ceil() as usize);
        for (place, t) in slots.ticks.iter().step_by(every.div_ceil(slots.stride).max(1)) {
            let at = field.point(slots.along(*place), 0.0)[1];
            let room = if side == Side::Right { 200.0 } else { x - 6.0 - PAD / 2.0 };
            let need = if width(&t.replace('\n', " "), SMALL, 400.0) > room {
                (band / TEXT).floor().clamp(1.0, 3.0)
            } else {
                t.lines().count().clamp(1, 3) as f32
            };
            let need = need.min((band / TEXT).floor().max(1.0));
            let text = if need < 2.0 { t.replace('\n', " ") } else { t.clone() };
            let rect = if side == Side::Right {
                [x + w + 6.0, at - TEXT * need / 2.0, room, TEXT * need]
            } else {
                [x - 6.0 - room, at - TEXT * need / 2.0, room, TEXT * need]
            };
            s.put(text, rect, if side == Side::Right { Lean::Start } else { Lean::End }, muted);
        }
        return;
    }
    let top = |lines: f32| if side == Side::Top { y - 4.0 - TEXT * lines } else { y + h + 5.0 };
    match tilt {
        Tilt::Flat(lines) => {
            for (place, t) in slots.ticks.iter().filter(|(_, t)| !t.is_empty()) {
                let at = field.point(slots.along(*place), 0.0)[0];
                s.put(t.clone(), [at - band / 2.0, top(*lines as f32), band, TEXT * *lines as f32], Lean::Center, muted);
            }
        }
        Tilt::Every(n) => {
            let room = band * *n as f32;
            for (place, t) in slots.ticks.iter().step_by(n.div_ceil(slots.stride).max(1)).filter(|(_, t)| !t.is_empty()) {
                let at = field.point(slots.along(*place), 0.0)[0];
                let own = t.lines().map(|l| width(l, SMALL, 400.0)).fold(0.0, f32::max) + 2.0;
                let wide = own.min(room.max(20.0));
                // Крайняя подпись не вылезает за рамку.
                let left = (at - wide / 2.0).clamp(2.0, (x + w + PAD - wide).max(2.0));
                s.put(
                    t.clone(),
                    [left, top(t.lines().count().min(2) as f32), wide, TEXT * t.lines().count().clamp(1, 2) as f32],
                    Lean::Center,
                    muted,
                );
            }
        }
        Tilt::Slant(length) => {
            let k = FRAC_PI_4.sin();
            for (place, t) in slots.ticks.iter().filter(|(_, t)| !t.is_empty()) {
                let at = field.point(slots.along(*place), 0.0)[0];
                // Конец текста стоит под своим столбцом, начало уходит влево вниз.
                let (cx, cy) = (at - k * length / 2.0 + 3.0, y + h + 7.0 + k * length / 2.0);
                let rect = [cx - length / 2.0, cy - TEXT / 2.0, *length, TEXT];
                let color = Color::srgb(muted);
                s.labels.push(Label { text: t.clone(), rect, size: SMALL, weight: 400.0, color, lean: Lean::End, turn: -FRAC_PI_4 });
            }
        }
    }
}

// ── Ряды ────────────────────────────────────────────────────────────────────────────────────────

struct Drawing<'a> {
    p: &'a Plot,
    at: usize,
    lines: &'a [Line],
    heap: &'a Heap,
    values: &'a Values,
    field: &'a Field,
    painter: &'a Painter<'a>,
    blanks: Blanks,
}

/// Куда поставить подпись значения.
enum Spot {
    Over([f32; 2]),
    Under([f32; 2]),
    Left([f32; 2]),
    Right([f32; 2]),
    /// На цветном: цвет под подписью.
    Inside([f32; 2], u32),
}

impl Drawing<'_> {
    fn labels(&self, s: usize) -> Option<&Labels> {
        let l = self.p.series[s].labels.as_ref().or(self.p.labels.as_ref())?;
        (l.shown.any() || l.own.values().flatten().any(|(s, t)| s.any() || t.is_some())).then_some(l)
    }

    fn mark(&self, rect: [f32; 4], dot: bool, series: usize, point: usize) -> Mark {
        Mark { rect, dot, plot: self.at, series, point }
    }

    /// Подпись значения, если для неё есть место.
    fn tag(&self, scene: &mut Scene, series: usize, point: usize, spot: Spot, share: Option<f64>) {
        let Some(l) = self.labels(series) else { return };
        let Some(text) = tag_text(l, &self.lines[series], point, share) else { return };
        place_tag(scene, &text, spot, l.color);
    }

    /// Ширина столбца и сдвиг ряда `s` внутри места, в долях места.
    fn slot(&self, s: usize) -> (f32, f32) {
        let m = if self.p.stack == Stack::None { self.lines.len().max(1) as f32 } else { 1.0 };
        let o = if self.p.stack == Stack::None { self.p.overlap } else { 1.0 };
        let w = 1.0 / (m - (m - 1.0) * o + self.p.gap);
        let at = if self.p.stack == Stack::None { s as f32 } else { 0.0 };
        (w, (self.p.gap / 2.0 + at * (1.0 - o)) * w)
    }

    fn bars(&self, scene: &mut Scene, slots: &Slots) {
        let n = self.heap.spans.first().map_or(0, Vec::len);
        let band = slots.band();
        let px = band * self.field.long();
        // Столбцы уже пикселя сливаются: из каждой группы остаётся самый высокий.
        let every = (0.5 / px).ceil().max(1.0) as usize;
        let mut tags = Vec::new();
        for group in (0..n).collect::<Vec<_>>().chunks(every) {
            let tall = |i: &usize| self.heap.spans.iter().filter_map(|s| s[*i]).map(|(_, b)| b.abs()).fold(0.0, f64::max);
            let Some(i) = group.iter().copied().max_by(|a, b| tall(a).total_cmp(&tall(b))) else { continue };
            for (k, ser) in self.p.series.iter().enumerate() {
                let Some((a, b)) = self.heap.spans[k][i] else { continue };
                let base = if self.values.log.is_some() { self.values.min } else { a.clamp(self.values.min, self.values.max) };
                let (w, shift) = self.slot(k);
                let mid = slots.at(i);
                // На перевёрнутой оси места идут справа налево вместе со столбцами внутри них.
                let sign = if slots.reversed { -1.0 } else { 1.0 };
                let from = mid + sign * band * (shift - 0.5);
                let to = from + sign * band * w;
                let mut r = self.field.bar(from, to, self.values.at(base), self.values.at(b));
                let thick = if self.field.flat { &mut r[3] } else { &mut r[2] };
                *thick = thick.max(0.6);
                let fill = self.painter.fill(self.p, ser, i, n);
                if let Some(c) = fill {
                    // Свободный конец чуть скруглён, у уложенных друг на друга углы прямые.
                    let last = self.p.stack == Stack::None
                        || self.heap.spans[k + 1..].iter().all(|s| s[i].is_none_or(|(x, y)| (y - x).abs() < 1e-12 || (y < x) != (b < a)));
                    let round = if last { (r[2].min(r[3]) / 4.0).min(3.0) } else { 0.0 };
                    let up = (b >= a) != self.values.reversed;
                    let radii = match (self.field.flat, up) {
                        (false, true) => [round, round, 0.0, 0.0],
                        (false, false) => [0.0, 0.0, round, round],
                        (true, true) => [0.0, round, round, 0.0],
                        (true, false) => [round, 0.0, 0.0, round],
                    };
                    scene.draw(|s| s.rounded_rect_corners(r, radii, paint(c)));
                }
                if let Paint::Solid(c, a) =
                    ser.points.get(&i).map_or(ser.look.line, |p| if p.look.line == Paint::Auto { ser.look.line } else { p.look.line })
                {
                    let [x, y, w, h] = r;
                    let width = ser.look.width.unwrap_or(1.0).min(3.0);
                    scene.draw(|s| {
                        s.stroke_with(vec![[x, y], [x + w, y], [x + w, y + h], [x, y + h]], true, width, LineCap::Butt, Color::srgb(c).alpha(a))
                    });
                }
                let mut hit = r;
                // Нулевой столбик тоже можно найти.
                if self.field.flat {
                    hit[2] = hit[2].max(3.0)
                } else {
                    hit[3] = hit[3].max(3.0)
                }
                scene.marks.push(self.mark(hit, false, k, i));
                if self.labels(k).is_some() {
                    tags.push((k, i, r, b >= a, fill.map_or(0xFFFFFF, |c| c.0)));
                }
            }
        }
        if tags.len() > 600 {
            return;
        }
        for (k, i, [x, y, w, h], up, c) in tags {
            let up = up != self.values.reversed;
            let place = self.labels(k).and_then(|l| l.place.as_deref()).unwrap_or(if self.p.stack == Stack::None { "outEnd" } else { "ctr" });
            let middle = [x + w / 2.0, y + h / 2.0];
            let spot = match (place, self.field.flat, up) {
                ("ctr", ..) => Spot::Inside(middle, c),
                ("inEnd", false, up) => Spot::Inside([middle[0], if up { y + TEXT / 2.0 + 1.0 } else { y + h - TEXT / 2.0 - 1.0 }], c),
                ("inBase", false, up) => Spot::Inside([middle[0], if up { y + h - TEXT / 2.0 - 1.0 } else { y + TEXT / 2.0 + 1.0 }], c),
                ("inEnd" | "inBase", true, _) => Spot::Inside(middle, c),
                (_, false, true) => Spot::Over([middle[0], y]),
                (_, false, false) => Spot::Under([middle[0], y + h]),
                (_, true, true) => Spot::Right([x + w, middle[1]]),
                (_, true, false) => Spot::Left([x, middle[1]]),
            };
            let total: Option<f64> = None;
            self.tag(scene, k, i, spot, total);
        }
        for (k, ser) in self.p.series.iter().enumerate() {
            if self.p.series[k].trends.is_empty() {
                continue;
            }
            let points: Vec<(f64, f64)> = self.lines[k].vals.nums.iter().enumerate().filter_map(|(i, v)| Some((i as f64 + 1.0, (*v)?))).collect();
            self.trends(scene, ser, &points, &|x| slots.along(x - 1.0));
        }
    }

    fn trends(&self, scene: &mut Scene, ser: &Series, points: &[(f64, f64)], along: &dyn Fn(f64) -> f32) {
        for (kind, look) in &ser.trends {
            let Some(line) = trended(*kind, points) else { continue };
            let c = if let Paint::Solid(c, a) = look.line { (c, a) } else { (self.painter.main(self.p, ser, 0, 1), 1.0) };
            let line: Vec<[f32; 2]> = line.into_iter().map(|(x, y)| self.field.point(along(x), self.values.at(y))).collect();
            for d in dashes(&line, 5.0, 4.0) {
                scene.draw(|s| s.stroke(d, look.width.unwrap_or(1.5).clamp(1.0, 4.0), paint(c)));
            }
        }
    }

    /// Точки ряда, разбитые на куски там, где значений нет.
    fn runs(&self, k: usize, slots: &Slots) -> Vec<Vec<(usize, [f32; 2])>> {
        let mut out: Vec<Vec<(usize, [f32; 2])>> = vec![Vec::new()];
        for (i, v) in self.heap.spans[k].iter().enumerate() {
            match v {
                Some((_, b)) if slots.place.get(i).is_none_or(|p| *p >= 0.0) => {
                    let last = out.len() - 1;
                    out[last].push((i, self.field.point(slots.at(i), self.values.at(*b))));
                }
                _ if self.blanks == Blanks::Span => {}
                _ => out.push(Vec::new()),
            }
        }
        out.retain(|r| !r.is_empty());
        if slots.dates {
            // Даты в таблице бывают не по порядку, а линия идёт по времени.
            out.iter_mut().for_each(|r| r.sort_by(|a, b| a.1[0].total_cmp(&b.1[0])));
        }
        out
    }

    fn path(&self, scene: &mut Scene, ser: &Series, runs: &[Vec<(usize, [f32; 2])>]) {
        let Some(c) = self.painter.stroke(ser) else { return };
        let w = ser.look.width.unwrap_or(2.25).clamp(1.0, 8.0);
        for r in runs.iter().filter(|r| r.len() > 1) {
            let points: Vec<[f32; 2]> = r.iter().map(|p| p.1).collect();
            let points = if ser.smooth { curve(&points) } else { points };
            if ser.look.dashed {
                dashes(&points, w * 3.0, w * 2.0).into_iter().for_each(|d| scene.draw(|s| s.stroke_with(d, false, w, LineCap::Butt, paint(c))));
            } else {
                scene.draw(|s| s.stroke(points, w, paint(c)));
            }
        }
    }

    fn signs(&self, scene: &mut Scene, k: usize, runs: &[Vec<(usize, [f32; 2])>], lines: bool) {
        let ser = &self.p.series[k];
        let own = sign(self.p, ser, k);
        let base = self.painter.stroke(ser).unwrap_or((self.painter.auto(ser.idx, self.painter.count), 1.0));
        let count: usize = runs.iter().map(Vec::len).sum();
        let crowded = count > 1 && self.field.long() / count as f32 <= 5.0;
        for ((i, at), single) in runs.iter().flat_map(|r| r.iter().map(|p| (p, r.len() == 1))) {
            let m = ser.points.get(i).and_then(|p| p.marker).or(ser.marker).unwrap_or(Marker { sign: None, size: 6.0, look: Default::default() });
            let sign = ser.points.get(i).and_then(|p| p.marker).and_then(|m| m.sign).unwrap_or(own);
            // Одинокая точка без знака была бы не видна.
            let alone = sign == Sign::None && lines && single;
            if !(alone || !crowded || !lines) {
                scene.marks.push(self.mark([at[0], at[1], 0.0, 0.0], true, k, *i));
                continue;
            }
            let fill = match m.look.fill {
                Paint::Solid(c, a) => Some((c, a)),
                Paint::None => None,
                Paint::Auto => Some(base),
            };
            let rim = if let Paint::Solid(c, a) = m.look.line { Some(paint((c, a))) } else { None };
            let sign = if alone { Sign::Circle } else { sign };
            match fill {
                Some(c) => token(scene, sign, *at, m.size, paint(c), rim),
                None => token(scene, sign, *at, m.size, Color::srgb(0xFFFFFF), rim.or(Some(paint(base)))),
            }
            scene.marks.push(self.mark([at[0], at[1], 0.0, 0.0], true, k, *i));
        }
    }

    fn point_tags(&self, scene: &mut Scene, k: usize, runs: &[Vec<(usize, [f32; 2])>]) {
        let Some(l) = self.labels(k) else { return };
        let place = l.place.clone().unwrap_or_else(|| "t".into());
        if runs.iter().map(Vec::len).sum::<usize>() > 600 {
            return;
        }
        for (i, [x, y]) in runs.iter().flatten().copied() {
            let spot = match place.as_str() {
                "b" => Spot::Under([x, y + 3.0]),
                "l" => Spot::Left([x - 3.0, y]),
                "r" => Spot::Right([x + 3.0, y]),
                _ => Spot::Over([x, y - 3.0]),
            };
            self.tag(scene, k, i, spot, None);
        }
    }

    fn lines(&self, scene: &mut Scene, slots: &Slots) {
        let long = self.field.long();
        let all: Vec<_> = (0..self.lines.len()).map(|k| self.runs(k, slots).into_iter().map(|r| thin(r, long)).collect::<Vec<_>>()).collect();
        if self.p.high_low {
            self.high_low(scene, slots);
        }
        for (k, runs) in all.iter().enumerate() {
            self.path(scene, &self.p.series[k], runs);
        }
        for (k, runs) in all.iter().enumerate() {
            self.signs(scene, k, runs, true);
            if self.p.series[k].trends.is_empty() {
                continue;
            }
            let points: Vec<(f64, f64)> = self.lines[k].vals.nums.iter().enumerate().filter_map(|(i, v)| Some((i as f64 + 1.0, (*v)?))).collect();
            self.trends(scene, &self.p.series[k], &points, &|x| slots.along(x - 1.0));
        }
        (0..all.len()).for_each(|k| self.point_tags(scene, k, &all[k]));
    }

    fn high_low(&self, scene: &mut Scene, slots: &Slots) {
        let n = self.heap.spans.first().map_or(0, Vec::len);
        let c = Color::srgb(scene.muted);
        for i in (0..n).filter(|i| slots.place.get(*i).is_none_or(|p| *p >= 0.0)) {
            let (lo, hi) = span(self.heap.spans.iter().filter_map(|s| s[i]).map(|v| v.1));
            if lo <= hi {
                let at = slots.at(i);
                scene.line(self.field.point(at, self.values.at(lo)), self.field.point(at, self.values.at(hi)), 1.2, c);
            }
        }
    }

    /// Биржевая: черта от низа до верха, у четырёх рядов ещё и прямоугольник от открытия до закрытия.
    fn stock(&self, scene: &mut Scene, slots: &Slots) {
        self.high_low(scene, slots);
        let n = self.heap.spans.first().map_or(0, Vec::len);
        let last = self.lines.len().saturating_sub(1);
        let w = (slots.band() * 0.5).min(14.0 / self.field.long());
        for i in (0..n).filter(|i| slots.place.get(*i).is_none_or(|p| *p >= 0.0)) {
            let value = |k: usize| self.heap.spans[k][i].map(|v| v.1);
            let at = slots.at(i);
            if self.p.up_down
                && let (Some(open), Some(close)) = (value(0), value(last))
            {
                let r = self.field.bar(at - w / 2.0, at + w / 2.0, self.values.at(open), self.values.at(close));
                let r = [r[0], r[1], r[2], r[3].max(1.0)];
                scene.rect(r, Color::srgb(if close >= open { 0x3F9B56 } else { 0xC9342B }));
            } else if let Some(close) = value(last) {
                let y = self.values.at(close);
                scene.line(self.field.point(at, y), self.field.point(at + w / 2.0, y), 2.0, Color::srgb(scene.ink));
            }
            for k in 0..self.lines.len() {
                if let Some(v) = value(k) {
                    let [x, y] = self.field.point(at, self.values.at(v));
                    scene.marks.push(self.mark([x, y, 0.0, 0.0], true, k, i));
                }
            }
        }
        for (k, ser) in self.p.series.iter().enumerate() {
            // Линии у биржевой обычно убраны, но бывают и нарисованы.
            if matches!(ser.look.line, Paint::Solid(..)) {
                self.path(scene, ser, &self.runs(k, slots));
            }
        }
    }

    fn areas(&self, scene: &mut Scene, slots: &Slots) {
        let long = self.field.long();
        // Верхние слои рисуются первыми, чтобы нижние их не закрывали швами.
        for k in 0..self.lines.len() {
            let ser = &self.p.series[k];
            let runs = self.runs(k, slots);
            let zero = self.values.at(0.0_f64.clamp(self.values.min, self.values.max));
            let c = self.painter.fill(self.p, ser, usize::MAX, 1);
            for r in &runs {
                let top = thin(r.clone(), long);
                let floor: Vec<[f32; 2]> = if self.p.stack == Stack::None {
                    let ends = [top[top.len() - 1].1, top[0].1];
                    let base = self.field.point(0.0, zero);
                    ends.map(|p| if self.field.flat { [base[0], p[1]] } else { [p[0], base[1]] }).to_vec()
                } else {
                    let low = |(i, _): &(usize, [f32; 2])| Some((*i, self.field.point(slots.at(*i), self.values.at(self.heap.spans[k][*i]?.0))));
                    thin(r.iter().filter_map(low).collect(), long).into_iter().rev().map(|p| p.1).collect()
                };
                if let Some((c, a)) = c.filter(|_| top.len() > 1) {
                    // Области без укладки закрывают друг друга, и сквозь них видно соседа.
                    let see = if self.p.stack == Stack::None && self.lines.len() > 1 { 0.75 } else { 1.0 };
                    let outline: Vec<[f32; 2]> = top.iter().map(|p| p.1).chain(floor).collect();
                    scene.draw(|s| s.fill(outline, Color::srgb(c).alpha(a * see)));
                }
                if let Paint::Solid(c, a) = ser.look.line {
                    let line: Vec<[f32; 2]> = top.iter().map(|p| p.1).collect();
                    scene.draw(|s| s.stroke(line, ser.look.width.unwrap_or(1.5).clamp(1.0, 6.0), Color::srgb(c).alpha(a)));
                }
                for (i, [x, y]) in top {
                    scene.marks.push(self.mark([x, y, 0.0, 0.0], true, k, i));
                }
            }
            self.point_tags(scene, k, &runs);
        }
    }

    fn scatter(&self, scene: &mut Scene, x: &Values) {
        for k in 0..self.lines.len() {
            let l = &self.lines[k];
            let point = |(i, v): (usize, &Option<f64>)| {
                let (a, v) = (abscissa(l, i)?, (*v)?);
                Some((i, self.field.point(x.at(a), self.values.at(v))))
            };
            let mut points: Vec<(usize, [f32; 2])> = l.vals.nums.iter().enumerate().filter_map(point).collect();
            let ser = &self.p.series[k];
            if self.p.lines && ser.look.line != Paint::None {
                let ordered = points.windows(2).all(|w| w[0].1[0] <= w[1].1[0]);
                let line = if ordered { thin(points.clone(), self.field.long()) } else { points.clone() };
                self.path(scene, ser, &[line]);
            }
            // Точки в одном и том же месте рисуются один раз.
            if points.len() > 1500 {
                let mut seen = std::collections::HashSet::new();
                points.retain(|(_, [x, y])| seen.insert(((x / 2.0) as i32, (y / 2.0) as i32)));
            }
            let runs = [points];
            self.signs(scene, k, &runs, false);
            let own: Vec<(f64, f64)> = l.vals.nums.iter().enumerate().filter_map(|(i, v)| Some((abscissa(l, i)?, (*v)?))).collect();
            self.trends(scene, ser, &own, &|v| x.at(v));
            self.point_tags(scene, k, &runs);
        }
    }

    fn bubbles(&self, scene: &mut Scene, x: &Values) {
        let size = |l: &Line, i: usize| l.sizes.nums.get(i).copied().flatten().unwrap_or(1.0).abs();
        let most = self.lines.iter().flat_map(|l| (0..l.vals.nums.len()).map(move |i| size(l, i))).fold(0.0, f64::max).max(1e-300);
        let largest = self.field.rect[2].min(self.field.rect[3]) * 0.125 * self.p.bubble;
        for (k, l) in self.lines.iter().enumerate() {
            let ser = &self.p.series[k];
            let n = l.vals.nums.len();
            // Маленькие поверх больших, иначе их не видно.
            let mut order: Vec<usize> = (0..n).collect();
            order.sort_by(|a, b| size(l, *b).total_cmp(&size(l, *a)));
            for i in order {
                let (Some(a), Some(v)) = (abscissa(l, i), l.vals.nums[i]) else { continue };
                let [cx, cy] = self.field.point(x.at(a), self.values.at(v));
                // Площадь, а не радиус, показывает величину.
                let r = (largest * (size(l, i) / most).sqrt() as f32).max(1.5);
                if let Some((c, a)) = self.painter.fill(self.p, ser, i, n) {
                    scene.draw(|s| s.rounded_rect([cx - r, cy - r, r * 2.0, r * 2.0], r, Color::srgb(c).alpha(a * 0.75)));
                }
                scene.marks.push(self.mark([cx - r, cy - r, r * 2.0, r * 2.0], false, k, i));
                self.tag(scene, k, i, Spot::Right([cx + r, cy]), None);
            }
        }
    }
}

/// Текст подписи точки. `None`, если её убрали или показывать нечего.
fn tag_text(l: &Labels, line: &Line, point: usize, share: Option<f64>) -> Option<String> {
    let v = line.vals.nums.get(point).copied().flatten()?;
    let (shown, own): (Shown, Option<&String>) = match l.own.get(&point) {
        Some(None) => return None,
        Some(Some((s, t))) => (*s, t.as_ref()),
        None => (l.shown, None),
    };
    if let Some(t) = own {
        return Some(t.clone());
    }
    let look = l.code.as_ref().map(|c| Look::Code(c.clone())).or(line.vals.look.clone()).unwrap_or(Look::Cell(Format::General));
    let mut parts = Vec::new();
    if shown.series {
        parts.push(line.name.clone());
    }
    if shown.category {
        parts.push(line.cats.texts.get(point).cloned().unwrap_or_else(|| (point + 1).to_string()).replace('\n', " "));
    }
    if shown.value {
        parts.push(look.show(v));
    }
    if let Some(p) = share.filter(|_| shown.percent) {
        // Код подписи относится к доле, только если других чисел в ней нет.
        let code = l.code.as_ref().filter(|c| !shown.value && c.contains('%')).map_or("0%", String::as_str);
        parts.push(code::show(code, p));
    }
    let text = parts.join(l.separator.as_deref().unwrap_or(", "));
    (!text.is_empty()).then_some(text)
}

fn place_tag(scene: &mut Scene, text: &str, spot: Spot, color: Option<u32>) {
    let lines = text.lines().count().max(1) as f32;
    let w = text.lines().map(|l| width(l, SMALL, 400.0)).fold(0.0, f32::max) + 4.0;
    let h = TEXT * lines;
    let (rect, ink) = match spot {
        Spot::Over([x, y]) => ([x - w / 2.0, y - h - 1.0, w, h], scene.ink),
        Spot::Under([x, y]) => ([x - w / 2.0, y + 1.0, w, h], scene.ink),
        Spot::Left([x, y]) => ([x - w - 4.0, y - h / 2.0, w, h], scene.ink),
        Spot::Right([x, y]) => ([x + 4.0, y - h / 2.0, w, h], scene.ink),
        Spot::Inside([x, y], c) => ([x - w / 2.0, y - h / 2.0, w, h], if dark(c) { 0xFFFFFF } else { INK }),
    };
    // Чуть теснее, чем сама надпись: соседние строки могут касаться.
    let tight = [rect[0], rect[1] + 2.0, rect[2], rect[3] - 4.0];
    if scene.taken.iter().any(|t| hits(*t, tight)) {
        return;
    }
    scene.taken.push(tight);
    scene.put(text, rect, Lean::Center, color.unwrap_or(ink));
}

// ── Круг и паутина ──────────────────────────────────────────────────────────────────────────────

fn round(s: &mut Scene, spec: &Spec, data: &Data, painter: &Painter, area: [f32; 4]) {
    let Some((at, p)) = spec.plots.iter().enumerate().find(|(_, p)| p.is_round()) else { return };
    let ring = p.kind == Kind::Doughnut;
    let all: Vec<usize> = (0..data.plots[at].len()).take(if ring { usize::MAX } else { 1 }).collect();
    let tags = |k: usize| p.series[k].labels.as_ref().or(p.labels.as_ref()).filter(|l| l.shown.any() || !l.own.is_empty());
    // Подписям снаружи нужно место, и круг становится меньше.
    let totals: Vec<f64> = data.plots[at].iter().map(|l| l.vals.nums.iter().flatten().map(|v| v.abs()).sum()).collect();
    let share = |k: usize, i: usize| {
        let l = &data.plots[at][k];
        let total = totals[k];
        if total > 0.0 { l.vals.nums[i].map_or(0.0, |v| v.abs()) / total } else { 0.0 }
    };
    let outside = |k: usize| !ring && tags(k).is_some_and(|l| !matches!(l.place.as_deref(), Some("ctr" | "inEnd" | "inBase")));
    let mut margin = [4.0_f32; 2];
    for k in all.iter().copied().filter(|k| outside(*k)) {
        let l = &data.plots[at][k];
        let wide = (0..l.vals.nums.len())
            .filter_map(|i| tag_text(tags(k)?, l, i, Some(share(k, i))))
            .map(|t| t.lines().map(|l| width(l, SMALL, 400.0)).fold(0.0, f32::max));
        margin = [wide.fold(0.0, f32::max).min(area[2] * 0.25) + 8.0, TEXT + 4.0];
    }
    let burst = p.series.iter().flat_map(|s| s.points.values().map(|p| p.burst).chain([s.burst])).fold(0.0, f32::max).min(1.0);
    let radius = ((area[2] / 2.0 - margin[0]).min(area[3] / 2.0 - margin[1]) / (1.0 + burst)).max(8.0);
    let center = [area[0] + area[2] / 2.0, area[1] + area[3] / 2.0];
    let hole = if ring { radius * p.hole } else { 0.0 };
    let thick = (radius - hole) / all.len().max(1) as f32;
    let back = if let Paint::Solid(c, a) = spec.look.fill { Color::srgb(c).alpha(a) } else { Color::srgb(0xFFFFFF) };
    for k in all {
        let l = &data.plots[at][k];
        let ser = &p.series[k];
        let n = l.vals.nums.len();
        let (inner, outer) = (hole + thick * k as f32, hole + thick * (k + 1) as f32);
        let mut from = p.turn.to_radians() - FRAC_PI_2;
        let mut outs = Vec::new();
        for i in 0..n {
            let part = share(k, i);
            let sweep = part as f32 * TAU;
            if part <= 0.0 {
                continue;
            }
            let to = from + sweep;
            let mid = (from + to) / 2.0;
            let shift = radius * ser.points.get(&i).map_or(ser.burst, |p| if p.burst > 0.0 { p.burst } else { ser.burst }).min(1.0);
            let c = [center[0] + shift * mid.cos(), center[1] + shift * mid.sin()];
            let arc = |r: f32, a: f32, b: f32| {
                let steps = ((b - a).abs() * r / 3.0).ceil().clamp(2.0, 240.0) as usize;
                (0..=steps).map(|i| a + (b - a) * i as f32 / steps as f32).map(|t| [c[0] + r * t.cos(), c[1] + r * t.sin()]).collect::<Vec<_>>()
            };
            let mut outline = arc(outer, from, to);
            if inner > 0.0 {
                outline.extend(arc(inner, to, from))
            } else {
                outline.push(c)
            }
            let fill = painter.fill(p, ser, i, n);
            if let Some(f) = fill {
                s.draw(|s| s.fill(outline.clone(), paint(f)));
            }
            let look = ser.points.get(&i).map_or(ser.look, |p| if p.look.line == Paint::Auto { ser.look } else { p.look });
            let rim = match look.line {
                Paint::Solid(c, a) => Some(Color::srgb(c).alpha(a)),
                Paint::None => None,
                // Белый шов разделяет соседние секторы похожих цветов.
                Paint::Auto => (part < 0.999).then_some(back),
            };
            if let Some(rim) = rim {
                s.draw(|s| s.stroke_with(outline, true, look.width.unwrap_or(1.5).min(3.0), LineCap::Round, rim));
            }
            let far = (inner + outer) / 2.0;
            let spot = [c[0] + far * mid.cos(), c[1] + far * mid.sin()];
            s.slices.push((c, [inner, outer], [from, to], Mark { rect: [spot[0], spot[1], 0.0, 0.0], dot: false, plot: at, series: k, point: i }));
            if let Some(text) = tags(k).and_then(|l_| tag_text(l_, l, i, Some(part))) {
                outs.push((i, mid, c, text, fill.map_or(0xFFFFFF, |c| c.0), part));
            }
            from = to;
        }
        for (_, mid, c, text, fill, part) in outs {
            let own = tags(k).and_then(|l| l.color);
            let place = tags(k).and_then(|l| l.place.as_deref());
            let wide = text.lines().map(|l| width(l, SMALL, 400.0)).fold(0.0, f32::max);
            let deep = if ring { (inner + outer) / 2.0 } else { outer * 0.68 };
            let chord = 2.0 * deep * (part as f32 * PI).sin().abs();
            let fits = if part >= 0.5 { true } else { chord > wide.min(TEXT * 2.0) + 4.0 && wide < outer * 0.8 };
            if ring || fits && place != Some("outEnd") || matches!(place, Some("ctr" | "inEnd" | "inBase")) {
                if !ring || fits && wide < thick * 1.6 {
                    place_tag(s, &text, Spot::Inside([c[0] + deep * mid.cos(), c[1] + deep * mid.sin()], fill), own);
                }
                continue;
            }
            let at = [c[0] + (outer + 5.0) * mid.cos(), c[1] + (outer + 5.0) * mid.sin()];
            let h = TEXT * text.lines().count().max(1) as f32;
            let spot = if mid.cos().abs() < 0.35 {
                if mid.sin() < 0.0 { Spot::Over(at) } else { Spot::Under(at) }
            } else {
                let y = at[1] + mid.sin() * h * 0.3;
                if mid.cos() < 0.0 { Spot::Left([at[0] + 3.0, y]) } else { Spot::Right([at[0] - 3.0, y]) }
            };
            place_tag(s, &text, spot, own);
        }
    }
}

fn web(s: &mut Scene, spec: &Spec, data: &Data, painter: &Painter, area: [f32; 4]) {
    let radars = || spec.plots.iter().enumerate().filter(|(_, p)| p.kind == Kind::Radar);
    let lines = || radars().flat_map(|(i, _)| &data.plots[i]);
    let n = lines().map(|l| l.vals.nums.len()).max().unwrap_or(0);
    if n < 2 {
        return;
    }
    let blank = Axis::new(0, Scale::Value, Side::Left, 0);
    let axis = spec.axes.iter().find(|a| a.scale == Scale::Value).unwrap_or(&blank);
    let (lo, hi) = span(lines().flat_map(|l| l.vals.nums.iter().flatten().copied()));
    let look = axis_look(axis, lines().find_map(|l| l.vals.look.as_ref()), false);
    let names: Vec<String> =
        lines().map(|l| &l.cats.texts).find(|t| !t.is_empty()).cloned().unwrap_or_else(|| (1..=n).map(|i| i.to_string()).collect());
    let wide = names.iter().take(60).map(|t| width(t.lines().next().unwrap_or_default(), SMALL, 400.0)).fold(0.0, f32::max).min(area[2] * 0.24);
    let radius = (area[2] / 2.0 - wide - 8.0).min(area[3] / 2.0 - TEXT - 5.0).max(8.0);
    let center = [area[0] + area[2] / 2.0, area[1] + area[3] / 2.0];
    let values = Values::new(axis, lo, hi, f64::from(radius / 26.0).clamp(2.0, 6.0), false, look);
    let point = |i: usize, t: f32| {
        let a = i as f32 / n as f32 * TAU - FRAC_PI_2;
        [center[0] + radius * t * a.cos(), center[1] + radius * t * a.sin()]
    };
    let grid = Color::srgb(s.grid);
    let ticks = values.ticks();
    for t in &ticks {
        let r = values.at(*t).max(0.0);
        s.draw(|s| s.stroke_with((0..n).map(|i| point(i, r)).collect::<Vec<_>>(), true, 1.0, LineCap::Round, grid));
    }
    (0..n).for_each(|i| s.line(center, point(i, 1.0), 1.0, grid));
    for (at, p) in radars() {
        for (k, (ser, l)) in p.series.iter().zip(&data.plots[at]).enumerate() {
            let points: Vec<(usize, [f32; 2])> =
                (0..n).filter_map(|i| Some((i, point(i, values.at(l.vals.nums.get(i).copied().flatten()?).max(0.0))))).collect();
            let outline: Vec<[f32; 2]> = points.iter().map(|p| p.1).collect();
            if outline.len() < 2 {
                continue;
            }
            if p.filled {
                if let Some((c, a)) = painter.fill(p, ser, usize::MAX, 1) {
                    s.draw(|s| s.fill(outline, Color::srgb(c).alpha(a * 0.55)));
                }
            } else if let Some(c) = painter.stroke(ser) {
                s.draw(|s| s.stroke_with(outline, points.len() == n, ser.look.width.unwrap_or(2.25).clamp(1.0, 6.0), LineCap::Round, paint(c)));
                let sign = sign(p, ser, k);
                points.iter().for_each(|(_, at)| token(s, sign, *at, 6.0, paint(c), None));
            }
            s.marks.extend(points.iter().map(|(i, [x, y])| Mark { rect: [*x, *y, 0.0, 0.0], dot: true, plot: at, series: k, point: *i }));
        }
    }
    let (ink, muted) = (s.ink, s.muted);
    let every = (n as f32 * TEXT / (TAU * radius)).ceil().max(1.0) as usize;
    for (i, t) in names.iter().take(n).enumerate().step_by(every) {
        let a = i as f32 / n as f32 * TAU - FRAC_PI_2;
        let [x, y] = point(i, 1.0);
        let text = t.replace('\n', " ");
        let w = wide + 4.0;
        let (x, lean) = if a.cos().abs() < 0.05 {
            (x - w, Lean::Center)
        } else if a.cos() > 0.0 {
            (x + 5.0, Lean::Start)
        } else {
            (x - 5.0 - w, Lean::End)
        };
        let w = if lean == Lean::Center { w * 2.0 } else { w };
        s.put(text, [x, y - TEXT / 2.0 + a.sin() * (TEXT / 2.0 + 2.0), w, TEXT], lean, ink);
    }
    if !axis.hidden && axis.ticks != Ticks::None {
        for t in ticks {
            let [x, y] = point(0, values.at(t).max(0.0));
            s.put(values.show(t), [x - 66.0, y - TEXT / 2.0, 62.0, TEXT], Lean::End, muted);
        }
    }
}

// ── Подсказка ───────────────────────────────────────────────────────────────────────────────────

impl Scene {
    /// Точка ряда под указателем или рядом с ним.
    pub fn probe(&self, x: f32, y: f32) -> Option<Mark> {
        for (c, [inner, outer], [from, to], m) in &self.slices {
            let (dx, dy) = (x - c[0], y - c[1]);
            let (r, a) = ((dx * dx + dy * dy).sqrt(), dy.atan2(dx));
            if r >= *inner && r <= *outer && (a - from).rem_euclid(TAU) <= to - from {
                return Some(*m);
            }
        }
        let over = |m: &&Mark| !m.dot && x >= m.rect[0] && x <= m.rect[0] + m.rect[2] && y >= m.rect[1] && y <= m.rect[1] + m.rect[3];
        let far = |m: &Mark| (m.rect[0] - x).hypot(m.rect[1] - y);
        let dot = self.marks.iter().filter(|m| m.dot).min_by(|a, b| far(a).total_cmp(&far(b))).filter(|m| far(m) < 14.0);
        dot.or_else(|| self.marks.iter().rev().find(over)).copied()
    }
}

/// Подсказка для точки: подпись, имя ряда и значение.
pub fn tip(spec: &Spec, data: &Data, accents: &[u32; 6], mark: Mark) -> Option<Tip> {
    let p = spec.plots.get(mark.plot)?;
    let ser = p.series.get(mark.series)?;
    let l = data.plots.get(mark.plot)?.get(mark.series)?;
    let v = l.vals.nums.get(mark.point).copied().flatten()?;
    let count = spec.plots.iter().flat_map(|p| &p.series).map(|s| s.idx + 1).max().unwrap_or(0);
    let painter = Painter { spec, accents, count };
    let n = l.vals.nums.len();
    let look = l.vals.look.clone().unwrap_or(Look::Cell(Format::General));
    let mut value = look.show(v);
    let points = matches!(p.kind, Kind::Scatter | Kind::Bubble);
    if points && l.cats.numeric {
        let x = l.cats.look.clone().unwrap_or(Look::Cell(Format::General));
        value = format!("{}; {value}", x.show(l.cats.nums.get(mark.point).copied().flatten()?));
        if let Some(z) = l.sizes.nums.get(mark.point).copied().flatten() {
            value += &format!("; {}", l.sizes.look.clone().unwrap_or(Look::Cell(Format::General)).show(z));
        }
    }
    if p.is_round() {
        let total: f64 = l.vals.nums.iter().flatten().map(|v| v.abs()).sum();
        if total > 0.0 {
            value += &format!(" ({})", code::show("0.0%", v.abs() / total));
        }
    }
    let title =
        if points { String::new() } else { l.cats.texts.get(mark.point).cloned().unwrap_or_else(|| (mark.point + 1).to_string()).replace('\n', " ") };
    let color = Color::srgb(painter.main(p, ser, mark.point, n));
    Some(Tip { at: [mark.rect[0] + mark.rect[2] / 2.0, mark.rect[1]], title, name: l.name.clone(), value, color, mark })
}
