//! Вычисление формул: значения листов на время пересчёта, приведение типов и вызов функций.
//!
//! Поведение здесь то же, что у Excel: какие типы к чему приводятся, что пропускается в диапазонах и какая
//! ошибка получается. От этого зависит, совпадёт ли число на экране с тем, что в файле.

mod criteria;
mod date;
mod functions;
mod lookup;
mod math;
mod money;
pub(crate) mod numfmt;
mod stat;
mod text;

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;

pub use functions::{ALL, Function, canonical, english, find, map_calls, prefixed, unprefixed};

use crate::format;
use crate::formula::{Array, COLS, CalcError, Expr, Op, Pos, ROWS, Range, Value};

type Res<T = Value> = Result<T, CalcError>;

/// Длиннее текста в ячейке Excel не бывает. Без предела цепочка `=A1&A1` заняла бы всю память.
const LONGEST: usize = 32_767;

/// Ограничиваем временные массивы, не сами ссылки: `A:A*1:1` иначе занимает сотни мегабайт.
const MAX_VALUES: usize = 500_000;

/// Момент пересчёта: от него зависят `TODAY`, `NOW` и `RAND`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moment {
    /// Местное время порядковым номером Excel.
    pub now: f64,
    pub seed: u64,
}

impl Moment {
    pub fn now() -> Self {
        let ms = shelf::now();
        let local = ms.div_euclid(1000) + i64::from(rune::LocalTime::at(ms).offset);
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
        Self { now: local as f64 / 86_400.0 + format::EPOCH, seed }
    }
}

/// Ячейка книги: лист и место на нём.
pub type At = (usize, Pos);

/// Столбец листа до последней занятой строки.
#[derive(Default)]
struct Column {
    cells: Vec<Value>,
    /// Ближайшая строка не выше этой, где формула ещё не посчитана. Пути сокращаются на ходу, поэтому
    /// вопрос «всё ли готово в диапазоне» почти ничего не стоит. Пусто, если формул в столбце нет.
    next: Vec<Cell<u32>>,
    // Отдельно от значений: вчерашний результат нельзя сверять даже у зависимых формул.
    volatile: std::collections::BTreeSet<usize>,
    stale: std::collections::BTreeSet<usize>,
}

impl Column {
    fn waiting(&self, from: usize) -> usize {
        let last = self.next.len();
        let mut at = from;
        while at < last {
            let to = self.next[at].get() as usize;
            if to == at {
                break;
            }
            if to < last {
                self.next[at].set(self.next[to].get());
            }
            at = to;
        }
        at
    }
}

/// Значения всех листов на время одного пересчёта.
#[derive(Default)]
pub struct Board {
    sheets: Vec<Vec<Column>>,
    source: Option<Requests>,
    names: HashMap<String, usize>,
    pub moment: Moment,
    /// Формулы с `SUBTOTAL`: другие такие формулы их пропускают.
    pub(crate) hidden: Vec<std::collections::BTreeSet<usize>>,
    subtotals: Vec<std::collections::HashSet<Pos>>,
    index: RefCell<lookup::Memo>,
    /// Непосчитанная ячейка, которую попросила функция со ссылкой, известной только при вычислении.
    missed: Cell<Option<At>>,
    pub volatile: Cell<bool>,
    pub stale: Cell<bool>,
}

impl Default for Moment {
    fn default() -> Self {
        Self { now: 0.0, seed: 0 }
    }
}

const BLANK: &Value = &Value::Empty;

impl Board {
    pub fn new(sheets: usize, names: HashMap<String, usize>, moment: Moment) -> Self {
        let sheets_ = (0..sheets).map(|_| Vec::new()).collect();
        Self {
            sheets: sheets_,
            names,
            moment,
            hidden: vec![Default::default(); sheets],
            subtotals: vec![Default::default(); sheets],
            ..Self::default()
        }
    }

    /// Место листа по имени в формуле.
    pub fn sheet(&self, name: &str) -> Option<usize> {
        let id = self.names.get(name).or_else(|| self.names.get(&name.to_lowercase())).copied();
        if let Some(src) = &self.source
            && id.is_none()
            && !src.absent.iter().any(|n| n == name)
        {
            src.names.borrow_mut().push(name.to_owned());
        }
        id
    }

