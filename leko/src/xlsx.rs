//! Чтение и запись книг Excel (`.xlsx`).
//!
//! Главное правило чтения: число на экране должно быть тем же, что показывал Excel. Поэтому
//! результат каждой формулы сверяется со значением, сохранённым в файле, и формула, которую
//! приложение считает иначе или не знает, заменяется этим значением.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::rc::Rc;

use shelf::Imported;
use shelf::ooxml::{self, Losses, Node, Package, Part, RELS, Rel, esc, hex_color};
use shelf::tr;

use crate::currency::Currency;
use crate::format::{self, Format};
use crate::formula::{COLS, CalcError, Expr, Pos, ROWS, Range, Value, map_sheets, sheet_prefix, sheet_ref, shift, whole_columns};
use crate::layout::Layout;
use crate::sheet::{Alert, BOTTOM, Borders, HAlign, LEFT, Line, LineKind, Page, PageId, RIGHT, Sheet, Style, TOP, VAlign, WIDTH};
use crate::state::{Book, MIN_COL};

#[path = "charts/file.rs"]
mod drawing;
#[path = "numbers.rs"]
pub mod numbers;
#[path = "ods.rs"]
mod ods;
#[path = "xls.rs"]
mod xls;
#[path = "xls_lock.rs"]
mod xls_lock;
#[path = "xlsx_layout.rs"]
mod layout;
#[path = "xlsx_patch.rs"]
mod patch;

pub use patch::{is_same, patch};

fn widened(mut docs: Vec<Imported<Book>>) -> Vec<Imported<Book>> {
    docs.iter_mut().for_each(|d| crate::csv::roomy(&mut d.body));
    docs
}

/// Таблица прежней программы: `.xls` и `.ods`. Расширению верить нельзя: под именем `.xls` часто лежит
/// новая книга, веб-страница или просто текст с табуляциями.
pub fn read_old(bytes: Vec<u8>) -> Result<Vec<Imported<Book>>, String> {
    if shelf::cfb::is(&bytes) {
        return xls::read(&bytes).map(widened);
    }
    if bytes.starts_with(b"PK") {
        let pkg = Package::open(bytes.clone())?;
        return if pkg.has("content.xml") { ods::read(pkg).map(widened) } else { read(bytes) };
    }
    if crate::html::is(&bytes) {
        return crate::html::read(&bytes);
    }
    let text = !bytes.contains(&0) && !bytes.trim_ascii_start().starts_with(b"<");
    if text { crate::csv::read(&bytes) } else { Err(tr!("The file isn’t an Excel workbook.").into()) }
}

/// Ширина столбца в файле измеряется цифрами основного шрифта. И в Calibri 11, и в Arial 10, с которым
/// пишем мы, цифра занимает 7 точек.
const DIGIT: f32 = 7.0;
/// Наше имя в сведениях о файле. Excel при сохранении заменит его своим.
const APP: &str = "Leko";
/// Что сказать о ячейках за краем листа: одной и нескольких.
pub const OUTSIDE: (&str, &str) = (
    "cell beyond column ZZ or row 10,000 was left out.",
    "cells beyond column ZZ or row 10,000 were left out.",
);
const _: () = assert!(ROWS == 10_000 && COLS == 702, "предел назван в тексте выше");
/// Чёрный из Excel это обычный цвет текста, а не выбранный.
const BLACK: u32 = 0;

// ── Даты ────────────────────────────────────────────────────────────────────────────────────────

/// В книгах со старым календарём Mac отсчёт начинается с 1904 года.
fn from_serial(n: f64, since_1904: bool) -> f64 {
    if since_1904 { n + 1462.0 } else { n }
}

// ── Числовые форматы ────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Cell(Format),
    /// Валюта, которой в приложении нет.
    OtherCurrency,
    /// Время суток, дата со временем или длительность.
    Time { date: bool, elapsed: bool },
}

impl Kind {
    fn format(self) -> Format {
        match self {
            Self::Cell(f) => f,
            Self::OtherCurrency => Format::Number,
            Self::Time { elapsed: true, .. } => Format::General,
            Self::Time { date: true, .. } => Format::DateTime,
            Self::Time { .. } => Format::Time,
        }
    }
}

fn builtin(id: u32) -> Kind {
    Kind::Cell(match id {
        3 | 4 | 37..=41 | 43 | 2 => Format::Number,
        5..=8 | 42 | 44 => Format::Currency(Currency::Usd),
        9 => Format::Percent(0),
        10 => Format::Percent(2),
        14..=17 | 27..=31 | 36 | 50..=54 | 57 | 58 => Format::Date,
        18..=21 | 32..=35 | 45 | 47 | 55 | 56 => return Kind::Time { date: false, elapsed: false },
        46 => return Kind::Time { date: false, elapsed: true },
        22 => return Kind::Time { date: true, elapsed: false },
        _ => Format::General,
    })
}

/// Узнаёт формат по коду вида `"$"#,##0.00;[Red]…`. Смотрим только раздел для положительных чисел.
fn classify(code: &str) -> Kind {
    if code.trim().eq_ignore_ascii_case("general") {
        return Kind::Cell(Format::General);
    }
    // Символы самого формата отдельно от подписей, которые печатаются как есть.
    let mut plain = String::new();
    let mut label = String::new();
    let mut elapsed = false;
    let mut chars = code.chars();
    while let Some(c) = chars.next() {
        match c {
            ';' => break,
            '"' => label.extend(chars.by_ref().take_while(|c| *c != '"')),
            '\\' => label.extend(chars.next()),
            '_' | '*' => {
                chars.next();
            }
            '[' => {
                let inside: String = chars.by_ref().take_while(|c| *c != ']').collect();
                if let Some(symbol) = inside.strip_prefix('$') {
                    label += symbol.rsplit_once('-').map_or(symbol, |(s, _)| s);
                } else if matches!(inside.to_ascii_lowercase().as_str(), "h" | "hh" | "m" | "mm" | "s" | "ss") {
                    elapsed = true;
                    plain += &inside.to_ascii_lowercase();
                }
            }
            '$' | '€' | '£' | '¥' | '\u{20A0}'..='\u{20CF}' => label.push(c),
            c => plain.extend(c.to_lowercase()),
        }
    }
    let plain = plain.replace("am/pm", "").replace("a/p", "");
    let has = |set: &str| plain.contains(|c| set.contains(c));
    let digits = has("0#?");
    let date = has("yd") || (has("m") && !has("hs") && !digits);
    if elapsed || has("hs") {
        return Kind::Time { date, elapsed };
    }
    if date {
        return Kind::Cell(Format::Date);
    }
    let decimals = plain.split_once('.').map_or(0, |(_, f)| f.chars().take_while(|c| "0#?".contains(*c)).count());
    if plain.contains('%') {
        return Kind::Cell(Format::Percent(decimals.min(6) as u8));
    }
    if digits {
        if let Some(c) = Currency::from_label(&label) {
            return Kind::Cell(Format::Currency(c));
        }
        if Currency::is_foreign(&label) {
            return Kind::OtherCurrency;
        }
    }
    Kind::Cell(if digits && (decimals > 0 || plain.contains(',')) { Format::Number } else { Format::General })
}

/// Валюта числового формата. У Google коды устроены так же, как у Excel.
pub fn currency(code: &str) -> Option<Currency> {
    match classify(code) {
        Kind::Cell(Format::Currency(c)) => Some(c),
        _ => None,
    }
}

