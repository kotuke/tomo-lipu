//! Суммы, средние, разброс и порядок значений.

use super::*;

fn sum_of(n: &[f64]) -> f64 {
    // Ноль складывается первым, чтобы пустая сумма не стала отрицательным нулём.
    n.iter().fold(0.0, |a, b| a + b)
}

pub fn sum(cx: &Cx, args: &[Val]) -> Res<Val> {
    let mut total = 0.0;
    for a in args {
        each_number(cx, a, |n| total += n)?;
    }
    Ok(total.into())
}

pub fn count(cx: &Cx, args: &[Val]) -> Res<Val> {
    let one = |a: &Val| match a {
        Val::One(v) => usize::from(!matches!(v, Value::Empty) && v.num().is_ok()),
        a => cx.view(a).iter().filter(|v| matches!(v, Value::Num(_))).count(),
    };
    Ok((args.iter().map(one).sum::<usize>() as f64).into())
}

pub fn counta(cx: &Cx, args: &[Val]) -> Res<Val> {
    let one = |a: &Val| match a {
        Val::One(_) => 1,
        a => cx.view(a).iter().filter(|v| **v != Value::Empty).count(),
    };
    Ok((args.iter().map(one).sum::<usize>() as f64).into())
}

pub fn countblank(cx: &Cx, args: &[Val]) -> Res<Val> {
    let v = cx.view(&args[0]);
    let below = (v.rows() - v.used()) * v.cols();
    let empty = v.iter().filter(|v| matches!(v, Value::Empty) || matches!(v, Value::Text(t) if t.is_empty())).count();
    Ok(((below + empty) as f64).into())
}

/// Для `AVERAGEA` и похожих текст в диапазоне это ноль, а логическое значение ноль или один.
fn all_numbers(cx: &Cx, args: &[Val]) -> Res<Vec<f64>> {
    let mut out = Vec::new();
    for a in args {
        if let Val::One(v) = a {
            out.push(v.num()?);
            continue;
        }
        for v in cx.view(a).iter() {
            match v {
                Value::Empty => {}
                Value::Text(_) => out.push(0.0),
                v => out.push(v.num()?),
            }
        }
    }
    Ok(out)
}

fn mean(n: &[f64]) -> Res<f64> {
    if n.is_empty() { Err(CalcError::Div0) } else { Ok(sum_of(n) / n.len() as f64) }
}

fn least(n: &[f64]) -> f64 {
    n.iter().copied().reduce(f64::min).unwrap_or(0.0)
}

fn most(n: &[f64]) -> f64 {
    n.iter().copied().reduce(f64::max).unwrap_or(0.0)
}

fn squares(n: &[f64]) -> Res<f64> {
    let m = mean(n)?;
    Ok(n.iter().map(|x| (x - m) * (x - m)).sum())
}

/// Дисперсия выборки (`free` 1) или всей совокупности (`free` 0).
fn spread(n: &[f64], free: usize) -> Res<f64> {
    if n.len() <= free { Err(CalcError::Div0) } else { Ok(squares(n)? / (n.len() - free) as f64) }
}

fn middle(mut n: Vec<f64>) -> Res<f64> {
    if n.is_empty() {
        return Err(CalcError::Num);
    }
    n.sort_unstable_by(f64::total_cmp);
    let half = n.len() / 2;
    Ok(if n.len() % 2 == 1 { n[half] } else { f64::midpoint(n[half - 1], n[half]) })
}

/// Доля `k` от нуля до единицы, с промежуточными значениями между соседними.
fn percentile_of(mut n: Vec<f64>, k: f64, strict: bool) -> Res<f64> {
    let len = n.len() as f64;
    if n.is_empty() || !(0.0..=1.0).contains(&k) {
        return Err(CalcError::Num);
    }
    let at = if strict { k * (len + 1.0) - 1.0 } else { k * (len - 1.0) };
    if at < 0.0 || at > len - 1.0 {
        return Err(CalcError::Num);
    }
    n.sort_unstable_by(f64::total_cmp);
    let (low, part) = (at.floor() as usize, at.fract());
    Ok(if part == 0.0 { n[low] } else { n[low] + (n[low + 1] - n[low]) * part })
}

