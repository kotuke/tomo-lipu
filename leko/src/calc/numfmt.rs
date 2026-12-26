//! Формат числа по коду Excel: `TEXT(A1,"#,##0.00")`, `TEXT(A1,"dd.mm.yyyy")`.

use super::*;
use crate::format::{civil, is_comma};

const MONTHS: [&str; 12] =
    ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS_RU: [&str; 12] =
    ["Январь", "Февраль", "Март", "Апрель", "Май", "Июнь", "Июль", "Август", "Сентябрь", "Октябрь", "Ноябрь", "Декабрь"];
/// После числа месяц стоит в родительном падеже.
const MONTHS_OF: [&str; 12] =
    ["января", "февраля", "марта", "апреля", "мая", "июня", "июля", "августа", "сентября", "октября", "ноября", "декабря"];
const DAYS_RU: [&str; 7] = ["воскресенье", "понедельник", "вторник", "среда", "четверг", "пятница", "суббота"];
const SHORT_RU: [&str; 7] = ["Вс", "Пн", "Вт", "Ср", "Чт", "Пт", "Сб"];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    /// Знак, который печатается как есть.
    Char(char),
    /// Место цифры: `0`, `#` или `?`.
    Digit(char),
    Point,
    Comma,
    Percent,
    /// `E+` или `E-`.
    Exp(char, bool),
    Slash,
    /// Буква даты и сколько их подряд.
    Date(char, usize),
    /// Часы, минуты или секунды сверх суток: `[h]`.
    Elapsed(char, usize),
    /// `AM/PM` или `A/P`.
    Half(bool, bool),
    Text,
    General,
}

struct Section {
    parts: Vec<Part>,
    when: Option<(Op, f64)>,
    russian: bool,
    /// Дробь отделяет запятая, а тысячи пробел.
    comma: bool,
}

fn is_date(parts: &[Part]) -> bool {
    parts.iter().any(|p| matches!(p, Part::Date(..) | Part::Elapsed(..) | Part::Half(..)))
}

/// Код из русского Excel: `ДД.ММ.ГГГГ`, `чч:мм`.
fn latin(c: char) -> char {
    match c {
        'д' | 'Д' => 'd',
        'м' | 'М' => 'm',
        'г' | 'Г' => 'y',
        'ч' | 'Ч' => 'h',
        'с' | 'С' => 's',
        c => c,
    }
}

/// Десятичная ли запятая в коде: за ней стоит не ровно три места цифры, как в `# ##0,00`.
fn decimal_comma(code: &str) -> bool {
    if code.contains('.') || code.matches(',').count() != 1 {
        return false;
    }
    let Some((head, tail)) = code.split_once(',') else { return false };
    let digits = tail.chars().take_while(|c| matches!(c, '0' | '#' | '?')).count();
    head.ends_with(['0', '#', '?']) && digits > 0 && (digits != 3 || (is_comma() && !head.ends_with('#')))
}

