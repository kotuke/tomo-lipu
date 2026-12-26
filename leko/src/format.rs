//! Форматы ячеек: как число показывается и как распознаётся введённый текст.

use shelf::lang::is_russian;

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
    /// Порядковый номер Excel. Формат влияет только на показ, не на арифметику.
    Date,
    Time,
    DateTime,
}

impl Format {
    pub(crate) fn has_date(self) -> bool {
        matches!(self, Self::Date | Self::DateTime)
    }

    /// Остальные валюты задаёт введённый знак или открытый файл.
    pub const MENU: [Self; 11] = [
        Self::General,
        Self::Number,
        Self::Currency(Currency::Usd),
        Self::Currency(Currency::Eur),
        Self::Currency(Currency::Gbp),
        Self::Currency(Currency::Rub),
        Self::Currency(Currency::Jpy),
        Self::Percent(0),
        Self::Date,
        Self::Time,
        Self::DateTime,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Number => "Number",
            Self::Currency(c) => c.name(),
            Self::Percent(_) => "Percent",
            Self::Date => "Date",
            Self::Time => "Time",
            Self::DateTime => "Date and time",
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
        Format::Time | Format::DateTime => clock(n, f.has_date(), is_russian()),
        Format::General => comma(general(n)),
        Format::Number => grouped(n, 2, ""),
        Format::Currency(c) => {
            let (before, after) = c.around();
            grouped(n, 2, before) + &after
        }
        Format::Percent(d) => grouped(n * 100.0, usize::from(d), "") + "%",
        Format::Date => if is_russian() { date_ru(n) } else { date(n) }.unwrap_or_else(|| comma(general(n))),
    }
}

/// Десятичная запятая вместо точки, если интерфейс русский.
fn comma(s: String) -> String {
    if is_russian() { s.replace('.', ",") } else { s }
}

/// Запись числа для строки формул: без потери точности и с узнаваемым форматом.
pub fn editable(n: f64, f: Format) -> String {
    match f {
        Format::Time | Format::DateTime => clock(n, f.has_date(), false),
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
    let (thousands, point) = if is_russian() { ('\u{A0}', ',') } else { (',', '.') };
    let mut out = String::new();
    // Знак ставим по округлённому значению, иначе −0.001 станет «-$0.00».
    if n < 0.0 && s.bytes().any(|b| (b'1'..=b'9').contains(&b)) {
        out.push('-');
    }
    out += prefix;
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push(thousands);
        }
        out.push(c);
    }
    if let Some(f) = frac {
        out.push(point);
        out += f;
    }
    out
}

/// Дни от 1970-01-01 для григорианской даты (алгоритм Говарда Хиннанта).
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