fn ordered(mut n: Vec<f64>, k: f64, largest: bool) -> Res<f64> {
    let k = if largest { k.floor() } else { k.ceil() };
    if k < 1.0 || k > n.len() as f64 {
        return Err(CalcError::Num);
    }
    n.sort_unstable_by(f64::total_cmp);
    Ok(if largest { n[n.len() - k as usize] } else { n[k as usize - 1] })
}

fn common_of(n: &[f64]) -> Res<f64> {
    let mut seen: HashMap<u64, usize> = HashMap::new();
    n.iter().for_each(|x| *seen.entry((x + 0.0).to_bits()).or_default() += 1);
    let most = seen.values().copied().max().unwrap_or(0);
    if most < 2 {
        return Err(CalcError::Na);
    }
    // Из одинаково частых берётся то, что встретилось раньше.
    n.iter().copied().find(|x| seen[&(x + 0.0).to_bits()] == most).ok_or(CalcError::Na)
}

macro_rules! over {
    ($($name:ident = |$n:ident| $e:expr;)*) => {
        $(pub fn $name(cx: &Cx, args: &[Val]) -> Res<Val> {
            let $n = numbers(cx, args)?;
            Ok($e.into())
        })*
    };
}

over! {
    average = |n| mean(&n)?;
    min = |n| least(&n);
    max = |n| most(&n);
    product = |n| if n.is_empty() { 0.0 } else { n.iter().product::<f64>() };
    sumsq = |n| n.iter().map(|x| x * x).sum::<f64>();
    median = |n| middle(n)?;
    mode = |n| common_of(&n)?;
    var = |n| spread(&n, 1)?;
    varp = |n| spread(&n, 0)?;
    stdev = |n| spread(&n, 1)?.sqrt();
    stdevp = |n| spread(&n, 0)?.sqrt();
    devsq = |n| if n.is_empty() { return Err(CalcError::Num) } else { squares(&n)? };
    avedev = |n| if n.is_empty() { return Err(CalcError::Num) } else { let m = mean(&n)?; n.iter().map(|x| (x - m).abs()).sum::<f64>() / n.len() as f64 };
    geomean = |n| if n.is_empty() || n.iter().any(|x| *x <= 0.0) { return Err(CalcError::Num) } else { (n.iter().map(|x| x.ln()).sum::<f64>() / n.len() as f64).exp() };
}

pub fn averagea(cx: &Cx, args: &[Val]) -> Res<Val> {
    Ok(mean(&all_numbers(cx, args)?)?.into())
}

pub fn mina(cx: &Cx, args: &[Val]) -> Res<Val> {
    Ok(least(&all_numbers(cx, args)?).into())
}

pub fn maxa(cx: &Cx, args: &[Val]) -> Res<Val> {
    Ok(most(&all_numbers(cx, args)?).into())
}

fn second(cx: &Cx, args: &[Val]) -> Res<f64> {
    cx.single(args[1].clone()).num()
}

pub fn large(cx: &Cx, args: &[Val]) -> Res<Val> {
    Ok(ordered(numbers(cx, &args[..1])?, second(cx, args)?, true)?.into())
}

pub fn small(cx: &Cx, args: &[Val]) -> Res<Val> {
    Ok(ordered(numbers(cx, &args[..1])?, second(cx, args)?, false)?.into())
}

pub fn percentile(cx: &Cx, args: &[Val]) -> Res<Val> {
    Ok(percentile_of(numbers(cx, &args[..1])?, second(cx, args)?, false)?.into())
}

pub fn percentile_exc(cx: &Cx, args: &[Val]) -> Res<Val> {
    Ok(percentile_of(numbers(cx, &args[..1])?, second(cx, args)?, true)?.into())
}

fn quarter(cx: &Cx, args: &[Val], strict: bool) -> Res<Val> {
    let q = second(cx, args)?.trunc();
    if !(0.0..=4.0).contains(&q) {
        return Err(CalcError::Num);
    }
    Ok(percentile_of(numbers(cx, &args[..1])?, q / 4.0, strict)?.into())
}

pub fn quartile(cx: &Cx, args: &[Val]) -> Res<Val> {
    quarter(cx, args, false)
}

pub fn quartile_exc(cx: &Cx, args: &[Val]) -> Res<Val> {
    quarter(cx, args, true)
}

