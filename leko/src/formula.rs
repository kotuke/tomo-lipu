//! Разбор и вычисление формул. Модуль не знает про интерфейс и хранение ячеек:
//! значения других ячеек он получает через [`Lookup`].

use std::fmt;

/// Предел вложенности выражения: разбор рекурсивный, и длинная цепочка скобок
/// из вставленного текста не должна переполнять стек.
const MAX_DEPTH: usize = 64;

pub const ROWS: usize = 10_000;
/// Сколько строк было на листе до версии 0.1.6. В сохранённых тогда документах высоты нет.
pub const OLD_ROWS: usize = 1000;
/// От A до ZZ. В Excel столбцов больше, но настоящие таблицы сюда помещаются.
pub const COLS: usize = 702;
/// Сколько столбцов знали версии до 0.1.21.
pub const OLD_COLS: usize = 26;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Pos {
    pub row: usize,
    pub col: usize,
}

impl Pos {
    pub const fn new(row: usize, col: usize) -> Self {
        Self { row, col }
    }

    /// Разбирает адрес вида `B12` или `$B$12`.
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.strip_prefix('$').unwrap_or(s);
        let (letters, rest) = s.split_at(s.bytes().take_while(u8::is_ascii_alphabetic).count());
        let rest = rest.strip_prefix('$').unwrap_or(rest);
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let row: usize = rest.parse().ok()?;
        let col = col_index(letters)?;
        (1..=ROWS).contains(&row).then(|| Self::new(row - 1, col))
    }
}

impl fmt::Display for Pos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", col_name(self.col), self.row + 1)
    }
}

pub fn col_name(col: usize) -> String {
    let letter = |n: usize| char::from(b'A' + n as u8);
    if col < 26 { letter(col).to_string() } else { [letter(col / 26 - 1), letter(col % 26)].iter().collect() }
}

/// Номер столбца по буквам. `None`, если такого на листе нет.
pub fn col_index(s: &str) -> Option<usize> {
    if s.is_empty() || s.len() > 2 || !s.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    Some(s.bytes().fold(0, |n, b| n * 26 + usize::from(b.to_ascii_uppercase() - b'A') + 1) - 1)
}

const _: () = assert!(COLS == 26 + 26 * 26, "имя столбца не длиннее двух букв");

/// Прямоугольник ячеек, обе границы включительно.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub lo: Pos,
    pub hi: Pos,
}

impl Range {
    pub fn new(a: Pos, b: Pos) -> Self {
        Self {
            lo: Pos::new(a.row.min(b.row), a.col.min(b.col)),
            hi: Pos::new(a.row.max(b.row), a.col.max(b.col)),
        }
    }

    pub fn contains(&self, p: Pos) -> bool {
        (self.lo.row..=self.hi.row).contains(&p.row) && (self.lo.col..=self.hi.col).contains(&p.col)
    }

    pub fn meets(&self, other: Self) -> bool {
        self.lo.row <= other.hi.row && other.lo.row <= self.hi.row && self.lo.col <= other.hi.col && other.lo.col <= self.hi.col
    }

    /// Наименьший диапазон, в который входят оба.
    pub fn join(self, other: Self) -> Self {
        Self {
            lo: Pos::new(self.lo.row.min(other.lo.row), self.lo.col.min(other.lo.col)),
            hi: Pos::new(self.hi.row.max(other.hi.row), self.hi.col.max(other.hi.col)),
        }
    }

    pub fn is_single(&self) -> bool {
        self.lo == self.hi
    }

    pub fn cells(self) -> impl Iterator<Item = Pos> {
        (self.lo.row..=self.hi.row)
            .flat_map(move |row| (self.lo.col..=self.hi.col).map(move |col| Pos::new(row, col)))
    }
}

