//! Лист: ячейки, их оформление, пересчёт и отмена.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use shelf::tr;

use crate::calc::{At, Board, Moment};
use crate::charts::Chart;
use crate::format::{self, Format};
use crate::formula::{COLS, CalcError, Expr, Pos, ROWS, Range, Value, rename_sheet, shift};
use crate::layout::Layout;
use crate::lines::{Axis, FRESH, Lines, Op, reline};

const UNDO_LIMIT: usize = 100;
/// Ширина нового столбца.
pub const WIDTH: f32 = 104.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VAlign {
    Top,
    Middle,
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Thin,
    Medium,
    Thick,
    Dashed,
    Dotted,
    Double,
}

/// Граница с одной стороны ячейки.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line {
    pub kind: LineKind,
    /// `None` это обычный чёрный.
    pub color: Option<u32>,
}

/// Границы: сверху, справа, снизу и слева.
pub type Borders = [Option<Line>; 4];
pub const TOP: usize = 0;
pub const RIGHT: usize = 1;
pub const BOTTOM: usize = 2;
pub const LEFT: usize = 3;

/// Условное оформление: когда значение красится красным.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alert {
    Negative,
    OverOne,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Style {
    pub format: Format,
    pub bold: bool,
    pub italic: bool,
    /// Цвет текста и заливка в виде `0xRRGGBB`.
    pub color: Option<u32>,
    pub fill: Option<u32>,
    /// Для полупрозрачной заливки над переменным фоном Numbers.
    pub fill_alpha: Option<u8>,
    pub align: Option<HAlign>,
    pub valign: Option<VAlign>,
    /// Переносить текст на новые строки.
    pub wrap: bool,
    pub borders: Borders,
    pub alert: Option<Alert>,
}

#[derive(Clone, Debug, Default)]
struct Cell {
    input: String,
    style: Style,
    content: Content,
}

#[derive(Clone, Debug, Default)]
enum Content {
    #[default]
    Empty,
    Const(Value),
    Formula(Rc<Expr>),
    Broken(CalcError),
}

/// Содержимое ячейки без привычек записи: «$2,400» и «2400» это одно и то же число.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Entry {
    #[default]
    Empty,
    Const(Value),
    Formula(String),
}

impl Entry {
    /// Ввод, который даёт ровно это содержимое.
    pub fn input(&self, f: Format) -> String {
        match self {
            Self::Empty => String::new(),
            Self::Const(Value::Num(n)) => format::exact(*n, f),
            Self::Const(Value::Text(t)) => format::literal(t),
            Self::Const(v) => format::display(v, f),
            Self::Formula(s) => s.clone(),
        }
    }
}

/// Каким ячейку показывает Google. Верно, пока с тех пор не изменилось ничего, от чего она зависит.
#[derive(Clone, Debug, PartialEq)]
pub struct Given {
    pub entry: Entry,
    pub format: Format,
    pub value: Value,
    pub text: String,
}

/// Правка ячейки со стороны. `None` оставляет как есть.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Patch {
    pub input: Option<String>,
    pub format: Option<Format>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub color: Option<Option<u32>>,
    pub fill: Option<Option<u32>>,
    pub align: Option<Option<HAlign>>,
    pub valign: Option<Option<VAlign>>,
    pub wrap: Option<bool>,
    pub borders: [Option<Option<Line>>; 4],
}

impl Patch {
    fn apply(&self, cell: &mut Cell) {
        if let Some(input) = &self.input {
            let style = cell.style;
            cell.write(input.clone());
            cell.style = style;
        }
        let st = &mut cell.style;
        st.format = self.format.unwrap_or(st.format);
        st.bold = self.bold.unwrap_or(st.bold);
        st.italic = self.italic.unwrap_or(st.italic);
        st.color = self.color.unwrap_or(st.color);
        if let Some(fill) = self.fill {
            st.fill = fill;
            st.fill_alpha = None;
        }
        st.align = self.align.unwrap_or(st.align);
        st.valign = self.valign.unwrap_or(st.valign);
        st.wrap = self.wrap.unwrap_or(st.wrap);
        for (now, new) in st.borders.iter_mut().zip(self.borders) {
            *now = new.unwrap_or(*now);
        }
    }
}

type Cells = BTreeMap<Pos, Cell>;

/// Номер листа. Не меняется, когда лист переименовали или передвинули; в файле Excel он тоже есть.
pub type PageId = u32;

/// Шаг отмены: какими были ячейки, которые он изменил. `None`, если ячейки не было.
/// Копия всего листа на каждый шаг не годится: на десяти тысячах строк это сотни мегабайт.
#[derive(Default)]
struct Step {
    cells: BTreeMap<(PageId, Pos), Option<Cell>>,
    /// Прежний состав листов, если шаг его менял.
    shape: Option<Shape>,
    /// Прежний вид листов, если шаг его менял.
    layouts: BTreeMap<PageId, Layout>,
    /// Листы целиком, если шаг вставлял или удалял строки: после этого места ячеек уже другие.
    pages: Vec<Page>,
    /// Прежние диаграммы листов, где шаг их менял.
    charts: BTreeMap<PageId, Vec<Chart>>,
}

impl Step {
    /// Добавляет шаг `next`, сделанный позже: отмена вернёт оба сразу.
    fn absorb(&mut self, next: Self) {
        let Self { cells, shape, layouts, charts, pages } = next;
        for mut page in pages {
            if self.pages.iter().any(|p| p.id == page.id) {
                continue;
            }
            // Копия снята перед `next`, а нужен лист до обоих шагов.
            let here: Vec<_> = self.cells.keys().filter(|(id, _)| *id == page.id).copied().collect();
            for at in here {
                match self.cells.remove(&at).flatten() {
                    Some(cell) => page.cells.insert(at.1, cell),
                    None => page.cells.remove(&at.1),
                };
            }
            if let Some(old) = self.layouts.remove(&page.id) {
                page.layout = old;
            }
            if let Some(charts) = self.charts.remove(&page.id) {
                page.charts = charts;
            }
            self.pages.push(page);
        }
        for (id, old) in charts {
            if !self.pages.iter().any(|p| p.id == id) {
                self.charts.entry(id).or_insert(old);
            }
        }
        for (at, old) in cells {
            // Прежнее содержимое знает самый ранний шаг.
            if !self.pages.iter().any(|p| p.id == at.0) {
                self.cells.entry(at).or_insert(old);
            }
        }
        for (id, old) in layouts {
            if !self.pages.iter().any(|p| p.id == id) {
                self.layouts.entry(id).or_insert(old);
            }
        }
        match (&mut self.shape, shape) {
            // Лист, который за это время и появился, и пропал, возвращать незачем.
            (Some(first), Some(next)) => {
                let known = |p: &Page| first.order.iter().any(|(id, _)| *id == p.id);
                first.gone.extend(next.gone.into_iter().filter(known));
            }
            (first, next) => *first = first.take().or(next),
        }
    }
}

/// Состав листов: порядок и имена, а также листы, которых сейчас в книге нет.
struct Shape {
    order: Vec<(PageId, String)>,
    gone: Vec<Page>,
    here: PageId,
}

/// То же ли в ячейке, что видел Google.
fn is_same(cell: Option<&Cell>, entry: Option<&Entry>) -> bool {
    match (cell.map(|c| (&c.content, &c.input)), entry.unwrap_or(&Entry::Empty)) {
        (None | Some((Content::Empty, _)), e) => *e == Entry::Empty,
        (Some((Content::Const(v), _)), Entry::Const(e)) => v == e,
        (Some((Content::Formula(_) | Content::Broken(_), input)), Entry::Formula(f)) => input == f,
        _ => false,
    }
}

impl Cell {
    fn write(&mut self, input: String) {
        self.content = match input.strip_prefix('=') {
            _ if input.trim().is_empty() => Content::Empty,
            Some(src) => match Expr::parse(src) {
                Ok(e) => {
                    if self.style.format == Format::General
                        && let Expr::Call(name, _) = &e
                    {
                        self.style.format = match name.as_str() {
                            "TODAY" | "DATE" | "EDATE" | "EOMONTH" | "WORKDAY" | "WORKDAY.INTL" => Format::Date,
                            "NOW" => Format::DateTime,
                            "TIME" => Format::Time,
                            _ => Format::General,
                        };
                    }
                    Content::Formula(Rc::new(e))
                }
                Err(e) => Content::Broken(e),
            },
            None => {
                let (value, format) = format::parse_input(&input);
                // Введённое «$5» или «10%» задаёт формат, только если его ещё не выбрали.
                if self.style.format == Format::General {
                    self.style.format = format;
                }
                Content::Const(value)
            }
        };
        self.input = input;
    }
}

/// Исходное место сетки в Numbers. Имена вкладок для формул могут быть
/// сокращены или пронумерованы, поэтому по ним нельзя восстанавливать лист.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NumbersTable {
    pub sheet_id: u64,
    pub sheet_name: String,
    pub table_id: u64,
    pub table_name: String,
}