fn parse(code: &str) -> Res<Vec<Section>> {
    let mut out = Vec::new();
    let mut now = Section { parts: Vec::new(), when: None, russian: false, comma: false };
    let mut chars = code.char_indices().peekable();
    // Код раздела целиком нужен, чтобы понять роль запятой.
    let section = |from: usize| code[from..].split(';').next().unwrap_or("");
    now.comma = decimal_comma(section(0));
    while let Some((i, c)) = chars.next() {
        let rest = &code[i..];
        let starts = |s: &str| rest.get(..s.len()).is_some_and(|r| r.eq_ignore_ascii_case(s));
        let mut skip = |n: usize| {
            (1..n).for_each(|_| {
                chars.next();
            })
        };
        if starts("general") || rest.starts_with("Основной") {
            skip(if starts("general") { 7 } else { 8 });
            now.parts.push(Part::General);
            continue;
        }
        if starts("am/pm") || starts("a/p") {
            skip(if starts("am/pm") { 5 } else { 3 });
            now.parts.push(Part::Half(starts("am/pm"), c == 'a'));
            continue;
        }
        match c {
            ';' => {
                let comma = decimal_comma(section(i + 1));
                out.push(std::mem::replace(&mut now, Section { parts: Vec::new(), when: None, russian: false, comma }));
            }
            '"' => {
                while let Some((_, c)) = chars.next().filter(|(_, c)| *c != '"') {
                    now.parts.push(Part::Char(c));
                }
            }
            '\\' => now.parts.extend(chars.next().map(|(_, c)| Part::Char(c))),
            // Отступ шириной в знак и заполнение до края ячейки.
            '_' => {
                chars.next();
                now.parts.push(Part::Char(' '));
            }
            '*' => drop(chars.next()),
            '[' => {
                let mut inside = String::new();
                while let Some((_, c)) = chars.next().filter(|(_, c)| *c != ']') {
                    inside.push(c);
                }
                let word = inside.to_lowercase();
                let same = |set: &str| word.chars().all(|c| latin(c) == latin(set.chars().next().unwrap_or(' ')));
                if let Some(sign) = inside.strip_prefix('$') {
                    let (sign, place) = sign.rsplit_once('-').unwrap_or((sign, ""));
                    now.parts.extend(sign.chars().map(Part::Char));
                    now.russian |= place.to_ascii_uppercase().ends_with("419");
                } else if let Some(c) = ["h", "m", "s"].into_iter().find(|s| !word.is_empty() && same(s)) {
                    now.parts.push(Part::Elapsed(c.chars().next().unwrap_or('h'), word.chars().count()));
                } else if word.starts_with(['<', '>', '=']) {
                    let ops = [("<=", Op::Le), (">=", Op::Ge), ("<>", Op::Ne), ("<", Op::Lt), (">", Op::Gt), ("=", Op::Eq)];
                    let (op, n) = ops.iter().find_map(|(s, op)| word.strip_prefix(s).map(|r| (*op, r))).ok_or(CalcError::Value)?;
                    now.when = Some((op, n.trim().replace(',', ".").parse().map_err(|_| CalcError::Value)?));
                }
            }
            '0' | '#' | '?' => now.parts.push(Part::Digit(c)),
            '.' => now.parts.push(if now.comma { Part::Char('.') } else { Part::Point }),
            ',' if now.comma => now.parts.push(Part::Point),
            // Тысячи в таком коде разделяет пробел: `# ##0,00`.
            ' ' | '\u{A0}' if now.parts.last() == Some(&Part::Digit('#')) && code[i + c.len_utf8()..].starts_with("##0") => {
                now.comma = true;
                now.parts.push(Part::Comma);
            }
            ',' => now.parts.push(Part::Comma),
            '%' => now.parts.push(Part::Percent),
            '@' => now.parts.push(Part::Text),
            '/' => now.parts.push(Part::Slash),
            'E' | 'e' if starts("e+") || starts("e-") => {
                let plus = chars.next().is_some_and(|(_, c)| c == '+');
                now.parts.push(Part::Exp(c, plus));
            }
            'Б' | 'б' => {}
            c => {
                let l = latin(c).to_ascii_lowercase();
                if !matches!(l, 'd' | 'm' | 'y' | 'h' | 's' | 'e') {
                    // Прочие латинские буквы Excel без кавычек не принимает.
                    if c.is_ascii_alphabetic() {
                        return Err(CalcError::Value);
                    }
                    now.parts.push(Part::Char(c));
                    continue;
                }
                now.russian |= !c.is_ascii();
                match now.parts.last_mut() {
                    Some(Part::Date(k, n)) if *k == l => *n += 1,
                    _ => now.parts.push(Part::Date(l, 1)),
                }
            }
        }
    }
    out.push(now);
    if out.len() > 4 { Err(CalcError::Value) } else { Ok(out) }
}