    fn column(&mut self, sheet: usize, col: usize) -> &mut Column {
        let cols = &mut self.sheets[sheet];
        if cols.len() <= col {
            cols.resize_with(col + 1, Column::default);
        }
        &mut cols[col]
    }

    pub fn put(&mut self, (sheet, p): At, v: Value) {
        let c = self.column(sheet, p.col);
        if c.cells.len() <= p.row {
            c.cells.resize(p.row + 1, Value::Empty);
        }
        c.cells[p.row] = v;
    }

    pub fn mark(&mut self, (i, p): At, volatile: bool, stale: bool) {
        if volatile {
            self.column(i, p.col).volatile.insert(p.row);
        }
        if stale {
            self.column(i, p.col).stale.insert(p.row);
        }
    }

    /// В ячейке формула, и её ещё предстоит посчитать.
    pub fn expect(&mut self, at: At, e: &Expr) {
        self.put(at, Value::Empty);
        if e.uses(&["SUBTOTAL", "AGGREGATE"]) {
            self.subtotals[at.0].insert(at.1);
        }
        let c = self.column(at.0, at.1.col);
        // Строки до этой без формул: каждая сразу отсылает к следующей.
        while c.next.len() <= at.1.row {
            let i = c.next.len();
            c.next.push(Cell::new(i as u32 + 1));
        }
        c.next[at.1.row].set(at.1.row as u32);
    }

    /// Записывает результат формулы.
    pub fn settle(&mut self, at: At, v: Value) {
        self.put(at, v);
        let c = self.column(at.0, at.1.col);
        c.next[at.1.row].set(at.1.row as u32 + 1);
    }

    /// Первая непосчитанная формула в диапазоне.
    pub fn waiting(&self, sheet: usize, r: Range) -> Option<At> {
        let cols = &self.sheets[sheet];
        (r.lo.col..=r.hi.col.min(cols.len().checked_sub(1)?)).find_map(|col| {
            let row = cols[col].waiting(r.lo.row);
            (row <= r.hi.row && row < cols[col].next.len()).then_some((sheet, Pos::new(row, col)))
        })
    }

    fn at(&self, sheet: usize, p: Pos) -> &Value {
        self.sheets[sheet].get(p.col).and_then(|c| c.cells.get(p.row)).unwrap_or(BLANK)
    }

    /// Сколько строк листа заняты в этих столбцах.
    fn used(&self, a: Area) -> usize {
        let cols = &self.sheets[a.sheet];
        let last = |c: usize| cols.get(c).map_or(0, |c| c.cells.len());
        (a.range.lo.col..=a.range.hi.col.min(cols.len())).map(last).max().unwrap_or(0)
    }

    /// Значения после пересчёта: место и значение. Доска при этом пустеет.
    pub fn take(&mut self, sheet: usize) -> impl Iterator<Item = (Pos, Value)> {
        let cols = std::mem::take(&mut self.sheets[sheet]);
        cols.into_iter()
            .enumerate()
            .flat_map(|(col, c)| c.cells.into_iter().enumerate().map(move |(row, v)| (Pos::new(row, col), v)))
            .filter(|(_, v)| *v != Value::Empty)
    }

    /// Значение формулы `e` из ячейки `here`. Ошибка это ячейка, которую нужно посчитать раньше: заранее
    /// её знать нельзя, если адрес вычисляют `OFFSET`, `INDIRECT` или диапазон вида `A1:INDEX(…)`.
    pub fn eval(&self, e: &Expr, here: At) -> Result<Value, At> {
        self.missed.set(None);
        self.volatile.set(e.is_volatile());
        self.stale.set(false);
        let cx = Cx { board: self, here, count: Cell::new(0) };
        let v = cx.single(cx.val(e, false));
        match self.missed.take() {
            Some(at) => Err(at),
            None => Ok(match v {
                // Ссылка на пустую ячейку даёт ноль.
                Value::Empty => Value::Num(0.0),
                Value::Num(n) if !n.is_finite() => Value::Err(CalcError::Num),
                Value::Text(t) if t.len() > LONGEST && t.chars().count() > LONGEST => Value::Err(CalcError::Value),
                v => v,
            }),
        }
    }
}

