//! Лист: ячейки, их оформление, пересчёт и отмена.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use crate::format::{self, Format};
use crate::formula::{COLS, CalcError, Expr, Lookup, Pos, ROWS, Range, Value, shift};

const UNDO_LIMIT: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HAlign {
    Left,
    Center,
    Right,
}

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
    pub align: Option<HAlign>,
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
        st.fill = self.fill.unwrap_or(st.fill);
        st.align = self.align.unwrap_or(st.align);
    }
}

type Cells = BTreeMap<Pos, Cell>;

/// Шаг отмены: какими были ячейки, которые он изменил. `None`, если ячейки не было.
/// Копия всего листа на каждый шаг не годится: на десяти тысячах строк это сотни мегабайт.
type Step = BTreeMap<Pos, Option<Cell>>;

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
                Ok(e) => Content::Formula(Rc::new(e)),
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

#[derive(Default)]
pub struct Sheet {
    cells: Cells,
    values: HashMap<Pos, Value>,
    /// Что показывает Google, если лист связан с ним.
    given: HashMap<Pos, Given>,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// Глубина отмены. В отличие от `undo.len()` не упирается в предел, когда старые шаги выпадают.
    depth: usize,
    /// Растёт с каждой правкой: по нему автосохранение узнаёт, что лист изменился.
    revision: u64,
}

impl Lookup for HashMap<Pos, Value> {
    fn value(&self, p: Pos) -> Value {
        self.get(&p).cloned().unwrap_or_default()
    }
}

/// Сводка по выделению для плашки внизу окна.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Summary {
    pub sum: f64,
    pub average: f64,
    pub count: usize,
    pub format: Format,
}

impl Sheet {
    pub fn input(&self, p: Pos) -> &str {
        self.cells.get(&p).map_or("", |c| &c.input)
    }

    pub fn style(&self, p: Pos) -> Style {
        self.cells.get(&p).map(|c| c.style).unwrap_or_default()
    }