/// Значение по коду формата.
pub fn text(v: &Value, code: &str) -> Res<String> {
    if code.len() > 1024 {
        return Err(CalcError::Value);
    }
    let sections = parse(code)?;
    // Четвёртый раздел для текста, а без него годится любой с `@`.
    let words = |t: &str| {
        let s = if sections.len() == 4 { sections.last() } else { sections.iter().rfind(|s| s.parts.contains(&Part::Text)) };
        let Some(s) = s else { return t.to_owned() };
        let mut out = String::new();
        for p in &s.parts {
            match p {
                Part::Text | Part::General if out.len() <= 4 * LONGEST => out += t,
                Part::Char(c) => out.push(*c),
                _ => {}
            }
        }
        out
    };
    let n = match v {
        Value::Err(e) => return Err(*e),
        Value::Bool(_) => return Ok(words(&v.text()?)),
        Value::Text(t) => match format::number_in(t) {
            Some(n) => n,
            None => return Ok(words(t)),
        },
        v => v.num()?,
    };
    if !n.is_finite() {
        return Err(CalcError::Num);
    }
    if code.is_empty() {
        return Ok(String::new());
    }
    let numeric = if sections.len() == 4 { &sections[..3] } else { &sections[..] };
    if numeric.len() == 1 && numeric[0].parts == [Part::Text] {
        return Ok(format::plain(n));
    }
    let fits =
        |s: &Section| s.when.is_some_and(|(op, x)| matches!(binary(op, &Value::Num(n), &Value::Num(x)), Ok(Value::Bool(true))));
    let own = numeric.iter().any(|s| s.when.is_some());
    let at = if own {
        // После разделов с условиями остаётся тот, у которого условия нет.
        let Some(i) = numeric.iter().position(|s| s.when.is_none() || fits(s)) else {
            return Ok(format::plain(n));
        };
        i
    } else {
        match numeric.len() {
            1 => 0,
            _ if n < 0.0 => 1,
            3 if n == 0.0 => 2,
            _ => 0,
        }
    };
    let s = &numeric[at];
    // У раздела отрицательных чисел знак свой, а минус ставит только общий раздел.
    let signed = at == 0 || own;
    if is_date(&s.parts) {
        return clock(n, s);
    }
    Ok(number(if signed { n } else { n.abs() }, s))
}

fn number(n: f64, s: &Section) -> String {
    let parts = &s.parts;
    if parts.contains(&Part::General) {
        return parts
            .iter()
            .map(|p| match p {
                Part::General if n != 0.0 && !(1e-9..1e11).contains(&n.abs()) => {
                    let shown = format!("{n:.5E}");
                    let (mantissa, exp) = shown.split_once('E').unwrap_or((&shown, "0"));
                    format!("{}E{:+03}", mantissa.trim_end_matches('0').trim_end_matches('.'), exp.parse::<i32>().unwrap_or(0))
                }
                Part::General => format::plain(n),
                Part::Char(c) => c.to_string(),
                _ => String::new(),
            })
            .collect();
    }
    if !parts.iter().any(|p| matches!(p, Part::Digit(_))) {
        // Одни слова: число в них не показывается.
        let words: String = parts.iter().filter_map(|p| if let Part::Char(c) = p { Some(*c) } else { None }).collect();
        return if n < 0.0 && !words.is_empty() { format!("-{words}") } else { words };
    }
    let percent = parts.iter().filter(|p| **p == Part::Percent).count() as i32;
    let mut v = n.abs() * 100_f64.powi(percent);
    if let Some(e) = parts.iter().position(|p| matches!(p, Part::Exp(..))) {
        return scientific(n, n.abs(), parts, e, s.comma);
    }
    if let Some(slash) = parts.iter().position(|p| *p == Part::Slash)
        && let Some(shown) = fraction(n, v, parts, slash)
    {
        return shown;
    }
    let digit = |p: &Part| matches!(p, Part::Digit(_));
    let last = parts.iter().rposition(digit).unwrap_or(0);
    let point = parts.iter().position(|p| *p == Part::Point).unwrap_or(parts.len());
    // Запятые после последней цифры делят число на тысячи, а между цифрами отделяют тройки.
    let edge = parts[..point].iter().rposition(digit).unwrap_or(0);
    let scale = parts.iter().enumerate().filter(|(i, p)| **p == Part::Comma && (*i > last || (*i > edge && *i < point))).count();
    let first = parts.iter().position(digit).unwrap_or(0);
    let group = parts.iter().enumerate().any(|(i, p)| *p == Part::Comma && i > first && i < edge);
    v /= 1000_f64.powi(scale as i32);
    let places = parts.iter().skip(point).filter(|p| digit(p)).count();
    let shown = format!("{:.places$}", math::rounded(v, places as f64));
    let (int, frac) = shown.split_once('.').unwrap_or((&shown, ""));
    let int = int.trim_start_matches('0');
    let holes: Vec<char> = parts[..point].iter().filter_map(|p| if let Part::Digit(c) = p { Some(*c) } else { None }).collect();
    let comma = if s.comma { '\u{A0}' } else { ',' };

    let mut out = String::new();
    if n < 0.0 && shown.bytes().any(|b| (b'1'..=b'9').contains(&b)) {
        out.push('-');
    }
    // Целая часть раскладывается по местам справа налево, лишние цифры встают на первое место.
    let mut hole = 0;
    let mut frac = frac.chars();
    let mut tail: Vec<(char, char)> = Vec::new();
    let put = |out: &mut String, c: char, left: usize| {
        out.push(c);
        if group && left > 0 && left.is_multiple_of(3) {
            out.push(comma);
        }
    };
    for (i, p) in parts.iter().enumerate() {
        match p {
            Part::Digit(_) if i < point => {
                let left = holes.len() - hole - 1;
                let extra = if hole == 0 { int.len().saturating_sub(holes.len()) } else { 0 };
                for (k, c) in int.chars().take(extra).enumerate() {
                    put(&mut out, c, int.len() - k - 1);
                }
                match int.chars().rev().nth(left) {
                    Some(c) => put(&mut out, c, left),
                    None if holes[hole] == '0' => put(&mut out, '0', left),
                    None if holes[hole] == '?' => out.push(' '),
                    None => {}
                }
                hole += 1;
            }
            Part::Digit(c) => tail.push((*c, frac.next().unwrap_or('0'))),
            Part::Point if i == point => {
                out.push(if s.comma { ',' } else { '.' });
                continue;
            }
            Part::Point => out.push('.'),
            Part::Percent => out.push('%'),
            Part::Char(c) => out.push(*c),
            Part::Slash => out.push('/'),
            _ => {}
        }
        // Дробная часть печатается, когда закончились её места: хвостовые нули у `#` не видны.
        let more = i < last;
        if !tail.is_empty() && !more {
            let own = if digit(p) { None } else { out.pop() };
            while tail.last().is_some_and(|(hole, c)| *hole == '#' && *c == '0') {
                tail.pop();
            }
            out.extend(tail.drain(..).map(|(hole, c)| if hole == '?' && c == '0' { ' ' } else { c }));
            out.extend(own);
        }
    }
    out
}

