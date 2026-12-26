//! Финансовые функции: кредиты, вклады и доходность.

use super::*;

/// Накопление к концу срока. Остальные функции аннуитета это то же уравнение, решённое для других величин.
fn future(rate: f64, n: f64, pay: f64, now: f64, early: f64) -> f64 {
    if rate == 0.0 {
        return -(now + pay * n);
    }
    let k = (1.0 + rate).powf(n);
    -(now * k + pay * (1.0 + rate * early) * (k - 1.0) / rate)
}

fn payment(rate: f64, n: f64, now: f64, then: f64, early: f64) -> Res<f64> {
    if n == 0.0 {
        return Err(CalcError::Num);
    }
    if rate == 0.0 {
        return Ok(-(now + then) / n);
    }
    let k = (1.0 + rate).powf(n);
    Ok(-(now * k + then) * rate / ((1.0 + rate * early) * (k - 1.0)))
}

/// Платёж в начале периода или в конце.
fn early(a: &[Value], i: usize) -> Res<f64> {
    Ok(if number_or(a, i, 0.0)? == 0.0 { 0.0 } else { 1.0 })
}

fn good(n: f64) -> Res {
    if n.is_finite() { Ok(Value::Num(n)) } else { Err(CalcError::Num) }
}

pub fn pmt(_: &Cx, a: &[Value]) -> Res {
    good(payment(a[0].num()?, a[1].num()?, a[2].num()?, number_or(a, 3, 0.0)?, early(a, 4)?)?)
}

pub fn fv(_: &Cx, a: &[Value]) -> Res {
    good(future(a[0].num()?, a[1].num()?, a[2].num()?, number_or(a, 3, 0.0)?, early(a, 4)?))
}

pub fn pv(_: &Cx, a: &[Value]) -> Res {
    let (rate, n, pay, then, early) = (a[0].num()?, a[1].num()?, a[2].num()?, number_or(a, 3, 0.0)?, early(a, 4)?);
    if rate == 0.0 {
        return good(-(then + pay * n));
    }
    let k = (1.0 + rate).powf(n);
    good(-(then + pay * (1.0 + rate * early) * (k - 1.0) / rate) / k)
}

pub fn nper(_: &Cx, a: &[Value]) -> Res {
    let (rate, pay, now, then, early) = (a[0].num()?, a[1].num()?, a[2].num()?, number_or(a, 3, 0.0)?, early(a, 4)?);
    if rate == 0.0 {
        return if pay == 0.0 { Err(CalcError::Num) } else { good(-(now + then) / pay) };
    }
    let k = pay * (1.0 + rate * early) / rate;
    let ratio = (k - then) / (now + k);
    if ratio <= 0.0 { Err(CalcError::Num) } else { good(ratio.ln() / rate.ln_1p()) }
}

/// Проценты в платеже номер `at`.
fn interest(rate: f64, at: f64, n: f64, now: f64, then: f64, early: f64) -> Res<f64> {
    if at < 1.0 || at >= n + 1.0 {
        return Err(CalcError::Num);
    }
    let pay = payment(rate, n, now, then, early)?;
    if at == 1.0 {
        return Ok(if early == 0.0 { -now * rate } else { 0.0 });
    }
    // Остаток долга после прошлого платежа.
    let left = future(rate, at - if early == 0.0 { 1.0 } else { 2.0 }, pay, now, early);
    Ok(if early == 0.0 { left * rate } else { (left - pay) * rate })
}

pub fn ipmt(_: &Cx, a: &[Value]) -> Res {
    good(interest(a[0].num()?, a[1].num()?, a[2].num()?, a[3].num()?, number_or(a, 4, 0.0)?, early(a, 5)?)?)
}

pub fn ppmt(_: &Cx, a: &[Value]) -> Res {
    let (rate, at, n, now, then, early) = (a[0].num()?, a[1].num()?, a[2].num()?, a[3].num()?, number_or(a, 4, 0.0)?, early(a, 5)?);
    good(payment(rate, n, now, then, early)? - interest(rate, at, n, now, then, early)?)
}

/// Корень методом Ньютона, а если он уходит в сторону, делением отрезка, на концах которого знаки разные.
fn root(f: &dyn Fn(f64) -> f64, guess: f64) -> Res<f64> {
    let mut x = guess;
    for _ in 0..60 {
        let y = f(x);
        if y == 0.0 {
            return Ok(x);
        }
        let h = 1e-6 * x.abs().max(1e-3);
        let slope = (f(x + h) - f(x - h)) / (2.0 * h);
        let next = x - y / slope;
        if !next.is_finite() || next <= -1.0 {
            break;
        }
        if (next - x).abs() < 1e-13 * next.abs().max(1e-3) {
            return Ok(next);
        }
        x = next;
    }
    // Ищем перемену знака всё дальше от нуля.
    let steps: Vec<f64> = std::iter::successors(Some(-0.999_999), |x: &f64| Some(if *x < 1.0 { x + 0.01 } else { x * 1.1 }))
        .take_while(|x| *x < 1e6)
        .collect();
    let mut best: Option<(f64, f64)> = None;
    for w in steps.windows(2) {
        let (a, b) = (f(w[0]), f(w[1]));
        let near = |s: &(f64, f64)| (s.0 - guess).abs();
        if a.is_finite()
            && b.is_finite()
            && a.signum() != b.signum()
            && best.as_ref().is_none_or(|s| (w[0] - guess).abs() < near(s))
        {
            best = Some((w[0], w[1]));
        }
    }
    let (mut lo, mut hi) = best.ok_or(CalcError::Num)?;
    let low = f(lo).signum();
    for _ in 0..200 {
        let mid = f64::midpoint(lo, hi);
        if f(mid).signum() == low { lo = mid } else { hi = mid }
    }
    Ok(f64::midpoint(lo, hi))
}

