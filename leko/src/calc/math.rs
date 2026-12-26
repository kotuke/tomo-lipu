//! Действия с числами: округление, степени, логические функции и сведения о значении.

use super::*;

/// Число по 15 цифрам: `1.005*100` это 100.5, а не 100.49999999999999.
fn tidy(n: f64) -> f64 {
    let near = n.round();
    // Дорогая запись цифрами нужна, только когда от хвоста зависит ответ.
    if (n - near).abs() > 1e-6 * n.abs().max(1.0) && ((n - n.floor()) - 0.5).abs() > 1e-6 * n.abs().max(1.0) {
        n
    } else {
        format::fifteen(n)
    }
}

/// Округление до знака `digits`; у отрицательных это десятки и сотни.
fn at_digit(n: f64, digits: f64, f: impl Fn(f64) -> f64) -> f64 {
    let digits = digits.trunc().clamp(-308.0, 308.0) as i32;
    if digits >= 0 {
        let k = 10_f64.powi(digits);
        let big = n * k;
        // У таких чисел дробной части уже нет.
        if !big.is_finite() || big.abs() >= 1e15 { n } else { f(tidy(big)) / k }
    } else {
        let k = 10_f64.powi(-digits);
        f(tidy(n / k)) * k
    }
}

/// Половина округляется от нуля.
fn half(n: f64) -> f64 {
    n.round()
}

pub fn rounded(n: f64, digits: f64) -> f64 {
    at_digit(n, digits, half)
}

pub fn round(_: &Cx, a: &[Value]) -> Res {
    Ok(Value::Num(rounded(a[0].num()?, number_or(a, 1, 0.0)?)))
}

pub fn roundup(_: &Cx, a: &[Value]) -> Res {
    Ok(Value::Num(at_digit(a[0].num()?, a[1].num()?, |n| n.abs().ceil().copysign(n))))
}

pub fn rounddown(_: &Cx, a: &[Value]) -> Res {
    Ok(Value::Num(at_digit(a[0].num()?, number_or(a, 1, 0.0)?, f64::trunc)))
}

pub fn int(_: &Cx, a: &[Value]) -> Res {
    Ok(Value::Num(a[0].num()?.floor()))
}

pub fn modulo(_: &Cx, a: &[Value]) -> Res {
    let (n, d) = (a[0].num()?, a[1].num()?);
    if d == 0.0 {
        return Err(CalcError::Div0);
    }
    let q = n / d;
    // Дальше у частного нет ни одной верной цифры после запятой.
    if q.abs() >= 1_125_900_000_000.0 {
        return Err(CalcError::Num);
    }
    let r = n - d * q.floor();
    Ok(Value::Num(if r.abs() < n.abs() * 1e-15 { 0.0 } else { r }))
}

pub fn power(a: f64, b: f64) -> Res<f64> {
    if a == 0.0 && b == 0.0 {
        return Err(CalcError::Num);
    }
    if a == 0.0 && b < 0.0 {
        return Err(CalcError::Div0);
    }
    let n = a.powf(b);
    if n.is_finite() { Ok(n) } else { Err(CalcError::Num) }
}

pub fn pow(_: &Cx, a: &[Value]) -> Res {
    Ok(Value::Num(power(a[0].num()?, a[1].num()?)?))
}

/// Функция одного числа. Бесконечность и «не число» это `#NUM!`.
macro_rules! simple {
    ($($name:ident = |$n:ident| $e:expr;)*) => {
        $(pub fn $name(_: &Cx, a: &[Value]) -> Res {
            let $n = a[0].num()?;
            let v: f64 = $e;
            if v.is_finite() { Ok(Value::Num(v)) } else { Err(CalcError::Num) }
        })*
    };
}

simple! {
    abs = |n| n.abs();
    sqrt = |n| n.sqrt();
    sign = |n| if n == 0.0 { 0.0 } else { n.signum() };
    exp = |n| n.exp();
    ln = |n| n.ln();
    log10 = |n| n.log10();
    sin = |n| n.sin();
    cos = |n| n.cos();
    tan = |n| n.tan();
    asin = |n| n.asin();
    acos = |n| n.acos();
    atan = |n| n.atan();
    sinh = |n| n.sinh();
    cosh = |n| n.cosh();
    tanh = |n| n.tanh();
    degrees = |n| n.to_degrees();
    radians = |n| n.to_radians();
    even = |n| (n.abs() / 2.0).ceil().copysign(n) * 2.0;
    odd = |n| if n == 0.0 { 1.0 } else { (((n.abs() - 1.0) / 2.0).ceil().max(0.0) * 2.0 + 1.0).copysign(n) };
    fact = |n| if n < 0.0 || n >= 171.0 { f64::NAN } else { (1..=n as u64).map(|i| i as f64).product() };
}

