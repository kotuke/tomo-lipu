//! Чтение и запись CSV.
//!
//! Формат нигде толком не описан: разделитель, кодировка и запись чисел зависят от программы и
//! страны. Поэтому числом становится только то, что вернётся в файл без потерь. `007`, длинные номера
//! и `03/04/2026`, где неясно, что здесь месяц, остаются текстом.

use shelf::Imported;
use shelf::ooxml::Losses;

use crate::currency::Currency;

use crate::format::{self, Format};
use crate::formula::{COLS, Pos, ROWS, Value};
use crate::sheet::{Sheet, Style};
use crate::state::Book;
use crate::xlsx::OUTSIDE;

/// Больше цифр `f64` точно не хранит.
const DIGITS: usize = 15;
/// По стольким строкам узнаём разделитель.
const SAMPLE: usize = 100;
/// Ширина знака и поля ячейки в точках, пределы ширины столбца.
const LETTER: f32 = 8.0;
const PADDING: f32 = 18.0;
const WIDTH: (f32, f32) = (64.0, 320.0);

pub fn read(bytes: &[u8]) -> Result<Vec<Imported<Book>>, String> {
    let (text, legacy) = decode(bytes)?;
    let (delimiter, text) = delimiter(&text);
    let decimal_comma = delimiter != ',';
    let mut lost = Losses::default();
    let mut cells = Vec::new();
    let (mut outside, mut breaks) = (0, 0);
    for (r, row) in records(text, delimiter, usize::MAX).into_iter().enumerate() {
        for (c, field) in row.into_iter().enumerate().filter(|(_, f)| !f.is_empty()) {
            if r >= ROWS || c >= COLS {
                outside += 1;
                continue;
            }
            let field = if field.contains(['\n', '\r']) {
                breaks += 1;
                field.replace("\r\n", " ").replace(['\n', '\r'], " ")
            } else {
                field
            };
            let (input, format) = typed(&field, decimal_comma);
            cells.push((Pos::new(r, c), input, Style { format, ..Style::default() }));
        }
    }
    lost.add(OUTSIDE.0, OUTSIDE.1, outside);
    lost.add("cell had line breaks, now spaces.", "cells had line breaks, now spaces.", breaks);
    if let Some(name) = legacy {
        lost.say(format!("The file isn’t Unicode, so its text was read as {name}. Check that it looks right."));
    }
    let mut body = Book::new(Sheet::from_cells(cells));
    let mut longest = [0; COLS];
    for (p, ..) in body.sheet.cells() {
        longest[p.col] = longest[p.col].max(body.sheet.display(p).chars().count());
    }
    for (w, n) in body.widths.iter_mut().zip(longest).filter(|(_, n)| *n > 0) {
        *w = (n as f32 * LETTER + PADDING).round().clamp(WIDTH.0, WIDTH.1);
    }
    Ok(vec![Imported { name: None, place: String::new(), body, notes: lost }])
}

/// Значения листа без оформления: числа без округления, даты в виде `2027-04-10`.
pub fn write(book: &Book) -> Vec<u8> {
    let filled: Vec<Pos> =
        book.sheet.cells().map(|(p, ..)| p).filter(|p| book.sheet.value(*p) != Value::Empty).collect();
    let width = filled.iter().map(|p| p.col + 1).max().unwrap_or(0);
    let height = filled.iter().map(|p| p.row + 1).max().unwrap_or(0);
    let mut out = String::new();
    for r in 0..height {
        for c in 0..width {
            if c > 0 {
                out.push(',');
            }
            let p = Pos::new(r, c);
            out += &quote(&plain(&book.sheet.value(p), book.sheet.style(p).format));
        }
        out += "\r\n";
    }
    // Без метки Excel читает кириллицу как набор случайных знаков.
    if !out.is_ascii() {
        out.insert(0, '\u{FEFF}');
    }
    out.into_bytes()
}

fn plain(v: &Value, f: Format) -> String {
    match v {
        Value::Num(n) if f == Format::Date => format::iso(*n).unwrap_or_else(|| format::exact(*n, Format::General)),
        Value::Num(n) => format::exact(*n, f),
        v => format::display(v, f),
    }
}

fn quote(s: &str) -> String {
    let edge = s.starts_with(' ') || s.ends_with(' ');
    if edge || s.contains([',', '"', '\n', '\r', ';', '\t']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.into() }
}

