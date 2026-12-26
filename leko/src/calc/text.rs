//! Текст. Длину и место Excel считает в единицах UTF-16.

use super::criteria::{Pattern, low};
use super::*;

fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn back(u: &[u16]) -> String {
    String::from_utf16_lossy(u)
}

/// Неотрицательное количество знаков.
fn size(v: Option<&Value>, usual: f64) -> Res<usize> {
    let n = v.map_or(Ok(usual), Value::num)?.trunc();
    if n < 0.0 { Err(CalcError::Value) } else { Ok(n.min(1e9) as usize) }
}

fn done(s: String) -> Res {
    Ok(Value::Text(s))
}

pub fn left(_: &Cx, a: &[Value]) -> Res {
    let (u, n) = (units(&a[0].text()?), size(a.get(1), 1.0)?);
    done(back(&u[..n.min(u.len())]))
}

pub fn right(_: &Cx, a: &[Value]) -> Res {
    let (u, n) = (units(&a[0].text()?), size(a.get(1), 1.0)?);
    done(back(&u[u.len() - n.min(u.len())..]))
}

pub fn mid(_: &Cx, a: &[Value]) -> Res {
    let (u, from, n) = (units(&a[0].text()?), size(Some(&a[1]), 1.0)?, size(Some(&a[2]), 0.0)?);
    let from = from.checked_sub(1).ok_or(CalcError::Value)?.min(u.len());
    done(back(&u[from..(from + n).min(u.len())]))
}

pub fn len(_: &Cx, a: &[Value]) -> Res {
    Ok(Value::Num(a[0].text()?.encode_utf16().count() as f64))
}

pub fn trim(_: &Cx, a: &[Value]) -> Res {
    done(a[0].text()?.split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" "))
}

pub fn clean(_: &Cx, a: &[Value]) -> Res {
    done(a[0].text()?.chars().filter(|c| *c >= ' ').collect())
}

pub fn upper(_: &Cx, a: &[Value]) -> Res {
    done(a[0].text()?.to_uppercase())
}

pub fn lower(_: &Cx, a: &[Value]) -> Res {
    done(a[0].text()?.to_lowercase())
}

pub fn proper(_: &Cx, a: &[Value]) -> Res {
    let mut out = String::new();
    let mut inside = false;
    for c in a[0].text()?.chars() {
        if inside {
            out.extend(c.to_lowercase())
        } else {
            out.extend(c.to_uppercase())
        }
        inside = c.is_alphabetic();
    }
    done(out)
}

pub fn concatenate(_: &Cx, a: &[Value]) -> Res {
    a.iter().try_fold(String::new(), |s, v| joined(s, &v.text()?)).map(Value::Text)
}

pub fn concat(cx: &Cx, args: &[Val]) -> Res<Val> {
    let mut out = String::new();
    for v in args.iter().flat_map(|a| cx.view(a).iter()) {
        out = joined(out, &v.text()?)?;
    }
    Ok(Value::Text(out).into())
}

pub fn textjoin(cx: &Cx, args: &[Val]) -> Res<Val> {
    let signs: Vec<String> = cx.view(&args[0]).iter().map(Value::text).collect::<Res<_>>()?;
    let skip = cx.single(args[1].clone()).truthy()?;
    let mut out = String::new();
    let mut n = 0;
    for a in &args[2..] {
        let view = cx.view(a);
        let below = if skip { 0 } else { (view.rows() - view.used()) * view.cols() };
        for v in view.iter().chain(std::iter::repeat_n(BLANK, below)) {
            let t = v.text()?;
            if skip && t.is_empty() {
                continue;
            }
            if n > 0 && !signs.is_empty() {
                out = joined(out, &signs[(n - 1) % signs.len()])?;
            }
            out = joined(out, &t)?;
            n += 1;
        }
    }
    Ok(Value::Text(out).into())
}

pub fn substitute(_: &Cx, a: &[Value]) -> Res {
    let (s, old, new) = (a[0].text()?, a[1].text()?, a[2].text()?);
    let which = match a.get(3) {
        None => None,
        Some(v) => Some(v.num()?.trunc()).filter(|n| *n >= 1.0).map(Some).ok_or(CalcError::Value)?,
    };
    if old.is_empty() {
        return done(s);
    }
    let Some(which) = which else {
        // Замена каждого знака на длинный текст может не поместиться.
        if new.len() > old.len() && s.matches(&old).count().saturating_mul(new.len()) > 4 * LONGEST {
            return Err(CalcError::Value);
        }
        return done(s.replace(&old, &new));
    };
    done(match s.match_indices(&old).nth(which as usize - 1) {
        Some((i, _)) => format!("{}{new}{}", &s[..i], &s[i + old.len()..]),
        None => s,
    })
}

pub fn replace(_: &Cx, a: &[Value]) -> Res {
    let (u, from, n) = (units(&a[0].text()?), size(Some(&a[1]), 1.0)?, size(Some(&a[2]), 0.0)?);
    let from = from.checked_sub(1).ok_or(CalcError::Value)?.min(u.len());
    done(back(&u[..from]) + &a[3].text()? + &back(&u[(from + n).min(u.len())..]))
}

/// С какого знака искать, считая от нуля.
fn start(a: &[Value], len: usize) -> Res<usize> {
    let from = size(a.get(2), 1.0)?.checked_sub(1).ok_or(CalcError::Value)?;
    if from > len { Err(CalcError::Value) } else { Ok(from) }
}

