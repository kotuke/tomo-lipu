//! Разбор формул и правка их текста. Считает их [`crate::calc`].

use std::fmt;
use std::sync::Arc;

use crate::calc;

/// Предел вложенности выражения: разбор рекурсивный, и длинная цепочка скобок
/// из вставленного текста не должна переполнять стек.
const MAX_DEPTH: usize = 64;
/// Больше значений в массиве `{…}` не бывает нужно.
const MAX_ARRAY: usize = 10_000;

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
    /// Поиск ничего не нашёл.
    Na,
    Cycle,
}

impl CalcError {
    /// Ошибка по её записи в формуле или файле.
    pub fn parse(s: &str) -> Option<Self> {
        let all = [Self::Name, Self::Value, Self::Div0, Self::Num, Self::Ref, Self::Na];
        all.into_iter().find(|e| e.to_string().eq_ignore_ascii_case(s))
    }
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
            Self::Na => "#N/A",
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

/// Прямоугольник значений по строкам.
#[derive(Clone, Debug, PartialEq)]
pub struct Array {
    pub rows: usize,
    pub cols: usize,
    pub cells: Vec<Value>,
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
    /// `A1:INDEX(…)`: где кончается диапазон, видно только при вычислении.
    Span(Box<(Expr, Expr)>),
    /// `{1,2;3,4}`
    Array(Arc<Array>),
    Neg(Box<Expr>),
    Percent(Box<Expr>),
    Bin(Box<(Op, Expr, Expr)>),
    Call(String, Vec<Expr>),
}

/// Имена и число аргументов для клиентов редактора.
pub const FUNCTIONS: [(&str, std::ops::RangeInclusive<usize>); calc::ALL.len()] = {
    let mut list = [const { ("", 0..=0) }; calc::ALL.len()];
    let mut i = 0;
    while i < list.len() {
        let f = &calc::ALL[i];
        list[i] = (f.name, *f.arity.start()..=*f.arity.end());
        i += 1;
    }
    list
};

pub trait Lookup {
    fn value(&self, p: Pos) -> Value;
    /// Другой лист той же книги.
    fn far(&self, _name: &str) -> Option<&dyn Lookup> {
        None
    }
}

impl Lookup for std::collections::HashMap<Pos, Value> {
    fn value(&self, p: Pos) -> Value {
        self.get(&p).cloned().unwrap_or_default()
    }
}

impl Expr {
    /// Вычисление вне книги. Для функций, которым нужно своё место, началом служит A1.
    pub fn eval(&self, cx: &dyn Lookup) -> Value {
        calc::standalone(self, cx)
    }

    /// Разбирает текст после знака `=`.
    pub fn parse(src: &str) -> Result<Self, CalcError> {
        let expanded;
        let src = if src.contains(':') {
            expanded = whole_columns(src);
            &expanded
        } else {
            src
        };
        let mut p = Parser { src, at: 0, depth: 0, links: 0 };
        let e = p.comparison()?;
        p.skip_ws();
        if p.at == src.len() { Ok(e) } else { Err(CalcError::Syntax) }
    }

    /// Все ячейки, от которых зависит выражение. У ссылки на другой лист стоит его имя.
    pub fn refs<'a>(&'a self, out: &mut Vec<(Option<&'a str>, Range)>) {
        match self {
            Self::Lit(_) | Self::Array(_) => {}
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
            Self::Span(b) => {
                b.0.refs(out);
                b.1.refs(out);
            }
            Self::Call(name, args) => {
                // `ROW(A1)` нужен адрес, а не содержимое, поэтому круга из ссылки на себя не получается.
                let bare = |i: usize, a: &Self| a.is_reference() && calc::find(name).is_some_and(|f| f.wants_place(i));
                args.iter().enumerate().filter(|(i, a)| !bare(*i, a)).for_each(|(_, a)| a.refs(out));
            }
        }
    }

    pub fn is_reference(&self) -> bool {
        matches!(self, Self::Cell(_) | Self::Range(_) | Self::Far(_))
    }

    /// Есть ли в выражении одна из этих функций.
    pub fn uses(&self, names: &[&str]) -> bool {
        !self.calls(&mut |name, _| !names.contains(&name))
    }

    /// Меняется ли результат сам по себе, без правок.
    pub fn is_volatile(&self) -> bool {
        self.uses(&["TODAY", "NOW", "RAND", "RANDBETWEEN"])
    }

    /// Нужно ли Excel записать формулу как формулу массива. Иначе в `SUM(A1:A9*B1:B9)` он возьмёт из
    /// диапазонов по одной ячейке.
    pub fn needs_array(&self) -> bool {
        self.spreads(false)
    }