// ── Кодировка ───────────────────────────────────────────────────────────────────────────────────

/// Текст файла. Вторым идёт название старой кодировки, если её пришлось угадывать.
fn decode(bytes: &[u8]) -> Result<(String, Option<&'static str>), String> {
    let wide = |rest: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = rest.as_chunks().0.iter().map(|b| unit(*b)).collect();
        String::from_utf16(&units).map_err(|_| "The file isn’t readable text.".to_owned())
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => return Ok((wide(rest, u16::from_le_bytes)?, None)),
        [0xFE, 0xFF, rest @ ..] => return Ok((wide(rest, u16::from_be_bytes)?, None)),
        _ => {}
    }
    let body = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if body.contains(&0) {
        return Err("The file isn’t readable text.".into());
    }
    if let Ok(s) = std::str::from_utf8(body) {
        return Ok((s.to_owned(), None));
    }
    // В кириллице буквы старше 0xC0 идут подряд, а в западных языках они стоят поодиночке.
    let letter = |b: &u8| *b >= 0xC0;
    let letters = body.iter().filter(|b| letter(b)).count();
    let paired: usize = body.chunk_by(|a, b| letter(a) == letter(b)).filter(|r| r.len() > 1 && letter(&r[0])).map(<[u8]>::len).sum();
    let (table, name) =
        if paired * 2 > letters { (&CYRILLIC, "Windows Cyrillic") } else { (&WESTERN, "Windows Western") };
    let text = body.iter().map(|b| if *b < 0x80 { char::from(*b) } else { table(*b) }).collect();
    Ok((text, Some(name)))
}

type Table = fn(u8) -> char;

/// Windows-1251.
const CYRILLIC: Table = |b| {
    const HIGH: [char; 64] = [
        'Ђ', 'Ѓ', '‚', 'ѓ', '„', '…', '†', '‡', '€', '‰', 'Љ', '‹', 'Њ', 'Ќ', 'Ћ', 'Џ', 'ђ', '‘', '’', '“', '”', '•', '–',
        '—', '\u{FFFD}', '™', 'љ', '›', 'њ', 'ќ', 'ћ', 'џ', '\u{A0}', 'Ў', 'ў', 'Ј', '¤', 'Ґ', '¦', '§', 'Ё', '©', 'Є', '«',
        '¬', '\u{AD}', '®', 'Ї', '°', '±', 'І', 'і', 'ґ', 'µ', '¶', '·', 'ё', '№', 'є', '»', 'ј', 'Ѕ', 'ѕ', 'ї',
    ];
    match HIGH.get(usize::from(b) - 0x80) {
        Some(c) => *c,
        None => char::from_u32(0x410 + u32::from(b) - 0xC0).unwrap_or('\u{FFFD}'),
    }
};

/// Windows-1252. От 0xA0 совпадает с Unicode.
const WESTERN: Table = |b| {
    const HIGH: [char; 32] = [
        '€', '\u{FFFD}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{FFFD}', 'Ž', '\u{FFFD}', '\u{FFFD}', '‘',
        '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{FFFD}', 'ž', 'Ÿ',
    ];
    HIGH.get(usize::from(b) - 0x80).copied().unwrap_or(char::from(b))
};

// ── Строки и поля ───────────────────────────────────────────────────────────────────────────────

/// Разделитель и текст без строки `sep=;`, которой его иногда называют для Excel.
fn delimiter(text: &str) -> (char, &str) {
    let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
    if let Some(d) = first.trim_end().strip_prefix("sep=").filter(|d| d.chars().count() == 1) {
        return (d.chars().next().unwrap_or(','), rest);
    }
    // Настоящий разделитель даёт строки одной ширины. При равенстве запятая уступает: в файле
    // с `;` она стоит внутри чисел.
    let score = |d: char| {
        let rows = records(text, d, SAMPLE);
        let widths: Vec<usize> = rows.iter().map(Vec::len).filter(|n| *n > 1).collect();
        widths.iter().map(|w| widths.iter().filter(|x| *x == w).count()).max().unwrap_or(0)
    };
    let best = ['\t', ';', ','].into_iter().map(|d| (score(d), d)).reduce(|a, b| if b.0 > a.0 { b } else { a });
    (best.filter(|(n, _)| *n > 0).map_or(',', |(_, d)| d), text)
}

