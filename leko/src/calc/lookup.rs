//! Поиск и ссылки: `VLOOKUP`, `MATCH`, `INDEX`, `OFFSET`.

use super::criteria::Pattern;
use super::*;
use std::rc::Rc;

/// Значение для точного поиска: без регистра и с точностью до 15 цифр.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Num(u64),
    /// Текст, похожий на число. Условия считают его числом, а поиск нет.
    Digits(u64),
    Text(String),
    Bool(bool),
}

impl Key {
    pub fn num(n: f64) -> Self {
        Self::Num(format::fifteen(n).to_bits())
    }

    pub fn text(t: &str) -> Self {
        Self::Text(t.to_lowercase())
    }

    fn of(v: &Value) -> Option<Self> {
        match v {
            Value::Num(n) => Some(Self::num(*n)),
            Value::Text(t) => Some(Self::text(t)),
            Value::Bool(b) => Some(Self::Bool(*b)),
            Value::Empty | Value::Err(_) => None,
        }
    }
}

/// Где в столбце какое значение стоит, по возрастанию строк.
type Index = HashMap<Key, Vec<u32>>;

/// Указатели столбцов, собранные за этот пересчёт. Без них десять тысяч `VLOOKUP` по десяти тысячам строк
/// просматривали бы сто миллионов ячеек.
#[derive(Default)]
pub struct Memo(HashMap<(usize, usize, usize, usize), Rc<Index>>);

fn index(board: &Board, a: Area) -> (Rc<Index>, usize) {
    let col = a.range.lo.col;
    // Один указатель на весь столбец годится любому диапазону в нём, но только когда столбец посчитан весь.
    let whole = Range { lo: Pos::new(0, col), hi: Pos::new(ROWS - 1, col) };
    let r = if board.waiting(a.sheet, whole).is_none() { whole } else { a.range };
    let key = (a.sheet, col, r.lo.row, r.hi.row);
    if let Some(i) = board.index.borrow().0.get(&key) {
        return (Rc::clone(i), r.lo.row);
    }
    let mut out = Index::new();
    if let Some(c) = board.sheets[a.sheet].get(col) {
        for (row, v) in c.cells.iter().enumerate().take(r.hi.row + 1).skip(r.lo.row) {
            let row = (row - r.lo.row) as u32;
            if let Value::Text(t) = v
                && t.starts_with(|c: char| !c.is_alphabetic())
                && let Some(n) = format::number_in(t)
            {
                out.entry(Key::Digits(format::fifteen(n).to_bits())).or_default().push(row);
            }
            if let Some(k) = Key::of(v) {
                out.entry(k).or_default().push(row);
            }
        }
    }
    let out = Rc::new(out);
    // Частичных диапазонов при накопительных суммах бывает по одному на каждую строку.
    if board.waiting(a.sheet, r).is_none() && (r == whole || board.index.borrow().0.len() < 32) {
        board.index.borrow_mut().0.insert(key, Rc::clone(&out));
    }
    (out, r.lo.row)
}

/// Строки столбца `a`, где стоит одно из значений, считая от его начала.
pub fn places(board: &Board, a: Area, keys: &[Key]) -> Vec<Vec<u32>> {
    let (index, from) = index(board, a);
    let (lo, hi) = ((a.range.lo.row - from) as u32, (a.range.hi.row - from) as u32);
    let list = |k: &Key| {
        let rows = index.get(k)?;
        let (i, j) = (rows.partition_point(|r| *r < lo), rows.partition_point(|r| *r <= hi));
        Some(rows[i..j].iter().map(|r| r - lo).collect())
    };
    keys.iter().filter_map(list).collect()
}