fn place_of(cx: &Cx, args: &[Val], shared: bool) -> Res<Val> {
    let what = cx.single(args[0].clone()).num()?;
    let all = numbers(cx, &args[1..2])?;
    let up = one(cx, args, 2).map_or(Ok(0.0), |v| v.num())? != 0.0;
    let equal = all.iter().filter(|n| same(**n, what)).count();
    if equal == 0 {
        return Err(CalcError::Na);
    }
    let before = all.iter().filter(|n| !same(**n, what) && (**n < what) == up).count();
    let extra = if shared { (equal - 1) as f64 / 2.0 } else { 0.0 };
    Ok((before as f64 + 1.0 + extra).into())
}

pub fn rank(cx: &Cx, args: &[Val]) -> Res<Val> {
    place_of(cx, args, false)
}

pub fn rank_avg(cx: &Cx, args: &[Val]) -> Res<Val> {
    place_of(cx, args, true)
}

/// Произведения по местам. Размеры обязаны совпадать, а всё, кроме чисел, считается нулём.
pub fn sumproduct(cx: &Cx, args: &[Val]) -> Res<Val> {
    let views: Vec<View> = args.iter().map(|a| cx.view(a)).collect();
    let (rows, cols) = (views[0].rows(), views[0].cols());
    if views.iter().any(|v| (v.rows(), v.cols()) != (rows, cols)) {
        return Err(CalcError::Value);
    }
    // Ниже самого короткого диапазона все произведения нулевые, если там нет ошибок.
    let used = views.iter().map(|v| v.used()).max().unwrap_or(0);
    let mut total = 0.0;
    for (r, c) in (0..used).flat_map(|r| (0..cols).map(move |c| (r, c))) {
        let mut now = 1.0;
        for v in &views {
            now *= match v.get(r, c) {
                Value::Num(n) => *n,
                Value::Err(e) => return Err(*e),
                _ => 0.0,
            };
        }
        total += now;
    }
    Ok(total.into())
}

/// Пары чисел из двух диапазонов.
fn pairs(cx: &Cx, args: &[Val]) -> Res<Vec<(f64, f64)>> {
    let (a, b) = (cx.view(&args[0]), cx.view(&args[1]));
    if a.len() != b.len() {
        return Err(CalcError::Na);
    }
    let mut out = Vec::new();
    for i in 0..a.len() {
        let (x, y) = (a.get(i / a.cols(), i % a.cols()), b.get(i / b.cols(), i % b.cols()));
        match (x, y) {
            (Value::Err(e), _) | (_, Value::Err(e)) => return Err(*e),
            (Value::Num(x), Value::Num(y)) => out.push((*x, *y)),
            _ => {}
        }
    }
    Ok(out)
}

/// Суммы отклонений: `xx`, `yy`, `xy` и средние.
fn moments(p: &[(f64, f64)]) -> Res<(f64, f64, f64, f64, f64)> {
    if p.is_empty() {
        return Err(CalcError::Div0);
    }
    let n = p.len() as f64;
    let (mx, my) = (p.iter().map(|p| p.0).sum::<f64>() / n, p.iter().map(|p| p.1).sum::<f64>() / n);
    let sum = |f: &dyn Fn(f64, f64) -> f64| p.iter().map(|(x, y)| f(x - mx, y - my)).sum::<f64>();
    Ok((sum(&|x, _| x * x), sum(&|_, y| y * y), sum(&|x, y| x * y), mx, my))
}

pub fn correl(cx: &Cx, args: &[Val]) -> Res<Val> {
    let (xx, yy, xy, ..) = moments(&pairs(cx, args)?)?;
    if xx == 0.0 || yy == 0.0 { Err(CalcError::Div0) } else { Ok((xy / (xx * yy).sqrt()).into()) }
}

/// Наклон и сдвиг прямой. Первый аргумент это y, второй x.
fn line(cx: &Cx, args: &[Val]) -> Res<(f64, f64)> {
    let (_, xx, xy, my, mx) = moments(&pairs(cx, args)?)?;
    if xx == 0.0 { Err(CalcError::Div0) } else { Ok((xy / xx, my - xy / xx * mx)) }
}

pub fn slope(cx: &Cx, args: &[Val]) -> Res<Val> {
    Ok(line(cx, args)?.0.into())
}

pub fn intercept(cx: &Cx, args: &[Val]) -> Res<Val> {
    Ok(line(cx, args)?.1.into())
}

