//! Форматы ячеек: как число показывается и как распознаётся введённый текст.

use crate::currency::Currency;
use crate::formula::Value;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Format {
    #[default]
    General,
    Number,
    Currency(Currency),
    /// Число знаков после запятой.
    Percent(u8),
    /// Значение хранится как число дней от 1970-01-01.
    Date,
}

impl Format {
    /// Остальные валюты задаёт введённый знак или открытый файл.
    pub const MENU: [Self; 9] = [
        Self::General,
        Self::Number,
        Self::Currency(Currency::Usd),
        Self::Currency(Currency::Eur),
        Self::Currency(Currency::Gbp),
        Self::Currency(Currency::Rub),
        Self::Currency(Currency::Jpy),
        Self::Percent(0),
        Self::Date,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Number => "Number",
            Self::Currency(c) => c.name(),
            Self::Percent(_) => "Percent",
            Self::Date => "Date",
        }
    }
}

const MONTHS: [&str; 12] =
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

pub fn display(v: &Value, f: Format) -> String {
    match v {
        Value::Empty => String::new(),
        Value::Text(t) => t.clone(),
        Value::Bool(b) => if *b { "TRUE" } else { "FALSE" }.into(),
        Value::Err(e) => e.to_string(),
        Value::Num(n) => number(*n, f),
    }
}

pub fn number(n: f64, f: Format) -> String {
    match f {
        Format::General => general(n),
        Format::Number => grouped(n, 2, ""),
        Format::Currency(c) => {
            let (before, after) = c.around();
            grouped(n, 2, before) + &after
        }
        Format::Percent(d) => grouped(n * 100.0, usize::from(d), "") + "%",
        Format::Date => date(n).unwrap_or_else(|| general(n)),
    }
}

/// Запись числа для строки формул: без потери точности и с узнаваемым форматом.
pub fn editable(n: f64, f: Format) -> String {
    match f {
        Format::Date => date(n).unwrap_or_else(|| general(n)),
        Format::Percent(_) => general(n * 100.0) + "%",
        _ => general(n),
    }
}

/// Ввод, который даёт ровно число `n`: привычная запись, а если она округляет, то все цифры.
pub fn exact(n: f64, f: Format) -> String {
    let s = editable(n, f);
    if parse_input(&s).0 == Value::Num(n) { s } else { n.to_string() }
}

/// Ввод, который остаётся текстом `t`, даже если похож на число или формулу.
pub fn literal(t: &str) -> String {
    let same = !t.starts_with('=') && parse_input(t).0 == Value::Text(t.into());
    if same { t.into() } else { format!("'{t}") }
}