/// Вне книги `Lookup` не даёт обхода занятых ячеек. Запрашиваем у него только те листы и
/// прямоугольники, до которых дошло вычисление, в том числе через OFFSET и INDIRECT.
#[derive(Default)]
struct Requests {
    loaded: Vec<Area>,
    absent: Vec<String>,
    areas: RefCell<Vec<Area>>,
    names: RefCell<Vec<String>>,
}

pub(super) fn standalone(e: &Expr, source: &dyn crate::formula::Lookup) -> Value {
    let mut board = Board::new(1, HashMap::new(), Moment::now());
    let mut sheets = vec![source];
    let mut requests = Requests::default();
    loop {
        board.source = Some(requests);
        let value = board.eval(e, (0, Pos::default())).unwrap_or(Value::Err(CalcError::Cycle));
        requests = board.source.take().unwrap_or_default();
        if requests.names.get_mut().is_empty() && requests.areas.get_mut().is_empty() {
            return value;
        }
        for name in requests.names.take() {
            let Some(sheet) = source.far(&name) else {
                requests.absent.push(name);
                continue;
            };
            if board.sheet(&name).is_none() {
                board.names.insert(name.to_lowercase(), sheets.len());
                sheets.push(sheet);
                board.sheets.push(Vec::new());
                board.hidden.push(Default::default());
                board.subtotals.push(Default::default());
            }
        }
        *board.index.get_mut() = lookup::Memo::default();
        for a in requests.areas.take() {
            if requests.loaded.contains(&a) {
                continue;
            }
            for p in a.range.cells() {
                let v = sheets[a.sheet].value(p);
                if v != Value::Empty {
                    board.put((a.sheet, p), v);
                }
            }
            requests.loaded.push(a);
        }
    }
}

/// Прямоугольник ячеек одного листа.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Area {
    sheet: usize,
    range: Range,
}

impl Area {
    fn rows(&self) -> usize {
        self.range.hi.row - self.range.lo.row + 1
    }

    fn cols(&self) -> usize {
        self.range.hi.col - self.range.lo.col + 1
    }
}

/// Значение части формулы: одно, ссылка на ячейки или массив.
#[derive(Clone, Debug)]
enum Val {
    One(Value),
    Area(Area),
    Many(Arc<Array>),
}

impl From<Value> for Val {
    fn from(v: Value) -> Self {
        Self::One(v)
    }
}

impl From<f64> for Val {
    fn from(n: f64) -> Self {
        Self::One(Value::Num(n))
    }
}

impl From<Array> for Val {
    fn from(mut a: Array) -> Self {
        if a.cells.len() == 1 { Self::One(a.cells.remove(0)) } else { Self::Many(Arc::new(a)) }
    }
}

/// Откуда вычисляется формула.
struct Cx<'a> {
    board: &'a Board,
    here: At,
    /// Сколько раз формула уже попросила случайное число.
    count: Cell<u64>,
}

/// Прямоугольник значений, откуда бы они ни взялись.
#[derive(Clone, Copy)]
struct View<'a> {
    board: &'a Board,
    val: &'a Val,
}

impl<'a> View<'a> {
    fn rows(self) -> usize {
        match self.val {
            Val::One(_) => 1,
            Val::Area(a) => a.rows(),
            Val::Many(a) => a.rows,
        }
    }

    fn cols(self) -> usize {
        match self.val {
            Val::One(_) => 1,
            Val::Area(a) => a.cols(),
            Val::Many(a) => a.cols,
        }
    }

    fn len(self) -> usize {
        self.rows() * self.cols()
    }

    /// Сколько строк сверху чем-то заняты: ниже только пустые ячейки.
    fn used(self) -> usize {
        match self.val {
            Val::Area(a) => self.board.used(*a).saturating_sub(a.range.lo.row).min(a.rows()),
            _ => self.rows(),
        }
    }