impl fmt::Display for Range {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_single() {
            write!(f, "{}", self.lo)
        } else {
            write!(f, "{}:{}", self.lo, self.hi)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalcError {
    Syntax,
    Name,
    Value,
    Div0,
    Num,
    /// Ссылка на лист или ячейку, которых нет.
    Ref,
    Cycle,
}

impl fmt::Display for CalcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Syntax => "#ERROR!",
            Self::Name => "#NAME?",
            Self::Value => "#VALUE!",
            Self::Div0 => "#DIV/0!",
            Self::Num => "#NUM!",
            Self::Ref => "#REF!",
            Self::Cycle => "#CYCLE!",
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Value {
    #[default]
    Empty,
    Num(f64),
    Text(String),
    Bool(bool),
    Err(CalcError),
}

impl Value {
    fn num(&self) -> Result<f64, CalcError> {
        match self {
            Self::Empty => Ok(0.0),
            Self::Num(n) => Ok(*n),
            Self::Bool(b) => Ok(f64::from(u8::from(*b))),
            Self::Text(t) => t.trim().parse().map_err(|_| CalcError::Value),
            Self::Err(e) => Err(*e),
        }
    }

    fn truthy(&self) -> Result<bool, CalcError> {
        match self {
            Self::Bool(b) => Ok(*b),
            other => Ok(other.num()? != 0.0),
        }
    }

    fn text(&self) -> Result<String, CalcError> {
        Ok(match self {
            Self::Empty => String::new(),
            Self::Num(n) => n.to_string(),
            Self::Text(t) => t.clone(),
            Self::Bool(b) => if *b { "TRUE" } else { "FALSE" }.into(),
            Self::Err(e) => return Err(*e),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Pow,
    Concat,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Lit(Value),
    Cell(Pos),
    Range(Range),
    /// Ячейка или диапазон на другом листе: `Смета!B2`.
    Far(Box<(String, Expr)>),
    Neg(Box<Expr>),
    Percent(Box<Expr>),
    Bin(Box<(Op, Expr, Expr)>),
    Call(String, Vec<Expr>),
}

/// Все функции и допустимое число их аргументов.
pub const FUNCTIONS: [(&str, std::ops::RangeInclusive<usize>); 16] = [
    ("SUM", 1..=255),
    ("COUNT", 1..=255),
    ("AVERAGE", 1..=255),
    ("MIN", 1..=255),
    ("MAX", 1..=255),
    ("COUNTA", 1..=255),
    ("COUNTIF", 2..=2),
    ("SUMIF", 2..=3),
    ("ABS", 1..=1),
    ("ROUND", 1..=2),
    ("PMT", 3..=3),
    ("IF", 2..=3),
    ("IFERROR", 2..=2),
    ("AND", 1..=255),
    ("OR", 1..=255),
    ("NOT", 1..=1),
];

/// Откуда формула берёт значения других ячеек.
pub trait Lookup {
    fn value(&self, p: Pos) -> Value;
    /// Другой лист той же книги.
    fn far(&self, _name: &str) -> Option<&dyn Lookup> {
        None
    }
}

impl Expr {
    /// Разбирает текст после знака `=`.
    pub fn parse(src: &str) -> Result<Self, CalcError> {
        let mut p = Parser { src, at: 0, depth: 0 };
        let e = p.comparison()?;
        p.skip_ws();
        if p.at == src.len() { Ok(e) } else { Err(CalcError::Syntax) }
    }

    /// Все ячейки, от которых зависит выражение. У ссылки на другой лист стоит его имя.
    pub fn refs<'a>(&'a self, out: &mut Vec<(Option<&'a str>, Range)>) {
        match self {
            Self::Lit(_) => {}
            Self::Cell(p) => out.push((None, Range::new(*p, *p))),
            Self::Range(r) => out.push((None, *r)),
            Self::Far(f) => {
                let from = out.len();
                f.1.refs(out);
                out[from..].iter_mut().for_each(|r| r.0 = Some(&f.0));
            }
            Self::Neg(e) | Self::Percent(e) => e.refs(out),
            Self::Bin(b) => {
                b.1.refs(out);
                b.2.refs(out);
            }
            Self::Call(_, args) => args.iter().for_each(|a| a.refs(out)),
        }
    }

    /// Знает ли приложение все функции выражения. Проверять нужно заранее: `IFERROR` прячет
    /// `#NAME?`, и неизвестная функция внутри него незаметно дала бы запасное значение.
    pub fn supported(&self) -> bool {
        self.calls(&mut |name, _| FUNCTIONS.iter().any(|(f, _)| *f == name))
    }

    /// Подходит ли каждой известной функции число аргументов.
    pub fn arity_ok(&self) -> bool {
        self.calls(&mut |name, n| FUNCTIONS.iter().find(|(f, _)| *f == name).is_none_or(|(_, a)| a.contains(&n)))
    }

    /// Проверяет `ok(имя, число аргументов)` для всех вызовов.
    fn calls(&self, ok: &mut dyn FnMut(&str, usize) -> bool) -> bool {
        match self {
            Self::Lit(_) | Self::Cell(_) | Self::Range(_) | Self::Far(_) => true,
            Self::Neg(e) | Self::Percent(e) => e.calls(ok),
            Self::Bin(b) => b.1.calls(ok) && b.2.calls(ok),
            Self::Call(name, args) => ok(name, args.len()) && args.iter().all(|a| a.calls(ok)),
        }
    }

    pub fn eval(&self, cx: &dyn Lookup) -> Value {
        self.try_eval(cx).unwrap_or_else(Value::Err)
    }

    fn try_eval(&self, cx: &dyn Lookup) -> Result<Value, CalcError> {
        let v = match self {
            Self::Lit(v) => v.clone(),
            Self::Cell(p) => cx.value(*p),
            // Диапазон имеет смысл только как аргумент функции.
            Self::Range(_) => return Err(CalcError::Value),
            Self::Far(f) => f.1.try_eval(cx.far(&f.0).ok_or(CalcError::Ref)?)?,
            Self::Neg(e) => Value::Num(-e.try_eval(cx)?.num()?),
            Self::Percent(e) => Value::Num(e.try_eval(cx)?.num()? / 100.0),
            Self::Bin(b) => binary(b.0, &b.1.try_eval(cx)?, &b.2.try_eval(cx)?)?,
            Self::Call(name, args) => call(name, args, cx)?,
        };
        match v {
            Value::Err(e) => Err(e),
            Value::Num(n) if !n.is_finite() => Err(CalcError::Num),
            v => Ok(v),
        }
    }
}

fn compare(a: &Value, b: &Value) -> Result<std::cmp::Ordering, CalcError> {
    if let (Value::Text(x), y) | (y, Value::Text(x)) = (a, b) {
        let y = y.text()?;
        let ord = x.to_lowercase().cmp(&y.to_lowercase());
        return Ok(if matches!(a, Value::Text(_)) { ord } else { ord.reverse() });
    }
    a.num()?.partial_cmp(&b.num()?).ok_or(CalcError::Num)
}

fn binary(op: Op, a: &Value, b: &Value) -> Result<Value, CalcError> {
    Ok(match op {
        Op::Add => Value::Num(a.num()? + b.num()?),
        Op::Sub => Value::Num(a.num()? - b.num()?),
        Op::Mul => Value::Num(a.num()? * b.num()?),
        Op::Div => {
            let d = b.num()?;
            if d == 0.0 {
                return Err(CalcError::Div0);
            }
            Value::Num(a.num()? / d)
        }
        Op::Pow => Value::Num(a.num()?.powf(b.num()?)),
        Op::Concat => Value::Text(a.text()? + &b.text()?),
        Op::Eq => Value::Bool(compare(a, b)?.is_eq()),
        Op::Ne => Value::Bool(compare(a, b)?.is_ne()),
        Op::Lt => Value::Bool(compare(a, b)?.is_lt()),
        Op::Le => Value::Bool(compare(a, b)?.is_le()),
        Op::Gt => Value::Bool(compare(a, b)?.is_gt()),
        Op::Ge => Value::Bool(compare(a, b)?.is_ge()),
    })
}

/// Значения аргумента: диапазон раскрывается в ячейки, остальное вычисляется.
fn spread(arg: &Expr, cx: &dyn Lookup) -> Result<Vec<Value>, CalcError> {
    match arg {
        Expr::Range(r) => Ok(r.cells().map(|p| cx.value(p)).collect()),
        Expr::Cell(p) => Ok(vec![cx.value(*p)]),
        Expr::Far(f) => spread(&f.1, cx.far(&f.0).ok_or(CalcError::Ref)?),
        e => Ok(vec![e.try_eval(cx)?]),
    }
}

/// Числа из аргументов. Текст и пустые ячейки пропускаются, ошибка всплывает.
fn numbers(args: &[Expr], cx: &dyn Lookup) -> Result<Vec<f64>, CalcError> {
    let mut out = Vec::new();
    for a in args {
        for v in spread(a, cx)? {
            match v {
                Value::Num(n) => out.push(n),
                Value::Err(e) => return Err(e),
                _ => {}
            }
        }
    }
    Ok(out)
}

/// Условие `COUNTIF`/`SUMIF`: `"<0"`, `">=10"`, `"<>x"` или просто искомое значение.
fn criterion(v: Value) -> Result<(Op, Value), CalcError> {
    let Value::Text(t) = v else { return Ok((Op::Eq, v)) };
    let ops = [("<=", Op::Le), (">=", Op::Ge), ("<>", Op::Ne), ("<", Op::Lt), (">", Op::Gt), ("=", Op::Eq)];
    let (op, rest) = ops
        .iter()
        .find_map(|(s, op)| t.strip_prefix(s).map(|r| (*op, r)))
        .unwrap_or((Op::Eq, &t));
    let rest = rest.trim();
    Ok((op, rest.parse().map_or_else(|_| Value::Text(rest.into()), Value::Num)))
}

fn matches_criterion(v: &Value, op: Op, want: &Value) -> bool {
    // Число сравнивается только с числом: пустая ячейка не равна нулю в условии.
    let same_kind = matches!((v, want), (Value::Num(_), Value::Num(_)) | (Value::Text(_), Value::Text(_)));
    if !same_kind {
        return op == Op::Ne;
    }
    matches!(binary(op, v, want), Ok(Value::Bool(true)))
}

fn call(name: &str, args: &[Expr], cx: &dyn Lookup) -> Result<Value, CalcError> {
    let arity = |range: std::ops::RangeInclusive<usize>| {
        if range.contains(&args.len()) { Ok(()) } else { Err(CalcError::Value) }
    };
    let num = |i: usize| args[i].try_eval(cx)?.num();
    Ok(Value::Num(match name {
        "SUM" => numbers(args, cx)?.iter().sum::<f64>() + 0.0,
        "COUNT" => numbers(args, cx)?.len() as f64,
        "AVERAGE" => {
            let n = numbers(args, cx)?;
            if n.is_empty() {
                return Err(CalcError::Div0);
            }
            n.iter().sum::<f64>() / n.len() as f64
        }
        "MIN" => numbers(args, cx)?.into_iter().reduce(f64::min).unwrap_or(0.0),
        "MAX" => numbers(args, cx)?.into_iter().reduce(f64::max).unwrap_or(0.0),
        "COUNTA" => {
            let mut n = 0;
            for a in args {
                n += spread(a, cx)?.iter().filter(|v| **v != Value::Empty).count();
            }
            n as f64
        }
        "COUNTIF" => {
            arity(2..=2)?;
            let (op, want) = criterion(args[1].try_eval(cx)?)?;
            spread(&args[0], cx)?.iter().filter(|v| matches_criterion(v, op, &want)).count() as f64
        }
        "SUMIF" => {
            arity(2..=3)?;
            let (op, want) = criterion(args[1].try_eval(cx)?)?;
            let keys = spread(&args[0], cx)?;
            let sums = spread(args.get(2).unwrap_or(&args[0]), cx)?;
            let mut total = 0.0;
            for (_, v) in keys.iter().zip(&sums).filter(|(k, _)| matches_criterion(k, op, &want)) {
                match v {
                    Value::Num(n) => total += n,
                    Value::Err(e) => return Err(*e),
                    _ => {}
                }
            }
            total
        }
        "ABS" => {
            arity(1..=1)?;
            num(0)?.abs()
        }
        "ROUND" => {
            arity(1..=2)?;
            let digits = if args.len() == 2 { num(1)?.clamp(-12.0, 12.0) as i32 } else { 0 };
            let k = 10f64.powi(digits);
            (num(0)? * k).round() / k
        }
        // Платёж по аннуитету: ставка за период, число периодов, сумма кредита.
        "PMT" => {
            arity(3..=3)?;
            let (rate, n, pv) = (num(0)?, num(1)?, num(2)?);
            if n == 0.0 {
                return Err(CalcError::Num);
            }
            if rate == 0.0 { -pv / n } else { -pv * rate / (1.0 - (1.0 + rate).powf(-n)) }
        }
        "IF" => {
            arity(2..=3)?;
            return if args[0].try_eval(cx)?.truthy()? {
                args[1].try_eval(cx)
            } else {
                args.get(2).map_or(Ok(Value::Bool(false)), |e| e.try_eval(cx))
            };
        }
        "IFERROR" => {
            arity(2..=2)?;
            return args[0].try_eval(cx).or_else(|_| args[1].try_eval(cx));
        }
        "AND" | "OR" => {
            arity(1..=usize::MAX)?;
            let all = name == "AND";
            for a in args {
                if a.try_eval(cx)?.truthy()? != all {
                    return Ok(Value::Bool(!all));
                }
            }
            return Ok(Value::Bool(all));
        }
        "NOT" => {
            arity(1..=1)?;
            return Ok(Value::Bool(!args[0].try_eval(cx)?.truthy()?));
        }
        _ => return Err(CalcError::Name),
    }))
}

struct Parser<'a> {
    src: &'a str,
    at: usize,
    depth: usize,
}

impl Parser<'_> {
    fn rest(&self) -> &str {
        &self.src[self.at..]
    }

    fn skip_ws(&mut self) {
        self.at = self.src.len() - self.rest().trim_start().len();
    }

    fn eat(&mut self, s: &str) -> bool {
        self.skip_ws();
        let hit = self.rest().starts_with(s);
        if hit {
            self.at += s.len();
        }
        hit
    }

    fn eat_op(&mut self, ops: &[(&str, Op)]) -> Option<Op> {
        ops.iter().find(|(s, _)| self.eat(s)).map(|(_, op)| *op)
    }

    fn left_assoc(
        &mut self,
        ops: &[(&str, Op)],
        next: fn(&mut Self) -> Result<Expr, CalcError>,
    ) -> Result<Expr, CalcError> {
        let mut left = next(self)?;
        let mut links = 0;
        while let Some(op) = self.eat_op(ops) {
            // Длинная цепочка `1+1+1+…` строит глубокое дерево, а обходим мы его рекурсивно.
            links += 1;
            if links > 1000 {
                return Err(CalcError::Syntax);
            }
            left = Expr::Bin(Box::new((op, left, next(self)?)));
        }
        Ok(left)
    }

    fn comparison(&mut self) -> Result<Expr, CalcError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(CalcError::Syntax);
        }
        let ops = [("<=", Op::Le), (">=", Op::Ge), ("<>", Op::Ne), ("<", Op::Lt), (">", Op::Gt), ("=", Op::Eq)];
        let e = self.left_assoc(&ops, Self::concat);
        self.depth -= 1;
        e
    }

    fn concat(&mut self) -> Result<Expr, CalcError> {
        self.left_assoc(&[("&", Op::Concat)], Self::sum)
    }

    fn sum(&mut self) -> Result<Expr, CalcError> {
        self.left_assoc(&[("+", Op::Add), ("-", Op::Sub)], Self::product)
    }

    fn product(&mut self) -> Result<Expr, CalcError> {
        self.left_assoc(&[("*", Op::Mul), ("/", Op::Div)], Self::power)
    }

    fn power(&mut self) -> Result<Expr, CalcError> {
        self.left_assoc(&[("^", Op::Pow)], Self::unary)
    }

    fn unary(&mut self) -> Result<Expr, CalcError> {
        let mut neg = false;
        loop {
            if self.eat("-") {
                neg = !neg;
            } else if !self.eat("+") {
                break;
            }
        }
        let mut e = self.atom()?;
        while self.eat("%") {
            e = Expr::Percent(Box::new(e));
        }
        Ok(if neg { Expr::Neg(Box::new(e)) } else { e })
    }

    fn take_while(&mut self, f: impl Fn(char) -> bool) -> String {
        let s: String = self.rest().chars().take_while(|c| f(*c)).collect();
        self.at += s.len();
        s
    }

    fn atom(&mut self) -> Result<Expr, CalcError> {
        if self.eat("(") {
            let e = self.comparison()?;
            return if self.eat(")") { Ok(e) } else { Err(CalcError::Syntax) };
        }
        if self.eat("\"") {
            return self.string();
        }
        self.skip_ws();
        if self.rest().starts_with("#REF!") {
            self.at += "#REF!".len();
            // Excel оставляет адрес после ошибки: `#REF!A1`.
            self.take_while(|c| c.is_ascii_alphanumeric() || c == '$' || c == ':');
            return Ok(Expr::Lit(Value::Err(CalcError::Ref)));
        }
        if let Some((name, len)) = sheet_prefix(self.rest()) {
            self.at += len;
            return match self.atom()? {
                e @ (Expr::Cell(_) | Expr::Range(_)) => Ok(Expr::Far(Box::new((name, e)))),
                e @ Expr::Lit(Value::Err(_)) => Ok(e),
                _ => Err(CalcError::Syntax),
            };
        }
        let first = self.rest().chars().next().ok_or(CalcError::Syntax)?;
        if first.is_ascii_digit() || first == '.' {
            let n = self.take_while(|c| c.is_ascii_digit() || c == '.');
            return n.parse().map(|n| Expr::Lit(Value::Num(n))).map_err(|_| CalcError::Syntax);
        }
        let word = self.take_while(|c| c.is_ascii_alphanumeric() || c == '$' || c == '_');
        if word.is_empty() {
            return Err(CalcError::Syntax);
        }
        if self.eat("(") {
            return self.arguments(word.to_ascii_uppercase());
        }
        if let Some(a) = Pos::parse(&word) {
            if !self.eat(":") {
                return Ok(Expr::Cell(a));
            }
            self.skip_ws();
            let b = self.take_while(|c| c.is_ascii_alphanumeric() || c == '$');
            return Pos::parse(&b).map(|b| Expr::Range(Range::new(a, b))).ok_or(CalcError::Syntax);
        }
        match word.to_ascii_uppercase().as_str() {
            "TRUE" => Ok(Expr::Lit(Value::Bool(true))),
            "FALSE" => Ok(Expr::Lit(Value::Bool(false))),
            _ => Err(CalcError::Name),
        }
    }

    /// Строка в кавычках; удвоенная кавычка внутри означает саму кавычку.
    fn string(&mut self) -> Result<Expr, CalcError> {
        let mut out = String::new();
        loop {
            out += &self.take_while(|c| c != '"');
            if !self.rest().starts_with('"') {
                return Err(CalcError::Syntax);
            }
            self.at += 1;
            if !self.rest().starts_with('"') {
                return Ok(Expr::Lit(Value::Text(out)));
            }
            self.at += 1;
            out.push('"');
        }
    }

    fn arguments(&mut self, name: String) -> Result<Expr, CalcError> {
        let mut args = Vec::new();
        if self.eat(")") {
            return Ok(Expr::Call(name, args));
        }
        loop {
            args.push(self.comparison()?);
            if self.eat(")") {
                return Ok(Expr::Call(name, args));
            }
            if !self.eat(",") && !self.eat(";") {
                return Err(CalcError::Syntax);
            }
        }
    }
}

/// Имя листа в начале текста вместе с `!`: само имя и длина записи.
pub fn sheet_prefix(s: &str) -> Option<(String, usize)> {
    let (name, rest) = if let Some(quoted) = s.strip_prefix('\'') {
        let mut at = 0;
        loop {
            at += quoted[at..].find('\'')?;
            if !quoted[at + 1..].starts_with('\'') {
                break;
            }
            at += 2;
        }
        (quoted[..at].replace("''", "'"), &quoted[at + 1..])
    } else {
        let end = s.find(|c: char| !is_bare(c)).unwrap_or(s.len());
        (s[..end].to_owned(), &s[end..])
    };
    let rest = rest.strip_prefix('!').filter(|_| !name.is_empty())?;
    Some((name, s.len() - rest.len()))
}

/// Знаки, с которыми имя листа можно писать без кавычек.
fn is_bare(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '.')
}