pub fn civil_from_days(days: i64) -> (i64, i64, i64) {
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

pub(crate) const EPOCH: f64 = 25_569.0;

/// Числовой ввод старых документов: число дней после 1970-01-01.
pub(crate) fn from_days(days: f64) -> f64 {
    let n = days + EPOCH;
    if n < 61.0 { n - 1.0 } else { n }
}

/// В Excel есть несуществующее 29 февраля 1900 года, с номером 60.
pub(crate) fn serial_of(y: i64, m: i64, d: i64) -> i64 {
    days_from_civil(y, m, d) + EPOCH as i64 - i64::from((y, m, d) < (1900, 3, 1))
}

pub(crate) fn civil(n: f64) -> Option<(i64, i64, i64)> {
    if n.abs() > 3_000_000.0 || !n.is_finite() {
        return None;
    }
    let day = n.floor() as i64;
    if day == 60 {
        return Some((1900, 2, 29));
    }
    Some(civil_from_days(day - EPOCH as i64 + i64::from(day < 60)))
}

fn clock(n: f64, with_date: bool, ru: bool) -> String {
    let total = (n * 86_400.0).round();
    let day = (total / 86_400.0).floor();
    let secs = total.rem_euclid(86_400.0) as usize;
    let mut out = String::new();
    if with_date {
        let Some(d) = (if ru { date_ru(day) } else { date(day) }) else { return general(n) };
        out += &d;
        out.push(' ');
    }
    out += &format!("{}:{:02}", secs / 3600, secs / 60 % 60);
    if !secs.is_multiple_of(60) {
        out += &format!(":{:02}", secs % 60);
    }
    out
}

pub fn date(n: f64) -> Option<String> {
    let (y, m, d) = civil(n)?;
    Some(format!("{} {d}, {y}", MONTHS[(m - 1) as usize]))
}

/// Дата в виде `10.04.2027`.
fn date_ru(n: f64) -> Option<String> {
    let (y, m, d) = civil(n)?;
    (1000..=9999).contains(&y).then(|| format!("{d:02}.{m:02}.{y}"))
}

/// Дата в виде `2027-04-10`.
pub fn iso(n: f64) -> Option<String> {
    let (y, m, d) = civil(n)?;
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
    let days = serial_of(y, m, d) as f64;
    // 31 апреля обратно не сойдётся: такая строка остаётся текстом.
    (civil(days) == Some((y, m, d))).then_some(days)
}

pub(crate) fn moment_in(s: &str) -> Option<f64> {
    let date = |s: &str| parse_date(s).or_else(|| s.contains('.').then(|| parse_date_ru(s)).flatten());
    let s = s.trim();
    if !s.contains(':') {
        return date(s);
    }
    let (days, t) = match s.rsplit_once([' ', 'T']) {
        Some((d, t)) => (date(d)?, t),
        None => (0.0, s),
    };
    let mut parts = t.split(':');
    let h = parts.next()?.parse::<u32>().ok()?;
    let m = parts.next()?.parse::<u32>().ok()?;
    let sec = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    if parts.next().is_some() || h > 23 || m > 59 || sec > 59 {
        return None;
    }
    Some(days + f64::from(h * 3600 + m * 60 + sec) / 86_400.0)
}

pub(crate) use shelf::lang::is_russian as is_comma;

pub(crate) fn fifteen(n: f64) -> f64 {
    if n == 0.0 {
        0.0
    } else if n.fract() == 0.0 && n.abs() < 1e15 {
        n
    } else {
        format!("{n:.14e}").parse().unwrap_or(n)
    }
}

pub(crate) fn plain(n: f64) -> String {
    fifteen(n).to_string()
}

/// В отличие от ввода в ячейку, VALUE понимает и показатель степени.
pub(crate) fn number_in(s: &str) -> Option<f64> {
    let s = s.trim();
    if let Ok(n) = s.parse::<f64>()
        && n.is_finite()
    {
        return Some(n);
    }
    if let (Value::Num(n), _) = parse_input(s) {
        return Some(n);
    }
    if s.contains('.')
        && let Some(n) = parse_date_ru(s)
    {
        return Some(n);
    }
    match parse_input(&with_point(s)?) {
        (Value::Num(n), _) => Some(n),
        _ => None,
    }
}

/// Распознаёт введённый текст: число, сумму со знаком валюты, процент, дату, логическое значение.
/// Апостроф в начале, как в других таблицах, оставляет содержимое текстом.
pub fn parse_input(input: &str) -> (Value, Format) {
    let s = input.trim();
    if let Some(t) = s.strip_prefix('\'') {
        return (Value::Text(t.into()), Format::General);
    }
    if s.starts_with('#')
        && let Some(e) = crate::formula::CalcError::parse(s)
    {
        return (Value::Err(e), Format::General);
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
    if s.contains(':')
        && let Some(n) = moment_in(s)
    {
        return (Value::Num(n), if s.contains([' ', 'T']) { Format::DateTime } else { Format::Time });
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
    format!("{}e{exp}", s.replace(',', "")).parse().ok().filter(|n: &f64| n.is_finite())
}

/// `1 234,5` это `1234.5`: такие числа пишут программы там, где поля делит точка с запятой.
pub fn with_point(s: &str) -> Option<String> {
    if let Some((amount, c)) = Currency::strip(s) {
        return Some(with_point(amount)? + c.sign());
    }
    let (body, percent) = s.strip_suffix('%').map_or((s, ""), |b| (b.trim_end(), "%"));
    let (sign, body) = body.strip_prefix('-').map_or(("", body), |b| ("-", b));
    let (int, frac) = body.split_once(',').map_or((body, None), |(i, f)| (i, Some(f)));
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let mut groups = int.split([' ', '\u{A0}', '\u{202F}']);
    let first = groups.next().filter(|g| number(g))?;
    let mut whole = first.to_owned();
    for g in groups {
        if first.len() > 3 || g.len() != 3 || !number(g) {
            return None;
        }
        whole += g;
    }
    match frac {
        Some(f) if number(f) => Some(format!("{sign}{whole}.{f}{percent}")),
        Some(_) => None,
        None => Some(format!("{sign}{whole}{percent}")),
    }
}

// ── Ввод на языке интерфейса ────────────────────────────────────────────────────────────────────
//
// Книга хранит ввод так, как его записал бы английский интерфейс: `1234.5`, `=IF(A1>0,1,2)`. Иначе
// тот же файл на другом языке стал бы другим. Русские запятые и даты появляются только в поле ввода.

/// Ввод из книги так, как его увидит и сможет поправить пользователь.
pub fn shown(input: &str) -> String {
    if !is_russian() || input.is_empty() {
        return input.into();
    }
    if input.starts_with('=') {
        return formula_shown(input);
    }
    match parse_input(input) {
        (Value::Num(n), f @ (Format::DateTime | Format::Time)) => number(n, f),
        (Value::Num(n), Format::Date) => date_ru(n).unwrap_or_else(|| comma(exact(n, Format::Date))),
        (Value::Num(n), f) => comma(exact(n, f)),
        // «1,5» текстом осталось бы числом, поэтому у него появляется апостроф.
        (Value::Text(t), _) => {
            let same = !t.starts_with('=') && parse_input(&typed(&t)).0 == Value::Text(t.clone());
            if same { t } else { format!("'{t}") }
        }
        _ => input.into(),
    }
}

/// Обратное к [`shown`]: набранное пользователем в том виде, в каком его хранит книга. Английская
/// запись тоже принимается, если её нельзя понять по-русски.
pub fn typed(text: &str) -> String {
    let s = text.trim();
    if s.starts_with('=') {
        let formula = crate::calc::english(text);
        if !is_russian() {
            return formula;
        }
        let local = formula_typed(&formula);
        // Вставленная английская формула с несколькими числами: `DATE(2024,1,2)`.
        let valid = |src: &str| crate::formula::Expr::parse(src.trim_start().trim_start_matches('=')).is_ok_and(|e| e.arity_ok());
        return if formula != local && !valid(&local) && valid(&formula) { formula } else { local };
    }
    if !is_russian() || s.starts_with('\'') {
        return text.into();
    }
    match s.to_uppercase().as_str() {
        "ИСТИНА" => return "TRUE".into(),
        "ЛОЖЬ" => return "FALSE".into(),
        _ => {}
    }
    let (sign, body) = s.strip_prefix('-').map_or(("", s), |b| ("-", b.trim_start()));
    let number = with_point(body).filter(|n| !n.starts_with('-')).map(|n| format!("{sign}{n}"));
    number.or_else(|| parse_date_ru(s).and_then(iso)).unwrap_or_else(|| text.into())
}

/// Понимает `10.04.2027`, `10.4.27` и `10/04/2027`: день всегда первый.
fn parse_date_ru(s: &str) -> Option<f64> {
    let parts: Option<Vec<i64>> = s.split(['.', '/']).map(|p| p.parse().ok()).collect();
    let [d, m, y] = parts?[..] else { return None };
    let y = match y {
        0..70 => y + 2000,
        70..100 => y + 1900,
        y => y,
    };
    parse_date(&format!("{y}-{m}-{d}"))
}

/// Кавычки формулы: двойные у строк, одинарные у имён листов. Внутри них запятые и точки свои.
#[derive(Default)]
struct Quotes(Option<char>);

impl Quotes {
    fn inside(&mut self, c: char) -> bool {
        match self.0 {
            Some(q) if q == c => self.0 = None,
            None if matches!(c, '"' | '\'') => self.0 = Some(c),
            _ => {}
        }
        self.0.is_some()
    }
}

/// `=IF(A1>0.5,1,2)` это `=ЕСЛИ` без перевода имени: `=IF(A1>0,5;1;2)`.
fn formula_shown(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut quotes = Quotes::default();
    let mut array = false;
    let mut chars = src.chars().peekable();
    while let Some(c) = chars.next() {
        let quoted = quotes.inside(c);
        match c {
            '{' | '}' if !quoted => {
                array = c == '{';
                out.push(c);
            }
            ',' if !quoted && array => out.push('\\'),
            ',' if !quoted => out.push(';'),
            '.' if !quoted && chars.peek().is_some_and(char::is_ascii_digit) => {
                if !out.ends_with(|c: char| c.is_ascii_digit()) {
                    out.push('0');
                }
                out.push(',');
            }
            c => out.push(c),
        }
    }
    out
}

/// Запятая между цифрами числа десятичная, остальные разделяют аргументы.
fn formula_typed(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut quotes = Quotes::default();
    let mut array = false;
    let mut chars = src.chars().peekable();
    while let Some(c) = chars.next() {
        let quoted = quotes.inside(c);
        match c {
            '{' | '}' if !quoted => {
                array = c == '{';
                out.push(c);
            }
            '\\' if !quoted && array => out.push(','),
            ';' if !quoted && !array => out.push(','),
            ',' if !quoted => {
                let word = out.rsplit(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '$' | '_' | '.'))).next();
                let number = word.is_some_and(|w| !w.is_empty() && w.bytes().all(|b| b.is_ascii_digit()));
                let next = chars.peek().is_some_and(char::is_ascii_digit);
                out.push(if number && next { '.' } else { ',' });
            }
            c => out.push(c),
        }
    }
    out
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

    #[test]
    fn sheet_names_keep_their_signs_in_russian_formulas() {
        let src = "=SUM('Q1, 2.5'!A1:B2,0.5)&\"it's, ok\"";
        let shown = formula_shown(src);
        assert_eq!(shown, "=SUM('Q1, 2.5'!A1:B2;0,5)&\"it's, ok\"");
        assert_eq!(formula_typed(&shown), src);
    }

    #[test]
    fn russian_numbers_and_dates() {
        shelf::lang::in_russian(|| {
            assert_eq!(number(12_500.5, Format::Currency(Currency::Rub)), "12\u{A0}500,50\u{A0}₽");
            assert_eq!(number(-2400.0, USD), "-2\u{A0}400,00\u{A0}$");
            assert_eq!(number(0.402_935, Format::Percent(1)), "40,3%");
            assert_eq!(number(0.1 + 0.2, Format::General), "0,3");
            let (Value::Num(n), Format::Date) = parse_input(&typed("10.04.2027")) else { panic!() };
            assert_eq!(number(n, Format::Date), "10.04.2027");
        });
    }

    #[test]
    fn russian_input_is_stored_the_english_way() {
        shelf::lang::in_russian(|| {
            for (text, stored) in [
                ("1,5", "1.5"),
                ("-1 234,5", "-1234.5"),
                ("1\u{A0}234,50\u{A0}₽", "1234.50₽"),
                ("-5 ₽", "-5₽"),
                ("6,25%", "6.25%"),
                ("10.04.2027", "2027-04-10"),
                ("5/4/27", "2027-04-05"),
                ("истина", "TRUE"),
                ("1.5", "1.5"),
                ("1,234,567", "1,234,567"),
                ("31.04.2027", "31.04.2027"),
                ("Купить хлеб, 2", "Купить хлеб, 2"),
                ("'1,5", "'1,5"),
                ("=IF(A1>0,5;1;-2,5)", "=IF(A1>0.5,1,-2.5)"),
                ("=SUM(A1,B2)&\"1,5;\"", "=SUM(A1,B2)&\"1,5;\""),
                ("=SUM(A1,2)", "=SUM(A1,2)"),
            ] {
                assert_eq!(typed(text), stored, "{text}");
            }
        });
    }

    #[test]
    fn what_russian_shows_means_the_same_when_typed_back() {
        shelf::lang::in_russian(|| {
            for input in [
                "1234.5", "$2,400", "-5₽", "6.25%", "Apr 10, 2027", "TRUE", "text", "'42", "1,2", "10.04.2027", "1 234", "'=x",
                "0.1234567890123", "=ROUND(A1*.5,2)", "=IF(B2>1.25,\"a,b.c\",SUM(A1:A3, 4))", "007",
            ] {
                let text = shown(input);
                let back = typed(&text);
                if input.starts_with('=') {
                    assert_eq!(back.replace("0.5", ".5"), input, "{text}");
                } else {
                    assert_eq!(parse_input(&back).0, parse_input(input).0, "{input} → {text} → {back}");
                }
            }
            assert_eq!(shown("=IF(B2>1.25,1,2)"), "=IF(B2>1,25;1;2)");
            assert_eq!([shown("1,2"), shown("$2,400"), shown("Apr 10, 2027")], ["'1,2", "2400", "10.04.2027"]);
        });
        assert_eq!([shown("$2,400"), typed("1,5")], ["$2,400", "1,5"]);
    }
}