    fn get(self, row: usize, col: usize) -> &'a Value {
        match self.val {
            Val::One(v) => v,
            Val::Area(a) => self.board.at(a.sheet, Pos::new(a.range.lo.row + row, a.range.lo.col + col)),
            Val::Many(a) => &a.cells[row * a.cols + col],
        }
    }

    /// Занятые значения по строкам.
    fn iter(self) -> impl Iterator<Item = &'a Value> {
        (0..self.used()).flat_map(move |r| (0..self.cols()).map(move |c| self.get(r, c)))
    }

    /// Строка это или столбец: место значения номер `i`.
    fn nth(self, i: usize) -> &'a Value {
        if self.rows() == 1 { self.get(0, i) } else { self.get(i, 0) }
    }

    fn is_line(self) -> bool {
        self.rows() == 1 || self.cols() == 1
    }

    fn part(self, row: usize, col: usize, rows: usize, cols: usize) -> Val {
        match self.val {
            Val::Area(a) => {
                let lo = Pos::new(a.range.lo.row + row, a.range.lo.col + col);
                Val::Area(Area { sheet: a.sheet, range: Range { lo, hi: Pos::new(lo.row + rows - 1, lo.col + cols - 1) } })
            }
            _ => {
                let cells = (row..row + rows).flat_map(|r| (col..col + cols).map(move |c| self.get(r, c).clone())).collect();
                Array { rows, cols, cells }.into()
            }
        }
    }
}