/// Имя листа, как его пишут в формуле. Похожее на адрес, число или с пробелами берётся в кавычки.
pub fn sheet_ref(name: &str) -> String {
    let row_col = |s: &str| {
        let s = s.to_ascii_uppercase();
        let mut rest = s.strip_prefix('R').or(s.strip_prefix('C')).unwrap_or("x").chars();
        rest.all(|c| c.is_ascii_digit() || c == 'C')
    };
    let address = {
        let letters = name.bytes().take_while(u8::is_ascii_alphabetic).count();
        (1..=3).contains(&letters) && name.len() > letters && name.bytes().skip(letters).all(|b| b.is_ascii_digit())
    };
    let word = matches!(name.to_ascii_uppercase().as_str(), "TRUE" | "FALSE");
    let bare = name.chars().all(is_bare) && !name.starts_with(|c: char| c.is_numeric() || c == '.') && !address && !row_col(name) && !word;
    if bare { name.to_owned() } else { format!("'{}'", name.replace('\'', "''")) }
}

/// Переписывает имена листов в формуле. `f` получает имя без кавычек и отдаёт новую запись вместе с
/// `!`; `None` оставляет как есть.
pub fn map_sheets(src: &str, f: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    while let Some(c) = rest.chars().next() {
        let len = if c == '"' {
            rest[1..].find('"').map_or(rest.len(), |i| i + 2)
        } else if rest.starts_with("#REF!") {
            // Ошибка на месте удалённого листа, а не лист с именем `REF`.
            "#REF!".len()
        } else if let Some((name, len)) = sheet_prefix(rest) {
            if let Some(new) = f(&name) {
                out += &new;
                rest = &rest[len..];
                continue;
            }
            len
        } else if c == '\'' {
            1
        } else {
            // Слово целиком: иначе его хвост сошёл бы за имя.
            rest.find(|c: char| !is_bare(c)).filter(|i| *i > 0).unwrap_or(c.len_utf8())
        };
        out += &rest[..len];
        rest = &rest[len..];
    }
    out
}