pub fn rate(_: &Cx, a: &[Value]) -> Res {
    let (n, pay, now, then, early) = (a[0].num()?, a[1].num()?, a[2].num()?, number_or(a, 3, 0.0)?, early(a, 4)?);
    let guess = match a.get(5) {
        None | Some(Value::Empty) => 0.1,
        Some(v) => v.num()?,
    };
    if n <= 0.0 {
        return Err(CalcError::Num);
    }
    // Около нуля формула делит ноль на ноль, поэтому там берём её предел.
    let gap = |r: f64| if r.abs() < 1e-11 { future(0.0, n, pay, now, early) - then } else { future(r, n, pay, now, early) - then };
    let found = root(&gap, guess)?;
    good(if found.abs() < 1e-11 { 0.0 } else { found })
}

fn worth(rate: f64, flow: &[f64]) -> f64 {
    flow.iter().rev().fold(0.0, |sum, v| (sum + v) / (1.0 + rate))
}

pub fn npv(cx: &Cx, args: &[Val]) -> Res<Val> {
    let rate = cx.single(args[0].clone()).num()?;
    if rate == -1.0 {
        return Err(CalcError::Div0);
    }
    Ok(worth(rate, &numbers(cx, &args[1..])?).into())
}

pub fn irr(cx: &Cx, args: &[Val]) -> Res<Val> {
    let flow = numbers(cx, &args[..1])?;
    let guess = one(cx, args, 1).map_or(Ok(0.1), |v| if v == Value::Empty { Ok(0.1) } else { v.num() })?;
    if !(flow.iter().any(|v| *v > 0.0) && flow.iter().any(|v| *v < 0.0)) {
        return Err(CalcError::Num);
    }
    Ok(root(&|r| worth(r, &flow) * (1.0 + r), guess)?.into())
}

/// Суммы с датами: доли года считаются от первой.
fn dated(cx: &Cx, flow: &Val, dates: &Val) -> Res<Vec<(f64, f64)>> {
    let (flow, dates) = (numbers(cx, std::slice::from_ref(flow))?, numbers(cx, std::slice::from_ref(dates))?);
    if flow.len() != dates.len() || flow.is_empty() || dates.iter().any(|d| d.floor() < dates[0].floor()) {
        return Err(CalcError::Num);
    }
    let first = dates[0].floor();
    Ok(flow.into_iter().zip(dates.into_iter().map(|d| (d.floor() - first) / 365.0)).collect())
}

fn dated_worth(rate: f64, flow: &[(f64, f64)]) -> f64 {
    flow.iter().map(|(v, t)| v / (1.0 + rate).powf(*t)).sum()
}

pub fn xnpv(cx: &Cx, args: &[Val]) -> Res<Val> {
    let rate = cx.single(args[0].clone()).num()?;
    if rate <= -1.0 {
        return Err(CalcError::Num);
    }
    Ok(dated_worth(rate, &dated(cx, &args[1], &args[2])?).into())
}

pub fn xirr(cx: &Cx, args: &[Val]) -> Res<Val> {
    let flow = dated(cx, &args[0], &args[1])?;
    let guess = one(cx, args, 2).map_or(Ok(0.1), |v| if v == Value::Empty { Ok(0.1) } else { v.num() })?;
    if !(flow.iter().any(|v| v.0 > 0.0) && flow.iter().any(|v| v.0 < 0.0)) {
        return Err(CalcError::Num);
    }
    Ok(root(&|r| dated_worth(r, &flow), guess)?.into())
}

/// Равномерный износ.
pub fn sln(_: &Cx, a: &[Value]) -> Res {
    let life = a[2].num()?;
    if life == 0.0 { Err(CalcError::Div0) } else { good((a[0].num()? - a[1].num()?) / life) }
}

pub fn effect(_: &Cx, a: &[Value]) -> Res {
    let (rate, n) = (a[0].num()?, a[1].num()?.trunc());
    if rate <= 0.0 || n < 1.0 { Err(CalcError::Num) } else { good((1.0 + rate / n).powf(n) - 1.0) }
}

pub fn nominal(_: &Cx, a: &[Value]) -> Res {
    let (rate, n) = (a[0].num()?, a[1].num()?.trunc());
    if rate <= 0.0 || n < 1.0 { Err(CalcError::Num) } else { good(n * ((1.0 + rate).powf(1.0 / n) - 1.0)) }
}