impl<'a> Cx<'a> {
    fn view<'b>(&self, val: &'b Val) -> View<'b>
    where
        'a: 'b,
    {
        View { board: self.board, val }
    }

    /// Одно значение там, где ждут его. Из диапазона берётся ячейка своей строки или столбца, как это
    /// делает Excel с обычными, не массивными формулами.
    fn single(&self, v: Val) -> Value {
        match v {
            Val::One(v) => v,
            Val::Many(a) => a.cells.first().cloned().unwrap_or_default(),
            Val::Area(a) => {
                let (lo, hi, here) = (a.range.lo, a.range.hi, self.here.1);
                let p = if lo == hi {
                    lo
                } else if lo.col == hi.col && (lo.row..=hi.row).contains(&here.row) {
                    Pos::new(here.row, lo.col)
                } else if lo.row == hi.row && (lo.col..=hi.col).contains(&here.col) {
                    Pos::new(lo.row, here.col)
                } else {
                    return Value::Err(CalcError::Value);
                };
                self.board.at(a.sheet, p).clone()
            }
        }
    }

    /// Операнд действия или простой аргумент: одно значение, а внутри массивной функции и массив.
    fn operand(&self, v: Val, array: bool) -> Val {
        match v {
            Val::Area(a) if array && a.range.lo != a.range.hi => {
                if a.rows() * a.cols() > MAX_VALUES {
                    return Value::Err(CalcError::Num).into();
                }
                let view = self.view(&v);
                let cells = (0..a.rows()).flat_map(|r| (0..a.cols()).map(move |c| view.get(r, c).clone())).collect();
                Val::Many(Arc::new(Array { rows: a.rows(), cols: a.cols(), cells }))
            }
            Val::Many(_) => v,
            v => Val::One(self.single(v)),
        }
    }

    /// `array` значит, что диапазоны в действиях раскрываются целиком: так внутри `SUM(A1:A9*B1:B9)`.
    fn val(&self, e: &Expr, array: bool) -> Val {
        // Длинная цепочка `1+1+1+…` растёт влево, поэтому левый край обходим без рекурсии.
        if self.board.missed.get().is_some() {
            return Val::One(Value::Err(CalcError::Cycle));
        }
        let mut spine = Vec::new();
        let mut e = e;
        while let Expr::Bin(b) = e {
            spine.push((b.0, &b.2));
            e = &b.1;
        }
        if spine.is_empty() {
            return self.leaf(e, array);
        }
        let mut left = self.operand(self.val(e, array), array);
        for (op, right) in spine.into_iter().rev() {
            let right = self.operand(self.val(right, array), array);
            left = lift(&[left, right], |v| binary(op, &v[0], &v[1]));
        }
        left
    }

    fn leaf(&self, e: &Expr, array: bool) -> Val {
        let one =
            |e: &Expr, f: fn(f64) -> f64| lift(&[self.operand(self.val(e, array), array)], |v| Ok(Value::Num(f(v[0].num()?))));
        match e {
            Expr::Lit(v) => Val::One(v.clone()),
            Expr::Array(a) if a.rows == 0 || a.cols == 0 || a.rows.checked_mul(a.cols) != Some(a.cells.len()) => {
                Value::Err(CalcError::Value).into()
            }
            Expr::Array(a) => Val::Many(Arc::clone(a)),
            Expr::Cell(_) | Expr::Range(_) | Expr::Far(_) => match self.place(e) {
                Ok(a) => self.dynamic(a),
                Err(e) => Val::One(Value::Err(e)),
            },
            Expr::Span(b) => {
                let ends = (self.val(&b.0, array), self.val(&b.1, array));
                let (Val::Area(a), Val::Area(b)) = ends else { return Val::One(Value::Err(CalcError::Value)) };
                if a.sheet != b.sheet {
                    return Val::One(Value::Err(CalcError::Value));
                }
                self.dynamic(Area { sheet: a.sheet, range: a.range.join(b.range) })
            }
            Expr::Neg(e) => one(e, |n| -n),
            Expr::Percent(e) => one(e, |n| n / 100.0),
            Expr::Bin(_) => unreachable!("действия разбирает `val`"),
            Expr::Call(name, args) => self.call(name, args, array).unwrap_or_else(|e| Val::One(Value::Err(e))),
        }
    }

    /// Место, на которое смотрит ссылка.
    fn place(&self, e: &Expr) -> Res<Area> {
        match e {
            Expr::Cell(p) => Ok(Area { sheet: self.here.0, range: Range { lo: *p, hi: *p } }),
            Expr::Range(r) => Ok(Area { sheet: self.here.0, range: *r }),
            Expr::Far(f) => Ok(Area { sheet: self.board.sheet(&f.0).ok_or(CalcError::Ref)?, ..self.place(&f.1)? }),
            _ => Err(CalcError::Value),
        }
    }

    /// Диапазон, о котором заранее не знали: в нём могут быть ещё не посчитанные формулы.
    fn dynamic(&self, a: Area) -> Val {
        if a.range.hi.row >= ROWS || a.range.hi.col >= COLS {
            return Val::One(Value::Err(CalcError::Ref));
        }
        if let Some(src) = &self.board.source
            && !src.loaded.contains(&a)
        {
            src.areas.borrow_mut().push(a);
            return Val::One(Value::Err(CalcError::Ref));
        }
        if let Some(at) = self.board.waiting(a.sheet, a.range) {
            self.board.missed.set(Some(at));
            return Val::One(Value::Err(CalcError::Cycle));
        }
        for col in a.range.lo.col..=a.range.hi.col {
            let Some(c) = self.board.sheets[a.sheet].get(col) else { break };
            let rows = a.range.lo.row..=a.range.hi.row;
            if !c.volatile.is_empty() && c.volatile.range(rows.clone()).next().is_some() {
                self.board.volatile.set(true);
            }
            if !c.stale.is_empty() && c.stale.range(rows).next().is_some() {
                self.board.stale.set(true);
            }
        }
        Val::Area(a)
    }

    fn call(&self, name: &str, args: &[Expr], array: bool) -> Res<Val> {
        let f = find(name).ok_or(CalcError::Name)?;
        if !f.takes(args.len()) {
            return Err(CalcError::Value);
        }
        let run = match f.run {
            functions::Run::Lazy => return self.lazy(name, args, array),
            functions::Run::Each(run) => Err(run),
            functions::Run::Wide(run) => Ok(run),
        };
        let mut vals = Vec::with_capacity(args.len());
        // Какие аргументы сами оказались массивами: по ним функция вызывается много раз.
        let mut many = Vec::new();
        for (i, a) in args.iter().enumerate() {
            let class = f.class(i);
            let v = match class {
                b'f' if a.is_reference() => Val::Area(self.place(a)?),
                b'f' | b'r' | b'a' => self.val(a, true),
                _ => {
                    let v = self.operand(self.val(a, array), array);
                    if let Val::Many(_) = v {
                        many.push(i);
                    }
                    v
                }
            };
            if let (Val::One(Value::Err(e)), b'v' | b'r' | b'f') = (&v, class) {
                return Err(*e);
            }
            vals.push(v);
        }
        if many.is_empty() {
            return match run {
                Err(run) => {
                    let args: Vec<Value> = vals.into_iter().map(|v| self.single(v)).collect();
                    run(self, &args).map(Val::One)
                }
                Ok(run) => run(self, &vals),
            };
        }
        let picked: Vec<Val> = many.iter().map(|i| vals[*i].clone()).collect();
        Ok(lift(&picked, |now| {
            let mut args = vals.clone();
            for (i, v) in many.iter().zip(now) {
                if let (Value::Err(e), b'v') = (v, f.class(*i)) {
                    return Err(*e);
                }
                args[*i] = Val::One(v.clone());
            }
            match run {
                Err(run) => run(self, &args.into_iter().map(|v| self.single(v)).collect::<Vec<_>>()),
                Ok(run) => run(self, &args).map(|v| self.single(v)),
            }
        }))
    }

    /// Функции, у которых вычисляются не все аргументы.
    fn lazy(&self, name: &str, args: &[Expr], array: bool) -> Res<Val> {
        let value = |i: usize| self.operand(self.val(&args[i], array), array);
        match name {
            "IF" => {
                let test = value(0);
                let rest = |yes: bool| match (yes, args.get(2)) {
                    (true, _) => self.val(&args[1], array),
                    (false, Some(e)) => self.val(e, array),
                    (false, None) => Value::Bool(false).into(),
                };
                let Val::Many(tests) = &test else { return Ok(rest(self.single(test).truthy()?)) };
                // Из массива условий получается массив, и нужны обе ветви.
                let (yes, no) = (self.operand(rest(true), array), self.operand(rest(false), array));
                Ok(lift(&[Val::Many(Arc::clone(tests)), yes, no], |v| {
                    let v = if v[0].truthy()? { &v[1] } else { &v[2] };
                    Ok(v.clone())
                }))
            }
            "IFERROR" | "IFNA" => {
                let caught = |e: CalcError| name == "IFERROR" || e == CalcError::Na;
                match value(0) {
                    Val::One(Value::Err(e)) if caught(e) => Ok(self.val(&args[1], array)),
                    v @ Val::One(_) => Ok(v),
                    v => {
                        let spare = value(1);
                        Ok(lift(&[v, spare], |v| {
                            Ok(if matches!(v[0], Value::Err(e) if caught(e)) { v[1].clone() } else { v[0].clone() })
                        }))
                    }
                }
            }
            "IFS" => {
                if !args.len().is_multiple_of(2) {
                    return Err(CalcError::Value);
                }
                for i in (0..args.len()).step_by(2) {
                    if self.single(value(i)).truthy()? {
                        return Ok(self.val(&args[i + 1], array));
                    }
                }
                Err(CalcError::Na)
            }
            "SWITCH" => {
                let what = self.single(value(0));
                if let Value::Err(e) = what {
                    return Err(e);
                }
                let pairs = (args.len() - 1) / 2;
                for i in 0..pairs {
                    let v = self.single(value(1 + 2 * i));
                    if let Value::Err(e) = v {
                        return Err(e);
                    }
                    if compare(&what, &v).is_eq() {
                        return Ok(self.val(&args[2 + 2 * i], array));
                    }
                }
                if args.len().is_multiple_of(2) { Ok(self.val(&args[args.len() - 1], array)) } else { Err(CalcError::Na) }
            }
            // CHOOSE
            _ => {
                let pick = |v: &Value| -> Res<usize> {
                    let n = v.num()?.trunc();
                    if n >= 1.0 && n < args.len() as f64 { Ok(n as usize) } else { Err(CalcError::Value) }
                };
                match value(0) {
                    Val::Many(_) if !array => Err(CalcError::Value),
                    v @ Val::Many(_) => Ok(lift(&[v], |v| Ok(self.single(self.val(&args[pick(&v[0])?], array))))),
                    v => Ok(self.val(&args[pick(&self.single(v))?], array)),
                }
            }
        }
    }

    /// Случайное число от нуля до единицы: своё у каждой ячейки и каждого вызова, но одно и то же, пока не
    /// наступит следующий пересчёт.
    fn random(&self) -> f64 {
        let n = self.count.get();
        self.count.set(n + 1);
        let (sheet, p) = self.here;
        let mut x = self.board.moment.seed;
        for part in [sheet as u64, p.row as u64, p.col as u64, n] {
            // splitmix64
            x = x.wrapping_add(part).wrapping_add(0x9E37_79B9_7F4A_7C15);
            x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            x ^= x >> 31;
        }
        (x >> 11) as f64 / (1_u64 << 53) as f64
    }
}