fn scientific(n: f64, v: f64, parts: &[Part], e: usize, comma: bool) -> String {
    let Part::Exp(letter, plus) = parts[e] else { unreachable!() };
    let digit = |p: &Part| matches!(p, Part::Digit(_));
    let count = |p: &[Part]| p.iter().filter(|p| digit(p)).count();
    let point = parts[..e].iter().position(|p| *p == Part::Point).unwrap_or(e);
    let whole = count(&parts[..point]).clamp(1, 308) as i32;
    let places = count(&parts[point..e]);
    let step = 10_f64.powi(whole);
    let mut power = if v == 0.0 || !v.is_finite() { 0 } else { (v.log10().floor() as i32).div_euclid(whole) * whole };
    let mut m = math::rounded(v / 10_f64.powi(power), places as f64);
    if m >= step {
        power += whole;
        m /= step;
    }
    let mut fmt = Section { parts: Vec::new(), comma, russian: false, when: None };
    // Знаки до и после порядка остаются на своих местах. Процент в научной записи — подпись.
    let first = parts[..e].iter().position(digit).unwrap_or(e);
    let last = parts[..point].iter().rposition(digit).unwrap_or(0);
    for (i, &p) in parts[..e].iter().enumerate() {
        match p {
            Part::Comma if i <= first || i >= last => {}
            Part::Percent => fmt.parts.push(Part::Char('%')),
            Part::Digit(_) if m == 0.0 && i < point => fmt.parts.push(Part::Digit('0')),
            _ => fmt.parts.push(p),
        }
    }
    let mut out = number(m.copysign(n), &fmt);
    out.push(letter);
    let mut shown = false;
    let width = count(&parts[e + 1..]);
    for &p in &parts[e + 1..] {
        match p {
            Part::Digit(_) if !shown => {
                if power < 0 {
                    out.push('-');
                } else if plus {
                    out.push('+');
                }
                out += &format!("{:0width$}", power.abs());
                shown = true;
            }
            Part::Char(c) => out.push(c),
            Part::Percent => out.push('%'),
            _ => {}
        }
    }
    out
}