/// Первое или последнее место точного значения в строке или столбце.
fn exact(line: View, what: &Value, last: bool) -> Option<usize> {
    let key = Key::of(what)?;
    if let Val::Area(a) = line.val
        && a.cols() == 1
        && a.rows() > 8
    {
        let (index, from) = index(line.board, *a);
        let (lo, hi) = ((a.range.lo.row - from) as u32, (a.range.hi.row - from) as u32);
        let rows = index.get(&key)?;
        let at = if last { rows.partition_point(|r| *r <= hi).checked_sub(1)? } else { rows.partition_point(|r| *r < lo) };
        return rows.get(at).filter(|r| (lo..=hi).contains(r)).map(|r| (r - lo) as usize);
    }
    let len = if line.cols() == 1 { line.used() } else { line.len() };
    let hit = |i: &usize| Key::of(line.nth(*i)).as_ref() == Some(&key);
    if last { (0..len).rev().find(hit) } else { (0..len).find(hit) }
}

fn like(line: View, what: &str, last: bool) -> Option<usize> {
    let p = Pattern::new(what);
    let hit = |i: &usize| matches!(line.nth(*i), Value::Text(t) if p.matches(t));
    if last { (0..line.len()).rev().find(hit) } else { (0..line.len()).find(hit) }
}

fn same_kind(a: &Value, b: &Value) -> bool {
    matches!((a, b), (Value::Num(_), Value::Num(_)) | (Value::Text(_), Value::Text(_)) | (Value::Bool(_), Value::Bool(_)))
}

/// Последнее место в упорядоченной строке или столбце, где значение не больше искомого (`down`: не
/// меньше). Делит пополам, как Excel: на неупорядоченных данных ответ тоже должен получиться тот же.
fn nearest(line: View, what: &Value, down: bool) -> Option<usize> {
    let len = if line.cols() == 1 { line.used() } else { line.len() };
    let (mut lo, mut hi) = (0, len);
    let mut found = None;
    while lo < hi {
        let mid = usize::midpoint(lo, hi - 1);
        // Ячейки других типов в счёт не идут: берём ближайшую подходящую справа.
        let Some(at) = (mid..hi).find(|i| same_kind(line.nth(*i), what)) else {
            hi = mid;
            continue;
        };
        let order = compare(line.nth(at), what);
        if if down { order.is_ge() } else { order.is_le() } {
            found = Some(at);
            lo = at + 1;
        } else {
            hi = mid;
        }
    }
    found
}

/// Что искать: пустая ячейка ищется как ноль.
fn sought(v: Value) -> Value {
    if v == Value::Empty { Value::Num(0.0) } else { v }
}

fn table(cx: &Cx, args: &[Val], down: bool) -> Res<Val> {
    let view = cx.view(&args[1]);
    let what = sought(cx.single(args[0].clone()));
    let n = cx.single(args[2].clone()).num()?.trunc();
    let size = if down { view.cols() } else { view.rows() };
    if n < 1.0 {
        return Err(CalcError::Value);
    }
    if n > size as f64 {
        return Err(CalcError::Ref);
    }
    let near = one(cx, args, 3).map_or(Ok(true), |v| v.truthy())?;
    let line = if down { view.part(0, 0, view.rows(), 1) } else { view.part(0, 0, 1, view.cols()) };
    let line = cx.view(&line);
    let at = match &what {
        _ if near => nearest(line, &what, false),
        Value::Text(t) if Pattern::is(t) => like(line, t, false),
        _ => exact(line, &what, false),
    };
    let (at, n) = (at.ok_or(CalcError::Na)?, n as usize - 1);
    let v = if down { view.get(at, n) } else { view.get(n, at) };
    if let Value::Err(e) = v { Err(*e) } else { Ok(v.clone().into()) }
}

pub fn vlookup(cx: &Cx, args: &[Val]) -> Res<Val> {
    table(cx, args, true)
}

pub fn hlookup(cx: &Cx, args: &[Val]) -> Res<Val> {
    table(cx, args, false)
}