/// Применяет `f` к каждому набору значений. Одиночное значение, строка или столбец повторяются на весь
/// размер результата, а где значений не хватило, стоит `#N/A`.
fn lift(args: &[Val], f: impl Fn(&[Value]) -> Res) -> Val {
    let one = |v: Res| v.unwrap_or_else(Value::Err);
    if args.iter().all(|a| matches!(a, Val::One(_))) {
        let v: Vec<Value> = args.iter().map(|a| if let Val::One(v) = a { v.clone() } else { Value::Empty }).collect();
        return Val::One(one(f(&v)));
    }
    let size = |a: &Val| if let Val::Many(a) = a { (a.rows, a.cols) } else { (1, 1) };
    let rows = args.iter().map(|a| size(a).0).max().unwrap_or(1);
    let cols = args.iter().map(|a| size(a).1).max().unwrap_or(1);
    let get = |a: &Val, r: usize, c: usize| match a {
        Val::One(v) => v.clone(),
        Val::Many(a) => {
            let (r, c) = (if a.rows == 1 { 0 } else { r }, if a.cols == 1 { 0 } else { c });
            if r < a.rows && c < a.cols { a.cells[r * a.cols + c].clone() } else { Value::Err(CalcError::Na) }
        }
        Val::Area(_) => Value::Err(CalcError::Value),
    };
    if rows * cols > MAX_VALUES {
        return Value::Err(CalcError::Num).into();
    }
    let mut bytes = 0;
    let mut cells = Vec::with_capacity(rows * cols);
    let mut now = Vec::with_capacity(args.len());
    for (r, c) in (0..rows).flat_map(|r| (0..cols).map(move |c| (r, c))) {
        now.clear();
        now.extend(args.iter().map(|a| get(a, r, c)));
        let v = one(f(&now));
        if let Value::Text(t) = &v {
            bytes += t.len();
            if bytes > 16_000_000 {
                return Value::Err(CalcError::Num).into();
            }
        }
        cells.push(v);
    }
    Val::Many(Arc::new(Array { rows, cols, cells }))
}