/// Лист книги.
#[derive(Clone)]
pub struct Page {
    pub id: PageId,
    pub name: String,
    pub numbers: Option<NumbersTable>,
    /// Фон под прозрачными ячейками. У прежних копий Numbers этих данных нет.
    pub(crate) numbers_background: Option<u32>,
    pub(crate) paper: Option<Rc<crate::paper::Paper>>,
    pub widths: [f32; COLS],
    pub layout: Layout,
    /// Диаграммы поверх ячеек, нижняя первой.
    pub charts: Vec<Chart>,
    /// Только при чтении исходника: как те же цвета выглядели в прежней версии. В документ не записываются.
    pub(crate) old_colors: HashMap<Pos, Rc<Style>>,
    cells: Cells,
    values: HashMap<Pos, Value>,
    pub(crate) volatile: HashSet<Pos>,
    /// Что показывает Google, если лист связан с ним.
    given: HashMap<Pos, Given>,
    /// Номера строк и столбцов: сейчас и в файле, с которым связан документ. По разнице видно, что
    /// вставили и удалили.
    lines: [Lines; 2],
    file: [Lines; 2],
}

/// Книга: её листы, пересчёт и отмена. Правки идут в открытый лист, а формулы видят все.
pub struct Sheet {
    /// Никогда не пуст.
    pages: Vec<Page>,
    /// Место открытого листа.
    here: usize,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// Глубина отмены. В отличие от `undo.len()` не упирается в предел, когда старые шаги выпадают.
    depth: usize,
    /// Растёт с каждой правкой: по нему автосохранение узнаёт, что книга изменилась.
    revision: u64,
    /// Растёт с каждым пересчётом: свежие ответы Google правкой не считаются, а диаграммы меняют.
    counted: u64,
    /// Номера до этого заняты: в файле бывают листы, которых здесь не видно.
    taken: PageId,
}

impl Default for Sheet {
    fn default() -> Self {
        Self::from_pages(vec![Page::new(1, first_name())])
    }
}

/// Имя первого листа новой книги.
pub fn first_name() -> String {
    tr!("Sheet{}", 1)
}

/// Сводка по выделению для плашки внизу окна.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Summary {
    pub sum: f64,
    pub average: f64,
    pub count: usize,
    pub format: Format,
}

impl Page {
    pub fn new(id: PageId, name: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            numbers: None,
            numbers_background: None,
            paper: None,
            widths: [WIDTH; COLS],
            charts: Vec::new(),
            old_colors: HashMap::new(),
            layout: Layout::default(),
            cells: Cells::new(),
            values: HashMap::new(),
            volatile: HashSet::new(),
            given: HashMap::new(),
            lines: Default::default(),
            file: Default::default(),
        }
    }

    /// Чем строки и столбцы листа отличаются от файла.
    pub fn ops(&self) -> Vec<Op> {
        let [rows, cols] = &self.file;
        let mut out = rows.ops(&self.lines[0], Axis::Rows);
        out.extend(cols.ops(&self.lines[1], Axis::Cols));
        out
    }

    pub fn lines(&self) -> (&[Lines; 2], &[Lines; 2]) {
        (&self.lines, &self.file)
    }

    pub fn set_lines(&mut self, lines: [Lines; 2], file: [Lines; 2]) {
        (self.lines, self.file) = (lines, file);
    }

    /// Сдвигает ячейки листа. Формулы переписываются, если смотрят на этот же лист.
    pub fn apply(&mut self, op: Op) {
        let most = Pos::new(ROWS - 1, COLS - 1);
        let name = self.name.to_lowercase();
        let to = |p: Pos| op.pos(p).filter(|p| p.row < ROWS && p.col < COLS);
        for (p, mut cell) in std::mem::take(&mut self.cells) {
            let Some(p) = to(p) else { continue };
            if cell.input.starts_with('=') {
                let new = reline(&cell.input, &name, true, op, most);
                if new != cell.input {
                    let style = cell.style;
                    cell.write(new);
                    cell.style = style;
                }
            }
            self.cells.insert(p, cell);
        }
        for (p, mut g) in std::mem::take(&mut self.given) {
            let Some(p) = to(p) else { continue };
            if let Entry::Formula(f) = &mut g.entry {
                *f = reline(f, &name, true, op, most);
            }
            self.given.insert(p, g);
        }
        self.layout.apply(op);
        for c in &mut self.charts {
            c.place = c.place.shifted(op);
            c.reline(&name, op);
        }
        if op.axis == Axis::Cols {
            let old = self.widths;
            self.widths = [WIDTH; COLS];
            for (i, w) in old.into_iter().enumerate() {
                if let Some(i) = op.moved(i).filter(|i| *i < COLS) {
                    self.widths[i] = w;
                }
            }
        }
    }

    pub fn input(&self, p: Pos) -> &str {
        self.cells.get(&p).map_or("", |c| &c.input)
    }

    pub fn style(&self, p: Pos) -> Style {
        self.cells.get(&p).map(|c| c.style).unwrap_or_default()
    }

    pub fn value(&self, p: Pos) -> Value {
        self.values.get(&p).cloned().unwrap_or_default()
    }

    pub fn display(&self, p: Pos) -> String {
        let Some(v) = self.values.get(&p) else { return String::new() };
        let format = self.style(p).format;
        match self.given.get(&p) {
            // У Google форматов больше, чем здесь: пока значение то же, показываем как у него.
            Some(g) if g.format == format && g.value == *v => g.text.clone(),
            _ => format::display(v, format),
        }
    }

    /// Выравнивание с учётом типа: числа вправо, логические значения и ошибки по центру.
    pub fn align(&self, p: Pos) -> HAlign {
        self.style(p).align.unwrap_or_else(|| match self.values.get(&p) {
            Some(Value::Num(_)) => HAlign::Right,
            Some(Value::Bool(_) | Value::Err(_)) => HAlign::Center,
            _ => HAlign::Left,
        })
    }

    pub fn is_alert(&self, p: Pos) -> bool {
        // Порог берём с запасом на погрешность f64: 0.1+0.2−0.3 не долг.
        match (self.style(p).alert, self.values.get(&p)) {
            (Some(Alert::Negative), Some(Value::Num(n))) => *n < -1e-9,
            (Some(Alert::OverOne), Some(Value::Num(n))) => *n > 1.0 + 1e-9,
            _ => false,
        }
    }

    /// Первые непустые значения столбца A под заголовком: подпись листа в боковой панели.
    pub fn preview(&self) -> String {
        let from = usize::from(self.style(Pos::new(0, 0)).bold);
        let texts: Vec<String> = self
            .cells
            .range(Pos::new(from, 0)..)
            .filter(|(p, _)| p.col == 0)
            .map(|(p, _)| self.display(*p))
            .filter(|t| !t.is_empty())
            .take(3)
            .collect();
        texts.join(", ")
    }

    /// Правый нижний угол занятой области.
    pub fn last_used(&self) -> Pos {
        self.cells.keys().fold(Pos::default(), |a, b| Range::new(a, *b).hi)
    }

    pub fn contains_text(&self, lower: &str) -> bool {
        self.cells.values().any(|c| c.input.to_lowercase().contains(lower))
    }

    /// Ячейки, в которых есть ввод или оформление.
    pub fn cells(&self) -> impl Iterator<Item = (Pos, &str, Style)> {
        self.cells.iter().map(|(p, c)| (*p, c.input.as_str(), c.style))
    }

    /// Содержимое ячейки для сравнения с Google.
    pub fn entry(&self, p: Pos) -> Entry {
        match self.cells.get(&p) {
            None | Some(Cell { content: Content::Empty, .. }) => Entry::Empty,
            Some(Cell { content: Content::Const(v), .. }) => Entry::Const(v.clone()),
            Some(c) => Entry::Formula(c.input.clone()),
        }
    }

    /// Наполняет новый лист сохранёнными ячейками.
    pub fn fill(&mut self, cells: impl IntoIterator<Item = (Pos, String, Style)>) {
        for (p, input, style) in cells {
            let cell = self.cells.entry(p).or_default();
            cell.write(input);
            // После записи: иначе «$5» вернуло бы денежный формат ячейке, где его сняли.
            cell.style = style;
        }
    }

    /// Есть ли на листе формулы, которые смотрят на другие листы.
    fn looks_away(&self) -> bool {
        let mut refs = Vec::new();
        self.cells.values().any(|c| {
            refs.clear();
            if let Content::Formula(e) = &c.content {
                if e.is_volatile() || e.uses(&["INDIRECT"]) {
                    return true;
                }
                e.refs(&mut refs);
            }
            refs.iter().any(|(name, _)| name.is_some())
        })
    }
}

impl Sheet {
    fn page(&self) -> &Page {
        &self.pages[self.here]
    }

    pub fn input(&self, p: Pos) -> &str {
        self.page().input(p)
    }

    pub fn style(&self, p: Pos) -> Style {
        self.page().style(p)
    }

    pub fn value(&self, p: Pos) -> Value {
        self.page().value(p)
    }

    pub fn display(&self, p: Pos) -> String {
        self.page().display(p)
    }

    pub fn align(&self, p: Pos) -> HAlign {
        self.page().align(p)
    }