/// Обыкновенная дробь: `# ?/?` или с готовым знаменателем `# ?/8`.
fn fraction(n: f64, v: f64, parts: &[Part], slash: usize) -> Option<String> {
    let digit = |p: &Part| matches!(p, Part::Digit(_));
    let end = parts[..slash].iter().rposition(digit)? + 1;
    let start = parts[..end].iter().rposition(|p| !digit(p)).map_or(0, |i| i + 1);
    let split = parts[..start].iter().rposition(digit).map(|i| i + 1);
    let mixed = split.is_some();
    let at = slash + 1 + parts[slash + 1..].iter().position(|p| digit(p) || matches!(p, Part::Char('1'..='9')))?;
    let holes = parts[at..].iter().take_while(|p| digit(p)).count();
    let fixed: String = parts[at..]
        .iter()
        .map_while(|p| if let Part::Char(c @ '0'..='9') | Part::Digit(c @ '0') = p { Some(*c) } else { None })
        .collect();
    let whole = if mixed { v.floor() } else { 0.0 };
    let rest = v - whole;
    let (mut top, bottom) = match fixed.parse::<f64>().ok().filter(|d| *d > 0.0) {
        Some(d) => ((rest * d).round(), d),
        None => {
            let most = 10_i64.pow(holes.clamp(1, 4) as u32) - 1;
            let near = |d: i64| ((rest * d as f64).round(), d as f64);
            let miss = |(t, d): (f64, f64)| (rest - t / d).abs();
            (1..=most).map(near).fold((rest.round(), 1.0), |a, b| if miss(b) < miss(a) - 1e-12 { b } else { a })
        }
    };
    let mut whole = whole;
    if mixed && top == bottom {
        (whole, top) = (whole + 1.0, 0.0);
    }
    let after = at + fixed.len().max(holes);
    let literal = |p: &[Part]| {
        p.iter()
            .filter_map(|p| match p {
                Part::Char(c) => Some(*c),
                Part::Slash => Some('/'),
                Part::Percent => Some('%'),
                _ => None,
            })
            .collect::<String>()
    };
    let render = |n: f64, parts: &[Part]| number(n, &Section { parts: parts.to_vec(), comma: false, russian: false, when: None });
    let mut out = if n < 0.0 { String::from("-") } else { String::new() };
    if let Some(split) = split {
        out += &render(whole, &parts[..split]);
        if top == 0.0 && !parts[start..end].contains(&Part::Digit('0')) {
            if whole == 0.0 && !parts[..split].contains(&Part::Digit('0')) {
                out.push('0');
            }
            if parts[start..after].contains(&Part::Digit('?')) {
                out += &" ".repeat(after - split);
            }
            return Some(out + &literal(&parts[after..]));
        }
        out += &literal(&parts[split..start]);
    } else {
        out += &literal(&parts[..start]);
    }
    out += &render(top, &parts[start..end]);
    out += &literal(&parts[end..at]);
    out += &format!("{bottom:<holes$}");
    Some(out + &literal(&parts[after..]))
}