// ── Приведение типов ────────────────────────────────────────────────────────────────────────────

impl Value {
    fn num(&self) -> Res<f64> {
        match self {
            Self::Empty => Ok(0.0),
            Self::Num(n) => Ok(*n),
            Self::Bool(b) => Ok(f64::from(u8::from(*b))),
            Self::Text(t) => format::number_in(t).ok_or(CalcError::Value),
            Self::Err(e) => Err(*e),
        }
    }

    fn truthy(&self) -> Res<bool> {
        match self {
            Self::Bool(b) => Ok(*b),
            Self::Text(t) if t.eq_ignore_ascii_case("true") => Ok(true),
            Self::Text(t) if t.eq_ignore_ascii_case("false") => Ok(false),
            Self::Text(_) => Err(CalcError::Value),
            other => Ok(other.num()? != 0.0),
        }
    }

    fn text(&self) -> Res<String> {
        Ok(match self {
            Self::Empty => String::new(),
            Self::Num(n) => format::plain(*n),
            Self::Text(t) => t.clone(),
            Self::Bool(b) => if *b { "TRUE" } else { "FALSE" }.into(),
            Self::Err(e) => return Err(*e),
        })
    }
}

/// Совпадают ли числа, если смотреть на 15 цифр: дальше Excel не различает, и `0.1+0.2=0.3` верно.
fn same(a: f64, b: f64) -> bool {
    a == b || (a - b).abs() <= a.abs().max(b.abs()) * 1e-14 && format::fifteen(a) == format::fifteen(b)
}