    pub fn is_alert(&self, p: Pos) -> bool {
        self.page().is_alert(p)
    }

    pub fn preview(&self) -> String {
        self.pages.iter().map(Page::preview).find(|t| !t.is_empty()).unwrap_or_default()
    }

    pub fn cells(&self) -> impl Iterator<Item = (Pos, &str, Style)> {
        self.page().cells()
    }

    pub fn entry(&self, p: Pos) -> Entry {
        self.page().entry(p)
    }

    pub fn last_used(&self) -> Pos {
        self.page().last_used()
    }

    pub fn contains_text(&self, lower: &str) -> bool {
        self.pages.iter().any(|p| {
            p.name.to_lowercase().contains(lower)
                || p.numbers.as_ref().is_some_and(|t| t.sheet_name.to_lowercase().contains(lower) || t.table_name.to_lowercase().contains(lower))
                || p.contains_text(lower)
        })
    }

    // --- Листы ----------------------------------------------------------------------------------

    pub fn pages(&self) -> &[Page] {
        &self.pages
    }

    pub(crate) fn set_numbers_table(&mut self, at: usize, table: NumbersTable, background: u32) {
        self.pages[at].numbers = Some(table);
        self.pages[at].numbers_background = Some(background);
    }

    pub(crate) fn set_paper(&mut self, at: usize, paper: Rc<crate::paper::Paper>) {
        self.pages[at].paper = Some(paper);
    }

    pub(crate) fn paper(&self) -> Option<&crate::paper::Paper> {
        self.page().paper.as_deref()
    }

    pub(crate) fn numbers_background(&self) -> Option<u32> {
        self.page().numbers_background
    }

    /// Место открытого листа.
    pub fn here(&self) -> usize {
        self.here
    }

    pub fn here_id(&self) -> PageId {
        self.page().id
    }

    pub fn place_of(&self, id: PageId) -> Option<usize> {
        self.pages.iter().position(|p| p.id == id)
    }

    pub fn open(&mut self, at: usize) {
        self.here = at.min(self.pages.len() - 1);
    }

    pub fn layout(&self) -> &Layout {
        &self.page().layout
    }

    /// Меняет вид открытого листа одним шагом отмены.
    pub fn lay(&mut self, f: impl FnOnce(&mut Layout)) {
        let mut new = self.layout().clone();
        f(&mut new);
        if new != *self.layout() {
            let rows = new.hidden != self.layout().hidden;
            self.checkpoint();
            self.lay_on(new);
            if rows {
                self.recalc();
            }
        }
    }

    /// То же внутри уже начатого шага.
    fn lay_on(&mut self, new: Layout) {
        let page = &mut self.pages[self.here];
        let old = std::mem::replace(&mut page.layout, new);
        let id = page.id;
        let step = self.step();
        if !step.pages.iter().any(|p| p.id == id) {
            step.layouts.entry(id).or_insert(old);
        }
    }

    /// Объединяет ячейки. Остаётся содержимое только первой заполненной, остальные `lost` пропадают.
    pub fn merge(&mut self, r: Range) -> usize {
        let r = self.layout().cover(r);
        let filled: Vec<(Pos, Cell)> =
            self.page().cells.range(r.lo..=r.hi).filter(|(p, c)| r.contains(**p) && !c.input.is_empty()).map(|(p, c)| (*p, c.clone())).collect();
        self.checkpoint();
        if let Some((_, first)) = filled.first().filter(|(p, _)| *p != r.lo) {
            let (input, style) = (first.input.clone(), first.style);
            self.write(r.lo, input);
            let borders = self.style(r.lo).borders;
            self.cell_mut(r.lo).style = Style { borders, ..style };
        }
        for (p, _) in filled.iter().filter(|(p, _)| *p != r.lo) {
            self.write(*p, String::new());
        }
        let mut new = self.layout().clone();
        new.merge(r);
        self.lay_on(new);
        self.recalc();
        filled.len().saturating_sub(1)
    }

    /// Рисует границы диапазона. `pick` отдаёт новую линию для стороны ячейки: `None` оставляет прежнюю.
    /// Общая у соседей линия меняется у обоих, иначе снятая осталась бы видна.
    pub fn border(&mut self, r: Range, pick: impl Fn(Pos, usize) -> Option<Option<Line>>) {
        self.checkpoint();
        for p in r.cells() {
            for side in [TOP, RIGHT, BOTTOM, LEFT] {
                let Some(line) = pick(p, side) else { continue };
                self.cell_mut(p).style.borders[side] = line;
                let next = match side {
                    TOP => p.row.checked_sub(1).map(|r| Pos::new(r, p.col)),
                    RIGHT => (p.col + 1 < COLS).then(|| Pos::new(p.row, p.col + 1)),
                    BOTTOM => (p.row + 1 < ROWS).then(|| Pos::new(p.row + 1, p.col)),
                    _ => p.col.checked_sub(1).map(|c| Pos::new(p.row, c)),
                };
                let other = (side + 2) % 4;
                if let Some(q) = next.filter(|q| self.style(*q).borders[other].is_some()) {
                    self.cell_mut(q).style.borders[other] = None;
                }
            }
        }
    }

    pub fn widths(&self) -> &[f32; COLS] {
        &self.page().widths
    }

    pub fn widths_mut(&mut self) -> &mut [f32; COLS] {
        &mut self.pages[self.here].widths
    }

    /// Делает что-то с другим листом и возвращается на открытый.
    pub fn on<T>(&mut self, at: usize, f: impl FnOnce(&mut Self) -> T) -> T {
        let here = std::mem::replace(&mut self.here, at);
        let out = f(self);
        self.here = here;
        out
    }