/// До 10 значащих знаков после запятой: прячет хвосты вроде 0.30000000000000004.
fn general(n: f64) -> String {
    if n != 0.0 && (n.abs() >= 1e15 || n.abs() < 1e-9) {
        return format!("{n:e}");
    }
    let s = format!("{n:.10}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

fn grouped(n: f64, decimals: usize, prefix: &str) -> String {
    let s = format!("{:.decimals$}", n.abs());
    let (int, frac) = s.split_once('.').map_or((s.as_str(), None), |(i, f)| (i, Some(f)));
    let mut out = String::new();
    // Знак ставим по округлённому значению, иначе −0.001 станет «-$0.00».
    if n < 0.0 && s.bytes().any(|b| (b'1'..=b'9').contains(&b)) {
        out.push('-');
    }
    out += prefix;
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if let Some(f) = frac {
        out.push('.');
        out += f;
    }
    out
}

/// Дни от 1970-01-01 для григорианской даты (алгоритм Говарда Хиннанта).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, doy - (153 * mp + 2) / 5 + 1)
}

fn date(n: f64) -> Option<String> {
    if n.abs() > 3_000_000.0 {
        return None;
    }
    let (y, m, d) = civil_from_days(n.floor() as i64);
    Some(format!("{} {d}, {y}", MONTHS[(m - 1) as usize]))
}

/// Дата в виде `2027-04-10`.
pub fn iso(n: f64) -> Option<String> {
    let (y, m, d) = civil_from_days(n.floor() as i64);
    (1000..=9999).contains(&y).then(|| format!("{y}-{m:02}-{d:02}"))
}

/// Понимает `Apr 10, 2027`, `2027-04-10` и `4/10/2027`.
fn parse_date(s: &str) -> Option<f64> {
    let (y, m, d): (i64, i64, i64) = if let Some((head, year)) = s.split_once(", ") {
        let (month, day) = head.split_once(' ')?;
        let m = MONTHS.iter().position(|n| n.eq_ignore_ascii_case(month))?;
        (year.parse().ok()?, m as i64 + 1, day.parse().ok()?)
    } else {
        let iso = s.contains('-');
        let parts: Option<Vec<i64>> = s.split(['-', '/']).map(|p| p.parse().ok()).collect();
        match parts?[..] {
            [y, m, d] if iso => (y, m, d),
            [m, d, y] => (y, m, d),
            _ => return None,
        }
    };
    if !(1000..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let days = days_from_civil(y, m, d);
    // 31 апреля обратно не сойдётся: такая строка остаётся текстом.
    (civil_from_days(days) == (y, m, d)).then_some(days as f64)
}

/// Распознаёт введённый текст: число, сумму со знаком валюты, процент, дату, логическое значение.
/// Апостроф в начале, как в других таблицах, оставляет содержимое текстом.
pub fn parse_input(input: &str) -> (Value, Format) {
    let s = input.trim();
    if let Some(t) = s.strip_prefix('\'') {
        return (Value::Text(t.into()), Format::General);
    }
    match s.to_ascii_uppercase().as_str() {
        "TRUE" => return (Value::Bool(true), Format::General),
        "FALSE" => return (Value::Bool(false), Format::General),
        _ => {}
    }
    let (neg, body) = s.strip_prefix('-').map_or((false, s), |b| (true, b));
    let (body, format) = if let Some((b, c)) = Currency::strip(body) {
        (b, Format::Currency(c))
    } else if let Some(b) = body.strip_suffix('%') {
        let decimals = b.split_once('.').map_or(0, |(_, f)| f.trim().len().min(6));
        (b, Format::Percent(decimals as u8))
    } else {
        (body, Format::General)
    };
    let exp = if matches!(format, Format::Percent(_)) { -2 } else { 0 };
    if let Some(n) = parse_number(body.trim(), exp) {
        let n = if neg { -n } else { n };
        return (Value::Num(n), format);
    }
    match parse_date(s) {
        Some(d) => (Value::Num(d), Format::Date),
        None => (Value::Text(input.to_owned()), Format::General),
    }
}

/// Число с необязательными запятыми между тысячами, умноженное на `10^exp`. `1,2` остаётся
/// текстом, а не числом 12. Порядок передаётся разбору, а не делению: 40.3% должно дать ровно 0.403.
fn parse_number(s: &str, exp: i32) -> Option<f64> {
    let (int, frac) = s.split_once('.').map_or((s, ""), |(i, f)| (i, f));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if (int.is_empty() && frac.is_empty()) || !digits(frac) {
        return None;
    }
    let mut groups = int.split(',');
    let first = groups.next().unwrap_or("");
    let comma = int.contains(',');
    if !digits(first) || (comma && !(1..=3).contains(&first.len())) {
        return None;
    }
    if !groups.all(|g| g.len() == 3 && digits(g)) {
        return None;
    }
    format!("{}e{exp}", s.replace(',', "")).parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const USD: Format = Format::Currency(Currency::Usd);

    #[test]
    fn numbers_print_the_way_the_mockup_shows_them() {
        assert_eq!(number(2400.0, USD), "$2,400.00");
        assert_eq!(number(300.0 - 352.8, USD), "-$52.80");
        assert_eq!(number(-0.001, USD), "$0.00");
        assert_eq!(number(-1234.5, Format::Currency(Currency::Rub)), "-1,234.50\u{A0}₽");
        assert_eq!(number(1234.5, Format::Currency(Currency::Eur)), "€1,234.50");
        assert_eq!(number(1_234_567.891, Format::Number), "1,234,567.89");
        assert_eq!(number(0.402_935, Format::Percent(1)), "40.3%");
        assert_eq!(number(0.1 + 0.2, Format::General), "0.3");
    }

    #[test]
    fn input_is_recognised_by_shape() {
        assert_eq!(parse_input("$2,400"), (Value::Num(2400.0), USD));
        assert_eq!(parse_input("-$5.5"), (Value::Num(-5.5), USD));
        for text in ["-1,234.5 ₽", "-₽1234.5", &number(-1234.5, Format::Currency(Currency::Rub))] {
            assert_eq!(parse_input(text), (Value::Num(-1234.5), Format::Currency(Currency::Rub)), "{text}");
        }
        assert_eq!(parse_input("6.25%"), (Value::Num(0.0625), Format::Percent(2)));
        assert_eq!(parse_input("'42"), (Value::Text("42".into()), Format::General));
        for text in ["1,2", "1.2.3", "-", "$", "₽", "5R$$", "5 pcs", "", "Apr 31, 2027", "inf", "NaN", "1e5"] {
            assert!(matches!(parse_input(text).0, Value::Text(_)), "{text}");
        }
    }

    #[test]
    fn dates_round_trip() {
        for s in ["Apr 10, 2027", "Jan 1, 1970", "Feb 29, 2024", "Dec 31, 1899"] {
            let (Value::Num(n), Format::Date) = parse_input(s) else { panic!("{s}") };
            assert_eq!(number(n, Format::Date), s);
        }
        assert_eq!(parse_input("2027-04-10").0, parse_input("4/10/2027").0);
    }
}
