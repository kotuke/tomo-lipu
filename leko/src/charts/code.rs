//! Числа на осях и в подписях по коду формата Excel: `#,##0`, `0%`, `mmm yy`, `0.0,,"M"`.

use shelf::lang::is_russian;

use crate::format::{self, Format, civil};

const MONTHS_RU: [&str; 12] = ["янв", "фев", "мар", "апр", "май", "июн", "июл", "авг", "сен", "окт", "ноя", "дек"];
const FULL: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const FULL_RU: [&str; 12] = ["январь", "февраль", "март", "апрель", "май", "июнь", "июль", "август", "сентябрь", "октябрь", "ноябрь", "декабрь"];
const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const DAYS_RU: [&str; 7] = ["понедельник", "вторник", "среда", "четверг", "пятница", "суббота", "воскресенье"];
const DAYS_SHORT_RU: [&str; 7] = ["пн", "вт", "ср", "чт", "пт", "сб", "вс"];

#[derive(Clone, Debug, PartialEq)]
enum Piece {
    /// Печатается как есть.
    Text(String),
    /// Буквы и знаки самого формата.
    Sign(String),
}

/// Раздел кода: условие `[>=1000]` и содержимое.
struct Section {
    when: Option<(String, f64)>,
    pieces: Vec<Piece>,
}

fn sections(code: &str) -> Vec<Section> {
    let blank = || Section { when: None, pieces: Vec::new() };
    let mut out = vec![blank()];
    let mut chars = code.chars().peekable();
    while let Some(c) = chars.next() {
        let last = out.len() - 1;
        let to = &mut out[last];
        let mut text = |t: String| match to.pieces.last_mut() {
            Some(Piece::Text(s)) => *s += &t,
            _ => to.pieces.push(Piece::Text(t)),
        };
        match c {
            ';' => out.push(blank()),
            '"' => text(chars.by_ref().take_while(|c| *c != '"').collect()),
            '\\' => text(chars.next().into_iter().collect()),
            '_' => {
                chars.next();
                text(" ".into());
            }
            '*' => {
                chars.next();
            }
            '[' => {
                let inside: String = chars.by_ref().take_while(|c| *c != ']').collect();
                if let Some(symbol) = inside.strip_prefix('$') {
                    text(symbol.rsplit_once('-').map_or(symbol, |(s, _)| s).into());
                } else if inside.starts_with(['<', '>', '=']) {
                    let split = inside.find(|c: char| !"<>=".contains(c)).unwrap_or(inside.len());
                    if let Ok(n) = inside[split..].trim().parse() {
                        to.when = Some((inside[..split].into(), n));
                    }
                } else if matches!(inside.to_ascii_lowercase().as_str(), "h" | "hh" | "m" | "mm" | "s" | "ss") {
                    to.pieces.push(Piece::Sign(format!("[{}]", inside.to_ascii_lowercase())));
                }
            }
            c if "0#?.,%EeyYmMdDhHsS@gGaA/".contains(c) => {
                let mut run = String::from(c);
                // Буквы собираем по одной и той же, а цифры со своими точками и запятыми вместе.
                if c.is_ascii_alphabetic() {
                    while let Some(n) = chars.next_if(|n| {
                        n.eq_ignore_ascii_case(&c) || "gG".contains(c) && n.is_ascii_alphabetic() || "aA".contains(c) && "mMpP/".contains(*n)
                    }) {
                        run.push(n);
                    }
                    if "eE".contains(c) {
                        run.extend(chars.next_if(|n| "+-".contains(*n)));
                        while let Some(n) = chars.next_if_eq(&'0') {
                            run.push(n);
                        }
                    }
                } else if "0#?.,".contains(c) {
                    while let Some(n) = chars.next_if(|n| "0#?.,".contains(*n)) {
                        run.push(n);
                    }
                }
                to.pieces.push(Piece::Sign(run));
            }
            c => text(c.into()),
        }
    }
    out
}

fn is_date(pieces: &[Piece]) -> bool {
    pieces.iter().any(|p| matches!(p, Piece::Sign(s) if s.starts_with(['y', 'Y', 'm', 'M', 'd', 'D', 'h', 'H', 's', 'S', '['])))
}

/// Показывает ли код дату или время.
pub fn dated(code: &str) -> bool {
    sections(code).first().is_some_and(|s| is_date(&s.pieces))
}