fn clock(days: f64, date: bool, elapsed: bool) -> String {
    // Секунды округляем до выделения суток: 0.99999… это полночь следующего дня.
    let total = (days * 86_400.0).round();
    let (day, secs) = ((total / 86_400.0).floor(), total.rem_euclid(86_400.0) as u64);
    let hours = secs / 3600 + if elapsed { (day.max(0.0) as u64).saturating_mul(24).min(u64::MAX - 24) } else { 0 };
    let mut out = if date { format::date(day).unwrap_or_default() + " " } else { String::new() };
    let _ = write!(out, "{hours}:{:02}", secs / 60 % 60);
    if secs % 60 != 0 {
        let _ = write!(out, ":{:02}", secs % 60);
    }
    out
}

// ── Оформление ──────────────────────────────────────────────────────────────────────────────────

/// Палитра, на которую старые файлы ссылаются номерами 8–63.
const INDEXED: [u32; 56] = [
    0x000000, 0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00, 0xFF00FF, 0x00FFFF, 0x800000, 0x008000,
    0x000080, 0x808000, 0x800080, 0x008080, 0xC0C0C0, 0x808080, 0x9999FF, 0x993366, 0xFFFFCC, 0xCCFFFF,
    0x660066, 0xFF8080, 0x0066CC, 0xCCCCFF, 0x000080, 0xFF00FF, 0xFFFF00, 0x00FFFF, 0x800080, 0x800000,
    0x008080, 0x0000FF, 0x00CCFF, 0xCCFFFF, 0xCCFFCC, 0xFFFF99, 0x99CCFF, 0xFF99CC, 0xCC99FF, 0xFFCC99,
    0x3366FF, 0x33CCCC, 0x99CC00, 0xFFCC00, 0xFF9900, 0xFF6600, 0x666699, 0x969696, 0x003366, 0x339966,
    0x003300, 0x333300, 0x993300, 0x993366, 0x333399, 0x333333,
];

/// Осветляет или затемняет цвет, меняя только яркость в HSL, как это делает Excel.
fn tinted(rgb: u32, tint: f64) -> u32 {
    if tint == 0.0 {
        return rgb;
    }
    let c = [16, 8, 0].map(|s| f64::from(rgb >> s & 0xFF) / 255.0);
    let (max, min) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
    let l = (max + min) / 2.0;
    let spread = 1.0 - (2.0 * l - 1.0).abs();
    let saturation = if spread > 0.0 { (max - min) / spread } else { 0.0 };
    let l2 = if tint < 0.0 { l * (1.0 + tint.max(-1.0)) } else { l + (1.0 - l) * tint.min(1.0) };
    let chroma = saturation * (1.0 - (2.0 * l2 - 1.0).abs());
    c.iter().fold(0, |out, v| {
        // Место канала между самым тёмным и самым светлым и есть оттенок, он не меняется.
        let place = if max > min { (v - min) / (max - min) } else { 0.5 };
        let v = l2 + chroma * (place - 0.5);
        out << 8 | (v.clamp(0.0, 1.0) * 255.0).round() as u32
    })
}

/// Цвета темы в порядке, в котором на них ссылаются номерами: светлый и тёмный переставлены парами.
fn theme_colors(theme: &Node) -> Vec<u32> {
    let Some(scheme) = theme.find(&["themeElements", "clrScheme"]) else { return Vec::new() };
    let mut out: Vec<u32> = scheme
        .nodes()
        .map(|n| {
            let c = n.nodes().next();
            let hex = c.and_then(|c| c.attr("lastClr").or_else(|| c.attr("val")));
            hex.and_then(hex_color).unwrap_or(BLACK)
        })
        .collect();
    if out.len() >= 4 {
        out.swap(0, 1);
        out.swap(2, 3);
    }
    out
}

struct Palette<'a> {
    theme: &'a [u32],
    indexed: [u32; 64],
}

impl<'a> Palette<'a> {
    fn standard(theme: &'a [u32]) -> Self {
        // В XLSX нумерация с нуля: по умолчанию цвета 0–7 повторяют 8–15.
        // Номера 64 и 65 системные, книга их не переопределяет.
        let mut indexed = [0; 64];
        indexed[..8].copy_from_slice(&INDEXED[..8]);
        indexed[8..].copy_from_slice(&INDEXED);
        Self { theme, indexed }
    }

    fn read(root: &Node, theme: &'a [u32]) -> Self {
        let mut palette = Self::standard(theme);
        if let Some(colors) = root.find(&["colors", "indexedColors"]) {
            for (slot, n) in palette.indexed.iter_mut().zip(colors.all("rgbColor")) {
                if let Some(rgb) = n.attr("rgb").filter(|s| s.bytes().all(|b| b.is_ascii_hexdigit())).and_then(hex_color) {
                    *slot = rgb;
                }
            }
        }
        palette
    }

    fn color(&self, n: Option<&Node>) -> Option<u32> {
        let n = n?;
        let base = if let Some(rgb) = n.attr("rgb") {
            hex_color(rgb)?
        } else if let Some(i) = n.attr_as::<usize>("theme") {
            *self.theme.get(i)?
        } else {
            *self.indexed.get(n.attr_as::<usize>("indexed")?)?
        };
        Some(tinted(base, n.attr_as("tint").unwrap_or(0.0)))
    }
}

/// В XML стороны идут в этом порядке; в модели — по часовой стрелке.
const SIDES: [(usize, &str); 4] = [(LEFT, "left"), (RIGHT, "right"), (TOP, "top"), (BOTTOM, "bottom")];

fn line(n: &Node, palette: &Palette<'_>) -> Option<Line> {
    let kind = match n.attr("style")? {
        "thin" | "hair" => LineKind::Thin,
        "medium" => LineKind::Medium,
        "thick" => LineKind::Thick,
        "dashed" | "mediumDashed" | "dashDot" | "mediumDashDot" | "dashDotDot" | "mediumDashDotDot" | "slantDashDot" => LineKind::Dashed,
        "dotted" => LineKind::Dotted,
        "double" => LineKind::Double,
        _ => return None,
    };
    Some(Line { kind, color: palette.color(n.child("color")) })
}

fn line_style(kind: LineKind) -> &'static str {
    match kind {
        LineKind::Thin => "thin",
        LineKind::Medium => "medium",
        LineKind::Thick => "thick",
        LineKind::Dashed => "dashed",
        LineKind::Dotted => "dotted",
        LineKind::Double => "double",
    }
}