pub fn matching(cx: &Cx, args: &[Val]) -> Res<Val> {
    let line = cx.view(&args[1]);
    if !line.is_line() {
        return Err(CalcError::Na);
    }
    let what = sought(cx.single(args[0].clone()));
    let kind = one(cx, args, 2).map_or(Ok(1.0), |v| v.num())?;
    let at = match &what {
        _ if kind > 0.0 => nearest(line, &what, false),
        _ if kind < 0.0 => nearest(line, &what, true),
        Value::Text(t) if Pattern::is(t) => like(line, t, false),
        _ => exact(line, &what, false),
    };
    Ok((at.ok_or(CalcError::Na)? as f64 + 1.0).into())
}

/// Поиск новых функций: `mode` 0, -1, 1 или 2 (образец), `order` 1, -1, 2 или -2.
fn modern(line: View, what: &Value, mode: Option<Value>, order: Option<Value>) -> Res<usize> {
    let number = |v: Option<Value>, usual: f64| match v {
        None | Some(Value::Empty) => Ok(usual),
        Some(v) => v.num().map(f64::trunc),
    };
    let (mode, order) = (number(mode, 0.0)?, number(order, 1.0)?);
    if !line.is_line() || ![0.0, -1.0, 1.0, 2.0].contains(&mode) || ![1.0, -1.0, 2.0, -2.0].contains(&order) {
        return Err(CalcError::Value);
    }
    // Режимы ±2 предполагают сортировку. В отличие от обычного поиска они возвращают найденную
    // делением пополам позицию, а не первое или последнее из одинаковых значений.
    if order.abs() == 2.0 {
        if mode == 2.0 {
            return Err(CalcError::Value);
        }
        let (mut lo, mut hi) = (0, line.len());
        let mut closest = None;
        while lo < hi {
            let i = lo + (hi - lo - 1) / 2;
            let side = compare(line.nth(i), what);
            if side.is_eq() {
                return Ok(i);
            }
            if (mode < 0.0 && side.is_lt()) || (mode == 1.0 && side.is_gt()) {
                closest = Some(i);
            }
            if side.is_lt() == (order > 0.0) {
                lo = i + 1;
            } else {
                hi = i;
            }
        }
        return closest.ok_or(CalcError::Na);
    }
    let last = order < 0.0;
    let hit = match what {
        // В новых функциях пустое ищут среди пустых.
        Value::Empty => {
            let hit = |i: &usize| *line.nth(*i) == Value::Empty;
            if last { (0..line.len()).rev().find(hit) } else { (0..line.len()).find(hit) }
        }
        Value::Text(t) if mode == 2.0 => like(line, t, last),
        _ => exact(line, what, last),
    };
    if hit.is_some() || mode == 0.0 || mode == 2.0 {
        return hit.ok_or(CalcError::Na);
    }
    // Ближайшее меньшее или большее. Порядок данных здесь не важен.
    let mut best: Option<usize> = None;
    let len = if line.cols() == 1 { line.used() } else { line.len() };
    let all: Box<dyn Iterator<Item = usize>> = if last { Box::new((0..len).rev()) } else { Box::new(0..len) };
    for i in all.filter(|i| same_kind(line.nth(*i), what)) {
        let v = line.nth(i);
        let side = compare(v, what);
        let fits = if mode < 0.0 { side.is_lt() } else { side.is_gt() };
        let closer = |b: usize| {
            let order = compare(v, line.nth(b));
            if mode < 0.0 { order.is_gt() } else { order.is_lt() }
        };
        if fits && best.is_none_or(closer) {
            best = Some(i);
        }
    }
    best.ok_or(CalcError::Na)
}

pub fn xmatch(cx: &Cx, args: &[Val]) -> Res<Val> {
    let at = modern(cx.view(&args[1]), &cx.single(args[0].clone()), one(cx, args, 2), one(cx, args, 3))?;
    Ok((at as f64 + 1.0).into())
}