    pub fn value(&self, p: Pos) -> Value {
        self.values.value(p)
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

    pub fn summary(&self, r: Range) -> Option<Summary> {
        let nums: Vec<(Pos, f64)> = self
            .cells
            .range(Pos::new(r.lo.row, 0)..=Pos::new(r.hi.row, usize::MAX))
            .filter(|(p, _)| r.contains(**p))
            .filter_map(|(p, _)| match self.values.get(p) {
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
            self.write(p, input);
        }
        self.recalc();
    }

    pub fn set(&mut self, p: Pos, input: impl Into<String>) {
        self.set_many([(p, input.into())]);
    }

    pub fn restyle(&mut self, r: Range, f: impl Fn(&mut Style)) {
        self.checkpoint();
        for p in r.cells() {
            f(&mut self.cell_mut(p).style);
        }
    }

    pub fn clear(&mut self, r: Range) {
        let filled: Vec<_> = r.cells().filter(|p| !self.input(*p).is_empty()).collect();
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
            self.write(p, input);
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
            .map(|p| match self.cells.get(p).map(|c| &c.content) {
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
            self.write(p, input);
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
            if let Some(style) = style {
                self.cell_mut(p).style = style;
            }
            self.write(p, input);
        }
        self.recalc();
    }

    /// Правый нижний угол занятой области.
    pub fn last_used(&self) -> Pos {
        self.cells.keys().fold(Pos::default(), |a, b| Range::new(a, *b).hi)
    }

    /// Выделение целых столбцов не должно заводить по тысяче пустых ячеек на столбец: оформляем
    /// до последней заполненной строки, но не меньше одной.
    pub fn used(&self, r: Range) -> Range {
        if r.hi.row - r.lo.row + 1 < ROWS && r.hi.col - r.lo.col + 1 < COLS {
            return r;
        }
        let last = self.last_used();
        let hi = Pos::new(r.hi.row.min(last.row).max(r.lo.row), r.hi.col.min(last.col).max(r.lo.col));
        Range::new(r.lo, hi)
    }

    pub fn contains_text(&self, lower: &str) -> bool {
        self.cells.values().any(|c| c.input.to_lowercase().contains(lower))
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

    /// Возвращает ячейки к записанному в шаге и отдаёт обратный шаг.
    fn travel(&mut self, step: Step) -> Step {
        let back = step
            .into_iter()
            .map(|(p, old)| {
                let now = match old {
                    Some(cell) => self.cells.insert(p, cell),
                    None => self.cells.remove(&p),
                };
                (p, now)
            })
            .collect();
        self.revision += 1;
        self.recalc();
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

    /// Ячейки, в которых есть ввод или оформление.
    pub fn cells(&self) -> impl Iterator<Item = (Pos, &str, Style)> {
        self.cells.iter().map(|(p, c)| (*p, c.input.as_str(), c.style))
    }

    /// Собирает лист из сохранённых ячеек, без истории отмены.
    pub fn from_cells(cells: impl IntoIterator<Item = (Pos, String, Style)>) -> Self {
        let mut s = Self::default();
        for (p, input, style) in cells {
            let cell = s.cells.entry(p).or_default();
            cell.write(input);
            // После записи: иначе «$5» вернуло бы денежный формат ячейке, где его сняли.
            cell.style = style;
        }
        s.recalc();
        s
    }

    /// Начинает шаг отмены. Дальше ячейки меняются только через [`Self::cell_mut`].
    fn checkpoint(&mut self) {
        self.revision += 1;
        self.redo.clear();
        if self.undo.len() == UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.undo.push(Step::new());
        self.depth += 1;
    }

    pub fn depth(&self) -> usize {
        self.depth
    }

    /// Ячейки, изменённые после глубины `depth`, по строкам.
    pub fn changed(&self, depth: usize) -> Vec<Pos> {
        let steps = self.depth.saturating_sub(depth).min(self.undo.len());
        let mut was = Step::new();
        for (p, old) in self.undo[self.undo.len() - steps..].iter().flatten() {
            was.entry(*p).or_insert_with(|| old.clone());
        }
        let look = |c: Option<&Cell>| c.map(|c| (c.input.clone(), c.style)).unwrap_or_default();
        let mut out: Vec<Pos> = was.iter().filter(|(p, old)| look(old.as_ref()) != look(self.cells.get(p))).map(|(p, _)| *p).collect();
        out.sort_by_key(|p| (p.row, p.col));
        out
    }

    /// Склеивает в один шаги отмены, сделанные глубже `depth`.
    pub fn join(&mut self, depth: usize) {
        let steps = self.depth.saturating_sub(depth).min(self.undo.len());
        if steps < 2 {
            return;
        }
        let mut whole = Step::new();
        for step in self.undo.drain(self.undo.len() - steps..) {
            for (p, old) in step {
                // Прежнее содержимое знает самый ранний шаг.
                whole.entry(p).or_insert(old);
            }
        }
        self.undo.push(whole);
        self.depth = depth + 1;
    }

    /// Ячейка для правки. Прежнее содержимое попадает в текущий шаг отмены.
    fn cell_mut(&mut self, p: Pos) -> &mut Cell {
        if let Some(step) = self.undo.last_mut() {
            step.entry(p).or_insert_with(|| self.cells.get(&p).cloned());
        }
        self.cells.entry(p).or_default()
    }

    fn write(&mut self, p: Pos, input: String) {
        self.cell_mut(p).write(input);
    }

    /// Содержимое ячейки для сравнения с Google.
    pub fn entry(&self, p: Pos) -> Entry {
        match self.cells.get(&p) {
            None | Some(Cell { content: Content::Empty, .. }) => Entry::Empty,
            Some(Cell { content: Content::Const(v), .. }) => Entry::Const(v.clone()),
            Some(c) => Entry::Formula(c.input.clone()),
        }
    }

    /// Принимает чужие правки и свежие результаты Google. В историю они не попадают, но и прежние
    /// состояния получают их же: иначе отмена своей правки откатила бы чужую.
    pub fn adopt(&mut self, patches: &[(Pos, Patch)], given: HashMap<Pos, Given>) {
        for (p, patch) in patches {
            patch.apply(self.cells.entry(*p).or_default());
            // Шаг, который ячейку не трогал, вернёт её уже с чужой правкой.
            for old in self.undo.iter_mut().chain(&mut self.redo).filter_map(|step| step.get_mut(p)) {
                patch.apply(old.get_or_insert_default());
            }
        }
        self.revision += u64::from(!patches.is_empty());
        self.given = given;
        self.recalc();
    }

    /// Полный пересчёт в порядке зависимостей (алгоритм Кана). Обход итеративный, поэтому длинная
    /// цепочка ссылок не упирается в стек, а всё, что осталось после обхода, стоит в цикле или
    /// ссылается на него.
    fn recalc(&mut self) {
        self.values.clear();
        // Ячейки, которые в Google отличаются: результатам, что зависят от них, верить уже нельзя.
        let mut stale: HashSet<Pos> = HashSet::new();
        if !self.given.is_empty() {
            let differs = |p: &&Pos| !is_same(self.cells.get(p), self.given.get(p).map(|g| &g.entry));
            stale.extend(self.cells.keys().chain(self.given.keys()).filter(differs));
            // Результаты формул массива лежат в пустых ячейках.
            for (p, g) in self.given.iter().filter(|(p, g)| g.entry == Entry::Empty && !stale.contains(p)) {
                self.values.insert(*p, g.value.clone());
            }
        }
        let changed = stale.clone();
        let mut waiting: HashMap<Pos, usize> = HashMap::new();
        let mut users: HashMap<Pos, Vec<Pos>> = HashMap::new();
        for (p, cell) in &self.cells {
            match &cell.content {
                Content::Empty => {}
                Content::Const(v) => {
                    self.values.insert(*p, v.clone());
                }
                Content::Broken(e) => {
                    // Формулу, которую здесь не разобрать, посчитал Google.
                    let given = self.given.get(p).filter(|_| !stale.contains(p));
                    self.values.insert(*p, given.map_or(Value::Err(*e), |g| g.value.clone()));
                }
                Content::Formula(e) => {
                    let mut refs = Vec::new();
                    e.refs(&mut refs);
                    let mut n = 0;
                    for dep in refs.into_iter().flat_map(Range::cells) {
                        if matches!(self.cells.get(&dep), Some(Cell { content: Content::Formula(_), .. })) {
                            users.entry(dep).or_default().push(*p);
                            n += 1;
                        } else if changed.contains(&dep) {
                            stale.insert(*p);
                        }
                    }
                    waiting.insert(*p, n);
                }
            }
        }
        let mut ready: Vec<Pos> = waiting.iter().filter(|(_, n)| **n == 0).map(|(p, _)| *p).collect();
        while let Some(p) = ready.pop() {
            waiting.remove(&p);
            if let Some(Cell { content: Content::Formula(e), .. }) = self.cells.get(&p) {
                let given = self.given.get(&p).filter(|g| g.entry != Entry::Empty);
                let v = match given {
                    Some(g) if !stale.contains(&p) => g.value.clone(),
                    // Устаревший результат полезнее ошибки: Google скоро пришлёт новый.
                    Some(g) if !changed.contains(&p) && !e.supported() => g.value.clone(),
                    _ => e.eval(&self.values),
                };
                self.values.insert(p, v);
            }
            for user in users.remove(&p).unwrap_or_default() {
                if stale.contains(&p) {
                    stale.insert(user);
                }
                if let Some(n) = waiting.get_mut(&user) {
                    *n -= 1;
                    if *n == 0 {
                        ready.push(user);
                    }
                }
            }
        }
        for p in waiting.into_keys() {
            self.values.insert(p, Value::Err(CalcError::Cycle));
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
}