fn line_color(line: Line) -> String {
    line.color.map_or(String::new(), |c| format!(r#"<color rgb="FF{c:06X}"/>"#))
}

fn side_xml(name: &str, line: Option<Line>) -> String {
    let Some(line) = line else { return format!("<{name}/>") };
    format!(r#"<{name} style="{}">{}</{name}>"#, line_style(line.kind), line_color(line))
}

fn border_xml(borders: Borders) -> String {
    let sides: String = SIDES.iter().map(|(i, name)| side_xml(name, borders[*i])).collect();
    format!("<border>{sides}<diagonal/></border>")
}

/// Только изменённые атрибуты: у остальных в файле могут быть значения, которых мы не знаем.
fn alignment(from: Style, to: Style) -> Vec<(&'static str, Option<&'static str>)> {
    let mut set = Vec::new();
    if from.align != to.align {
        let name = to.align.map(|a| match a {
            HAlign::Left => "left",
            HAlign::Center => "center",
            HAlign::Right => "right",
        });
        set.push(("horizontal", name));
    }
    if from.valign != to.valign {
        let name = to.valign.map(|a| match a {
            VAlign::Top => "top",
            VAlign::Middle => "center",
            VAlign::Bottom => "bottom",
        });
        set.push(("vertical", name));
    }
    if from.wrap != to.wrap {
        set.push(("wrapText", to.wrap.then_some("1")));
    }
    set
}

#[derive(Default)]
struct Styles {
    cells: Vec<(Style, Kind)>,
    /// Только стили, которые до GRADE 4 читались иначе.
    old_colors: HashMap<usize, Rc<Style>>,
    /// Цвет текста в правилах условного форматирования.
    rules: Vec<Option<u32>>,
}

impl Default for Kind {
    fn default() -> Self {
        Self::Cell(Format::General)
    }
}

impl Styles {
    fn read(root: &Node, theme: &[u32]) -> Self {
        let palette = Palette::read(root, theme);
        let mut styles = Self::with_palette(root, &palette);
        let standard = Palette::standard(theme);
        if palette.indexed != standard.indexed {
            let old = Self::with_palette(root, &standard);
            for (i, ((before, _), (after, _))) in old.cells.into_iter().zip(&styles.cells).enumerate() {
                if before != *after {
                    styles.old_colors.insert(i, Rc::new(before));
                }
            }
        }
        styles
    }

    fn with_palette(root: &Node, palette: &Palette<'_>) -> Self {
        let list = |group: &str, item: &'static str| -> Vec<&Node> {
            root.child(group).map(|g| g.nodes().filter(|n| n.name == item).collect()).unwrap_or_default()
        };
        let codes: HashMap<u32, Kind> = list("numFmts", "numFmt")
            .into_iter()
            .filter_map(|n| Some((n.attr_as("numFmtId")?, classify(n.attr("formatCode")?))))
            .collect();
        let fonts = list("fonts", "font");
        let fills = list("fills", "fill");
        let borders = list("borders", "border");
        let cells = list("cellXfs", "xf")
            .into_iter()
            .map(|xf| {
                let id = |name: &str| xf.attr_as::<usize>(name).unwrap_or(0);
                let number = id("numFmtId") as u32;
                let kind = codes.get(&number).copied().unwrap_or_else(|| builtin(number));
                let mut st = Style { format: kind.format(), ..Style::default() };
                if let Some(font) = fonts.get(id("fontId")) {
                    st.bold = font.flag("b").unwrap_or(false);
                    st.italic = font.flag("i").unwrap_or(false);
                    st.color = palette.color(font.child("color")).filter(|c| *c != BLACK);
                }
                let pattern = fills.get(id("fillId")).and_then(|f| f.child("patternFill"));
                if let Some(p) = pattern.filter(|p| p.attr("patternType") == Some("solid")) {
                    st.fill = palette.color(p.child("fgColor"));
                }
                if let Some(a) = xf.child("alignment") {
                    st.align = match a.attr("horizontal") {
                        Some("left") => Some(HAlign::Left),
                        Some("center" | "centerContinuous") => Some(HAlign::Center),
                        Some("right") => Some(HAlign::Right),
                        _ => None,
                    };
                    st.valign = match a.attr("vertical") {
                        Some("top") => Some(VAlign::Top),
                        Some("center") => Some(VAlign::Middle),
                        Some("bottom") => Some(VAlign::Bottom),
                        _ => None,
                    };
                    st.wrap = is_on(a, "wrapText");
                }
                if let Some(border) = borders.get(id("borderId")) {
                    for (i, name) in SIDES {
                        st.borders[i] = border.child(name).and_then(|n| line(n, palette));
                    }
                }
                (st, kind)
            })
            .collect();
        let rules = list("dxfs", "dxf").into_iter().map(|d| palette.color(d.find(&["font", "color"]))).collect();
        Self { cells, rules, ..Self::default() }
    }
}

// ── Чтение ──────────────────────────────────────────────────────────────────────────────────────

/// Значение, которое Excel сохранил в ячейке.
#[derive(Clone, Debug, PartialEq)]
enum Saved {
    Nothing,
    Num(f64),
    Text(String),
    Bool(bool),
    Err(String),
}

struct Cell {
    style: Style,
    kind: Kind,
    /// Без знака `=`.
    formula: Option<String>,
    saved: Saved,
}

struct Context {
    strings: Vec<String>,
    styles: Styles,
    since_1904: bool,
    /// Программа, которая не считает формулы, просит пересчитать всё при открытии и пишет вместо
    /// значений нули: сверяться с ними нельзя.
    stale: bool,
}

/// Адрес любой ячейки Excel, в том числе за пределами нашего листа.
fn address(s: &str) -> Option<Pos> {
    let s = s.replace('$', "");
    let split = s.find(|c: char| c.is_ascii_digit())?;
    let (letters, row) = s.split_at(split);
    if letters.is_empty() || letters.len() > 3 || !letters.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let col = letters.bytes().fold(0, |n, b| n * 26 + usize::from(b.to_ascii_uppercase() - b'A') + 1);
    Some(Pos::new(row.parse::<usize>().ok()?.checked_sub(1)?, col - 1))
}

fn on_sheet(p: Pos) -> bool {
    p.row < ROWS && p.col < COLS
}

/// Диапазоны из `sqref`, обрезанные по нашему листу.
fn areas(sqref: &str) -> impl Iterator<Item = Range> {
    sqref.split_whitespace().filter_map(|r| {
        let (a, b) = r.split_once(':').unwrap_or((r, r));
        let (a, b) = (address(a)?, address(b)?);
        on_sheet(a).then(|| Range::new(a, Pos::new(b.row.min(ROWS - 1), b.col.min(COLS - 1))))
    })
}

/// Управляющие символы Excel записывает как `_x000D_`.
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("_x") {
        out += &rest[..i];
        rest = &rest[i..];
        let code = rest.get(2..6).filter(|h| rest[6..].starts_with('_') && h.bytes().all(|b| b.is_ascii_hexdigit()));
        match code.and_then(|h| char::from_u32(u32::from_str_radix(h, 16).ok()?)) {
            Some(c) => {
                out.push(c);
                rest = &rest[7..];
            }
            None => {
                out += "_x";
                rest = &rest[2..];
            }
        }
    }
    out + rest
}

/// Текст строки из таблицы или ячейки: куски с разным оформлением склеиваются, фонетика выпадает.
fn string(si: &Node) -> String {
    let mut out = String::new();
    for n in si.nodes() {
        match n.name.as_str() {
            "t" => out += &n.text(),
            "r" => out += &n.child("t").map(Node::text).unwrap_or_default(),
            _ => {}
        }
    }
    unescape(&out)
}

pub fn read(bytes: Vec<u8>) -> Result<Vec<Imported<Book>>, String> {
    let mut left = Losses::default();
    let mut file = Opened::new(bytes)?;
    let sheet = file.read(&mut left)?;
    Ok(vec![Imported { name: None, place: String::new(), body: Book { accents: drawing::accents(&file.theme), ..Book::new(sheet) }, notes: left }])
}

/// Открытая книга: всё, что нужно для чтения любого её листа.
struct Opened {
    pkg: Package,
    main: String,
    book: Node,
    rels: Vec<Rel>,
    cx: Context,
    theme: Vec<u32>,
}

struct SheetAt {
    /// Номер листа: он остаётся тем же, когда лист переименовали.
    id: PageId,
    name: String,
    path: String,
}

impl Opened {
    fn new(bytes: Vec<u8>) -> Result<Self, String> {
        let mut pkg = Package::open(bytes)?;
        let ours = saved_by(&mut pkg)?.is_some_and(|(_, _, app)| app == APP);
        let main = pkg.main()?;
        let book = pkg.part(&main)?.filter(|n| n.name == "workbook").ok_or(tr!("The file isn’t an Excel workbook."))?;
        let rels = pkg.rels(&main)?;
        let mut part = |kind: &str| match rels.iter().find(|r| r.kind == kind && !r.external) {
            Some(r) => pkg.part(&r.target),
            None => Ok(None),
        };
        let theme = part("theme")?.map(|t| theme_colors(&t)).unwrap_or_default();
        let cx = Context {
            strings: part("sharedStrings")?.map(|s| s.all("si").map(string).collect()).unwrap_or_default(),
            styles: part("styles")?.map(|s| Styles::read(&s, &theme)).unwrap_or_default(),
            since_1904: book.child("workbookPr").and_then(|p| p.attr("date1904")).is_some_and(|v| v == "1" || v == "true"),
            // Сами мы просим Excel о пересчёте после каждой правки, но значения пишем верные.
            stale: !ours
                && book.child("calcPr").and_then(|p| p.attr("fullCalcOnLoad")).is_some_and(|v| v == "1" || v == "true"),
        };

        Ok(Self { pkg, main, book, rels, cx, theme })
    }

    /// Листы с ячейками в порядке вкладок.
    fn sheets(&self, left: &mut Losses) -> Vec<SheetAt> {
        let mut out = Vec::new();
        for s in self.book.child("sheets").iter().flat_map(|s| s.all("sheet")) {
            if s.attr("state").is_some_and(|v| v != "visible") {
                left.add("hidden sheet was left out.", "hidden sheets were left out.", 1);
                continue;
            }
            let rel = s.attr("id").and_then(|id| self.rels.iter().find(|r| r.id == id));
            let Some(rel) = rel.filter(|r| r.kind == "worksheet") else {
                left.add("chart sheet was left out.", "chart sheets were left out.", 1);
                continue;
            };
            let id = s.attr_as::<PageId>("sheetId").filter(|id| out.iter().all(|s: &SheetAt| s.id != *id));
            let id = id.unwrap_or_else(|| out.iter().map(|s| s.id).max().unwrap_or(0) + 1000);
            out.push(SheetAt { id, name: s.attr("name").unwrap_or("Sheet").to_owned(), path: rel.target.clone() });
        }
        out
    }

    /// Все видимые листы. Формулы сверяются с файлом вместе: они ссылаются друг на друга.
    fn read(&mut self, lost: &mut Losses) -> Result<Sheet, String> {
        let mut pages = Vec::new();
        let mut layouts = Vec::new();
        let mut extras = Vec::new();
        for s in self.sheets(lost) {
            let mut page = Page::new(s.id, &s.name);
            let (cells, root) = read_sheet(&mut self.pkg, &s.path, &self.cx, lost, &mut page)?;
            let charts = drawing::read(&mut self.pkg, &s.path, &root, &page, &self.theme, lost)?;
            extras.push((charts, page.old_colors));
            layouts.push(page.layout);
            pages.push(Raw { id: s.id, name: s.name, widths: page.widths, cells });
        }
        if pages.is_empty() {
            return Err(tr!("There are no sheets to open in this file.").into());
        }
        let open = self.book.child("bookViews").and_then(|v| v.child("workbookView")?.attr_as::<usize>("activeTab")).unwrap_or(0);
        // Номер вкладки считает и скрытые листы.
        let listed: Vec<&str> = self.book.child("sheets").iter().flat_map(|s| s.all("sheet")).filter_map(|s| s.attr("name")).collect();
        let open = listed.get(open).and_then(|name| pages.iter().position(|p| p.name == *name)).unwrap_or(0);
        let mut sheet = settle_with_layout(pages, layouts, &self.cx, lost);
        for (i, (charts, old_colors)) in extras.into_iter().enumerate() {
            sheet.adopt_charts(i, charts);
            sheet.remember_colors(i, old_colors);
        }
        sheet.open(open);
        let ids = self.book.child("sheets").iter().flat_map(|s| s.all("sheet")).filter_map(|s| s.attr_as("sheetId")).max();
        sheet.reserve(ids.unwrap_or(0));
        Ok(sheet)
    }
}

/// Лист, каким он записан в файле.
struct Raw {
    id: PageId,
    name: String,
    widths: [f32; COLS],
    cells: BTreeMap<Pos, Cell>,
}

/// Программа, которая сохранила файл последней: путь части, её XML и название.
fn saved_by(pkg: &mut Package) -> Result<Option<(String, String, String)>, String> {
    let Some(rel) = pkg.rels("")?.into_iter().find(|r| r.kind == "extended-properties") else { return Ok(None) };
    let Some(xml) = pkg.text(&rel.target)? else { return Ok(None) };
    let app = ooxml::parse(&xml)?.child("Application").map(Node::text).unwrap_or_default();
    Ok(Some((rel.target, xml, app)))
}

type Cells = BTreeMap<Pos, Cell>;

fn read_sheet(pkg: &mut Package, path: &str, cx: &Context, lost: &mut Losses, page: &mut Page) -> Result<(Cells, Node), String> {
    let xml = pkg.text(path)?.ok_or(tr!("A sheet is missing from the file."))?;
    let mut outside = 0;
    // Лист Excel бывает в миллион строк, поэтому лишнее отбрасывается ещё при разборе.
    let root = ooxml::parse_skipping(&xml, &mut |n, skipped| {
        if skipped {
            outside += usize::from(n.name == "v" || n.name == "is");
            return false;
        }
        match n.name.as_str() {
            "row" => n.attr_as::<usize>("r").is_some_and(|r| r > ROWS),
            "c" => n.attr("r").and_then(address).is_some_and(|p| !on_sheet(p)),
            _ => false,
        }
    })?;
    drop(xml);
    lost.add(OUTSIDE.0, OUTSIDE.1, outside);
    page.layout = layout::read(&root);
    let mut cells = read_cells(&root, cx, page);
    read_rules(&root, &cx.styles, &mut cells, lost);

    let mut hidden = 0;
    for c in root.child("cols").iter().flat_map(|c| c.all("col")) {
        let (Some(min), Some(max)) = (c.attr_as::<usize>("min"), c.attr_as::<usize>("max")) else { continue };
        if is_on(c, "hidden") {
            hidden += usize::from(min <= COLS);
            continue;
        }
        let Some(width) = c.attr_as::<f32>("width").filter(|w| w.is_finite()) else { continue };
        for col in min.max(1)..=max.min(COLS) {
            page.widths[col - 1] = (width * DIGIT).round().clamp(MIN_COL, 255.0 * DIGIT);
        }
    }
    lost.add("hidden row or column is now visible.", "hidden rows or columns are now visible.", hidden);

    let count = |group: &str| root.child(group).map_or(0, |g| g.nodes().count());
    lost.add("link became plain text.", "links became plain text.", count("hyperlinks"));
    lost.add("input rule was left out.", "input rules were left out.", count("dataValidations"));
    for r in pkg.rels(path)? {
        let n = match r.kind.as_str() {
            "comments" => pkg.part(&r.target)?.and_then(|c| Some(c.child("commentList")?.nodes().count())).unwrap_or(0),
            _ => 0,
        };
        lost.add("comment was left out.", "comments were left out.", n);
    }
    Ok((cells, root))
}

fn is_on(n: &Node, attr: &str) -> bool {
    matches!(n.attr(attr), Some("1" | "true"))
}

fn read_cells(root: &Node, cx: &Context, page: &mut Page) -> Cells {
    let mut cells = BTreeMap::new();
    // Общая формула записана целиком только в первой ячейке, остальные ссылаются на неё номером.
    let mut shared: HashMap<&str, (Pos, String)> = HashMap::new();
    let mut row = 0;
    for r in root.child("sheetData").iter().flat_map(|d| d.all("row")) {
        // Номера строк и ячеек необязательны: без них содержимое идёт подряд.
        row = r.attr_as::<usize>("r").unwrap_or(row + 1);
        if (1..=ROWS).contains(&row) {
            layout::read_row(&mut page.layout, row - 1, r);
        }
        let mut col = 0;
        for c in r.all("c") {
            let p = c.attr("r").and_then(address).unwrap_or(Pos::new(row.saturating_sub(1), col));
            col = p.col + 1;
            if !on_sheet(p) {
                continue;
            }
            let v = c.child("v").map(Node::text);
            let number = |v: &str| v.trim().parse::<f64>().ok().filter(|n| n.is_finite());
            let saved = match (c.attr("t"), v) {
                (Some("inlineStr"), _) => Saved::Text(c.child("is").map(string).unwrap_or_default()),
                (_, None) => Saved::Nothing,
                (Some("s"), Some(v)) => {
                    Saved::Text(v.trim().parse::<usize>().ok().and_then(|i| cx.strings.get(i).cloned()).unwrap_or_default())
                }
                (Some("b"), Some(v)) => Saved::Bool(v.trim() == "1" || v.trim() == "true"),
                (Some("e"), Some(v)) => Saved::Err(v),
                (Some("d"), Some(v)) => format::moment_in(&v).map_or_else(|| Saved::Text(v), Saved::Num),
                (Some("str"), Some(v)) => Saved::Text(unescape(&v)),
                // openpyxl пишет у формулы пустое значение: это не пустой текст, а «не посчитано».
                (_, Some(v)) if v.trim().is_empty() => Saved::Nothing,
                (_, Some(v)) => number(&v).map_or_else(|| Saved::Text(v), Saved::Num),
            };
            let formula = c.child("f").and_then(|f| {
                let src = crate::calc::unprefixed(&f.text());
                let id = f.attr("si").filter(|_| f.attr("t") == Some("shared"));
                match (id, src.is_empty()) {
                    (Some(id), true) => {
                        let (from, src) = shared.get(id)?;
                        Some(shift(src, p.row as isize - from.row as isize, p.col as isize - from.col as isize))
                    }
                    (Some(id), false) => {
                        let src = whole_columns(&src);
                        shared.insert(id, (p, src.clone()));
                        Some(src)
                    }
                    (None, true) => None,
                    (None, false) => Some(whole_columns(src.trim_start_matches('='))),
                }
            });
            let id = c.attr_as::<usize>("s");
            if let Some(old) = id.and_then(|i| cx.styles.old_colors.get(&i)) {
                page.old_colors.insert(p, old.clone());
            }
            let (style, kind) = id.and_then(|i| cx.styles.cells.get(i)).copied().unwrap_or_default();
            if formula.is_some() || saved != Saved::Nothing || style != Style::default() {
                cells.insert(p, Cell { style, kind, formula, saved });
            }
        }
    }
    cells
}

/// Правила «меньше нуля» и «больше единицы» с красным текстом совпадают с нашими пометками.
fn read_rules(root: &Node, styles: &Styles, cells: &mut BTreeMap<Pos, Cell>, lost: &mut Losses) {
    let mut other = 0;
    for cf in root.all("conditionalFormatting") {
        for rule in cf.all("cfRule") {
            let color = rule.attr_as::<usize>("dxfId").and_then(|i| *styles.rules.get(i)?);
            let red = color.is_some_and(|c| c >> 16 > 0x90 && c >> 8 & 0xFF < 0x60 && c & 0xFF < 0x60);
            let bound = rule.child("formula").map(Node::text);
            let alert = match (rule.attr("operator"), bound.as_deref().map(str::trim)) {
                (Some("lessThan"), Some("0")) => Alert::Negative,
                (Some("greaterThan"), Some("1")) => Alert::OverOne,
                _ => {
                    other += 1;
                    continue;
                }
            };
            if !red {
                other += 1;
                continue;
            }
            for p in areas(cf.attr("sqref").unwrap_or("")).flat_map(Range::cells) {
                let blank = || Cell {
                    style: Style::default(),
                    kind: Kind::default(),
                    formula: None,
                    saved: Saved::Nothing,
                };
                cells.entry(p).or_insert_with(blank).style.alert = Some(alert);
            }
        }
    }
    lost.add("conditional formatting rule was left out.", "conditional formatting rules were left out.", other);
}

/// Ввод и формат для значения без формулы. `None` вместо ввода у пустой ячейки.
fn constant(c: &Cell, since_1904: bool) -> (String, Format) {
    let format = c.style.format;
    match &c.saved {
        Saved::Nothing => (String::new(), format),
        Saved::Num(n) => match c.kind {
            Kind::Time { elapsed: true, .. } => (format::literal(&clock(*n, false, true)), Format::General),
            _ if format.has_date() => (format::exact(from_serial(*n, since_1904), format), format),
            _ => (format::exact(*n, format), format),
        },
        Saved::Text(t) if t.trim().is_empty() => (String::new(), format),
        Saved::Err(t) if CalcError::parse(t).is_some() => (t.clone(), format),
        Saved::Text(t) | Saved::Err(t) => (format::literal(t), format),
        Saved::Bool(b) => (if *b { "TRUE" } else { "FALSE" }.into(), format),
    }
}

/// Собирает книгу и сверяет формулы со значениями из файла.
fn settle(pages: Vec<Raw>, cx: &Context, lost: &mut Losses) -> Sheet {
    settle_with_layout(pages, Vec::new(), cx, lost)
}

fn settle_with_layout(pages: Vec<Raw>, layouts: Vec<Layout>, cx: &Context, lost: &mut Losses) -> Sheet {
    type At = (usize, Pos);
    let mut amounts = 0;
    let mut times = 0;
    let mut unknown = 0;
    let mut valued = 0;
    let names: HashMap<String, usize> = pages.iter().enumerate().map(|(i, p)| (p.name.to_lowercase(), i)).collect();
    let mut kept: HashMap<At, Expr> = HashMap::new();
    let mut ready: Vec<BTreeMap<Pos, (String, Style)>> = vec![BTreeMap::new(); pages.len()];
    for (i, page) in pages.iter().enumerate() {
        for (p, c) in &page.cells {
            let has_value = !matches!(c.saved, Saved::Nothing | Saved::Err(_));
            let time = matches!(c.kind, Kind::Time { elapsed: true, .. });
            amounts += usize::from(c.kind == Kind::OtherCurrency && has_value);
            times += usize::from(time && matches!(c.saved, Saved::Num(n) if n.fract() != 0.0));
            if let Some(src) = &c.formula {
                let known = Expr::parse(src).ok().filter(Expr::supported).filter(Expr::arity_ok).filter(|e| {
                    // Скрытого листа здесь нет, и посчитать по нему нельзя.
                    let mut refs = Vec::new();
                    e.refs(&mut refs);
                    refs.iter().all(|(name, _)| name.is_none_or(|n| names.contains_key(&n.to_lowercase())))
                });
                // Ноль или пустота в файле, который просит пересчёта, ничего не значат.
                let blank = c.saved == Saved::Num(0.0) || c.saved == Saved::Text(String::new());
                let usable = has_value && !(cx.stale && blank);
                if (known.is_some() && !(time && usable)) || !usable {
                    unknown += usize::from(known.is_none());
                    ready[i].insert(*p, (format!("={src}"), c.style));
                    kept.extend(known.map(|e| ((i, *p), e)));
                    continue;
                }
                valued += 1;
            }
            let (input, format) = constant(c, cx.since_1904);
            ready[i].insert(*p, (input, Style { format, ..c.style }));
        }
    }
    let build = |ready: &[BTreeMap<Pos, (String, Style)>]| {
        let pages = pages.iter().zip(ready).enumerate().map(|(i, (raw, cells))| {
            let mut page = Page::new(raw.id, raw.name.clone());
            page.widths = raw.widths;
            page.layout = layouts.get(i).cloned().unwrap_or_default();
            page.fill(cells.iter().map(|(p, (input, st))| (*p, input.clone(), *st)));
            page
        });
        Sheet::from_pages(pages.collect())
    };
    let mut sheet = build(&ready);
    #[cfg(test)]
    comparison::record(&pages, &sheet, &kept, cx);
    // Ошибка в одной формуле портит все зависимые, поэтому сначала заменяются только те, чьи
    // собственные исходные значения верны, и книга пересчитывается.
    for round in 0.. {
        if cx.stale {
            break;
        }
        let wrong: Vec<At> =
            kept.keys().copied().filter(|(i, p)| !agrees(&sheet.pages()[*i], *p, &pages[*i].cells[p], cx)).collect();
        if wrong.is_empty() {
            break;
        }
        let maps: Vec<Marked> = (0..pages.len())
            .map(|i| Marked::new(&wrong.iter().filter(|(at, _)| *at == i).map(|(_, p)| *p).collect::<Vec<_>>()))
            .collect();
        let roots: Vec<At> = wrong
            .iter()
            .copied()
            .filter(|at| {
                let mut refs = Vec::new();
                kept[at].refs(&mut refs);
                let page = |name: Option<&str>| name.map_or(at.0, |n| names[&n.to_lowercase()]);
                !refs.iter().any(|(name, r)| maps[page(*name)].any(*r))
            })
            .collect();
        for at in if roots.is_empty() || round > 20 { wrong } else { roots } {
            kept.remove(&at);
            valued += 1;
            let cell = &pages[at.0].cells[&at.1];
            let (input, format) = constant(cell, cx.since_1904);
            ready[at.0].insert(at.1, (input, Style { format, ..cell.style }));
        }
        sheet = build(&ready);
    }
    lost.add("formula was replaced with its value.", "formulas were replaced with their values.", valued);
    lost.add(
        "formula uses something Leko can’t calculate.",
        "formulas use something Leko can’t calculate.",
        unknown,
    );
    lost.add("amount lost its currency symbol.", "amounts lost their currency symbol.", amounts);
    lost.add("time became text.", "times became text.", times);
    sheet
}

/// Совпадает ли посчитанное с сохранённым. Без сохранённого значения сверять не с чем.
fn agrees(page: &Page, p: Pos, c: &Cell, cx: &Context) -> bool {
    // Вчерашний кеш не проверяет сегодняшний результат, включая формулы на других листах.
    if page.volatile.contains(&p) {
        return true;
    }
    match (page.value(p), &c.saved) {
        (_, Saved::Nothing | Saved::Err(_)) => true,
        (Value::Num(a), Saved::Num(b)) => {
            let b = if c.style.format.has_date() { from_serial(*b, cx.since_1904) } else { *b };
            (a - b).abs() <= 1e-9 * b.abs().max(1.0)
        }
        (Value::Empty, Saved::Num(n)) => *n == 0.0,
        (Value::Empty, Saved::Text(t)) => t.is_empty(),
        (Value::Text(a), Saved::Text(b)) => a == *b,
        (Value::Bool(a), Saved::Bool(b)) => a == *b,
        _ => false,
    }
}

/// Отмеченные ячейки с быстрым ответом, есть ли они в прямоугольнике (суммы от угла листа).
struct Marked {
    sums: Vec<u32>,
    /// Размер отмеченной области вместе с нулевым краем: дальше отметок нет.
    rows: usize,
    cols: usize,
}

impl Marked {
    fn new(cells: &[Pos]) -> Self {
        let far = cells.iter().fold((0, 0), |(r, c), p| (r.max(p.row + 2), c.max(p.col + 2)));
        let (rows, cols) = (far.0.max(1), far.1.max(1));
        let mut v = vec![0; rows * cols];
        for p in cells {
            v[(p.row + 1) * cols + p.col + 1] = 1;
        }
        for i in cols..v.len() {
            if i % cols != 0 {
                v[i] = v[i] + v[i - 1] + v[i - cols] - v[i - cols - 1];
            }
        }
        Self { sums: v, rows, cols }
    }

    fn any(&self, r: Range) -> bool {
        let at = |row: usize, col: usize| self.sums[row.min(self.rows - 1) * self.cols + col.min(self.cols - 1)];
        at(r.hi.row + 1, r.hi.col + 1) + at(r.lo.row, r.lo.col) > at(r.lo.row, r.hi.col + 1) + at(r.hi.row + 1, r.lo.col)
    }
}

// ── Запись ──────────────────────────────────────────────────────────────────────────────────────

/// Имена листов в файле. По ним формула узнаёт, на какой лист она смотрит.
struct Names(HashMap<String, String>);

impl Names {
    /// Пары «имя листа здесь, имя в файле».
    fn new(pairs: impl IntoIterator<Item = (String, String)>) -> Self {
        Self(pairs.into_iter().map(|(here, there)| (here.to_lowercase(), there)).collect())
    }

    fn of(sheet: &Sheet) -> Self {
        Self::new(sheet.pages().iter().map(|p| (p.name.clone(), p.name.clone())))
    }

    /// Ссылка на лист, которого нет, в файле становится ошибкой: иначе Excel сочтёт файл испорченным.
    fn refs(&self, src: &str) -> String {
        map_sheets(src, |name| Some(self.0.get(&name.to_lowercase()).map_or("#REF!".into(), |n| sheet_ref(n) + "!")))
    }
}

/// Формула в виде, который понимает Excel. `None`, если такую формулу он не примет.
fn foreign_formula(src: &str, names: &Names) -> Option<String> {
    if !Expr::parse(src).ok()?.arity_ok() {
        return None;
    }
    let src = names.refs(src);
    let mut out = String::with_capacity(src.len());
    // По открытым скобкам: `ROUND` ли это и сколько в ней запятых. У Excel второй аргумент обязателен.
    let mut open: Vec<(bool, usize)> = Vec::new();
    let mut array = false;
    let mut rest = src.as_str();
    while let Some(c) = rest.chars().next() {
        // Строки и имена листов остаются как есть.
        let fixed = match c {
            '"' => rest[1..].find('"').map_or(rest.len(), |i| i + 2),
            _ if out.ends_with(|c: char| c.is_alphanumeric() || c == '_') => 0,
            _ => sheet_prefix(rest).map_or(0, |(_, len)| len),
        };
        if fixed > 0 {
            out += &rest[..fixed];
            rest = &rest[fixed..];
            continue;
        }
        rest = &rest[c.len_utf8()..];
        match c {
            '(' => {
                let word = out.trim_end().rsplit(|c: char| !c.is_ascii_alphanumeric()).next();
                open.push((word == Some("ROUND"), 0));
            }
            ')' if open.pop() == Some((true, 0)) => out += ",0",
            '{' | '}' => array = c == '{',
            ',' | ';' if !array => {
                if let Some(top) = open.last_mut() {
                    top.1 += 1;
                }
                out.push(',');
                continue;
            }
            _ => {}
        }
        out.push(c.to_ascii_uppercase());
    }
    Some(out)
}

/// Обратное к [`unescape`]: текст, похожий на код символа, не должен превратиться в символ.
fn escape(s: &str) -> String {
    let looks = |i: usize| unescape(&s[i..]).len() != s[i..].len();
    let text = if s.contains("_x") && looks(0) { s.replace("_x", "_x005F_x") } else { s.to_owned() };
    // XML нормализует возврат каретки, а Excel хранит его как код символа.
    if text.contains('\r') { text.replace('\r', "_x000D_") } else { text }
}

fn number_format(f: Format) -> (u32, Option<String>) {
    const CUSTOM: [&str; 5] = ["0.0%", "0.000%", "0.0000%", "0.00000%", "0.000000%"];
    match f {
        Format::General => (0, None),
        Format::Number => (4, None),
        Format::Currency(Currency::Usd) => (164, Some(Currency::Usd.code())),
        Format::Currency(c) => (171 + c as u32, Some(c.code())),
        Format::Percent(0) => (9, None),
        Format::Percent(2) => (10, None),
        Format::Percent(1) => (165, Some(CUSTOM[0].into())),
        Format::Percent(d) => {
            let i = usize::from(d.clamp(3, 6)) - 2;
            (165 + i as u32, Some(CUSTOM[i].into()))
        }
        Format::Time => (21, None),
        Format::DateTime => (22, None),
        Format::Date => (170, Some("mmm d, yyyy".into())),
    }
}

/// Номера одинаковых элементов таблицы стилей: каждый записывается один раз.
struct Table<T>(Vec<T>);

impl<T: PartialEq> Table<T> {
    fn id(&mut self, v: T) -> usize {
        self.0.iter().position(|x| *x == v).unwrap_or_else(|| {
            self.0.push(v);
            self.0.len() - 1
        })
    }
}

fn style_sheet(styles: &[Style]) -> String {
    let mut fonts = Table(vec![(false, false, None)]);
    let mut fills = Table(vec![None]);
    let mut borders = Table(vec![Borders::default()]);
    let mut numbers: Table<(u32, String)> = Table(Vec::new());
    let mut xfs = String::new();
    for st in styles {
        let font = fonts.id((st.bold, st.italic, st.color));
        // Номер 1 занят узором `gray125`, который Excel требует держать на этом месте.
        let fill = match fills.id(st.fill) {
            0 => 0,
            i => i + 1,
        };
        let (number, code) = number_format(st.format);
        if let Some(code) = code {
            numbers.id((number, code));
        }
        let border = borders.id(st.borders);
        let _ = write!(
            xfs,
            r#"<xf numFmtId="{number}" fontId="{font}" fillId="{fill}" borderId="{border}" xfId="0" applyNumberFormat="1" applyFont="1" applyFill="1" applyBorder="1""#
        );
        let attrs = alignment(Style::default(), *st);
        if attrs.is_empty() {
            xfs += "/>";
        } else {
            let a = ooxml::retag("<alignment/>", &attrs);
            let _ = write!(xfs, r#" applyAlignment="1">{a}</xf>"#);
        }
    }
    let borders_xml: String = borders.0.iter().copied().map(border_xml).collect();
    let numbers_xml: String = numbers
        .0
        .iter()
        .map(|(id, code)| format!(r#"<numFmt numFmtId="{id}" formatCode="{}"/>"#, esc(code)))
        .collect();
    let numbers_xml = match numbers.0.len() {
        0 => String::new(),
        n => format!(r#"<numFmts count="{n}">{numbers_xml}</numFmts>"#),
    };
    let fonts_xml: String = fonts
        .0
        .iter()
        .map(|(bold, italic, color)| {
            let b = if *bold { "<b/>" } else { "" };
            let i = if *italic { "<i/>" } else { "" };
            let c = color.map_or(r#"<color theme="1"/>"#.into(), |c| format!(r#"<color rgb="FF{c:06X}"/>"#));
            format!(r#"<font>{b}{i}<sz val="10"/>{c}<name val="Arial"/><family val="2"/></font>"#)
        })
        .collect();
    let fills_xml: String = fills
        .0
        .iter()
        .flatten()
        .map(|c| {
            format!(r#"<fill><patternFill patternType="solid"><fgColor rgb="FF{c:06X}"/><bgColor indexed="64"/></patternFill></fill>"#)
        })
        .collect();
    format!(
        concat!(
            r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">{}"#,
            r#"<fonts count="{}">{}</fonts>"#,
            r#"<fills count="{}"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill>{}</fills>"#,
            r#"<borders count="{}">{}</borders>"#,
            r#"<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>"#,
            r#"<cellXfs count="{}">{}</cellXfs>"#,
            r#"<cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles>"#,
            r#"<dxfs count="1"><dxf><font><color rgb="FFC9342B"/></font></dxf></dxfs></styleSheet>"#,
        ),
        numbers_xml,
        fonts.0.len(),
        fonts_xml,
        fills.0.len() + 1,
        fills_xml,
        borders.0.len(),
        borders_xml,
        styles.len(),
        xfs,
    )
}

/// Атрибут типа и содержимое ячейки.
fn content(p: Pos, value: &Value, input: &str, format: Format, since_1904: bool, names: &Names) -> (&'static str, String) {
    let text = |t: &str| {
        // Схема этого атрибута у ячеек не знает, но Excel сам пишет его там, где без него пропали бы пробелы.
        let space = if t.trim() == t { "" } else { r#" xml:space="preserve""# };
        ("inlineStr", format!("<is><t{space}>{}</t></is>", esc(&escape(t))))
    };
    let source = input.strip_prefix('=');
    let formula = source.and_then(|s| foreign_formula(s, names));
    if source.is_some() && formula.is_none() {
        // Excel отказался бы открывать файл с такой формулой.
        return text(input);
    }
    match (value, formula) {
        (Value::Text(t), None) => text(t),
        (Value::Num(n), None) if format.has_date() && *n < 1.0 => text(&format::date(*n).unwrap_or_default()),
        (v, f) => {
            let f = f.map_or(String::new(), |f| {
                let array = Expr::parse(&f).is_ok_and(|e| e.needs_array());
                let attrs = if array { format!(r#" t="array" ref="{p}""#) } else { String::new() };
                format!("<f{attrs}>{}</f>", esc(&crate::calc::prefixed(&f)))
            });
            let (kind, v) = result(v, format, since_1904);
            (kind, f + &v)
        }
    }
}

/// Значение, посчитанное формулой или введённое числом.
fn result(value: &Value, format: Format, since_1904: bool) -> (&'static str, String) {
    match value {
        Value::Num(n) if format.has_date() => {
            let n = if since_1904 { *n - 1462.0 } else { *n };
            ("", if n >= 0.0 { format!("<v>{n}</v>") } else { String::new() })
        }
        Value::Num(n) => ("", format!("<v>{n}</v>")),
        Value::Bool(b) => ("b", format!("<v>{}</v>", u8::from(*b))),
        Value::Text(t) => ("str", format!("<v>{}</v>", esc(&escape(t)))),
        // Этих двух ошибок в Excel нет: значение он посчитает сам.
        Value::Empty | Value::Err(CalcError::Syntax | CalcError::Cycle) => ("", String::new()),
        Value::Err(e) => ("e", format!("<v>{e}</v>")),
    }
}

fn cell_xml(p: Pos, style: usize, kind: &str, inside: &str) -> String {
    let kind = if kind.is_empty() { String::new() } else { format!(r#" t="{kind}""#) };
    if inside.is_empty() {
        format!(r#"<c r="{p}" s="{style}"/>"#)
    } else {
        format!(r#"<c r="{p}" s="{style}"{kind}>{inside}</c>"#)
    }
}

/// Имя листа: без запрещённых знаков, не длиннее 31.
fn sheet_name(title: &str) -> String {
    let clean: String = title.chars().map(|c| if "[]:*?/\\".contains(c) || c.is_control() { ' ' } else { c }).collect();
    // Длину Excel считает в единицах UTF-16.
    let mut units = 0;
    let short: String = clean
        .trim()
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= 31
        })
        .collect();
    let name = short.trim_matches(|c: char| c == '\'' || c == ' ');
    if name.is_empty() || name.eq_ignore_ascii_case("history") { "Sheet1".into() } else { name.into() }
}

/// Имена листов, которые примет Excel: разные и без запрещённых знаков.
fn file_names(sheet: &Sheet) -> Vec<String> {
    unique(sheet.pages().iter().map(|p| p.name.as_str()))
}

fn unique<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    // Длинное имя листа Numbers может занять все 31 знак у каждой из его таблиц.
    // Продолжаем нумерацию с последнего варианта, сохраняя прежние имена для формул.
    let mut used = std::collections::HashSet::new();
    let mut next = HashMap::new();
    names.map(|source| {
        let name = sheet_name(source);
        if used.insert(name.to_lowercase()) {
            return name;
        }
        let n = next.entry(name.clone()).or_insert(2usize);
        loop {
            let tail = format!(" {n}");
            *n += 1;
            let head: String = name.chars().take(31 - tail.len()).collect();
            let candidate = head + &tail;
            if used.insert(candidate.to_lowercase()) {
                break candidate;
            }
        }
    }).collect()
}

const NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

/// Ячейки, столбцы и правила одного листа. Стили складываются в общую таблицу.
fn page_xml(page: &Page, names: &Names, styles: &mut Table<Style>) -> String {
    let mut rows = String::new();
    let mut alerts: [Vec<Pos>; 2] = Default::default();
    let mut cells = page.cells().peekable();
    let lines: std::collections::BTreeSet<_> = layout::rows(&page.layout).chain(page.cells().map(|(p, ..)| p.row)).collect();
    for row in lines {
        rows += &layout::new_row(&page.layout, row);
        while let Some((p, input, st)) = cells.next_if(|(p, ..)| p.row == row) {
            // Пометки уходят в условное форматирование, в стиле ячейки их нет.
            let id = styles.id(Style { alert: None, ..st });
            match st.alert {
                Some(Alert::Negative) => alerts[0].push(p),
                Some(Alert::OverOne) => alerts[1].push(p),
                None => {}
            }
            if !input.is_empty() || id != 0 {
                let (kind, inside) = content(p, &page.value(p), input, st.format, false, names);
                rows += &cell_xml(p, id, kind, &inside);
            }
        }
        rows += "</row>";
    }
    let cols: String = page
        .widths
        .iter()
        .enumerate()
        .map(|(i, w)| format!(r#"<col min="{0}" max="{0}" width="{1}" customWidth="1"/>"#, i + 1, w / DIGIT))
        .collect();
    let rules: String = [("lessThan", "0"), ("greaterThan", "1")]
        .iter()
        .zip(&alerts)
        .enumerate()
        .filter(|(_, (_, cells))| !cells.is_empty())
        .map(|(i, ((op, bound), cells))| {
            format!(
                r#"<conditionalFormatting sqref="{}"><cfRule type="cellIs" dxfId="0" priority="{}" operator="{op}"><formula>{bound}</formula></cfRule></conditionalFormatting>"#,
                columns(cells),
                i + 1
            )
        })
        .collect();
    let views = layout::views(page.layout.frozen);
    let merges = layout::merges(&page.layout.merges);
    format!(r#"<worksheet xmlns="{NS}">{views}<sheetFormatPr defaultRowHeight="15"/><cols>{cols}</cols><sheetData>{rows}</sheetData>{merges}{rules}</worksheet>"#)
}

pub fn write(book: &Book) -> Result<Vec<u8>, String> {
    let sheet = &book.sheet;
    let given = file_names(sheet);
    let names = Names::new(sheet.pages().iter().zip(&given).map(|(p, n)| (p.name.clone(), n.clone())));
    let mut styles = Table(vec![Style::default()]);
    let mut pages: Vec<String> = sheet.pages().iter().map(|p| page_xml(p, &names, &mut styles)).collect();
    let mut drawings = Vec::new();
    let mut next = 0;
    for (i, page) in sheet.pages().iter().enumerate().filter(|(_, p)| !p.charts.is_empty()) {
        let made = drawing::write(page, i + 1, sheet, &names, &mut next)?;
        if !made.is_empty() {
            pages[i] = pages[i].replace("</worksheet>", &format!(r#"<drawing xmlns:r="{RELS}" r:id="rId1"/></worksheet>"#));
            drawings.extend(made);
        }
    }
    let kind = |s: &str| format!("application/vnd.openxmlformats-officedocument.spreadsheetml.{s}+xml");
    let (book_kind, sheet_kind, style_kind) = (kind("sheet.main"), kind("worksheet"), kind("styles"));
    let list: String = given
        .iter()
        .enumerate()
        .map(|(i, name)| format!(r#"<sheet name="{}" sheetId="{}" r:id="rId{}"/>"#, esc(name), sheet.pages()[i].id, i + 1))
        .collect();
    let workbook = format!(
        r#"<workbook xmlns="{NS}" xmlns:r="{RELS}"><bookViews><workbookView activeTab="{}"/></bookViews><sheets>{list}</sheets><calcPr calcId="191029" fullCalcOnLoad="1"/></workbook>"#,
        sheet.here()
    );
    let paths: Vec<String> = (1..=pages.len()).map(|n| format!("xl/worksheets/sheet{n}.xml")).collect();
    let mut parts = vec![Part { path: "xl/workbook.xml", content_type: &book_kind, xml: workbook }];
    parts.extend(paths.iter().zip(pages).map(|(path, xml)| Part { path, content_type: &sheet_kind, xml }));
    parts.push(Part { path: "xl/styles.xml", content_type: &style_kind, xml: style_sheet(&styles.0) });
    let mut rels: String = (1..=paths.len())
        .map(|n| format!(r#"<Relationship Id="rId{n}" Type="{RELS}/worksheet" Target="worksheets/sheet{n}.xml"/>"#))
        .collect();
    let _ = write!(rels, r#"<Relationship Id="rId{}" Type="{RELS}/styles" Target="styles.xml"/>"#, paths.len() + 1);
    parts.extend(drawings.iter_mut().map(|(path, kind, xml)| Part { path, content_type: kind, xml: std::mem::take(xml) }));
    ooxml::build(&parts, &rels)
}

/// Ячейки списком диапазонов, соседние в столбце вместе: `D2:D9 E4`.
fn columns(cells: &[Pos]) -> String {
    let mut cells = cells.to_vec();
    cells.sort_by_key(|p| (p.col, p.row));
    let mut runs: Vec<Range> = Vec::new();
    for p in cells {
        match runs.last_mut() {
            Some(r) if r.lo.col == p.col && r.hi.row + 1 == p.row => r.hi = p,
            _ => runs.push(Range::new(p, p)),
        }
    }
    runs.iter().map(ToString::to_string).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
#[path = "xlsx_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "comparison.rs"]
mod comparison;
