//! Условия `COUNTIF`, `SUMIFS` и похожих: `">=10"`, `"<>нет"`, `"пап?р*"`.

use super::*;

/// Образец с `*`, `?` и `~`: сам знак пишется после тильды.
pub struct Pattern(Vec<Mark>);

enum Mark {
    Char(char),
    Any,
    Rest,
}

impl Pattern {
    /// Есть ли в тексте знаки образца.
    pub fn is(s: &str) -> bool {
        s.contains(['*', '?', '~'])
    }

    pub fn new(s: &str) -> Self {
        let mut out = Vec::new();
        let mut chars = s.chars().peekable();
        while let Some(c) = chars.next() {
            out.push(match c {
                '*' => Mark::Rest,
                '?' => Mark::Any,
                '~' => match chars.next_if(|c| matches!(c, '*' | '?' | '~')) {
                    Some(c) => Mark::Char(c),
                    None => Mark::Char('~'),
                },
                c => Mark::Char(low(c)),
            });
        }
        Self(out)
    }

    /// Подходит ли текст целиком.
    pub fn matches(&self, s: &str) -> bool {
        self.run(&s.chars().map(low).collect::<Vec<_>>(), true).is_some()
    }

    /// Длина самого короткого начала `s`, которое подходит под образец.
    pub fn starts(&self, s: &[char]) -> Option<usize> {
        self.run(s, false)
    }

    /// Обычный разбор со звёздочкой: при неудаче возвращаемся к последней и отдаём ей ещё один знак.
    fn run(&self, s: &[char], whole: bool) -> Option<usize> {
        let (mut p, mut i) = (0, 0);
        let mut star = None;
        loop {
            match self.0.get(p) {
                None if !whole || i == s.len() => return Some(i),
                Some(Mark::Rest) => {
                    star = Some((p, i));
                    p += 1;
                    continue;
                }
                Some(Mark::Any) if i < s.len() => {
                    (p, i) = (p + 1, i + 1);
                    continue;
                }
                Some(Mark::Char(c)) if s.get(i) == Some(c) => {
                    (p, i) = (p + 1, i + 1);
                    continue;
                }
                _ => {}
            }
            let (at, from) = star?;
            if from >= s.len() {
                return None;
            }
            star = Some((at, from + 1));
            (p, i) = (at + 1, from + 1);
        }
    }
}

pub fn low(c: char) -> char {
    let mut l = c.to_lowercase();
    match (l.next(), l.next()) {
        (Some(l), None) => l,
        _ => c,
    }
}

pub enum Want {
    /// `"="`: только пустая ячейка. `"<>"`: любая непустая.
    Blank,
    /// `""`: пустая ячейка или пустой текст.
    Nothing,
    Num(f64),
    Bool(bool),
    Text(String),
    Like(Pattern),
    Err(CalcError),
}

pub struct Criterion {
    pub op: Op,
    pub want: Want,
}

impl Criterion {
    pub fn new(v: &Value) -> Self {
        let eq = |want| Self { op: Op::Eq, want };
        let t = match v {
            Value::Empty => return eq(Want::Num(0.0)),
            Value::Num(n) => return eq(Want::Num(*n)),
            Value::Bool(b) => return eq(Want::Bool(*b)),
            Value::Err(e) => return eq(Want::Err(*e)),
            Value::Text(t) => t,
        };
        let ops = [("<=", Op::Le), (">=", Op::Ge), ("<>", Op::Ne), ("<", Op::Lt), (">", Op::Gt), ("=", Op::Eq)];
        let found = ops.iter().find_map(|(s, op)| t.strip_prefix(s).map(|r| (*op, r)));
        let (op, rest) = found.unwrap_or((Op::Eq, t));
        let want = if rest.is_empty() {
            if found.is_some() { Want::Blank } else { Want::Nothing }
        } else if let Some(n) = format::number_in(rest) {
            Want::Num(n)
        } else if rest.eq_ignore_ascii_case("true") || rest.eq_ignore_ascii_case("false") {
            Want::Bool(rest.eq_ignore_ascii_case("true"))
        } else if let Some(e) = CalcError::parse(rest) {
            Want::Err(e)
        } else if Pattern::is(rest) && matches!(op, Op::Eq | Op::Ne) {
            Want::Like(Pattern::new(rest))
        } else {
            Want::Text(rest.to_owned())
        };
        Self { op, want }
    }

