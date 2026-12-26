//! Даты и время. Дата это порядковый номер Excel, время его дробная часть.

use super::*;
use crate::format::{civil, serial_of};

/// 31 декабря 9999 года.
const LAST: f64 = 2_958_465.0;

fn checked(n: f64) -> Res<f64> {
    if (0.0..LAST + 1.0).contains(&n) { Ok(n) } else { Err(CalcError::Num) }
}

/// День из аргумента, без времени.
fn day_of(v: &Value) -> Res<f64> {
    checked(v.num()?).map(f64::floor)
}

/// Год, месяц и день. У нулевого дня Excel показывает «0 января 1900».
fn parts(n: f64) -> (i64, i64, i64) {
    if n < 1.0 { (1900, 1, 0) } else { civil(n).unwrap_or((9999, 12, 31)) }
}

fn length(y: i64, m: i64) -> i64 {
    match m {
        // По счёту Excel 1900 год високосный.
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 || y == 1900 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Первое число месяца, который отстоит от данного на `more` месяцев.
fn month(y: i64, m: i64, more: i64) -> (i64, i64) {
    let all = y * 12 + m - 1 + more;
    (all.div_euclid(12), all.rem_euclid(12) + 1)
}

fn ymd(y: i64, m: i64, d: i64) -> f64 {
    serial_of(y, m, 1) as f64 + (d - 1) as f64
}

/// День недели, где воскресенье это ноль.
fn weekday_of(n: f64) -> i64 {
    ((n as i64).rem_euclid(7) + 6) % 7
}

pub fn today(cx: &Cx, _: &[Value]) -> Res {
    Ok(Value::Num(cx.board.moment.now.floor()))
}

pub fn now(cx: &Cx, _: &[Value]) -> Res {
    Ok(Value::Num(cx.board.moment.now))
}

pub fn date(_: &Cx, a: &[Value]) -> Res {
    let part = |i: usize| a[i].num().and_then(|n| if n.abs() < 1e6 { Ok(n.floor() as i64) } else { Err(CalcError::Num) });
    let (y, m, d) = (part(0)?, part(1)?, part(2)?);
    let y = if (0..1900).contains(&y) { y + 1900 } else { y };
    if !(1900..=9999).contains(&y) {
        return Err(CalcError::Num);
    }
    // Тринадцатый месяц это январь следующего года, а нулевой день последний у прошлого месяца.
    let (y, m) = month(y, m, 0);
    if y < 1899 {
        return Err(CalcError::Num);
    }
    checked(ymd(y, m, d)).map(Value::Num)
}

pub fn year(_: &Cx, a: &[Value]) -> Res {
    Ok(Value::Num(parts(day_of(&a[0])?).0 as f64))
}

pub fn month_of(_: &Cx, a: &[Value]) -> Res {
    Ok(Value::Num(parts(day_of(&a[0])?).1 as f64))
}

pub fn day(_: &Cx, a: &[Value]) -> Res {
    Ok(Value::Num(parts(day_of(&a[0])?).2 as f64))
}

pub fn weekday(_: &Cx, a: &[Value]) -> Res {
    let (n, kind) = (day_of(&a[0])?, number_or(a, 1, 1.0)?.trunc() as i64);
    let w = weekday_of(n);
    Ok(Value::Num(match kind {
        1 => w + 1,
        2 => (w + 6) % 7 + 1,
        3 => (w + 6) % 7,
        11..=17 => (w - (kind - 10) % 7).rem_euclid(7) + 1,
        _ => return Err(CalcError::Num),
    } as f64))
}

fn iso_week(n: f64) -> f64 {
    // Неделя принадлежит тому году, на который пришёлся её четверг.
    let thursday = n - ((weekday_of(n) + 6) % 7) as f64 + 3.0;
    let y = parts(thursday).0;
    ((thursday - ymd(y, 1, 1)) / 7.0).floor() + 1.0
}

pub fn weeknum(_: &Cx, a: &[Value]) -> Res {
    let (n, kind) = (day_of(&a[0])?, number_or(a, 1, 1.0)?.trunc() as i64);
    let first = match kind {
        1 => 0,
        2 => 1,
        11..=17 => (kind - 10) % 7,
        21 => return Ok(Value::Num(iso_week(n))),
        _ => return Err(CalcError::Num),
    };
    let jan = ymd(parts(n).0, 1, 1);
    let into = (weekday_of(jan) - first).rem_euclid(7) as f64;
    Ok(Value::Num(((n - jan + into) / 7.0).floor() + 1.0))
}

pub fn isoweeknum(_: &Cx, a: &[Value]) -> Res {
    Ok(Value::Num(iso_week(day_of(&a[0])?)))
}

fn months(v: &Value) -> Res<i64> {
    let n = v.num()?.trunc();
    if n.abs() < 200_000.0 { Ok(n as i64) } else { Err(CalcError::Num) }
}

pub fn edate(_: &Cx, a: &[Value]) -> Res {
    let (y, m, d) = parts(day_of(&a[0])?);
    let (y, m) = month(y, m, months(&a[1])?);
    if y < 1900 {
        return Err(CalcError::Num);
    }
    checked(ymd(y, m, d.min(length(y, m)))).map(Value::Num)
}

pub fn eomonth(_: &Cx, a: &[Value]) -> Res {
    let (y, m, _) = parts(day_of(&a[0])?);
    let (y, m) = month(y, m, months(&a[1])?);
    if y < 1900 {
        return Err(CalcError::Num);
    }
    checked(ymd(y, m, length(y, m))).map(Value::Num)
}

pub fn datedif(_: &Cx, a: &[Value]) -> Res {
    let (from, to, unit) = (day_of(&a[0])?, day_of(&a[1])?, a[2].text()?.to_ascii_uppercase());
    if from > to {
        return Err(CalcError::Num);
    }
    let ((y1, m1, d1), (y2, m2, d2)) = (parts(from), parts(to));
    let full = (y2 - y1) * 12 + m2 - m1 - i64::from(d2 < d1);
    Ok(Value::Num(match unit.as_str() {
        "D" => to - from,
        "M" => full as f64,
        "Y" => full.div_euclid(12) as f64,
        "YM" => full.rem_euclid(12) as f64,
        "MD" => {
            if d2 >= d1 {
                (d2 - d1) as f64
            } else {
                let (y, m) = month(y2, m2, -1);
                (d2 + length(y, m) - d1) as f64
            }
        }
        "YD" => {
            let later = (m1, d1) > (m2, d2);
            to - ymd(y2 - i64::from(later), m1, d1)
        }
        _ => return Err(CalcError::Num),
    }))
}

pub fn days(_: &Cx, a: &[Value]) -> Res {
    Ok(Value::Num(day_of(&a[0])? - day_of(&a[1])?))
}

/// Дни между датами, если в каждом месяце их тридцать.
fn thirty(a: (i64, i64, i64), b: (i64, i64, i64), european: bool) -> i64 {
    let ((y1, m1, mut d1), (mut y2, mut m2, mut d2)) = (a, b);
    if european {
        (d1, d2) = (d1.min(30), d2.min(30));
    } else {
        if d1 >= length(y1, m1) {
            d1 = 30;
        }
        if d2 == 31 {
            if d1 < 30 {
                (y2, m2) = month(y2, m2, 1);
                d2 = 1;
            } else {
                d2 = 30;
            }
        }
    }
    (y2 - y1) * 360 + (m2 - m1) * 30 + d2 - d1
}

pub fn days360(_: &Cx, a: &[Value]) -> Res {
    let european = a.get(2).map_or(Ok(false), Value::truthy)?;
    Ok(Value::Num(thirty(parts(day_of(&a[0])?), parts(day_of(&a[1])?), european) as f64))
}

pub fn yearfrac(_: &Cx, a: &[Value]) -> Res {
    let (mut from, mut to) = (day_of(&a[0])?, day_of(&a[1])?);
    if from > to {
        (from, to) = (to, from);
    }
    let (x, y) = (parts(from), parts(to));
    let leap = |y: i64| length(y, 2) == 29 && y != 1900;
    Ok(Value::Num(match number_or(a, 2, 0.0)?.trunc() as i64 {
        0 => {
            // Американский счёт: последний день февраля тоже тридцатое.
            let (mut x, mut y) = (x, y);
            let last_feb = |p: (i64, i64, i64)| p.1 == 2 && p.2 == length(p.0, 2);
            if last_feb(x) {
                if last_feb(y) {
                    y.2 = 30;
                }
                x.2 = 30;
            }
            if y.2 == 31 && x.2 >= 30 {
                y.2 = 30;
            }
            x.2 = x.2.min(30);
            ((y.0 - x.0) * 360 + (y.1 - x.1) * 30 + y.2 - x.2) as f64 / 360.0
        }
        1 => {
            let within = y.0 == x.0 || (y.0 == x.0 + 1 && (x.1, x.2) >= (y.1, y.2));
            let year = if within {
                let feb = |y: i64| leap(y) && (from..=to).contains(&ymd(y, 2, 29));
                if (y.0 == x.0 && leap(x.0)) || feb(x.0) || feb(y.0) { 366.0 } else { 365.0 }
            } else {
                let years = (x.0..=y.0).map(|y| if leap(y) { 366.0 } else { 365.0 });
                years.sum::<f64>() / (y.0 - x.0 + 1) as f64
            };
            (to - from) / year
        }
        2 => (to - from) / 360.0,
        3 => (to - from) / 365.0,
        4 => thirty(x, y, true) as f64 / 360.0,
        _ => return Err(CalcError::Num),
    }))
}

/// Какие дни недели выходные, с воскресенья.
fn weekend(v: Option<Value>) -> Res<[bool; 7]> {
    let mut off = [false; 7];
    match v {
        None | Some(Value::Empty) => (off[0], off[6]) = (true, true),
        Some(Value::Text(t)) => {
            if t.len() != 7 || !t.bytes().all(|b| matches!(b, b'0' | b'1')) || !t.contains('0') {
                return Err(CalcError::Value);
            }
            // В строке первым идёт понедельник.
            t.bytes().enumerate().for_each(|(i, b)| off[(i + 1) % 7] = b == b'1');
        }
        Some(v) => match v.num()?.trunc() as i64 {
            n @ 1..=7 => (off[(n as usize + 5) % 7], off[(n as usize + 6) % 7]) = (true, true),
            n @ 11..=17 => off[n as usize - 11] = true,
            _ => return Err(CalcError::Num),
        },
    }
    Ok(off)
}

/// Праздники по порядку, без повторов и выходных.
fn holidays(cx: &Cx, v: Option<&Val>, off: &[bool; 7]) -> Res<Vec<i64>> {
    let Some(v) = v else { return Ok(Vec::new()) };
    let mut out: Vec<i64> = numbers(cx, std::slice::from_ref(v))?.into_iter().map(|n| n.floor() as i64).collect();
    out.retain(|n| !off[weekday_of(*n as f64) as usize]);
    out.sort_unstable();
    out.dedup();
    Ok(out)
}

fn between(cx: &Cx, args: &[Val], off: [bool; 7], free: Option<&Val>) -> Res<Val> {
    let (a, b) = (day_of(&cx.single(args[0].clone()))? as i64, day_of(&cx.single(args[1].clone()))? as i64);
    let (from, to) = (a.min(b), a.max(b));
    let count = to - from + 1;
    let mut n = count / 7 * off.iter().filter(|o| !**o).count() as i64;
    n += (from + count / 7 * 7..=to).filter(|d| !off[weekday_of(*d as f64) as usize]).count() as i64;
    n -= holidays(cx, free, &off)?.into_iter().filter(|d| (from..=to).contains(d)).count() as i64;
    Ok((if a > b { -n } else { n } as f64).into())
}

pub fn networkdays(cx: &Cx, args: &[Val]) -> Res<Val> {
    between(cx, args, weekend(None)?, args.get(2))
}

pub fn networkdays_intl(cx: &Cx, args: &[Val]) -> Res<Val> {
    between(cx, args, weekend(one(cx, args, 2))?, args.get(3))
}

fn after(cx: &Cx, args: &[Val], off: [bool; 7], free: Option<&Val>) -> Res<Val> {
    let (mut at, n) = (day_of(&cx.single(args[0].clone()))? as i64, cx.single(args[1].clone()).num()?.trunc());
    if n.abs() > LAST {
        return Err(CalcError::Num);
    }
    let free = holidays(cx, free, &off)?;
    let (step, mut left) = (if n < 0.0 { -1 } else { 1 }, n.abs() as i64);
    while left > 0 {
        at += step;
        if !(0..=LAST as i64).contains(&at) {
            return Err(CalcError::Num);
        }
        if !off[weekday_of(at as f64) as usize] && free.binary_search(&at).is_err() {
            left -= 1;
        }
    }
    Ok((at as f64).into())
}

pub fn workday(cx: &Cx, args: &[Val]) -> Res<Val> {
    after(cx, args, weekend(None)?, args.get(2))
}

pub fn workday_intl(cx: &Cx, args: &[Val]) -> Res<Val> {
    after(cx, args, weekend(one(cx, args, 2))?, args.get(3))
}

// Месяц словами и пропущенный год допустимы в DATEVALUE, но при обычном вводе «2/1»
// лучше не превращать в дату: это изменит и текст старых документов при открытии.
fn named_date(s: &str, year: i64) -> Option<f64> {
    let months =
        ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];
    let month =
        |s: &str| months.iter().position(|m| m.eq_ignore_ascii_case(s) || m[..3].eq_ignore_ascii_case(s)).map(|i| i as i64 + 1);
    let parts: Vec<_> = s.split(['-', '/', ' ', ',']).filter(|t| !t.is_empty()).collect();
    let (y, m, d): (i64, i64, i64) = match parts.as_slice() {
        [d, m] if month(m).is_some() => (year, month(m)?, d.parse().ok()?),
        [m, d] => (year, month(m).or_else(|| m.parse().ok())?, d.parse().ok()?),
        [y, m, d] if y.len() == 4 => (y.parse().ok()?, month(m)?, d.parse().ok()?),
        [m, d, y] if month(m).is_some() => (y.parse().ok()?, month(m)?, d.parse().ok()?),
        [d, m, y] => (y.parse().ok()?, month(m)?, d.parse().ok()?),
        _ => return None,
    };
    if !(1900..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=length(y, m)).contains(&d) {
        return None;
    }
    Some(ymd(y, m, d))
}

pub fn datevalue(cx: &Cx, a: &[Value]) -> Res {
    let Value::Text(t) = &a[0] else { return Err(CalcError::Value) };
    match format::moment_in(t).or_else(|| named_date(t, parts(cx.board.moment.now).0)) {
        Some(n) if n >= 1.0 => Ok(Value::Num(n.floor())),
        _ => Err(CalcError::Value),
    }
}

pub fn timevalue(_: &Cx, a: &[Value]) -> Res {
    let Value::Text(t) = &a[0] else { return Err(CalcError::Value) };
    format::moment_in(t).map(|n| Value::Num(n.fract())).ok_or(CalcError::Value)
}

pub fn time(_: &Cx, a: &[Value]) -> Res {
    let part = |i: usize| a[i].num().map(f64::trunc);
    let (h, m, s) = (part(0)?, part(1)?, part(2)?);
    if [h, m, s].iter().any(|n| n.abs() > 32_767.0) {
        return Err(CalcError::Num);
    }
    let all = h * 3600.0 + m * 60.0 + s;
    if all < 0.0 { Err(CalcError::Num) } else { Ok(Value::Num((all / 86_400.0).fract())) }
}

/// Секунды от полуночи.
fn seconds(v: &Value) -> Res<i64> {
    Ok((checked(v.num()?)?.fract() * 86_400.0).round() as i64 % 86_400)
}

pub fn hour(_: &Cx, a: &[Value]) -> Res {
    Ok(Value::Num((seconds(&a[0])? / 3600) as f64))
}

pub fn minute(_: &Cx, a: &[Value]) -> Res {
    Ok(Value::Num((seconds(&a[0])? / 60 % 60) as f64))
}

pub fn second(_: &Cx, a: &[Value]) -> Res {
    Ok(Value::Num((seconds(&a[0])? % 60) as f64))
}