pub fn forecast(cx: &Cx, args: &[Val]) -> Res<Val> {
    let x = cx.single(args[0].clone()).num()?;
    let (k, b) = line(cx, &args[1..])?;
    Ok((k * x + b).into())
}

/// Итог `SUBTOTAL` или `AGGREGATE`: номер от 1 до 11.
fn total(kind: u32, n: &[f64], filled: usize) -> Res<f64> {
    Ok(match kind {
        1 => mean(n)?,
        2 => n.len() as f64,
        3 => filled as f64,
        4 => most(n),
        5 => least(n),
        6 => {
            if n.is_empty() {
                0.0
            } else {
                n.iter().product()
            }
        }
        7 => spread(n, 1)?.sqrt(),
        8 => spread(n, 0)?.sqrt(),
        9 => sum_of(n),
        10 => spread(n, 1)?,
        11 => spread(n, 0)?,
        12 => middle(n.to_vec())?,
        13 => common_of(n)?,
        _ => return Err(CalcError::Value),
    })
}

/// Числа и количество непустых ячеек без вложенных итогов и, если попросят, без ошибок.
fn plain(cx: &Cx, args: &[Val], nested: bool, errors: bool, skip_hidden: bool, kind: u32) -> Res<(Vec<f64>, usize)> {
    let (mut out, mut filled) = (Vec::new(), 0);
    for a in args {
        let view = cx.view(a);
        for (r, c) in (0..view.used()).flat_map(|r| (0..view.cols()).map(move |c| (r, c))) {
            if let Val::Area(a) = a
                && ((skip_hidden && cx.board.hidden[a.sheet].contains(&(a.range.lo.row + r)))
                    || (!nested && cx.board.subtotals[a.sheet].contains(&Pos::new(a.range.lo.row + r, a.range.lo.col + c))))
            {
                continue;
            }
            match view.get(r, c) {
                Value::Empty => continue,
                Value::Num(n) => out.push(*n),
                Value::Err(_) if errors || kind == 2 => continue,
                Value::Err(_) if kind == 3 => {}
                Value::Err(e) => return Err(*e),
                _ => {}
            }
            filled += 1;
        }
    }
    Ok((out, filled))
}

pub fn subtotal(cx: &Cx, args: &[Val]) -> Res<Val> {
    let kind = cx.single(args[0].clone()).num()?.trunc();
    // Сотня в номере просит пропустить и строки, скрытые вручную.
    let hidden = (101.0..=111.0).contains(&kind);
    let kind = if hidden { kind - 100.0 } else { kind };
    if !(1.0..=11.0).contains(&kind) || args[1..].iter().any(|a| !matches!(a, Val::Area(_))) {
        return Err(CalcError::Value);
    }
    // Счёт ячеек ошибок не боится.
    let (n, filled) = plain(cx, &args[1..], false, false, hidden, kind as u32)?;
    let filled = if kind == 3.0 { filled } else { 0 };
    Ok(total(kind as u32, &n, filled)?.into())
}

pub fn aggregate(cx: &Cx, args: &[Val]) -> Res<Val> {
    let number = |i: usize| one(cx, args, i).map_or(Ok(0.0), |v| v.num()).map(f64::trunc);
    let (kind, how) = (number(0)?, number(1)?);
    if !(1.0..=19.0).contains(&kind) || !(0.0..=7.0).contains(&how) {
        return Err(CalcError::Value);
    }
    let (nested, errors) = (how >= 4.0, matches!(how as u32, 2 | 3 | 6 | 7));
    let hidden = how as u32 % 2 == 1;
    if kind <= 13.0 {
        let (n, filled) = plain(cx, &args[2..], nested, errors, hidden, kind as u32)?;
        return Ok(total(kind as u32, &n, filled)?.into());
    }
    let k = number(3).and_then(|_| one(cx, args, 3).ok_or(CalcError::Value)?.num())?;
    let (n, _) = plain(cx, &args[2..3], nested, errors, hidden, kind as u32)?;
    Ok(match kind as u32 {
        14 => ordered(n, k, true)?,
        15 => ordered(n, k, false)?,
        16 => percentile_of(n, k, false)?,
        17 => percentile_of(n, k.trunc() / 4.0, false)?,
        18 => percentile_of(n, k, true)?,
        _ => percentile_of(n, k.trunc() / 4.0, true)?,
    }
    .into())
}