/// Число с разрядами и знаками после запятой на языке интерфейса.
fn digits(n: f64, whole: usize, least: usize, most: usize, thousands: bool) -> String {
    // Половина округляется вверх, как в Excel, а не к чётному.
    let k = 10_f64.powi(most as i32);
    let n = if n * k < 1e15 { (n * k + 1e-9).round() / k } else { n };
    let s = format!("{n:.most$}");
    let (int, frac) = s.split_once('.').unwrap_or((&s, ""));
    let mut int = if whole == 0 && int == "0" && most > 0 { String::new() } else { int.to_owned() };
    while int.len() < whole {
        int.insert(0, '0');
    }
    let keep = frac.trim_end_matches('0').len().max(least);
    let (group, point) = if is_russian() { ('\u{A0}', ',') } else { (',', '.') };
    let mut out = String::new();
    for (i, c) in int.chars().enumerate() {
        if thousands && i > 0 && (int.len() - i) % 3 == 0 {
            out.push(group);
        }
        out.push(c);
    }
    if keep > 0 {
        out.push(point);
        out += &frac[..keep];
    }
    out
}

/// Число `v` в виде, который задаёт код. Даты это номера дней по счёту Excel.
pub fn show(code: &str, v: f64) -> String {
    let all = sections(code);
    let holds = |s: &Section| {
        s.when.as_ref().is_some_and(|(op, n)| match op.as_str() {
            ">" => v > *n,
            ">=" => v >= *n,
            "<" => v < *n,
            "<=" => v <= *n,
            "=" => v == *n,
            _ => v != *n,
        })
    };
    let conditional = all.iter().any(|s| s.when.is_some());
    let (section, own_sign) = if conditional {
        (all.iter().find(|s| holds(s) || s.when.is_none()).unwrap_or(&all[0]), false)
    } else {
        match all.as_slice() {
            [_, minus, ..] if v < 0.0 && !minus.pieces.is_empty() => (minus, true),
            [_, _, zero, ..] if v == 0.0 => (zero, true),
            [plus, ..] => (plus, false),
            [] => return format::number(v, Format::General),
        }
    };
    if section.pieces.is_empty() {
        // Пустой раздел прячет число: так убирают ноль с оси.
        return if code.trim().is_empty() { format::number(v, Format::General) } else { String::new() };
    }
    if is_date(&section.pieces) {
        return date(&section.pieces, v);
    }
    let signs: String = section.pieces.iter().filter_map(|p| if let Piece::Sign(s) = p { Some(s.as_str()) } else { None }).collect();
    let mut n = v.abs();
    n *= 100_f64.powi(signs.matches('%').count() as i32);
    let mark: String = signs.chars().take_while(|c| !matches!(c, 'E' | 'e')).filter(|c| "0#?.,".contains(*c)).collect();
    let bare = mark.trim_end_matches(',');
    n /= 1000_f64.powi((mark.len() - bare.len()) as i32);
    let (int, frac) = bare.split_once('.').unwrap_or((bare, ""));
    let (whole, least, most) = (int.matches('0').count(), frac.matches('0').count(), frac.chars().filter(|c| *c != ',').count());
    let exponent = section.pieces.iter().find_map(|p| match p {
        Piece::Sign(s) if s.starts_with(['E', 'e']) => Some(s),
        _ => None,
    });
    let mut out = String::new();
    let mut placed = false;
    for p in &section.pieces {
        match p {
            Piece::Text(t) => out += t,
            Piece::Sign(s) if s.starts_with(['g', 'G']) => out += &format::number(n, Format::General),
            Piece::Sign(s) if s == "%" => out.push('%'),
            Piece::Sign(s) if s.starts_with(['0', '#', '?', '.', ',']) => {
                if placed {
                    continue;
                }
                placed = true;
                match exponent {
                    Some(e) => {
                        let power = if n == 0.0 { 0 } else { n.log10().floor() as i32 };
                        out += &digits(n / 10_f64.powi(power), whole.max(1), least, most, false);
                        let sign = if power < 0 {
                            "-"
                        } else if e.contains('+') {
                            "+"
                        } else {
                            ""
                        };
                        let wide = e.matches('0').count();
                        out += &format!("E{sign}{:0wide$}", power.abs());
                    }
                    None => out += &digits(n, whole, least, most, int.contains(',')),
                }
            }
            Piece::Sign(_) => {}
        }
    }
    // Минус стоит перед всем, а у округлённого до нуля его нет.
    let seen = out.chars().any(|c| ('1'..='9').contains(&c));
    let out = out.trim().to_owned();
    if v < 0.0 && !own_sign && seen { format!("-{out}") } else { out }
}