    /// Подходит ли значение ячейки. С числом сравнивается только число: пустая ячейка нулю не равна. Но
    /// текст, похожий на число, на равенство проверяется как число.
    pub fn accepts(&self, v: &Value) -> bool {
        let ordered = |o: Ordering| match self.op {
            Op::Lt => o.is_lt(),
            Op::Le => o.is_le(),
            Op::Gt => o.is_gt(),
            Op::Ge => o.is_ge(),
            _ => false,
        };
        let equal = match (&self.want, v) {
            (Want::Blank, v) => *v == Value::Empty,
            (Want::Nothing, Value::Empty) => true,
            (Want::Nothing, Value::Text(t)) => t.is_empty(),
            (Want::Num(w), Value::Num(n)) => {
                if !matches!(self.op, Op::Eq | Op::Ne) {
                    return ordered(compare(v, &Value::Num(*w)));
                }
                same(*n, *w)
            }
            (Want::Num(w), Value::Text(t)) => {
                t.starts_with(|c: char| !c.is_alphabetic()) && format::number_in(t).is_some_and(|n| same(n, *w))
            }
            (Want::Bool(w), Value::Bool(b)) => {
                if !matches!(self.op, Op::Eq | Op::Ne) {
                    return ordered(b.cmp(w));
                }
                b == w
            }
            (Want::Text(w), Value::Text(t)) => {
                if !matches!(self.op, Op::Eq | Op::Ne) {
                    return ordered(words(t, w));
                }
                words(t, w).is_eq()
            }
            (Want::Like(p), Value::Text(t)) => p.matches(t),
            (Want::Err(w), Value::Err(e)) => w == e,
            _ => false,
        };
        match self.op {
            Op::Eq => equal,
            Op::Ne => !equal,
            _ => false,
        }
    }

    /// Ключ указателя, если под условие подходят только равные ему значения.
    fn keys(&self) -> Option<Vec<lookup::Key>> {
        if self.op != Op::Eq {
            return None;
        }
        match &self.want {
            Want::Num(n) => Some(vec![lookup::Key::num(*n), lookup::Key::Digits(format::fifteen(*n).to_bits())]),
            Want::Text(t) => Some(vec![lookup::Key::text(t)]),
            Want::Bool(b) => Some(vec![lookup::Key::Bool(*b)]),
            _ => None,
        }
    }
}

/// Диапазоны одного размера с условиями к ним.
pub struct Filter<'a> {
    parts: Vec<(View<'a>, Criterion)>,
    pub rows: usize,
    pub cols: usize,
}

impl<'a> Filter<'a> {
    /// `args` это пары «диапазон, условие».
    pub fn new(cx: &Cx<'a>, args: &'a [Val]) -> Res<Self> {
        let mut parts = Vec::new();
        for pair in args.chunks(2) {
            let [range, want] = pair else { return Err(CalcError::Value) };
            parts.push((View { board: cx.board, val: range }, Criterion::new(&cx.single(want.clone()))));
        }
        let (rows, cols) = parts.first().map(|(v, _)| (v.rows(), v.cols())).ok_or(CalcError::Value)?;
        if parts.iter().any(|(v, _)| (v.rows(), v.cols()) != (rows, cols)) {
            return Err(CalcError::Value);
        }
        Ok(Self { parts, rows, cols })
    }

    /// Подходят ли все условия к пустым ячейкам ниже занятых.
    fn takes_blank(&self) -> bool {
        self.parts.iter().all(|(_, c)| c.accepts(BLANK))
    }