/// Порядок значений, как при сортировке в Excel: числа, текст, логические. Регистр букв не важен.
fn compare(a: &Value, b: &Value) -> Ordering {
    // Пустая ячейка подстраивается под то, с чем её сравнивают.
    let blank = |other: &Value| match other {
        Value::Text(_) => Value::Text(String::new()),
        Value::Bool(_) => Value::Bool(false),
        _ => Value::Num(0.0),
    };
    let rank = |v: &Value| match v {
        Value::Empty | Value::Num(_) => 0,
        Value::Text(_) => 1,
        Value::Bool(_) => 2,
        Value::Err(_) => 3,
    };
    match (a, b) {
        (Value::Num(x), Value::Num(y)) => {
            if same(*x, *y) {
                Ordering::Equal
            } else {
                x.partial_cmp(y).unwrap_or(Ordering::Equal)
            }
        }
        (Value::Text(x), Value::Text(y)) => words(x, y),
        (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
        (Value::Empty, Value::Empty) => Ordering::Equal,
        (Value::Empty, y) => compare(&blank(y), y),
        (x, Value::Empty) => compare(x, &blank(x)),
        _ => rank(a).cmp(&rank(b)),
    }
}

/// Порядок строк без учёта регистра.
fn words(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        let low = |s: &str| s.bytes().map(|b| b.to_ascii_lowercase()).collect::<Vec<_>>();
        return if a.eq_ignore_ascii_case(b) { Ordering::Equal } else { low(a).cmp(&low(b)) };
    }
    a.to_lowercase().cmp(&b.to_lowercase())
}

fn binary(op: Op, a: &Value, b: &Value) -> Res {
    if let Value::Err(e) = a {
        return Err(*e);
    }
    if let Value::Err(e) = b {
        return Err(*e);
    }
    let order = || compare(a, b);
    Ok(match op {
        Op::Add => Value::Num(near_zero(a.num()?, b.num()?)),
        Op::Sub => Value::Num(near_zero(a.num()?, -b.num()?)),
        Op::Mul => Value::Num(a.num()? * b.num()?),
        Op::Div => {
            let (n, d) = (a.num()?, b.num()?);
            if d == 0.0 {
                return Err(CalcError::Div0);
            }
            Value::Num(n / d)
        }
        Op::Pow => Value::Num(math::power(a.num()?, b.num()?)?),
        Op::Concat => Value::Text(joined(a.text()?, &b.text()?)?),
        Op::Eq => Value::Bool(order().is_eq()),
        Op::Ne => Value::Bool(order().is_ne()),
        Op::Lt => Value::Bool(order().is_lt()),
        Op::Le => Value::Bool(order().is_le()),
        Op::Gt => Value::Bool(order().is_gt()),
        Op::Ge => Value::Bool(order().is_ge()),
    })
    .and_then(|v| if matches!(v, Value::Num(n) if !n.is_finite()) { Err(CalcError::Num) } else { Ok(v) })
}

/// Сумма, в которой от разности почти равных чисел не остаётся мусора: `1.1-1-0.1` это ноль.
fn near_zero(a: f64, b: f64) -> f64 {
    let sum = a + b;
    if sum != 0.0 && sum.abs() < a.abs() * 1e-15 { 0.0 } else { sum }
}

fn joined(mut a: String, b: &str) -> Res<String> {
    a += b;
    if a.len() > LONGEST && a.chars().count() > LONGEST { Err(CalcError::Value) } else { Ok(a) }
}

/// Числа аргументов: в диапазонах и массивах текст, логические и пустые пропускаются, а записанное прямо в
/// вызове приводится к числу. Ошибка всплывает.
fn numbers(cx: &Cx, args: &[Val]) -> Res<Vec<f64>> {
    let mut out = Vec::new();
    for a in args {
        each_number(cx, a, |n| out.push(n))?;
    }
    Ok(out)
}

fn each_number(cx: &Cx, a: &Val, mut f: impl FnMut(f64)) -> Res<()> {
    if let Val::One(v) = a {
        f(v.num()?);
        return Ok(());
    }
    for v in cx.view(a).iter() {
        match v {
            Value::Num(n) => f(*n),
            Value::Err(e) => return Err(*e),
            _ => {}
        }
    }
    Ok(())
}

/// Необязательное число: пропущенный аргумент даёт значение по умолчанию.
fn number_or(args: &[Value], i: usize, usual: f64) -> Res<f64> {
    args.get(i).map_or(Ok(usual), Value::num)
}

/// Одно значение аргумента, который мог прийти ссылкой.
fn one<'a>(cx: &Cx<'a>, args: &[Val], i: usize) -> Option<Value> {
    args.get(i).map(|v| cx.single(v.clone()))
}

const _: () = assert!(ROWS < u32::MAX as usize);

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