fn date(pieces: &[Piece], v: f64) -> String {
    let ru = is_russian();
    let total = (v * 86_400.0).round();
    let (day, secs) = ((total / 86_400.0).floor(), total.rem_euclid(86_400.0) as u64);
    let Some((y, m, d)) = civil(day) else { return format::number(v, Format::General) };
    let week = (day as i64 - 2).rem_euclid(7) as usize;
    let month = (m - 1).clamp(0, 11) as usize;
    let half = pieces.iter().any(|p| matches!(p, Piece::Sign(s) if s.starts_with(['a', 'A'])));
    let mut out = String::new();
    let mut clock = false;
    for (i, p) in pieces.iter().enumerate() {
        let s = match p {
            Piece::Text(t) => {
                out += t;
                continue;
            }
            Piece::Sign(s) => s.to_ascii_lowercase(),
        };
        let next = pieces[i + 1..].iter().find_map(|p| if let Piece::Sign(s) = p { Some(s.to_ascii_lowercase()) } else { None });
        let wide = s.len();
        let hours = secs / 3600;
        match s.as_bytes()[0] {
            b'y' if wide <= 2 => out += &format!("{:02}", y.rem_euclid(100)),
            b'y' => out += &y.to_string(),
            b'm' if wide <= 2 && (clock || next.is_some_and(|n| n.starts_with('s'))) => out += &format!("{:0wide$}", secs / 60 % 60),
            b'm' => {
                out += &match wide {
                    1 => m.to_string(),
                    2 => format!("{m:02}"),
                    3 => (if ru { MONTHS_RU[month] } else { &FULL[month][..3] }).to_owned(),
                    4 => (if ru { FULL_RU[month] } else { FULL[month] }).to_owned(),
                    _ => (if ru { FULL_RU[month] } else { FULL[month] }).chars().take(1).collect::<String>().to_uppercase(),
                };
            }
            b'd' => {
                out += &match wide {
                    1 => d.to_string(),
                    2 => format!("{d:02}"),
                    3 => (if ru { DAYS_SHORT_RU[week] } else { &DAYS[week][..3] }).to_owned(),
                    _ => (if ru { DAYS_RU[week] } else { DAYS[week] }).to_owned(),
                };
            }
            b'h' => {
                let h = if half { (hours + 11) % 12 + 1 } else { hours };
                out += &format!("{h:0wide$}");
            }
            b's' => out += &format!("{:0wide$}", secs % 60),
            b'[' => match s.as_bytes()[1] {
                b'h' => out += &(total / 3600.0).floor().to_string(),
                b'm' => out += &(total / 60.0).floor().to_string(),
                _ => out += &total.to_string(),
            },
            b'a' => out += if hours < 12 { "AM" } else { "PM" },
            b'/' | b'.' | b',' => out += &s,
            _ => {}
        }
        clock = s.starts_with('h') || s.starts_with("[h");
    }
    out.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_look_the_way_excel_shows_them() {
        for (code, v, want) in [
            ("General", 0.1 + 0.2, "0.3"),
            ("0", 2.5, "3"),
            ("#,##0", 1234567.0, "1,234,567"),
            ("#,##0.00", -1234.5, "-1,234.50"),
            ("0.0#", 1.5, "1.5"),
            ("#.00", 0.5, ".50"),
            ("0%", 0.256, "26%"),
            ("0.0%", -0.0004, "0.0%"),
            ("\"$\"#,##0;[Red]\\-\"$\"#,##0", -1500.0, "-$1,500"),
            ("#,##0 [$₽-419]", 1500.0, "1,500 ₽"),
            ("0.0,,\"M\"", 2_500_000.0, "2.5M"),
            ("[>=1000000]0.0,,\"M\";[>=1000]0,\"K\";0", 4200.0, "4K"),
            ("[>=1000000]0.0,,\"M\";[>=1000]0,\"K\";0", 42.0, "42"),
            ("0.00E+00", 12345.0, "1.23E+04"),
            ("0.0E-0", 0.00012, "1.2E-4"),
            ("0;-0;;@", 0.0, ""),
            ("_-* #,##0_-;\\-* #,##0_-", 12.0, "12"),
            ("General\" kg\"", 7.0, "7 kg"),
        ] {
            assert_eq!(show(code, v), want, "{code}");
        }
        let ru = shelf::lang::in_russian(|| (show("#,##0.0", 1234.56), show("mmm yy", 46_122.0)));
        assert_eq!(ru, ("1\u{A0}234,6".into(), "апр 26".into()));
    }

    #[test]
    fn dates_and_times_look_the_way_excel_shows_them() {
        for (code, v, want) in [
            ("m/d/yyyy", 46_122.0, "4/10/2026"),
            ("dd.mm.yy", 46_122.0, "10.04.26"),
            ("mmm yyyy", 46_122.0, "Apr 2026"),
            ("dddd, d mmmm", 46_122.0, "Friday, 10 April"),
            ("yyyy\\-mm\\-dd hh:mm", 46_122.5, "2026-04-10 12:00"),
            ("h:mm AM/PM", 0.75, "6:00 PM"),
            ("[h]:mm:ss", 1.5, "36:00:00"),
        ] {
            assert_eq!(show(code, v), want, "{code}");
            assert!(dated(code), "{code}");
        }
        assert!(!dated("#,##0 \"days\""));
    }
}