    /// Обходит места, где выполнены все условия. `deep` это сколько строк занято в диапазоне, из которого
    /// берут ответ. Отдаёт, сколько подходящих мест осталось ниже всего занятого.
    pub fn each(&self, deep: usize, mut f: impl FnMut(usize, usize)) -> usize {
        let used = self.parts.iter().map(|(v, _)| v.used()).max().unwrap_or(0).max(deep).min(self.rows);
        // Из условий на равенство берём самое редкое: остальные проверяются только в его строках.
        let mut best: Option<(usize, Vec<Vec<u32>>)> = None;
        for (view, want) in self.parts.iter().filter(|(v, _)| v.cols() == 1) {
            let (Val::Area(a), Some(keys)) = (view.val, want.keys()) else { continue };
            let found = lookup::places(view.board, *a, &keys);
            let count = found.iter().map(Vec::len).sum();
            if best.as_ref().is_none_or(|(n, _)| count < *n) {
                best = Some((count, found));
            }
        }
        if let Some((_, lists)) = best {
            let mut rows: Vec<u32> = lists.concat();
            rows.sort_unstable();
            for r in rows {
                let r = r as usize;
                if self.parts.iter().all(|(v, c)| c.accepts(v.get(r, 0))) {
                    f(r, 0);
                }
            }
            return 0;
        }
        for r in 0..used {
            for c in 0..self.cols {
                if self.parts.iter().all(|(v, want)| want.accepts(v.get(r, c))) {
                    f(r, c);
                }
            }
        }
        if used < self.rows && self.takes_blank() { (self.rows - used) * self.cols } else { 0 }
    }
}

pub fn countif(cx: &Cx, args: &[Val]) -> Res<Val> {
    let mut n = 0;
    let rest = Filter::new(cx, args)?.each(0, |_, _| n += 1);
    Ok(((n + rest) as f64).into())
}

/// Значения из `from` там, где выполнены условия. У `SUMIF` этот диапазон бывает другого размера: важен
/// только его левый верхний угол.
fn picked(cx: &Cx, filter: &Filter, from: &Val, loose: bool) -> Res<Vec<f64>> {
    let stretched;
    let mut from = from;
    if let Val::Area(a) = from
        && loose
    {
        let hi = Pos::new(a.range.lo.row + filter.rows - 1, a.range.lo.col + filter.cols - 1);
        let whole = Area { sheet: a.sheet, range: Range { lo: a.range.lo, hi } };
        // Растянутый диапазон задевает ячейки, о которых формула не говорила.
        stretched = if whole == *a { from.clone() } else { cx.dynamic(whole) };
        from = &stretched;
    }
    let view = cx.view(from);
    if (view.rows(), view.cols()) != (filter.rows, filter.cols) {
        return Err(CalcError::Value);
    }
    let mut out = Vec::new();
    let mut bad = None;
    filter.each(view.used(), |r, c| match view.get(r, c) {
        Value::Num(n) => out.push(*n),
        Value::Err(e) => bad = bad.or(Some(*e)),
        _ => {}
    });
    bad.map_or(Ok(out), Err)
}

pub fn sumif(cx: &Cx, args: &[Val]) -> Res<Val> {
    let filter = Filter::new(cx, &args[..2])?;
    Ok(picked(cx, &filter, args.get(2).unwrap_or(&args[0]), true)?.iter().sum::<f64>().into())
}

pub fn averageif(cx: &Cx, args: &[Val]) -> Res<Val> {
    let filter = Filter::new(cx, &args[..2])?;
    average(&picked(cx, &filter, args.get(2).unwrap_or(&args[0]), true)?)
}

fn average(n: &[f64]) -> Res<Val> {
    if n.is_empty() { Err(CalcError::Div0) } else { Ok((n.iter().sum::<f64>() / n.len() as f64).into()) }
}

fn several(cx: &Cx, args: &[Val]) -> Res<Vec<f64>> {
    picked(cx, &Filter::new(cx, &args[1..])?, &args[0], false)
}

pub fn sumifs(cx: &Cx, args: &[Val]) -> Res<Val> {
    Ok(several(cx, args)?.iter().sum::<f64>().into())
}

pub fn averageifs(cx: &Cx, args: &[Val]) -> Res<Val> {
    average(&several(cx, args)?)
}

pub fn minifs(cx: &Cx, args: &[Val]) -> Res<Val> {
    Ok(several(cx, args)?.into_iter().reduce(f64::min).unwrap_or(0.0).into())
}

pub fn maxifs(cx: &Cx, args: &[Val]) -> Res<Val> {
    Ok(several(cx, args)?.into_iter().reduce(f64::max).unwrap_or(0.0).into())
}