    /// Имя листа без запрещённых знаков, или почему такое не годится. `except` это сам лист.
    pub fn check_name(&self, name: &str, except: Option<PageId>) -> Result<String, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err(tr!("A sheet needs a name.").into());
        }
        if name.encode_utf16().count() > 31 {
            return Err(tr!("A sheet name can’t be longer than 31 characters.").into());
        }
        if name.contains(['[', ']', ':', '*', '?', '/', '\\']) || name.starts_with('\'') || name.ends_with('\'') || name.chars().any(char::is_control) {
            return Err(tr!("A sheet name can’t contain brackets, slashes or : * ?, and can’t begin or end with an apostrophe.").into());
        }
        if name.eq_ignore_ascii_case("history") {
            return Err(tr!("Excel keeps this name for itself. Choose another one.").into());
        }
        let lower = name.to_lowercase();
        if self.pages.iter().any(|p| Some(p.id) != except && p.name.to_lowercase() == lower) {
            return Err(tr!("There is already a sheet named “{}”.", name));
        }
        Ok(name.to_owned())
    }

    /// Свободное имя вида «Лист3».
    pub fn free_name(&self) -> String {
        let taken = |name: &String| self.pages.iter().any(|p| p.name.to_lowercase() == name.to_lowercase());
        (self.pages.len() + 1..).map(|n| tr!("Sheet{}", n)).find(|name| !taken(name)).unwrap_or_default()
    }

    fn shape(&self) -> Shape {
        Shape { order: self.pages.iter().map(|p| (p.id, p.name.clone())).collect(), gone: Vec::new(), here: self.here_id() }
    }

    fn next_id(&self) -> PageId {
        /// Больше Excel не принимает.
        const MOST: PageId = 65_534;
        let old = self.undo.iter().chain(&self.redo).filter_map(|s| s.shape.as_ref());
        let old = old.flat_map(|s| s.order.iter().map(|(id, _)| *id).chain(s.gone.iter().map(|p| p.id)));
        let used: HashSet<PageId> = self.pages.iter().map(|p| p.id).chain(old).chain([self.taken]).collect();
        let next = used.iter().max().map_or(1, |n| n.saturating_add(1));
        if next <= MOST { next } else { (1..).find(|n| !used.contains(n)).unwrap_or(1) }
    }

    /// Даёт листу номер, под которым его знает файл. Если он занят другим листом, тому достаётся новый.
    pub fn number(&mut self, at: usize, id: PageId) {
        if self.pages[at].id == id {
            return;
        }
        if let Some(other) = self.place_of(id) {
            self.renumber(other, self.next_id());
        }
        self.renumber(at, id);
    }

    /// Освобождает номер листа.
    pub fn yield_number(&mut self, at: usize) {
        self.renumber(at, self.next_id());
    }

    fn renumber(&mut self, at: usize, new: PageId) {
        let old = self.pages[at].id;
        self.pages[at].id = new;
        for step in self.undo.iter_mut().chain(&mut self.redo) {
            let cells = std::mem::take(&mut step.cells);
            step.cells = cells.into_iter().map(|((id, p), c)| ((if id == old { new } else { id }, p), c)).collect();
            if let Some(old_look) = step.layouts.remove(&old) {
                step.layouts.insert(new, old_look);
            }
            step.pages.iter_mut().filter(|p| p.id == old).for_each(|p| p.id = new);
            if let Some(charts) = step.charts.remove(&old) {
                step.charts.insert(new, charts);
            }
            if let Some(s) = &mut step.shape {
                s.order.iter_mut().filter(|(id, _)| *id == old).for_each(|(id, _)| *id = new);
                s.gone.iter_mut().filter(|p| p.id == old).for_each(|p| p.id = new);
            }
        }
    }

    /// Номера листов до `last` заняты.
    pub fn reserve(&mut self, last: PageId) {
        self.taken = self.taken.max(last);
    }

    pub fn reserved(&self) -> PageId {
        self.taken
    }

    /// Добавляет пустой лист после открытого и открывает его.
    pub fn add_page(&mut self, name: String) {
        let shape = self.shape();
        self.checkpoint();
        self.step().shape = Some(shape);
        let page = Page::new(self.next_id(), name);
        self.here += 1;
        self.pages.insert(self.here, page);
        self.recalc_all();
    }

    /// Убирает лист. Последний остаётся всегда.
    pub fn remove_page(&mut self, at: usize) {
        if self.pages.len() < 2 || at >= self.pages.len() {
            return;
        }
        let mut shape = self.shape();
        self.checkpoint();
        shape.gone.push(self.pages.remove(at));
        self.step().shape = Some(shape);
        if self.here > at || self.here == self.pages.len() {
            self.here -= 1;
        }
        self.recalc_all();
    }

    pub fn move_page(&mut self, from: usize, to: usize) {
        if from == to || from >= self.pages.len() || to >= self.pages.len() {
            return;
        }
        let shape = self.shape();
        let open = shape.here;
        self.checkpoint();
        self.step().shape = Some(shape);
        let page = self.pages.remove(from);
        self.pages.insert(to, page);
        self.here = self.place_of(open).unwrap_or(0);
    }

    /// Переименовывает лист и ссылки на него во всех формулах.
    pub fn rename_page(&mut self, at: usize, name: &str) -> Result<(), String> {
        let name = self.check_name(name, Some(self.pages[at].id))?;
        let old = self.pages[at].name.clone();
        if name == old {
            return Ok(());
        }
        let shape = self.shape();
        self.checkpoint();
        self.step().shape = Some(shape);
        self.pages[at].name.clone_from(&name);
        for i in 0..self.pages.len() {
            let moved: Vec<(Pos, String)> = self.pages[i]
                .cells
                .iter()
                .filter(|(_, c)| c.input.starts_with('=') && c.input.contains('!'))
                .map(|(p, c)| (*p, rename_sheet(&c.input, &old, &name)))
                .filter(|(p, new)| self.pages[i].input(*p) != new)
                .collect();
            self.on(i, |s| moved.into_iter().for_each(|(p, input)| s.write(p, input)));
            self.edit_charts(i, |c| c.rename(&old, &name));
        }
        self.recalc_all();
        Ok(())
    }

    // --- Диаграммы ------------------------------------------------------------------------------

    pub fn charts(&self) -> &[Chart] {
        &self.page().charts
    }

    /// Меняет диаграммы листа `at` внутри начатого шага отмены. `f` отвечает, изменилась ли диаграмма.
    fn edit_charts(&mut self, at: usize, mut f: impl FnMut(&mut Chart) -> bool) {
        let old = self.pages[at].charts.clone();
        if self.pages[at].charts.iter_mut().fold(false, |any, c| f(c) | any) {
            self.keep_charts(at, old);
        }
    }

    /// Запоминает в текущем шаге прежние диаграммы листа.
    fn keep_charts(&mut self, at: usize, old: Vec<Chart>) {
        let id = self.pages[at].id;
        if let Some(step) = self.undo.last_mut().filter(|s| !s.pages.iter().any(|p| p.id == id)) {
            step.charts.entry(id).or_insert(old);
        }
    }

    /// Меняет диаграммы открытого листа одной отменяемой операцией.
    pub fn set_charts(&mut self, charts: Vec<Chart>) {
        if self.page().charts != charts {
            self.checkpoint();
            let old = std::mem::replace(&mut self.pages[self.here].charts, charts);
            self.keep_charts(self.here, old);
        }
    }

    pub(crate) fn remember_colors(&mut self, at: usize, colors: HashMap<Pos, Rc<Style>>) {
        self.pages[at].old_colors = colors;
    }

    /// Принимает диаграммы со стороны. В историю они не попадают, а шаги, которые сами их меняли,
    /// забываются: отмена вернула бы устаревшее.
    pub fn adopt_charts(&mut self, at: usize, charts: Vec<Chart>) {
        if self.pages[at].charts != charts {
            let id = self.pages[at].id;
            self.forget(|s| s.charts.contains_key(&id) || s.pages.iter().any(|p| p.id == id));
            self.pages[at].charts = charts;
            self.revision += 1;
        }
    }

    /// Свободный номер для новой диаграммы: путь её части в файле. Занятыми считаются и удалённые, ведь
    /// отмена их вернёт.
    pub fn chart_id(&self) -> u32 {
        let steps = self.undo.iter().chain(&self.redo);
        let old = steps.flat_map(|s| s.charts.values().flatten().chain(s.pages.iter().flat_map(|p| &p.charts)));
        let gone = self.undo.iter().chain(&self.redo).filter_map(|s| s.shape.as_ref()).flat_map(|s| &s.gone).flat_map(|p| &p.charts);
        let all = self.pages.iter().flat_map(|p| &p.charts).chain(old).chain(gone);
        let taken: std::collections::BTreeSet<_> = all.filter_map(|c| crate::charts::id_of(&c.key)).collect();
        (1..).find(|i| !taken.contains(i)).unwrap_or(1)
    }

    /// Меняется, когда изменились значения или вид ячеек: по нему видно, что диаграммы пора рисовать заново.
    pub fn pulse(&self) -> (u64, u64) {
        (self.revision, self.counted)
    }

    // --- Строки и столбцы -----------------------------------------------------------------------

    /// У кого новые строки перед местом `at` берут оформление. Обычно это строка выше, но под шапкой
    /// нужна первая строка с данными.
    pub fn like(at: usize) -> usize {
        if at > 1 { at - 1 } else { at }
    }

    /// Вставляет `count` строк или столбцов перед местом `at`. Оформление они берут у соседа `like`.
    pub fn insert(&mut self, axis: Axis, at: usize, count: usize, like: Option<usize>) -> Result<(), String> {
        let last = self.page().cells.iter().filter(|(_, c)| !c.input.is_empty()).map(|(p, _)| axis.of(*p) + 1).max().unwrap_or(0);
        if count == 0 || last.max(at) + count > axis.count() {
            return Err(match axis {
                Axis::Rows => tr!("There is no room: a sheet holds {} rows.", ROWS),
                Axis::Cols => tr!("There is no room: a sheet holds {} columns, from A to ZZ.", COLS),
            });
        }
        let source: Vec<(Pos, Style)> =
            self.page().cells.iter().filter(|(p, _)| Some(axis.of(**p)) == like).map(|(p, c)| (*p, c.style)).collect();
        let width = like.filter(|_| axis == Axis::Cols).map(|i| self.page().widths[i]);
        let height = like.filter(|_| axis == Axis::Rows).and_then(|i| self.layout().heights.get(&i).copied());
        self.reline(Op { axis, at, count, insert: true });
        let page = &mut self.pages[self.here];
        for i in at..at + count {
            for (p, style) in source.iter().filter(|(_, s)| *s != Style::default()) {
                page.cells.entry(axis.with(*p, i)).or_default().style = *style;
            }
            if let Some(w) = width {
                page.widths[i] = w;
            }
            if let Some(h) = height {
                page.layout.heights.insert(i, h);
            }
        }
        self.recalc_all();
        Ok(())
    }

    /// Удаляет строки или столбцы. Ссылки на них становятся ошибками, как в других таблицах.
    pub fn delete(&mut self, axis: Axis, at: usize, count: usize) {
        let count = count.min(axis.count().saturating_sub(at));
        if count > 0 {
            self.reline(Op { axis, at, count, insert: false });
            self.recalc_all();
        }
    }

    fn reline(&mut self, op: Op) {
        let fresh = self.pages.iter().flat_map(|p| p.lines.iter().chain(&p.file)).map(Lines::last);
        // Номера из истории тоже заняты: отмена вернёт их.
        let old = self.undo.iter().chain(&self.redo).flat_map(|s| &s.pages).flat_map(|p| &p.lines).map(Lines::last);
        let fresh = fresh.chain(old).max().unwrap_or(0).max(FRESH);
        self.checkpoint();
        let page = self.page().clone();
        let name = page.name.to_lowercase();
        self.step().pages.push(page);
        let page = &mut self.pages[self.here];
        page.apply(op);
        let lines = &mut page.lines[usize::from(op.axis == Axis::Cols)];
        if op.insert { lines.insert(op.at, op.count, fresh) } else { lines.delete(op.at, op.count) }
        self.reline_others(self.here, &name, op);
    }

    /// Переписывает формулы других листов, которые смотрят на лист `at`.
    fn reline_others(&mut self, at: usize, name: &str, op: Op) {
        let most = Pos::new(ROWS - 1, COLS - 1);
        for i in (0..self.pages.len()).filter(|i| *i != at) {
            let far = self.pages[i].cells.iter().filter(|(_, c)| c.input.starts_with('=') && c.input.contains('!'));
            let moved: Vec<(Pos, String)> = far
                .map(|(p, c)| (*p, reline(&c.input, name, false, op, most)))
                .filter(|(p, new)| self.pages[i].input(*p) != new)
                .collect();
            self.on(i, |s| moved.into_iter().for_each(|(p, input)| s.write(p, input)));
            self.edit_charts(i, |c| c.reline(name, op));
        }
    }

    /// Книга, какой она стала бы после вставок и удалений `ops` на листе `id`. Для сверки с файлом.
    pub fn relined(&mut self, id: PageId, ops: &[Op]) {
        let Some(at) = self.place_of(id) else { return };
        let name = self.pages[at].name.to_lowercase();
        for op in ops {
            self.pages[at].apply(*op);
            self.reline_others(at, &name, *op);
        }
        self.recalc_all();
    }

    /// Формула в файле посчитана иначе, чем здесь.
    pub fn recount(&mut self, id: PageId, p: Pos, v: Value) {
        if let Some(at) = self.place_of(id).filter(|at| self.pages[*at].values.contains_key(&p)) {
            self.pages[at].values.insert(p, v);
            self.counted += 1;
        }
    }

    /// Файл теперь такой же: номера его строк и столбцов известны.
    pub fn settle(&mut self, id: PageId, file: [Lines; 2]) {
        if let Some(at) = self.place_of(id) {
            self.pages[at].file = file;
        }
    }

    pub fn summary(&self, r: Range) -> Option<Summary> {
        let nums: Vec<(Pos, f64)> = self
            .page()
            .cells
            .range(Pos::new(r.lo.row, 0)..=Pos::new(r.hi.row, usize::MAX))
            .filter(|(p, _)| r.contains(**p) && !self.layout().hidden.contains(&p.row))
            .filter_map(|(p, _)| match self.page().values.get(p) {
                Some(Value::Num(n)) => Some((*p, *n)),
                _ => None,
            })
            .collect();
        let (first, _) = nums.first()?;
        let sum = nums.iter().map(|(_, n)| n).sum::<f64>();
        Some(Summary {
            sum,
            average: sum / nums.len() as f64,
            count: nums.len(),
            format: self.style(*first).format,
        })
    }

    /// Записывает ячейки одной отменяемой операцией.
    pub fn set_many(&mut self, edits: impl IntoIterator<Item = (Pos, String)>) {
        self.checkpoint();
        for (p, input) in edits {
            self.enter(p, input);
        }
        self.recalc();
    }

    pub fn set(&mut self, p: Pos, input: impl Into<String>) {
        self.set_many([(p, input.into())]);
    }

    pub fn restyle(&mut self, r: Range, f: impl Fn(&mut Style)) {
        self.checkpoint();
        for p in r.cells() {
            let st = &mut self.cell_mut(p).style;
            let fill = st.fill;
            f(st);
            if st.fill != fill { st.fill_alpha = None; }
        }
    }

    pub fn clear(&mut self, r: Range) {
        let inside = self.page().cells.range(r.lo..=r.hi).filter(|(p, c)| r.contains(**p) && !c.input.is_empty());
        let filled: Vec<_> = inside.map(|(p, _)| *p).collect();
        if !filled.is_empty() {
            self.set_many(filled.into_iter().map(|p| (p, String::new())));
        }
    }

    /// Протягивает `src` на `dst`: формулы сдвигаются, числовой ряд продолжается с тем же шагом.
    pub fn fill(&mut self, src: Range, dst: Range) {
        let height = src.hi.row - src.lo.row + 1;
        let width = src.hi.col - src.lo.col + 1;
        let mut out = Vec::new();
        for p in dst.cells().filter(|p| !src.contains(*p)) {
            let dr = p.row as isize - src.lo.row as isize;
            let dc = p.col as isize - src.lo.col as isize;
            let from = Pos::new(
                src.lo.row + dr.rem_euclid(height as isize) as usize,
                src.lo.col + dc.rem_euclid(width as isize) as usize,
            );
            let input = if self.input(from).starts_with('=') {
                shift(
                    self.input(from),
                    p.row as isize - from.row as isize,
                    p.col as isize - from.col as isize,
                )
            } else {
                self.series(src, p).unwrap_or_else(|| self.input(from).to_owned())
            };
            out.push((p, input, self.style(from)));
        }
        if out.is_empty() {
            return;
        }
        self.checkpoint();
        for (p, input, style) in out {
            self.enter(p, input);
            self.cell_mut(p).style = style;
        }
        self.recalc();
    }

    /// Следующий член арифметического ряда вдоль столбца или строки `src`, если это ряд.
    fn series(&self, src: Range, p: Pos) -> Option<String> {
        let vertical = (src.lo.col..=src.hi.col).contains(&p.col);
        let line: Vec<Pos> = if vertical {
            (src.lo.row..=src.hi.row).map(|r| Pos::new(r, p.col)).collect()
        } else {
            (src.lo.col..=src.hi.col).map(|c| Pos::new(p.row, c)).collect()
        };
        if line.len() < 2 {
            return None;
        }
        let nums: Option<Vec<f64>> = line
            .iter()
            .map(|p| match self.page().cells.get(p).map(|c| &c.content) {
                Some(Content::Const(Value::Num(n))) => Some(*n),
                _ => None,
            })
            .collect();
        let nums = nums?;
        let step = nums[1] - nums[0];
        if nums.windows(2).any(|w| (w[1] - w[0] - step).abs() > 1e-9) {
            return None;
        }
        let at = if vertical {
            p.row as f64 - src.lo.row as f64
        } else {
            p.col as f64 - src.lo.col as f64
        };
        Some(format::editable(nums[0] + step * at, self.style(line[0]).format))
    }

    /// Формулы с унаследованным форматом исходного столбца, одной отменяемой операцией.
    pub fn set_formulas(&mut self, cells: Vec<(Pos, String, Format)>) {
        self.checkpoint();
        for (p, input, format) in cells {
            self.enter(p, input);
            let style = &mut self.cell_mut(p).style;
            if style.format == Format::General {
                style.format = format;
            }
        }
        self.recalc();
    }

    /// Вставка из буфера. Оформление есть только у ячеек, скопированных в самом приложении.
    pub fn paste(&mut self, cells: Vec<(Pos, String, Option<Style>)>) {
        self.checkpoint();
        for (p, input, style) in cells {
            self.enter(p, input);
            if let Some(style) = style {
                self.cell_mut(p).style = style;
            }
        }
        self.recalc();
    }

    /// Выделение целых столбцов не должно заводить по тысяче пустых ячеек на столбец: оформляем
    /// до последней заполненной строки, но не меньше одной.
    pub fn used(&self, r: Range) -> Range {
        /// Больше ячеек за раз человек не оформляет: это почти целый лист.
        const MANY: usize = 100_000;
        let (rows, cols) = (r.hi.row - r.lo.row + 1, r.hi.col - r.lo.col + 1);
        if rows < ROWS && cols < COLS && rows * cols <= MANY {
            return r;
        }
        let last = self.last_used();
        let hi = Pos::new(r.hi.row.min(last.row).max(r.lo.row), r.hi.col.min(last.col).max(r.lo.col));
        Range::new(r.lo, hi)
    }

    pub fn undo(&mut self) -> bool {
        let Some(step) = self.undo.pop() else { return false };
        self.depth -= 1;
        let back = self.travel(step);
        self.redo.push(back);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(step) = self.redo.pop() else { return false };
        let back = self.travel(step);
        self.undo.push(back);
        self.depth += 1;
        true
    }

    /// Возвращает книгу к записанному в шаге и отдаёт обратный шаг. Открывает лист, где это видно.
    fn travel(&mut self, step: Step) -> Step {
        let open = self.here_id();
        let shape = step.shape.map(|shape| {
            let back = self.shape();
            let mut all: Vec<Page> = self.pages.drain(..).chain(shape.gone).collect();
            for (id, name) in shape.order {
                if let Some(i) = all.iter().position(|p| p.id == id) {
                    let mut page = all.swap_remove(i);
                    page.name = name;
                    self.pages.push(page);
                }
            }
            self.here = self.place_of(shape.here).or(self.place_of(open)).unwrap_or(0);
            Shape { gone: all, ..back }
        });
        let mut back = Step { shape, ..Step::default() };
        for mut old in step.pages {
            let Some(page) = self.pages.iter_mut().find(|p| p.id == old.id) else { continue };
            // Каким лист знает файл и как он называется, от отмены не зависит.
            old.file.clone_from(&page.file);
            old.name.clone_from(&page.name);
            // Ответы Google переезжают вместе со строками.
            let mut given = Page { cells: Cells::new(), given: std::mem::take(&mut page.given), ..page.clone() };
            for (i, axis) in [Axis::Rows, Axis::Cols].into_iter().enumerate() {
                page.lines[i].ops(&old.lines[i], axis).into_iter().for_each(|op| given.apply(op));
            }
            old.given = given.given;
            back.pages.push(std::mem::replace(page, old));
        }
        for (id, old) in step.layouts {
            if let Some(page) = self.pages.iter_mut().find(|p| p.id == id) {
                back.layouts.insert(id, std::mem::replace(&mut page.layout, old));
            }
        }
        for (id, old) in step.charts {
            if let Some(page) = self.pages.iter_mut().find(|page| page.id == id) {
                back.charts.insert(id, std::mem::replace(&mut page.charts, old));
            }
        }
        for ((id, p), old) in step.cells {
            // Лист, которого больше нет, сохранил свои ячейки сам.
            let Some(page) = self.pages.iter_mut().find(|page| page.id == id) else { continue };
            let now = match old {
                Some(cell) => page.cells.insert(p, cell),
                None => page.cells.remove(&p),
            };
            back.cells.insert((id, p), now);
        }
        let seen = |id: PageId| back.pages.iter().any(|p| p.id == id) || back.cells.keys().any(|(i, _)| *i == id) || back.charts.contains_key(&id) || back.layouts.contains_key(&id);
        let first = back.pages.first().map(|p| p.id).or(back.cells.keys().next().map(|(id, _)| *id)).or(back.charts.keys().next().copied()).or(back.layouts.keys().next().copied());
        if back.shape.is_none()
            && !seen(open)
            && let Some(i) = first.and_then(|id| self.place_of(id))
        {
            self.here = i;
        }
        self.revision += 1;
        self.recalc_all();
        back
    }

    /// Забывает историю: начальные данные листа отменять нельзя.
    pub fn forget_history(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.depth = 0;
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Собирает лист из сохранённых ячеек, без истории отмены.
    pub fn from_cells(cells: impl IntoIterator<Item = (Pos, String, Style)>) -> Self {
        let mut page = Page::new(1, first_name());
        page.fill(cells);
        Self::from_pages(vec![page])
    }

    /// Собирает книгу. Пустой она не бывает.
    pub fn from_pages(mut pages: Vec<Page>) -> Self {
        if pages.is_empty() {
            pages.push(Page::new(1, first_name()));
        }
        let mut s = Self { pages, here: 0, undo: Vec::new(), redo: Vec::new(), depth: 0, revision: 0, counted: 0, taken: 0 };
        s.recalc_all();
        s
    }

    /// Начинает шаг отмены. Дальше ячейки меняются только через [`Self::cell_mut`].
    fn checkpoint(&mut self) {
        self.revision += 1;
        self.redo.clear();
        if self.undo.len() == UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.undo.push(Step::default());
        self.depth += 1;
    }

    fn step(&mut self) -> &mut Step {
        if self.undo.is_empty() {
            self.checkpoint();
        }
        let last = self.undo.len() - 1;
        &mut self.undo[last]
    }

    pub fn depth(&self) -> usize {
        self.depth
    }

    /// Ячейки, изменённые после глубины `depth`, по листам и строкам.
    pub fn changed(&self, depth: usize) -> Vec<(PageId, Pos)> {
        let steps = self.depth.saturating_sub(depth).min(self.undo.len());
        let mut whole = Step::default();
        for s in &self.undo[self.undo.len() - steps..] {
            whole.absorb(Step { cells: s.cells.clone(), layouts: s.layouts.clone(), pages: s.pages.clone(), ..Step::default() });
        }
        let look = |c: Option<&Cell>| c.map(|c| (c.input.clone(), c.style)).unwrap_or_default();
        let mut out = std::collections::BTreeSet::new();
        for ((id, p), old) in &whole.cells {
            let now = self.pages.iter().find(|page| page.id == *id).map(|page| page.cells.get(p));
            if now.is_some_and(|now| look(old.as_ref()) != look(now)) {
                out.insert((*id, *p));
            }
        }
        // Подсвечиваем начало объединений и видимые края изменений по строкам.
        for (id, old) in &whole.layouts {
            let Some(now) = self.pages.iter().find(|page| page.id == *id).map(|page| &page.layout) else { continue };
            let mut light = |p| { out.insert((*id, p)); };
            if old.frozen != now.frozen {
                light(Pos::default());
            }
            for m in old.merges.iter().chain(&now.merges) {
                if old.merges.contains(m) != now.merges.contains(m) { light(m.lo); }
            }
            for r in old.heights.keys().chain(now.heights.keys()) {
                if old.heights.get(r) != now.heights.get(r) { light(Pos::new(*r, 0)); }
            }
            for r in old.hidden.symmetric_difference(&now.hidden) { light(Pos::new(*r, 0)); }
        }
        // Строки, которые просто сдвинулись, не менялись: сначала сдвигаем прежний лист.
        for mut old in whole.pages {
            let Some(page) = self.pages.iter().find(|p| p.id == old.id) else { continue };
            for (i, axis) in [Axis::Rows, Axis::Cols].into_iter().enumerate() {
                old.lines[i].ops(&page.lines[i], axis).into_iter().for_each(|op| old.apply(op));
            }
            let all = old.cells.keys().chain(page.cells.keys());
            let differs = all.filter(|p| look(old.cells.get(p)) != look(page.cells.get(p)));
            out.extend(differs.map(|p| (page.id, *p)));
        }
        out.into_iter().collect()
    }

    /// Менялся ли после глубины `depth` состав листов.
    pub fn reshaped(&self, depth: usize) -> bool {
        let steps = self.depth.saturating_sub(depth).min(self.undo.len());
        self.undo[self.undo.len() - steps..].iter().any(|s| s.shape.is_some() || !s.pages.is_empty())
    }

    /// Склеивает в один шаги отмены, сделанные глубже `depth`.
    pub fn join(&mut self, depth: usize) {
        let steps = self.depth.saturating_sub(depth).min(self.undo.len());
        if steps < 2 {
            return;
        }
        let mut whole = Step::default();
        let joined: Vec<Step> = self.undo.drain(self.undo.len() - steps..).collect();
        joined.into_iter().for_each(|step| whole.absorb(step));
        self.undo.push(whole);
        self.depth = depth + 1;
    }

    /// Ячейка для правки. Прежнее содержимое попадает в текущий шаг отмены.
    fn cell_mut(&mut self, p: Pos) -> &mut Cell {
        let page = &mut self.pages[self.here];
        // Лист, который шаг запомнил целиком, по ячейкам записывать незачем.
        if let Some(step) = self.undo.last_mut().filter(|s| !s.pages.iter().any(|p| p.id == page.id)) {
            step.cells.entry((page.id, p)).or_insert_with(|| page.cells.get(&p).cloned());
        }
        page.cells.entry(p).or_default()
    }

    /// Ввод от пользователя. Под объединением его не видно, и Excel хранить такой отказывается.
    fn enter(&mut self, p: Pos, input: String) {
        if input.is_empty() || !self.layout().is_covered(p) {
            self.write(p, input);
        }
    }

    fn write(&mut self, p: Pos, input: String) {
        self.cell_mut(p).write(input);
    }

    /// Принимает чужие правки и свежие результаты Google. В историю они не попадают, но и прежние
    /// состояния получают их же: иначе отмена своей правки откатила бы чужую.
    pub fn adopt(&mut self, patches: &[(Pos, Patch)], given: HashMap<Pos, Given>) {
        // У шагов до вставки строк места другие, и чужую правку в них не внести.
        if !patches.is_empty() {
            self.forget(|s| !s.pages.is_empty());
        }
        let page = &mut self.pages[self.here];
        for (p, patch) in patches {
            patch.apply(page.cells.entry(*p).or_default());
            // Шаг, который ячейку не трогал, вернёт её уже с чужой правкой.
            for old in self.undo.iter_mut().chain(&mut self.redo).filter_map(|step| step.cells.get_mut(&(page.id, *p))) {
                patch.apply(old.get_or_insert_default());
            }
        }
        page.given = given;
        self.revision += u64::from(!patches.is_empty());
        self.recalc();
    }

    /// Принимает чужой вид листа. Шаги, которые сами его меняли, забываются: вернули бы прежний.
    pub fn adopt_layout(&mut self, new: Layout) {
        if new == *self.layout() {
            return;
        }
        let id = self.here_id();
        self.forget(|s| s.layouts.contains_key(&id) || s.pages.iter().any(|p| p.id == id));
        self.pages[self.here].layout = new;
        self.revision += 1;
    }

    /// Принимает чужой состав листов: порядок, имена, новые и удалённые. Отменить это нельзя, а шаги,
    /// которые сами меняли состав, забываются: возвращать им нечего.
    pub fn adopt_pages(&mut self, order: Vec<(PageId, String)>) {
        let open = self.here_id();
        let mut all: Vec<Page> = std::mem::take(&mut self.pages);
        for (id, name) in order {
            let mut page = all.iter().position(|p| p.id == id).map_or_else(|| Page::new(id, ""), |i| all.swap_remove(i));
            page.name = name;
            self.pages.push(page);
        }
        if self.pages.is_empty() {
            self.pages.push(Page::new(1, first_name()));
        }
        self.here = self.place_of(open).unwrap_or(0);
        self.forget(|s| s.shape.is_some());
        self.revision += 1;
        self.recalc_all();
    }

    /// Забывает историю до последнего шага, который подходит под `f`, вместе с ним.
    fn forget(&mut self, f: impl Fn(&Step) -> bool) {
        if let Some(i) = self.undo.iter().rposition(&f) {
            self.undo.drain(..=i);
        }
        if self.redo.iter().any(f) {
            self.redo.clear();
        }
    }

    /// Пересчитывает открытый лист, а если листы ссылаются друг на друга, то все.
    fn recalc(&mut self) {
        if self.pages.len() > 1 && self.pages.iter().any(Page::looks_away) {
            self.recalc_all();
        } else {
            self.calc(&[self.here]);
        }
    }

    fn recalc_all(&mut self) {
        self.calc(&(0..self.pages.len()).collect::<Vec<_>>());
    }

    /// Обход в глубину без рекурсии. Вычислитель сам запрашивает недостающую ячейку: так мы учитываем
    /// и адреса, известные только при вычислении, и то, какая ветвь IF действительно понадобилась.
    fn calc(&mut self, which: &[usize]) {
        self.counted += 1;
        let names = self.pages.iter().enumerate().map(|(i, p)| (p.name.to_lowercase(), i)).collect();
        let mut board = Board::new(self.pages.len(), names, Moment::now());
        let mut formulas = Vec::new();
        let mut changed = HashSet::new();
        for &i in which {
            let page = &mut self.pages[i];
            page.volatile.clear();
            board.hidden[i].clone_from(&page.layout.hidden);
            if !page.given.is_empty() {
                for p in page.cells.keys().chain(page.given.keys()) {
                    if !is_same(page.cells.get(p), page.given.get(p).map(|g| &g.entry)) {
                        changed.insert((i, *p));
                        board.mark((i, *p), false, true);
                    }
                }
                // Результаты формул массива Google лежат в пустых ячейках.
                for (&p, g) in &page.given {
                    if g.entry == Entry::Empty && !changed.contains(&(i, p)) {
                        board.put((i, p), g.value.clone());
                    }
                }
            }
            for (&p, cell) in &page.cells {
                let at = (i, p);
                match &cell.content {
                    Content::Empty => {}
                    Content::Const(v) => board.put(at, v.clone()),
                    Content::Broken(e) => {
                        let given = page.given.get(&p).filter(|_| !changed.contains(&at));
                        board.put(at, given.map_or(Value::Err(*e), |g| g.value.clone()));
                    }
                    Content::Formula(e) => {
                        board.expect(at, e);
                        formulas.push(at);
                    }
                }
            }
        }
        let mut path: Vec<At> = Vec::new();
        let mut active = HashSet::new();
        for start in formulas {
            if board.waiting(start.0, Range::new(start.1, start.1)).is_none() {
                continue;
            }
            path.push(start);
            active.insert(start);
            while let Some(&at @ (i, p)) = path.last() {
                let page = &mut self.pages[i];
                let Content::Formula(e) = &page.cells[&p].content else { unreachable!() };
                let result = match board.eval(e, at) {
                    Ok(v) => v,
                    Err(dep) if active.insert(dep) => {
                        path.push(dep);
                        continue;
                    }
                    Err(dep) => {
                        // Цикл нельзя спрятать IFERROR внутри самого цикла.
                        while let Some(node) = path.pop() {
                            active.remove(&node);
                            board.settle(node, Value::Err(CalcError::Cycle));
                            if node == dep {
                                break;
                            }
                        }
                        continue;
                    }
                };
                let volatile = board.volatile.get();
                if volatile {
                    page.volatile.insert(p);
                }
                let stale = volatile || changed.contains(&at) || board.stale.get();
                let given = page.given.get(&p).filter(|g| g.entry != Entry::Empty);
                let result = match given {
                    Some(g) if !stale || (!changed.contains(&at) && !e.supported()) => g.value.clone(),
                    _ => result,
                };
                board.mark(at, volatile, stale);
                board.settle(at, result);
                active.remove(&at);
                path.pop();
            }
        }
        for &i in which {
            let values = &mut self.pages[i].values;
            values.clear();
            values.extend(board.take(i));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> Pos {
        Pos::parse(s).unwrap()
    }

    fn range(a: &str, b: &str) -> Range {
        Range::new(at(a), at(b))
    }

    fn sheet(cells: &[(&str, &str)]) -> Sheet {
        let mut s = Sheet::default();
        s.set_many(cells.iter().map(|(p, v)| (at(p), (*v).to_owned())));
        s
    }

    fn calc(src: &str) -> String {
        let mut s = sheet(&[("A1", "10"), ("A2", "20"), ("A3", "text"), ("A5", "-5")]);
        s.set(at("C1"), src);
        s.display(at("C1"))
    }

    #[test]
    fn arithmetic_follows_spreadsheet_precedence() {
        for (src, want) in [
            ("=1+2*3", "7"),
            ("=(1+2)*3", "9"),
            ("=2^3^2", "64"),
            ("=-2^2", "4"),
            ("=50%*A2", "10"),
            ("=10-3-2", "5"),
            ("=\"a\"&\"b\"\"c\"", "ab\"c"),
            ("=A1<A2", "TRUE"),
            ("=A1<>10", "FALSE"),
        ] {
            assert_eq!(calc(src), want, "{src}");
        }
    }

    #[test]
    fn functions_skip_text_and_blanks_in_ranges() {
        for (src, want) in [
            ("=SUM(A1:A5)", "25"),
            ("=sum(a1:a2, 5)", "35"),
            ("=AVERAGE(A1:A4)", "15"),
            ("=COUNT(A1:A5)", "3"),
            ("=COUNTA(A1:A5)", "4"),
            ("=COUNTIF(A1:A5,\"<0\")", "1"),
            ("=COUNTIF(A1:A5,\"TEXT\")", "1"),
            ("=SUMIF(A1:A5,\">0\")", "30"),
            ("=MIN(A1:A5)", "-5"),
            ("=MAX(A1:A5)", "20"),
            ("=IF(A1>5,\"yes\",\"no\")", "yes"),
            ("=IFERROR(1/0,7)", "7"),
            ("=ROUND(2.345*10,1)", "23.5"),
        ] {
            assert_eq!(calc(src), want, "{src}");
        }
    }

    #[test]
    fn errors_are_reported_and_propagate() {
        for (src, want) in [
            ("=1/0", "#DIV/0!"),
            ("=1+", "#ERROR!"),
            ("=NOPE(1)", "#NAME?"),
            ("=A3+1", "#VALUE!"),
            ("=C1+1", "#CYCLE!"),
            ("=SUM(A1:C9)", "#CYCLE!"),
        ] {
            assert_eq!(calc(src), want, "{src}");
        }
        let mut s = sheet(&[("A1", "=1/0"), ("B1", "=A1+1"), ("C1", "=SUM(A1:B1)")]);
        assert_eq!(s.display(at("C1")), "#DIV/0!");
        s.set(at("A1"), "1");
        assert_eq!(s.display(at("C1")), "3");
    }

    #[test]
    fn hostile_input_does_not_overflow_the_stack() {
        assert_eq!(calc(&format!("={}1{}", "(".repeat(50_000), ")".repeat(50_000))), "#ERROR!");
        assert_eq!(calc(&format!("=1{}", "+1".repeat(50_000))), "#ERROR!");
        assert_eq!(calc(&format!("={}1", "-".repeat(50_001))), "-1");
    }

    #[test]
    fn a_long_dependency_chain_recalculates() {
        let mut s = Sheet::default();
        let chain = (1..1000).map(|r| (Pos::new(r, 0), format!("=A{r}+1")));
        s.set_many(chain.chain([(Pos::new(0, 0), "1".to_owned())]));
        assert_eq!(s.display(at("A1000")), "1000");
        s.set(at("A1"), "5");
        assert_eq!(s.display(at("A1000")), "1004");
    }

    #[test]
    fn breaking_a_cycle_recovers_every_cell() {
        let mut s = sheet(&[("A1", "=B1"), ("B1", "=A1"), ("C1", "=B1+1")]);
        assert_eq!(s.display(at("C1")), "#CYCLE!");
        s.set(at("A1"), "4");
        assert_eq!((s.display(at("B1")), s.display(at("C1"))), ("4".into(), "5".into()));
    }

    #[test]
    fn typed_formats_stick_and_do_not_override_a_chosen_one() {
        let mut s = sheet(&[("A1", "$2,400"), ("A2", "40.3%")]);
        assert_eq!(s.display(at("A1")), "$2,400.00");
        assert_eq!(s.value(at("A2")), Value::Num(0.403));
        s.set(at("A1"), "99");
        assert_eq!(s.display(at("A1")), "$99.00");
    }

    #[test]
    fn undo_and_redo_restore_values_and_style() {
        let mut s = sheet(&[("A1", "1"), ("B1", "=A1*2")]);
        s.set(at("A1"), "5");
        s.restyle(range("A1", "B1"), |st| st.bold = true);
        assert!(s.undo());
        assert!(!s.style(at("A1")).bold);
        assert!(s.undo());
        assert_eq!(s.display(at("B1")), "2");
        assert!(s.redo());
        assert_eq!(s.display(at("B1")), "10");
        s.set(at("A1"), "7");
        assert!(!s.redo(), "новая правка отбрасывает ветку повтора");
    }

    #[test]
    fn fill_shifts_formulas_and_continues_series() {
        let mut s = sheet(&[("A1", "1"), ("A2", "3"), ("B1", "=A1*$A$1"), ("C1", "x")]);
        s.fill(range("A1", "A2"), range("A1", "A4"));
        assert_eq!((s.input(at("A3")), s.input(at("A4"))), ("5", "7"));
        s.fill(range("B1", "C1"), range("B1", "C3"));
        assert_eq!((s.input(at("B3")), s.input(at("C3"))), ("=A3*$A$1", "x"));
        assert_eq!(s.display(at("B3")), "5");
        // Протягивание за верхний край листа не должно тихо сослаться на другую ячейку.
        s.set(at("D3"), "=A1");
        s.fill(range("D3", "D3"), range("D2", "D3"));
        assert_eq!(s.input(at("D2")), "=#REF!");
    }

    #[test]
    fn summary_counts_only_numbers() {
        let s = sheet(&[("A1", "$10"), ("A2", "note"), ("A3", "$20")]);
        let sum = s.summary(range("A1", "A9")).unwrap();
        assert_eq!((sum.sum, sum.average, sum.count), (30.0, 15.0, 2));
        assert!(s.summary(range("B1", "B9")).is_none());
    }

    /// Шаги отмены хранят только изменённое. Сверяем их с полными копиями листа, в том числе когда
    /// между правками приходят чужие.
    #[test]
    fn undo_steps_match_full_copies() {
        type Copy = Vec<(Pos, String, Style)>;
        let copy = |s: &Sheet| -> Copy {
            let used = s.cells().filter(|(_, i, st)| !i.is_empty() || *st != Style::default());
            used.map(|(p, i, st)| (p, i.to_owned(), st)).collect()
        };
        let mut seed = 7_u64;
        let mut roll = |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % n
        };
        let mut s = Sheet::default();
        let (mut past, mut future): (Vec<Copy>, Vec<Copy>) = (Vec::new(), Vec::new());
        for _ in 0..3000 {
            let p = Pos::new(roll(4) as usize, roll(3) as usize);
            let r = Range::new(p, Pos::new(roll(4) as usize, roll(3) as usize));
            let n = roll(100);
            let before = copy(&s);
            let revision = s.revision();
            match roll(8) {
                0 => s.set(p, n.to_string()),
                1 => s.set_many([(p, format!("=A1+{n}")), (r.hi, "$5".into()), (p, "10%".into())]),
                2 => s.restyle(r, |st| st.fill = (n > 50).then_some(n as u32)),
                3 => s.clear(r),
                4 => s.paste(vec![(p, "x".into(), Some(Style { bold: n > 50, ..Style::default() }))]),
                5 => {
                    let patch = Patch { input: (n > 30).then(|| format!("theirs {n}")), italic: Some(n > 50), ..Patch::default() };
                    s.adopt(&[(p, patch.clone())], HashMap::new());
                    for old in past.iter_mut().chain(&mut future) {
                        let mut one = Sheet::from_cells(old.drain(..));
                        one.adopt(&[(p, patch.clone())], HashMap::new());
                        *old = copy(&one);
                    }
                    continue;
                }
                6 => {
                    assert_eq!(s.undo(), !past.is_empty());
                    if let Some(old) = past.pop() {
                        future.push(before);
                        assert_eq!(copy(&s), old);
                    }
                    continue;
                }
                _ => {
                    assert_eq!(s.redo(), !future.is_empty());
                    if let Some(new) = future.pop() {
                        past.push(before);
                        assert_eq!(copy(&s), new);
                    }
                    continue;
                }
            }
            // Очистка пустого места шага не создаёт.
            if s.revision() != revision {
                past.push(before);
                past.drain(..past.len().saturating_sub(UNDO_LIMIT));
                future.clear();
            }
        }
    }

    /// Два листа с формулами друг на друга.
    fn linked() -> Sheet {
        let mut s = Sheet::default();
        for (p, v) in [("A1", "Статья"), ("A2", "10"), ("A3", "20"), ("A4", "30"), ("A6", "=SUM(A2:A4)"), ("B6", "=A3*2")] {
            s.set(at(p), v);
        }
        s.restyle(Range::new(at("A2"), at("A2")), |st| st.bold = true);
        s.add_page("Итог".into());
        s.set(at("A1"), "=Sheet1!A6+Sheet1!A3");
        s.open(0);
        s
    }

    fn all(s: &Sheet) -> Vec<(usize, Pos, String, Style, String)> {
        s.pages().iter().enumerate().flat_map(|(i, p)| p.cells().filter(|(_, v, st)| !v.is_empty() || *st != Style::default()).map(move |(at, v, st)| (i, at, v.to_owned(), st, p.display(at)))).collect()
    }

    #[test]
    fn rows_and_columns_go_in_and_out() {
        let mut s = linked();
        let before = all(&s);
        s.insert(Axis::Rows, 2, 2, Some(1)).unwrap();
        s.set(at("A3"), "5");
        assert_eq!([s.input(at("A8")), s.input(at("B8")), s.pages()[1].input(at("A1"))], ["=SUM(A2:A6)", "=A5*2", "=Sheet1!A8+Sheet1!A5"]);
        assert_eq!((s.display(at("A8")), s.pages()[1].display(at("A1"))), ("65".into(), "85".into()));
        assert!(s.style(at("A3")).bold && s.style(at("A4")).bold && !s.style(at("A5")).bold, "новые строки как соседняя");
        s.insert(Axis::Cols, 0, 1, None).unwrap();
        assert_eq!((s.input(at("B8")), s.display(at("C8"))), ("=SUM(B2:B6)", "40".into()));
        s.delete(Axis::Rows, 4, 1);
        assert_eq!((s.input(at("C7")), s.display(at("C7"))), ("=#REF!*2", "#REF!".into()));
        assert_eq!(s.pages()[1].input(at("A1")), "=Sheet1!B7+Sheet1!#REF!");
        // Отмена и повтор проходят весь путь в обе стороны.
        let after = all(&s);
        for _ in 0..4 {
            assert!(s.undo());
        }
        assert_eq!(all(&s), before);
        assert!(s.pages()[0].ops().is_empty());
        while s.redo() {}
        assert_eq!(all(&s), after);
        // Лист не резиновый: заполненное за край не выталкиваем.
        s.set(at("ZZ1"), "край");
        assert!(s.insert(Axis::Cols, 3, 1, None).is_err());
        s.set(at("ZZ1"), "");
        s.insert(Axis::Cols, 3, 1, None).unwrap();
        assert!(s.insert(Axis::Rows, 0, ROWS, None).is_err());
    }

    #[test]
    fn one_answer_with_new_rows_is_undone_at_once() {
        let mut s = linked();
        let before = all(&s);
        let depth = s.depth();
        s.set(at("A2"), "11");
        s.insert(Axis::Rows, 3, 1, Some(2)).unwrap();
        s.set(at("A4"), "7");
        s.delete(Axis::Rows, 4, 1);
        s.on(1, |s| s.set(at("B1"), "x"));
        // Сдвинутое не считается изменённым.
        let changed: Vec<String> = s.changed(depth).into_iter().map(|(page, p)| format!("{page}:{p}")).collect();
        assert_eq!(changed, ["1:A2", "1:A4", "2:B1"]);
        s.join(depth);
        assert_eq!(s.depth(), depth + 1);
        s.undo();
        assert_eq!(all(&s), before);
        s.redo();
        assert_eq!((s.input(at("A4")), s.input(at("A6"))), ("7", "=SUM(A2:A4)"));
    }

    /// Случайные вставки, удаления и правки: отмена возвращает всё как было.
    #[test]
    fn undo_survives_any_mix_of_changes() {
        let mut s = linked();
        let mut seed = 21_u32;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 8) as usize % n
        };
        let (mut history, start) = (vec![all(&s)], s.depth());
        for _ in 0..80 {
            let page = next(2);
            let (axis, i, n) = (if next(3) == 0 { Axis::Cols } else { Axis::Rows }, next(7), 1 + next(2));
            let (p, v) = (Pos::new(next(9), next(4)), next(50).to_string());
            let kind = next(4);
            s.on(page, |s| match kind {
                0 => s.insert(axis, i, n, i.checked_sub(1)).unwrap(),
                1 => s.delete(axis, i, n),
                2 => s.set(p, v),
                _ => s.set(p, format!("=Sheet1!A{}+B{}", 1 + i, 2 + n)),
            });
            history.push(all(&s));
        }
        let last = history.pop().unwrap();
        for was in history.iter().rev() {
            assert!(s.undo());
            assert_eq!(all(&s), *was);
        }
        while s.redo() {}
        assert_eq!(all(&s), last);
        s.join(start + 5);
        s.undo();
        assert_eq!(all(&s), history[5]);
    }
}