    /// `wide` значит, что вокруг функция, которая ждёт диапазон.
    fn spreads(&self, wide: bool) -> bool {
        let many = |e: &Self| match e {
            Self::Range(r) => !r.is_single(),
            Self::Far(f) => matches!(f.1, Self::Range(r) if !r.is_single()),
            _ => false,
        };
        let part = |e: &Self| wide && many(e) || e.spreads(wide);
        match self {
            Self::Neg(e) | Self::Percent(e) => part(e),
            Self::Bin(b) => part(&b.1) || part(&b.2),
            Self::Call(name, args) => match calc::find(name) {
                // Эти функции раскрывают диапазоны и без просьбы.
                _ if matches!(name.as_str(), "SUMPRODUCT" | "LOOKUP" | "INDEX") => false,
                Some(f) => args.iter().enumerate().any(|(i, a)| if f.is_wide(i) { a.spreads(true) } else { part(a) }),
                None => false,
            },
            _ => false,
        }
    }

    /// Знает ли приложение все функции выражения. Проверять нужно заранее: `IFERROR` прячет
    /// `#NAME?`, и неизвестная функция внутри него незаметно дала бы запасное значение.
    pub fn supported(&self) -> bool {
        self.calls(&mut |name, _| calc::find(name).is_some())
    }

    /// Подходит ли каждой известной функции число аргументов.
    pub fn arity_ok(&self) -> bool {
        self.calls(&mut |name, n| calc::find(name).is_none_or(|f| f.takes(n)))
    }

    /// Проверяет `ok(имя, число аргументов)` для всех вызовов.
    fn calls(&self, ok: &mut dyn FnMut(&str, usize) -> bool) -> bool {
        match self {
            Self::Lit(_) | Self::Array(_) | Self::Cell(_) | Self::Range(_) | Self::Far(_) => true,
            Self::Span(b) => b.0.calls(ok) && b.1.calls(ok),
            Self::Neg(e) | Self::Percent(e) => e.calls(ok),
            Self::Bin(b) => b.1.calls(ok) && b.2.calls(ok),
            Self::Call(name, args) => ok(name, args.len()) && args.iter().all(|a| a.calls(ok)),
        }
    }
}

struct Parser<'a> {
    src: &'a str,
    at: usize,
    depth: usize,
    links: usize,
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