/// Формула после переименования листа.
pub fn rename_sheet(src: &str, old: &str, new: &str) -> String {
    let old = old.to_lowercase();
    map_sheets(src, |name| (name.to_lowercase() == old).then(|| sheet_ref(new) + "!"))
}

/// Дописывает имя листа к ссылкам, у которых его нет: вырезанная формула на другом листе смотрит туда же.
pub fn qualify(src: &str, sheet: &str) -> String {
    let sheet = sheet_ref(sheet);
    map_words(src, |before, word, tail| {
        let own = !before.ends_with(['!', ':']) && !tail.trim_start().starts_with('(');
        Pos::parse(word).filter(|_| own).map(|_| format!("{sheet}!{word}"))
    })
}

/// Переписывает слова формулы вне строк в кавычках: адреса, имена, числа. `f` получает уже готовое
/// начало, само слово и остаток после него; `None` оставляет слово как есть.
fn map_words(src: &str, f: impl Fn(&str, &str, &str) -> Option<String>) -> String {
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    while let Some(c) = rest.chars().next() {
        if c == '"' {
            let end = rest[1..].find('"').map_or(rest.len(), |i| i + 2);
            out += &rest[..end];
            rest = &rest[end..];
        } else if let Some((_, len)) = sheet_prefix(rest) {
            // Имя листа вроде `Q1` адресом не считается.
            out += &rest[..len];
            rest = &rest[len..];
        } else if c.is_ascii_alphanumeric() || c == '$' || c == '_' {
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '$' || c == '_'))
                .unwrap_or(rest.len());
            let (word, tail) = rest.split_at(end);
            match f(&out, word, tail) {
                Some(new) => out += &new,
                None => out += word,
            }
            rest = tail;
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// Сдвигает относительные ссылки формулы на `(rows, cols)`, как при протягивании маркера.
/// Части адреса с `$` остаются на месте; ссылка за край листа превращается в `#REF!`.
pub fn shift(src: &str, rows: isize, cols: isize) -> String {
    map_words(src, |_, word, tail| {
        let p = Pos::parse(word).filter(|_| !tail.trim_start().starts_with('('))?;
        Some(shift_ref(word, p, rows, cols))
    })
}

/// Заменяет столбцы целиком (`B:B`), которых разбор не знает, диапазоном во всю высоту листа.
pub fn whole_columns(src: &str) -> String {
    let column = |w: &str| col_index(w.strip_prefix('$').unwrap_or(w)).is_some();
    map_words(src, |before, word, tail| {
        if !column(word) {
            return None;
        }
        let next = tail.strip_prefix(':').map(|t| {
            t.split(|c: char| !(c.is_ascii_alphanumeric() || c == '$' || c == '_')).next().unwrap_or("")
        });
        if next.is_some_and(column) {
            Some(format!("{word}$1"))
        } else {
            before.ends_with("$1:").then(|| format!("{word}${ROWS}"))
        }
    })
}

/// Переводит столбцы целиком с листа высотой `from` на нынешний: `B$1:B$1000` это `B$1:B$10000`.
pub fn taller(src: &str, from: usize) -> String {
    map_words(src, |before, word, _| {
        let column = word.strip_suffix(&from.to_string())?.strip_suffix('$')?;
        let bare = column.strip_prefix('$').unwrap_or(column);
        (before.ends_with("$1:") && bare.len() == 1).then(|| format!("{column}${ROWS}"))
    })
}

fn shift_ref(word: &str, p: Pos, rows: isize, cols: isize) -> String {
    let abs_col = word.starts_with('$');
    let abs_row = word[1..].contains('$');
    let row = if abs_row { Some(p.row) } else { p.row.checked_add_signed(rows) };
    let col = if abs_col { Some(p.col) } else { p.col.checked_add_signed(cols) };
    match (row.filter(|r| *r < ROWS), col.filter(|c| *c < COLS)) {
        (Some(row), Some(col)) => format!(
            "{}{}{}{}",
            if abs_col { "$" } else { "" },
            col_name(col),
            if abs_row { "$" } else { "" },
            row + 1
        ),
        _ => "#REF!".into(),
    }
}