pub fn atan2(_: &Cx, a: &[Value]) -> Res {
    // Порядок аргументов здесь обратный обычному: сначала x.
    let (x, y) = (a[0].num()?, a[1].num()?);
    if x == 0.0 && y == 0.0 { Err(CalcError::Div0) } else { Ok(Value::Num(y.atan2(x))) }
}

pub fn log(_: &Cx, a: &[Value]) -> Res {
    let (n, base) = (a[0].num()?, number_or(a, 1, 10.0)?);
    if n <= 0.0 || base <= 0.0 {
        return Err(CalcError::Num);
    }
    if base == 1.0 {
        return Err(CalcError::Div0);
    }
    let v = if base == 10.0 {
        n.log10()
    } else if base == 2.0 {
        n.log2()
    } else {
        n.ln() / base.ln()
    };
    Ok(Value::Num(v))
}

pub fn pi(_: &Cx, _: &[Value]) -> Res {
    Ok(Value::Num(std::f64::consts::PI))
}

/// Кратное `step`, до которого округляют функцией `f`.
fn multiple(n: f64, step: f64, f: impl Fn(f64) -> f64) -> f64 {
    let k = n / step;
    // Хвост деления не должен добавлять лишний шаг: `CEILING(0.3,0.1)` это 0.3.
    let k = if (k - k.round()).abs() < 1e-9 * k.abs().max(1.0) { k.round() } else { f(k) };
    let v = k * step;
    // Умножение снова даёт хвост: 3 * 0.1.
    format::fifteen(v)
}

pub fn ceiling(_: &Cx, a: &[Value]) -> Res {
    let (n, step) = (a[0].num()?, a[1].num()?);
    if step == 0.0 {
        return Ok(Value::Num(0.0));
    }
    if n > 0.0 && step < 0.0 {
        return Err(CalcError::Num);
    }
    Ok(Value::Num(multiple(n, step, f64::ceil)))
}

pub fn floor(_: &Cx, a: &[Value]) -> Res {
    let (n, step) = (a[0].num()?, a[1].num()?);
    if step == 0.0 {
        return if n == 0.0 { Ok(Value::Num(0.0)) } else { Err(CalcError::Div0) };
    }
    if n > 0.0 && step < 0.0 {
        return Err(CalcError::Num);
    }
    Ok(Value::Num(multiple(n, step, f64::floor)))
}

/// `CEILING.MATH` и `FLOOR.MATH`: знак шага не важен, а третий аргумент округляет отрицательные от нуля
/// или к нулю.
fn math(a: &[Value], up: bool) -> Res {
    let n = a[0].num()?;
    let step = match a.get(1) {
        None | Some(Value::Empty) => 1.0,
        Some(v) => v.num()?.abs(),
    };
    if step == 0.0 {
        return Ok(Value::Num(0.0));
    }
    let away = number_or(a, 2, 0.0)? != 0.0 && n < 0.0;
    Ok(Value::Num(multiple(n, step, if up != away { f64::ceil } else { f64::floor })))
}

pub fn ceiling_math(_: &Cx, a: &[Value]) -> Res {
    math(a, true)
}

pub fn floor_math(_: &Cx, a: &[Value]) -> Res {
    math(a, false)
}

pub fn mround(_: &Cx, a: &[Value]) -> Res {
    let (n, step) = (a[0].num()?, a[1].num()?);
    if step == 0.0 || n == 0.0 {
        return Ok(Value::Num(0.0));
    }
    if n * step < 0.0 {
        return Err(CalcError::Num);
    }
    let k = n / step;
    Ok(Value::Num(format::fifteen(half(tidy(k)) * step)))
}

pub fn quotient(_: &Cx, a: &[Value]) -> Res {
    let (n, d) = (a[0].num()?, a[1].num()?);
    if d == 0.0 { Err(CalcError::Div0) } else { Ok(Value::Num((n / d).trunc())) }
}

pub fn combin(_: &Cx, a: &[Value]) -> Res {
    let (n, k) = (a[0].num()?.trunc(), a[1].num()?.trunc());
    if k < 0.0 || n < k {
        return Err(CalcError::Num);
    }
    let k = k.min(n - k);
    if k > 1e6 {
        return Err(CalcError::Num);
    }
    let v = (1..=k as u64).fold(1.0, |v, i| v * (n - k + i as f64) / i as f64);
    if v.is_finite() { Ok(Value::Num(v.round())) } else { Err(CalcError::Num) }
}

fn common(cx: &Cx, args: &[Val], f: fn(f64, f64) -> f64) -> Res<Val> {
    let all = numbers(cx, args)?;
    if all.iter().any(|n| *n < 0.0 || *n >= 9_007_199_254_740_992.0) {
        return Err(CalcError::Num);
    }
    let v = all.into_iter().map(f64::trunc).reduce(f).unwrap_or(0.0);
    if v < 9_007_199_254_740_992.0 { Ok(v.into()) } else { Err(CalcError::Num) }
}