        while let Some(op) = self.eat_op(ops) {
            // Длинная цепочка `1+1+1+…` строит глубокое дерево, а обходим мы его рекурсивно.
            self.links += 1;
            if self.links > 1000 {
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
        let mut e = self.reference()?;
        while self.eat("%") {
            self.links += 1;
            if self.links > MAX_DEPTH {
                return Err(CalcError::Syntax);
            }
            e = Expr::Percent(Box::new(e));
        }
        Ok(if neg { Expr::Neg(Box::new(e)) } else { e })
    }

    fn take_while(&mut self, f: impl Fn(char) -> bool) -> String {
        let s: String = self.rest().chars().take_while(|c| f(*c)).collect();
        self.at += s.len();
        s
    }

    /// Ссылка вместе с двоеточием: `A1:B2`, `A1:INDEX(…)`.
    fn reference(&mut self) -> Result<Expr, CalcError> {
        let mut e = self.atom()?;
        while self.eat(":") {
            self.links += 1;
            if self.links > 1000 || matches!(e, Expr::Span(_)) {
                return Err(CalcError::Syntax);
            }
            let to = self.atom()?;
            e = match (e, to) {
                (Expr::Cell(a), Expr::Cell(b)) => Expr::Range(Range::new(a, b)),
                (Expr::Far(f), Expr::Cell(b)) if matches!(f.1, Expr::Cell(_)) => {
                    let (name, Expr::Cell(a)) = *f else { return Err(CalcError::Syntax) };
                    Expr::Far(Box::new((name, Expr::Range(Range::new(a, b)))))
                }
                (e @ Expr::Lit(Value::Err(_)), _) | (_, e @ Expr::Lit(Value::Err(_))) => e,
                (a, b) if [&a, &b].iter().all(|e| e.is_reference() || matches!(e, Expr::Call(..) | Expr::Span(_))) => {
                    Expr::Span(Box::new((a, b)))
                }
                _ => return Err(CalcError::Syntax),
            };
        }
        Ok(e)
    }

    fn atom(&mut self) -> Result<Expr, CalcError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(CalcError::Syntax);
        }
        let result = self.primary();
        self.depth -= 1;
        result
    }

    fn primary(&mut self) -> Result<Expr, CalcError> {
        if self.eat("(") {
            let e = self.comparison()?;
            return if self.eat(")") { Ok(e) } else { Err(CalcError::Syntax) };
        }
        if self.eat("\"") {
            return self.string();
        }
        if self.eat("{") {
            return self.array();
        }
        self.skip_ws();
        if self.rest().starts_with("#REF!") {
            self.at += "#REF!".len();
            // Excel оставляет адрес после ошибки: `#REF!A1`.
            self.take_while(|c| c.is_ascii_alphanumeric() || c == '$' || c == ':');
            return Ok(Expr::Lit(Value::Err(CalcError::Ref)));
        }
        if self.rest().starts_with('#') {
            return self.error();
        }
        if let Some((name, len)) = sheet_prefix(self.rest()) {
            self.at += len;
            if sheet_prefix(self.rest()).is_some() {
                return Err(CalcError::Syntax);
            }
            return match self.atom()? {
                e @ Expr::Cell(_) => Ok(Expr::Far(Box::new((name, e)))),
                e @ Expr::Lit(Value::Err(_)) => Ok(e),
                _ => Err(CalcError::Syntax),
            };
        }
        let first = self.rest().chars().next().ok_or(CalcError::Syntax)?;
        if first.is_ascii_digit() || first == '.' {
            return self.number().map(|n| Expr::Lit(Value::Num(n)));
        }
        let word = self.take_while(is_word);
        if word.is_empty() {
            return Err(CalcError::Syntax);
        }
        if self.eat("(") {
            return self.arguments(calc::canonical(&word).to_ascii_uppercase());
        }
        if let Some(p) = Pos::parse(&word) {
            return Ok(Expr::Cell(p));
        }
        match word.to_ascii_uppercase().as_str() {
            "TRUE" => Ok(Expr::Lit(Value::Bool(true))),
            "FALSE" => Ok(Expr::Lit(Value::Bool(false))),
            _ => Err(CalcError::Name),
        }
    }

    fn number(&mut self) -> Result<f64, CalcError> {
        let mut n = self.take_while(|c| c.is_ascii_digit() || c == '.');
        let tail = self.rest().strip_prefix(['e', 'E']).unwrap_or("");
        let digits = tail.strip_prefix(['+', '-']).unwrap_or(tail);
        if digits.starts_with(|c: char| c.is_ascii_digit()) {
            let len = digits.bytes().take_while(u8::is_ascii_digit).count();
            let end = 1 + tail.len() - digits.len() + len;
            n += &self.rest()[..end];
            self.at += end;
        }
        let n: f64 = n.parse().map_err(|_| CalcError::Syntax)?;
        if n.is_finite() { Ok(n) } else { Err(CalcError::Num) }
    }

    fn error(&mut self) -> Result<Expr, CalcError> {
        let word = self.take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '#' | '/' | '!' | '?'));
        CalcError::parse(&word).map(|e| Expr::Lit(Value::Err(e))).ok_or(CalcError::Syntax)
    }

    /// Массив в фигурных скобках: запятая между столбцами, точка с запятой между строками.
    fn array(&mut self) -> Result<Expr, CalcError> {
        let (mut cells, mut rows, mut cols, mut start) = (Vec::new(), 1, 0, 0);
        loop {
            let neg = self.eat("-");
            let _ = !neg && self.eat("+");
            self.skip_ws();
            if self.rest().starts_with(['{', '(']) || cells.len() >= MAX_ARRAY {
                return Err(CalcError::Syntax);
            }
            let v = match self.atom()? {
                Expr::Lit(Value::Num(n)) => Value::Num(if neg { -n } else { n }),
                Expr::Lit(v) if !neg => v,
                _ => return Err(CalcError::Syntax),
            };
            cells.push(v);
            if self.eat(",") {
                continue;
            }
            if rows == 1 {
                cols = cells.len();
            }
            if cells.len() - start != cols {
                return Err(CalcError::Syntax);
            }
            if self.eat("}") {
                break;
            }
            if !self.eat(";") {
                return Err(CalcError::Syntax);
            }
            start = cells.len();
            rows += 1;
        }
        Ok(Expr::Array(Arc::new(Array { rows, cols, cells })))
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
            self.skip_ws();
            // Пропущенный аргумент: `IF(A1,,2)`.
            let skipped = self.rest().starts_with([',', ';', ')']);
            args.push(if skipped { Expr::Lit(Value::Empty) } else { self.comparison()? });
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

/// Знаки адреса, числа или имени функции: `$B$2`, `STDEV.S`, `_xlfn.XLOOKUP`.
fn is_word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '$' | '_' | '.')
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
pub(crate) fn map_words(src: &str, f: impl Fn(&str, &str, &str) -> Option<String>) -> String {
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
        } else if is_word(c) {
            let end = rest.find(|c| !is_word(c)).unwrap_or(rest.len());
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