pub fn find(_: &Cx, a: &[Value]) -> Res {
    let (what, u) = (units(&a[0].text()?), units(&a[1].text()?));
    let from = start(a, u.len())?;
    let at = if what.is_empty() { Some(0) } else { u[from..].windows(what.len()).position(|w| w == what) };
    at.map(|i| Value::Num((from + i + 1) as f64)).ok_or(CalcError::Value)
}

pub fn search(_: &Cx, a: &[Value]) -> Res {
    let what = Pattern::new(&a[0].text()?);
    let text: Vec<char> = a[1].text()?.chars().map(low).collect();
    let from = start(a, text.iter().map(|c| c.len_utf16()).sum())?;
    let mut place = 0;
    for i in 0..=text.len() {
        if place >= from && what.starts(&text[i..]).is_some() {
            return Ok(Value::Num((place + 1) as f64));
        }
        place += text.get(i).map_or(0, |c| c.len_utf16());
    }
    Err(CalcError::Value)
}

pub fn text(_: &Cx, a: &[Value]) -> Res {
    numfmt::text(&a[0], &a[1].text()?).map(Value::Text)
}

pub fn value(_: &Cx, a: &[Value]) -> Res {
    match &a[0] {
        Value::Bool(_) => Err(CalcError::Value),
        v => v.num().map(Value::Num),
    }
}

pub fn numbervalue(_: &Cx, a: &[Value]) -> Res {
    let sign = |i: usize, usual: char| match a.get(i) {
        None => Ok(usual),
        Some(v) => v.text()?.chars().next().ok_or(CalcError::Value),
    };
    let (point, group) = (sign(1, '.')?, sign(2, ',')?);
    let mut s = String::new();
    for c in a[0].text()?.chars().filter(|c| !c.is_whitespace()) {
        if c == point {
            if s.contains('.') {
                return Err(CalcError::Value);
            }
            s.push('.');
        } else if c != group {
            s.push(c);
        } else if s.contains('.') {
            return Err(CalcError::Value);
        }
    }
    let body = s.trim_end_matches('%');
    let percents = (s.len() - body.len()) as i32;
    if body.is_empty() {
        return Ok(Value::Num(0.0));
    }
    let ok = body.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E'));
    let n: f64 = body.parse().ok().filter(|_| ok).ok_or(CalcError::Value)?;
    Ok(Value::Num(n / 100_f64.powi(percents)))
}

pub fn rept(_: &Cx, a: &[Value]) -> Res {
    let (s, n) = (a[0].text()?, size(Some(&a[1]), 0.0)?);
    if s.chars().count().saturating_mul(n) > LONGEST { Err(CalcError::Value) } else { done(s.repeat(n)) }
}

pub fn exact(_: &Cx, a: &[Value]) -> Res {
    Ok(Value::Bool(a[0].text()? == a[1].text()?))
}

/// Знаки 128–159 таблицы Windows-1252. Остальные совпадают с Юникодом.
const WINDOWS: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8D}', 'Ž', '\u{8F}', '\u{90}', '‘', '’', '“', '”',
    '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9D}', 'ž', 'Ÿ',
];

pub fn char_of(_: &Cx, a: &[Value]) -> Res {
    let n = a[0].num()?.trunc();
    if !(1.0..256.0).contains(&n) {
        return Err(CalcError::Value);
    }
    let n = n as u8;
    done(if (128..160).contains(&n) { WINDOWS[usize::from(n) - 128] } else { char::from(n) }.to_string())
}

pub fn code(_: &Cx, a: &[Value]) -> Res {
    let c = a[0].text()?.chars().next().ok_or(CalcError::Value)?;
    let known = WINDOWS.iter().position(|w| *w == c).map(|i| i as u32 + 128);
    Ok(Value::Num(f64::from(known.unwrap_or(if u32::from(c) < 256 { u32::from(c) } else { 63 }))))
}

pub fn unichar(_: &Cx, a: &[Value]) -> Res {
    let n = a[0].num()?.trunc();
    let c = if (1.0..=1_114_111.0).contains(&n) { char::from_u32(n as u32) } else { None };
    done(c.ok_or(CalcError::Value)?.to_string())
}

pub fn unicode(_: &Cx, a: &[Value]) -> Res {
    Ok(Value::Num(f64::from(u32::from(a[0].text()?.chars().next().ok_or(CalcError::Value)?))))
}

fn decimals(a: &[Value]) -> Res<f64> {
    let d = number_or(a, 1, 2.0)?.trunc();
    if d.abs() <= 127.0 { Ok(d) } else { Err(CalcError::Value) }
}

pub fn fixed(_: &Cx, a: &[Value]) -> Res {
    let (n, d) = (a[0].num()?, decimals(a)?);
    let plain = a.get(2).map_or(Ok(false), Value::truthy)?;
    let n = math::rounded(n, d);
    done(numfmt::grouped(n, d.max(0.0) as usize, !plain))
}

pub fn dollar(_: &Cx, a: &[Value]) -> Res {
    let (n, d) = (a[0].num()?, decimals(a)?);
    let n = math::rounded(n, d);
    let s = numfmt::grouped(n.abs(), d.max(0.0) as usize, true);
    done(if n < 0.0 { format!("(${s})") } else { format!("${s}") })
}