fn divisor(mut a: f64, mut b: f64) -> f64 {
    while b != 0.0 {
        (a, b) = (b, a % b);
    }
    a
}

pub fn gcd(cx: &Cx, args: &[Val]) -> Res<Val> {
    common(cx, args, divisor)
}

pub fn lcm(cx: &Cx, args: &[Val]) -> Res<Val> {
    common(cx, args, |a, b| if a == 0.0 || b == 0.0 { 0.0 } else { a / divisor(a, b) * b })
}

pub fn rand(cx: &Cx, _: &[Value]) -> Res {
    Ok(Value::Num(cx.random()))
}

pub fn randbetween(cx: &Cx, a: &[Value]) -> Res {
    let (lo, hi) = (a[0].num()?.ceil(), a[1].num()?.floor());
    if lo > hi { Err(CalcError::Num) } else { Ok(Value::Num(lo + (cx.random() * (hi - lo + 1.0)).floor())) }
}

// ── Логика ──────────────────────────────────────────────────────────────────────────────────────

/// Логические значения аргументов: в диапазонах текст и пустые ячейки пропускаются.
fn flags(cx: &Cx, args: &[Val]) -> Res<Vec<bool>> {
    let mut out = Vec::new();
    for a in args {
        if let Val::One(v) = a {
            // Пустой аргумент это ложь.
            out.push(v.truthy()?);
            continue;
        }
        for v in cx.view(a).iter() {
            match v {
                Value::Err(e) => return Err(*e),
                Value::Bool(_) | Value::Num(_) => out.push(v.truthy()?),
                _ => {}
            }
        }
    }
    if out.is_empty() { Err(CalcError::Value) } else { Ok(out) }
}

pub fn and(cx: &Cx, args: &[Val]) -> Res<Val> {
    Ok(Value::Bool(flags(cx, args)?.into_iter().all(|b| b)).into())
}

pub fn or(cx: &Cx, args: &[Val]) -> Res<Val> {
    Ok(Value::Bool(flags(cx, args)?.into_iter().any(|b| b)).into())
}

pub fn xor(cx: &Cx, args: &[Val]) -> Res<Val> {
    Ok(Value::Bool(flags(cx, args)?.into_iter().filter(|b| *b).count() % 2 == 1).into())
}

pub fn not(_: &Cx, a: &[Value]) -> Res {
    Ok(Value::Bool(!a[0].truthy()?))
}

pub fn yes(_: &Cx, _: &[Value]) -> Res {
    Ok(Value::Bool(true))
}

pub fn no(_: &Cx, _: &[Value]) -> Res {
    Ok(Value::Bool(false))
}

// ── Сведения ────────────────────────────────────────────────────────────────────────────────────

macro_rules! check {
    ($($name:ident = $p:pat,)*) => {
        $(pub fn $name(_: &Cx, a: &[Value]) -> Res {
            Ok(Value::Bool(matches!(&a[0], $p)))
        })*
    };
}

check! {
    isblank = Value::Empty,
    isnumber = Value::Num(_),
    istext = Value::Text(_),
    islogical = Value::Bool(_),
    iserror = Value::Err(_),
    isna = Value::Err(CalcError::Na),
}

pub fn isnontext(_: &Cx, a: &[Value]) -> Res {
    Ok(Value::Bool(!matches!(a[0], Value::Text(_))))
}

pub fn iserr(_: &Cx, a: &[Value]) -> Res {
    Ok(Value::Bool(matches!(a[0], Value::Err(e) if e != CalcError::Na)))
}

pub fn iseven(_: &Cx, a: &[Value]) -> Res {
    Ok(Value::Bool(a[0].num()?.trunc() % 2.0 == 0.0))
}

pub fn isodd(_: &Cx, a: &[Value]) -> Res {
    Ok(Value::Bool(a[0].num()?.trunc() % 2.0 != 0.0))
}

pub fn n(cx: &Cx, args: &[Val]) -> Res<Val> {
    Ok(match cx.view(&args[0]).get(0, 0) {
        Value::Num(n) => Value::Num(*n),
        Value::Bool(b) => Value::Num(f64::from(u8::from(*b))),
        Value::Err(e) => return Err(*e),
        _ => Value::Num(0.0),
    }
    .into())
}

pub fn t(cx: &Cx, args: &[Val]) -> Res<Val> {
    Ok(match cx.view(&args[0]).get(0, 0) {
        Value::Text(t) => Value::Text(t.clone()),
        Value::Err(e) => return Err(*e),
        _ => Value::Text(String::new()),
    }
    .into())
}

pub fn na(_: &Cx, _: &[Value]) -> Res {
    Err(CalcError::Na)
}