pub fn xlookup(cx: &Cx, args: &[Val]) -> Res<Val> {
    let (line, from) = (cx.view(&args[1]), cx.view(&args[2]));
    let down = line.cols() == 1;
    if (down && from.rows() != line.rows()) || (!down && from.cols() != line.cols()) {
        return Err(CalcError::Value);
    }
    match modern(line, &cx.single(args[0].clone()), one(cx, args, 4), one(cx, args, 5)) {
        Ok(at) => {
            let part = if down { from.part(at, 0, 1, from.cols()) } else { from.part(0, at, from.rows(), 1) };
            // Несколько ячеек Excel разложил бы по соседним, а здесь видна первая.
            let v = cx.view(&part);
            Ok(if v.len() == 1 { part } else { cx.operand(part, true) })
        }
        Err(CalcError::Na) => match one(cx, args, 3) {
            None | Some(Value::Empty) => Err(CalcError::Na),
            Some(v) => Ok(v.into()),
        },
        Err(e) => Err(e),
    }
}

pub fn lookup(cx: &Cx, args: &[Val]) -> Res<Val> {
    let what = sought(cx.single(args[0].clone()));
    let view = cx.view(&args[1]);
    let (rows, cols) = (view.rows(), view.cols());
    // Без третьего аргумента ищут по длинной стороне таблицы, а ответ берут с противоположного края.
    let (line, result) = match args.get(2) {
        Some(r) => (args[1].clone(), r.clone()),
        None if cols > rows => (view.part(0, 0, 1, cols), view.part(rows - 1, 0, 1, cols)),
        None => (view.part(0, 0, rows, 1), view.part(0, cols - 1, rows, 1)),
    };
    let (line, result) = (cx.view(&line), cx.view(&result));
    if !line.is_line() || !result.is_line() {
        return Err(CalcError::Na);
    }
    let at = nearest(line, &what, false).ok_or(CalcError::Na)?;
    if at >= result.len() {
        return Err(CalcError::Ref);
    }
    Ok(result.nth(at).clone().into())
}

pub fn index_of(cx: &Cx, args: &[Val]) -> Res<Val> {
    let view = cx.view(&args[0]);
    let number = |i: usize| one(cx, args, i).map_or(Ok(0.0), |v| v.num()).map(f64::trunc);
    let (mut row, mut col) = (number(1)?, number(2)?);
    // У строки единственный номер это номер столбца.
    if args.len() == 2 && view.rows() == 1 && view.cols() > 1 {
        (row, col) = (1.0, row);
    }
    if args.len() > 3 && number(3)? != 1.0 {
        return Err(CalcError::Ref);
    }
    if row < 0.0 || col < 0.0 {
        return Err(CalcError::Value);
    }
    let (rows, cols) = (view.rows(), view.cols());
    if row > rows as f64 || col > cols as f64 {
        return Err(CalcError::Ref);
    }
    // Ноль значит строку или столбец целиком.
    let side = |n: f64, size: usize| if n == 0.0 { (0, size) } else { (n as usize - 1, 1) };
    let ((r, h), (c, w)) = (side(row, rows), side(col, cols));
    Ok(view.part(r, c, h, w))
}

pub fn offset(cx: &Cx, args: &[Val]) -> Res<Val> {
    let Val::Area(a) = &args[0] else { return Err(CalcError::Value) };
    let size = |i: usize, usual: usize| match one(cx, args, i) {
        None | Some(Value::Empty) => Ok(usual as i64),
        Some(v) => v.num().map(|n| n.trunc() as i64),
    };
    let step = |i: usize| one(cx, args, i).map_or(Ok(0), |v| v.num().map(|n| n.floor() as i64));
    let (h, w) = (size(3, a.rows())?, size(4, a.cols())?);
    let (dy, dx) = (step(1)?, step(2)?);
    if [h, w, dy, dx].iter().any(|n| n.unsigned_abs() > ROWS.max(COLS) as u64) {
        return Err(CalcError::Ref);
    }
    let (row, col) = (a.range.lo.row as i64 + dy, a.range.lo.col as i64 + dx);
    if h == 0 || w == 0 {
        return Err(CalcError::Ref);
    }
    // Отрицательный размер растит диапазон вверх и влево.
    let ends = |at: i64, n: i64| if n > 0 { (at, at + n - 1) } else { (at + n + 1, at) };
    let ((top, bottom), (left, right)) = (ends(row, h), ends(col, w));
    if top < 0 || left < 0 || bottom >= ROWS as i64 || right >= COLS as i64 {
        return Err(CalcError::Ref);
    }
    let range = Range { lo: Pos::new(top as usize, left as usize), hi: Pos::new(bottom as usize, right as usize) };
    Ok(cx.dynamic(Area { sheet: a.sheet, range }))
}