fn clock(n: f64, s: &Section) -> Res<String> {
    let parts = &s.parts;
    let elapsed = |k: char| parts.iter().any(|p| matches!(p,Part::Elapsed(c,_) if *c==k));
    if n < 0.0 && !parts.iter().any(|p| matches!(p, Part::Elapsed(..))) {
        return Err(CalcError::Value);
    }
    let negative = n < 0.0;
    let n = n.abs();
    // Доли секунды печатаются, если для них есть места: `ss.00`.
    let places = parts
        .windows(3)
        .find(|w| matches!(w, [Part::Date('s', _) | Part::Elapsed('s', _), Part::Point | Part::Char('.'), Part::Digit('0')]))
        .map_or(0, |_| parts.iter().filter(|p| matches!(p, Part::Digit('0'))).count().min(3));
    let unit = 10_f64.powi(places as i32);
    let total = (n * 86_400.0 * unit).round() / unit;
    let (day, secs) = ((total / 86_400.0).floor(), total.rem_euclid(86_400.0));
    let (y, m, d) = if day < 1.0 { (1900, 1, 0) } else { civil(day).ok_or(CalcError::Value)? };
    if day > 2_958_465.0 {
        return Err(CalcError::Value);
    }
    let whole = secs.floor();
    let (hour, minute, second) = ((whole / 3600.0).floor(), (whole / 60.0).floor() % 60.0, whole % 60.0);
    let halves = parts.iter().any(|p| matches!(p, Part::Half(..)));
    let week = (day as i64 - 1).rem_euclid(7) as usize;
    let mut out = if negative { String::from("-") } else { String::new() };
    // `m` после часов или перед секундами это минуты.
    let mut after_hour = false;
    let mut fraction = 0;
    for (i, p) in parts.iter().enumerate() {
        match p {
            Part::Date(c, count) => {
                let (c, count) = (*c, *count);
                let minutes = c == 'm'
                    && count <= 2
                    && (after_hour
                        || parts[i + 1..]
                            .iter()
                            .find_map(|p| if let Part::Date(c, _) | Part::Elapsed(c, _) = p { Some(*c) } else { None })
                            == Some('s'));
                let mut pad = |v: i64, w: usize| out += &format!("{v:0w$}");
                match c {
                    'd' if count <= 2 => pad(d, count),
                    'd' if s.russian => out += if count == 3 { SHORT_RU[week] } else { DAYS_RU[week] },
                    'd' => out += if count == 3 { &DAYS[week][..3] } else { DAYS[week] },
                    'm' if elapsed('m') => pad((total / 60.0) as i64, count),
                    'm' if minutes || elapsed('h') => pad(minute as i64, count),
                    'm' if count <= 2 => pad(m, count),
                    'm' => {
                        let i = m as usize - 1;
                        let named = parts.iter().any(|p| matches!(p, Part::Date('d', 1 | 2)));
                        let name = if !s.russian {
                            MONTHS[i]
                        } else if named {
                            MONTHS_OF[i]
                        } else {
                            MONTHS_RU[i]
                        };
                        match count {
                            3 => out.extend(name.chars().take(3)),
                            5 => out.extend(name.chars().take(1)),
                            _ => out += name,
                        }
                    }
                    'y' if count <= 2 => pad(y % 100, 2),
                    'y' | 'e' => pad(y, 4),
                    'h' if elapsed('h') => pad((total / 3600.0) as i64, count),
                    'h' => {
                        let h = if halves { (hour as i64 + 11) % 12 + 1 } else { hour as i64 };
                        pad(h, count.min(2));
                    }
                    's' if elapsed('s') => pad(total as i64, count),
                    _ => pad(second as i64, count.min(2)),
                }
                after_hour = c == 'h' || (after_hour && c != 's' && c != 'm');
            }
            Part::Elapsed(c, width) => {
                let v = match c {
                    'h' => (total / 3600.0).floor(),
                    'm' => (total / 60.0).floor(),
                    _ => total.floor(),
                };
                out += &format!("{:0w$}", v as i64, w = *width);
                after_hour = *c == 'h';
            }
            Part::Half(long, lower) => {
                let half = if hour < 12.0 { "AM" } else { "PM" };
                if *long {
                    out += half;
                } else if *lower {
                    out += &half[..1].to_lowercase();
                } else {
                    out += &half[..1];
                }
            }
            Part::Point => out.push('.'),
            Part::Comma => out.push(','),
            Part::Slash => out.push('/'),
            Part::Char(c) => out.push(*c),
            Part::Digit('0') if fraction < places => {
                fraction += 1;
                let digit = ((secs - whole) * unit).round() as i64 / 10_i64.pow((places - fraction) as u32) % 10;
                out += &digit.to_string();
            }
            Part::Percent => out.push('%'),
            _ => {}
        }
    }
    Ok(out)
}

/// Число с заданным числом знаков и, если нужно, запятыми между тысячами.
pub fn grouped(n: f64, places: usize, commas: bool) -> String {
    let s = format!("{:.places$}", n.abs());
    let (int, frac) = s.split_once('.').unwrap_or((&s, ""));
    let (group, point) = if is_comma() { ('\u{A0}', ',') } else { (',', '.') };
    let mut out = String::new();
    if n < 0.0 && s.bytes().any(|b| (b'1'..=b'9').contains(&b)) {
        out.push('-');
    }
    for (i, c) in int.chars().enumerate() {
        if commas && i > 0 && (int.len() - i).is_multiple_of(3) {
            out.push(group);
        }
        out.push(c);
    }
    if !frac.is_empty() {
        out.push(point);
        out += frac;
    }
    out
}