/// Делит текст на строки и поля. Поле в кавычках может содержать разделитель и перевод строки.
pub fn records(text: &str, delimiter: char, limit: usize) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut chars = text.chars().peekable();
    let mut quoted = false;
    let mut open = false;
    while let Some(c) = chars.next() {
        open = true;
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if field.is_empty() => quoted = true,
            c if quoted => field.push(c),
            c if c == delimiter => row.push(std::mem::take(&mut field)),
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' | '\r' => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
                open = false;
                if rows.len() == limit {
                    return rows;
                }
            }
            c => field.push(c),
        }
    }
    if open || rows.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// Ввод и формат, которые дают ровно то, что стоит в поле.
fn typed(field: &str, decimal_comma: bool) -> (String, Format) {
    let text = || (format::literal(field), Format::General);
    let s = field.trim();
    let bare = s.trim_start_matches(|c: char| !c.is_ascii_digit() && c != '.');
    let digits = s.bytes().filter(u8::is_ascii_digit).count();
    let padded = bare.len() > 1 && bare.starts_with('0') && bare.as_bytes()[1].is_ascii_digit();
    if s.starts_with(['=', '\'']) || s.contains('/') || digits > DIGITS || padded {
        return text();
    }
    let number = if decimal_comma { with_point(s) } else { None }.or_else(|| scientific(s));
    let s = number.as_deref().unwrap_or(s);
    match format::parse_input(s) {
        (Value::Text(_) | Value::Empty, _) => text(),
        (_, format) => (s.to_owned(), format),
    }
}