pub fn indirect(cx: &Cx, args: &[Val]) -> Res<Val> {
    let text = cx.single(args[0].clone()).text()?;
    if !one(cx, args, 1).map_or(Ok(true), |v| v.truthy())? {
        return Err(CalcError::Ref);
    }
    let e = Expr::parse(text.trim()).ok().filter(Expr::is_reference).ok_or(CalcError::Ref)?;
    Ok(cx.dynamic(cx.place(&e)?))
}

fn corner(cx: &Cx, args: &[Val]) -> Res<Pos> {
    match args.first() {
        None => Ok(cx.here.1),
        Some(Val::Area(a)) => Ok(a.range.lo),
        Some(_) => Err(CalcError::Value),
    }
}

/// Номера строк или столбцов ссылки. От диапазона получается массив: на нём держится
/// `SUMPRODUCT((ROW(A1:A9)>3)*A1:A9)`.
fn numbered(cx: &Cx, args: &[Val], down: bool) -> Res<Val> {
    let p = corner(cx, args)?;
    let from = if down { p.row } else { p.col };
    let count = args.first().map_or(1, |a| if down { cx.view(a).rows() } else { cx.view(a).cols() });
    let cells = (0..count).map(|i| Value::Num((from + i + 1) as f64)).collect();
    Ok(if down { Array { rows: count, cols: 1, cells } } else { Array { rows: 1, cols: count, cells } }.into())
}

pub fn row(cx: &Cx, args: &[Val]) -> Res<Val> {
    numbered(cx, args, true)
}

pub fn column(cx: &Cx, args: &[Val]) -> Res<Val> {
    numbered(cx, args, false)
}

pub fn rows(cx: &Cx, args: &[Val]) -> Res<Val> {
    Ok((cx.view(&args[0]).rows() as f64).into())
}

pub fn columns(cx: &Cx, args: &[Val]) -> Res<Val> {
    Ok((cx.view(&args[0]).cols() as f64).into())
}

pub fn address(_: &Cx, args: &[Value]) -> Res {
    let (row, col) = (args[0].num()?.trunc(), args[1].num()?.trunc());
    let kind = number_or(args, 2, 1.0)?;
    if !(1.0..=1_048_576.0).contains(&row) || !(1.0..=16_384.0).contains(&col) || !(1.0..=4.0).contains(&kind) {
        return Err(CalcError::Value);
    }
    if !args.get(3).map_or(Ok(true), Value::truthy)? {
        return Err(CalcError::Value);
    }
    let sign = |on: bool| if on { "$" } else { "" };
    let place = format!("{}{}{}{row}", sign(kind == 1.0 || kind == 3.0), letters(col as usize - 1), sign(kind <= 2.0));
    Ok(Value::Text(match args.get(4) {
        None | Some(Value::Empty) => place,
        Some(name) => crate::formula::sheet_ref(&name.text()?) + "!" + &place,
    }))
}

/// Имя столбца: ответ `ADDRESS` не ограничен нашим листом.
fn letters(mut c: usize) -> String {
    let mut out = String::new();
    loop {
        out.insert(0, char::from(b'A' + (c % 26) as u8));
        if c < 26 {
            return out;
        }
        c = c / 26 - 1;
    }
}

/// Подпись ссылки. Сама ссылка в ячейке здесь не нажимается.
pub fn hyperlink(_: &Cx, args: &[Value]) -> Res {
    Ok(args.get(1).unwrap_or(&args[0]).clone())
}