/// `1 234,5` это `1234.5`: такие числа пишут программы там, где поля делит точка с запятой.
fn with_point(s: &str) -> Option<String> {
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

/// `2.5e-3`. Запись без точки и знака порядка, как `12E5`, чаще бывает артикулом.
fn scientific(s: &str) -> Option<String> {
    let (m, e) = s.split_once(['e', 'E'])?;
    let numeric = s.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E'));
    let n = s.parse::<f64>().ok().filter(|n| numeric && n.is_finite() && (m.contains('.') || e.starts_with(['-', '+'])))?;
    Some(format::exact(n, Format::General))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(bytes: &[u8]) -> (Book, Vec<String>) {
        let one = read(bytes).unwrap().remove(0);
        (one.body, one.notes.into_notes())
    }

    fn shown(b: &Book, rows: usize, cols: usize) -> Vec<Vec<String>> {
        (0..rows).map(|r| (0..cols).map(|c| b.sheet.display(Pos::new(r, c))).collect()).collect()
    }

    fn value(field: &str, decimal_comma: bool) -> (Value, Format) {
        let (input, format) = typed(field, decimal_comma);
        (format::parse_input(&input).0, format)
    }

    #[test]
    fn fields_with_quotes_commas_and_line_breaks() {
        let (b, notes) = open(b"Name,Note\r\n\"Smith, J.\",\"5\"\" pipe\"\r\nAnn,\"two\nlines\"\r\n\r\nlast");
        assert_eq!(shown(&b, 3, 2), [["Name", "Note"], ["Smith, J.", "5\" pipe"], ["Ann", "two lines"]]);
        assert_eq!(b.sheet.display(Pos::new(4, 0)), "last", "пустая строка остаётся на месте");
        assert_eq!(notes, ["1 cell had line breaks, now spaces."]);
        assert_eq!(shown(&open(b"a,b\rc,d").0, 2, 2), [["a", "b"], ["c", "d"]]);
        assert!(open(b"").0.sheet.cells().next().is_none());
    }

    #[test]
    fn the_delimiter_is_guessed() {
        for (text, want) in [
            ("a,b\n1,2\n", ','),
            ("a;b\n1,5;2,5\n3,5;4\n", ';'),
            ("1,5;2,5\n1,5;2,5", ';'),
            ("a\tb, c\n1\t2, 3", '\t'),
            ("name,note\nx,one; two\ny,three", ','),
            ("just text\nand more", ','),
            ("\"a;b\",c\n\"d;e\",f", ','),
        ] {
            assert_eq!(delimiter(text).0, want, "{text}");
        }
        assert_eq!(shown(&open(b"sep=|\r\na|b").0, 1, 2), [["a", "b"]]);
    }

    #[test]
    fn only_lossless_numbers_become_numbers() {
        let num = |n: f64| (Value::Num(n), Format::General);
        for (field, want) in [("42", 42.0), ("-1.5", -1.5), ("0", 0.0), ("0.5", 0.5), ("1,234", 1234.0), ("2.5e-3", 0.0025)] {
            assert_eq!(value(field, false), num(want), "{field}");
        }
        assert_eq!(value("$5.10", false), (Value::Num(5.1), Format::Currency(Currency::Usd)));
        assert_eq!(value("12.5%", false), (Value::Num(0.125), Format::Percent(1)));
        assert_eq!(value("2027-04-10", false).1, Format::Date);
        for field in ["007", "-01", "4276123456789012", "+79991234567", "03/04/2026", "=1+1", "'x", "12E5", "1,5", "NaN", " a "] {
            assert_eq!(value(field, false), (Value::Text(field.into()), Format::General), "{field}");
        }
        for (field, want) in [("1,5", 1.5), ("1 234,56", 1234.56), ("-1\u{A0}234\u{202F}567", -1_234_567.0), ("0,5", 0.5), ("2.5", 2.5)] {
            assert_eq!(value(field, true), num(want), "{field}");
        }
        for field in ["-1 234,50 ₽", "-1\u{A0}234,5\u{A0}₽"] {
            assert_eq!(value(field, true), (Value::Num(-1234.5), Format::Currency(Currency::Rub)), "{field}");
        }
        assert_eq!(value("007 ₽", false).1, Format::General);
        assert_eq!(value("12,5%", true), (Value::Num(0.125), Format::Percent(1)));
        for field in ["1 23", "12 34,5", "8 800 555", "1,2,3"] {
            let text = Value::Text(field.into());
            assert_eq!(value(field, true).0 == text, field != "8 800 555", "{field}");
        }
    }

    #[test]
    fn old_encodings_are_read_and_named() {
        let cyrillic = [0xCF, 0xF0, 0xE8, 0xE2, 0xE5, 0xF2, b';', 0xB9, b'1', b'\n', 0xB8, b';', b'2', b'\n'];
        let (b, notes) = open(&cyrillic);
        assert_eq!(shown(&b, 2, 2), [["Привет", "№1"], ["ё", "2"]]);
        assert!(notes[0].contains("Windows Cyrillic"));
        let (b, notes) = open(b"caf\xE9,na\xEFve \x80\n");
        assert_eq!(shown(&b, 1, 2), [["café", "naïve €"]]);
        assert!(notes[0].contains("Windows Western"));
        let wide: Vec<u8> = [0xFF, 0xFE].into_iter().chain("а\tб".encode_utf16().flat_map(u16::to_le_bytes)).collect();
        assert_eq!(shown(&open(&wide).0, 1, 2), [["а", "б"]]);
        assert!(open("\u{FEFF}да,нет".as_bytes()).1.is_empty());
        assert!(read(&[b'P', b'K', 3, 4, 0, 0]).is_err(), "двоичный файл таблицей не становится");
    }

    #[test]
    fn written_values_read_back() {
        let (mut b, _) = open(b"Item,Price\n\"a,b\",$1200.5\nx,10%\n007,2027-04-10\n\n");
        b.sheet.set(Pos::new(4, 1), "=B2*2");
        b.sheet.restyle(crate::formula::Range::new(Pos::new(8, 8), Pos::new(8, 8)), |st| st.bold = true);
        let text = String::from_utf8(write(&b)).unwrap();
        assert_eq!(text, "Item,Price\r\n\"a,b\",1200.5\r\nx,10%\r\n007,2027-04-10\r\n,2401\r\n");
        let (back, _) = open(text.as_bytes());
        for r in 0..5 {
            assert_eq!(back.sheet.value(Pos::new(r, 1)), b.sheet.value(Pos::new(r, 1)));
        }
        let (b, _) = open("имя".as_bytes());
        assert_eq!(write(&b), "\u{FEFF}имя\r\n".as_bytes());
    }

    #[test]
    fn what_does_not_fit_is_counted() {
        let wide = "1,".repeat(COLS) + "1\n";
        let (b, notes) = open((wide + &"2\n".repeat(ROWS)).as_bytes());
        assert_eq!(notes, ["2 cells beyond column Z or row 10,000 were left out."]);
        assert_eq!(b.sheet.last_used(), Pos::new(ROWS - 1, COLS - 1));
    }
}
