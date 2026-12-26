//! Таблица из веб-страницы. Многие сайты и учётные программы отдают её под именем `.xls`: Excel такое
//! открывает, поэтому отличить её от настоящей книги человек не может.

use shelf::encoding::Encoding;
use shelf::ooxml::Losses;
use shelf::{Imported, cfb, tr};

use crate::csv::typed;
use crate::formula::{COLS, Pos, ROWS};
use crate::sheet::{Sheet, Style};
use crate::state::Book;
use crate::xlsx::OUTSIDE;

pub fn is(bytes: &[u8]) -> bool {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]).to_lowercase();
    head.contains("<html") || head.contains("<table") || head.contains("<!doctype html")
}

struct Cell {
    row: usize,
    col: usize,
    text: String,
    bold: bool,
}

pub fn read(bytes: &[u8]) -> Result<Vec<Imported<Book>>, String> {
    let bad = || tr!("There are no tables to open in this file.").to_owned();
    let text = decode(bytes).ok_or_else(bad)?;
    let cells = cells(&text);
    if cells.is_empty() {
        return Err(bad());
    }
    // Запятая перед копейками: дробная часть отделена ею хотя бы раз, и точкой ни разу.
    let ends = |sign: char| cells.iter().any(|c| c.text.rsplit_once(sign).is_some_and(|(a, b)| is_number(a) && matches!(b.len(), 1 | 2) && is_number(b)));
    let comma = ends(',') && !ends('.');
    let mut lost = Losses::default();
    let mut out = Vec::new();
    let mut outside = 0;
    for c in cells.into_iter().filter(|c| !c.text.is_empty()) {
        if c.row >= ROWS || c.col >= COLS {
            outside += 1;
            continue;
        }
        let (input, format) = typed(&c.text, comma);
        out.push((Pos::new(c.row, c.col), input, Style { format, bold: c.bold, ..Style::default() }));
    }
    lost.add(OUTSIDE.0, OUTSIDE.1, outside);
    let mut body = Book::new(Sheet::from_cells(out));
    crate::csv::fit(&mut body);
    Ok(vec![Imported { name: None, place: String::new(), body, notes: lost }])
}

fn is_number(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || matches!(c, ' ' | '\u{a0}' | '-'))
}

fn decode(bytes: &[u8]) -> Option<String> {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]).to_lowercase();
    let named = head.split_once("charset=").map(|(_, n)| n.trim_start_matches(['"', '\'']));
    match named?.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).next().filter(|_| std::str::from_utf8(bytes).is_err()) {
        Some("windows-1251") => Some(cfb::decode(1251, bytes)),
        Some("koi8-r") => Some(cfb::decode(20_866, bytes)),
        _ => None,
    }
    .or_else(|| Encoding::of(bytes)?.decode(bytes))
}

/// Ячейки всех таблиц страницы, одна таблица под другой.
fn cells(html: &str) -> Vec<Cell> {
    let mut out: Vec<Cell> = Vec::new();
    // Ячейки, которые заняты растянутыми сверху: столбец и сколько строк ещё.
    let mut taken: Vec<usize> = Vec::new();
    let (mut row, mut col) = (0, 0);
    let (mut depth, mut inside, mut started, mut bold) = (0, false, false, false);
    let mut text = String::new();
    let mut spans = (1, 1);
    let mut rest = html;
    let mut finish = |text: &mut String, inside: &mut bool, row: usize, col: &mut usize, spans: (usize, usize), bold: bool, taken: &mut Vec<usize>| {
        if std::mem::take(inside) {
            let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
            out.push(Cell { row, col: *col, text: words, bold });
            taken.resize(taken.len().max(*col + spans.0), 0);
            taken[*col..*col + spans.0].fill(spans.1);
            *col += spans.0;
        }
        text.clear();
    };
    while let Some(at) = rest.find('<') {
        text += &entities(&rest[..at]);
        rest = &rest[at..];
        if rest.starts_with("<!--") {
            rest = rest.find("-->").map_or("", |i| &rest[i + 3..]);
            continue;
        }
        let end = tag_end(rest);
        let tag = &rest[1..end];
        rest = rest.get(end + 1..).unwrap_or_default();
        let name: String = tag.chars().take_while(|c| *c == '/' || c.is_ascii_alphanumeric()).flat_map(char::to_lowercase).collect();
        match name.as_str() {
            "style" | "script" | "title" => {
                let close = format!("</{name}");
                rest = rest.to_ascii_lowercase().find(&close).map_or("", |i| &rest[i..]);
            }
            "table" => depth += 1,
            "/table" => {
                depth = usize::saturating_sub(depth, 1);
                if depth == 0 {
                    finish(&mut text, &mut inside, row, &mut col, spans, bold, &mut taken);
                    // Между таблицами остаётся пустая строка.
                    row += if started { 2 } else { 0 };
                    (started, col) = (false, 0);
                    taken.clear();
                }
            }
            // Вложенная таблица остаётся текстом своей ячейки.
            _ if depth > 1 => text.push(' '),
            "tr" => {
                finish(&mut text, &mut inside, row, &mut col, spans, bold, &mut taken);
                if started {
                    row += 1;
                    taken.iter_mut().for_each(|t| *t = t.saturating_sub(1));
                }
                (started, col) = (true, 0);
            }
            "td" | "th" => {
                finish(&mut text, &mut inside, row, &mut col, spans, bold, &mut taken);
                while taken.get(col).is_some_and(|t| *t > 0) {
                    col += 1;
                }
                let span = |key: &str| attribute(tag, key).and_then(|v| v.parse().ok()).unwrap_or(1).clamp(1, 1000);
                (inside, started, spans, bold) = (true, true, (span("colspan"), span("rowspan")), name == "th");
            }
            "/td" | "/th" => finish(&mut text, &mut inside, row, &mut col, spans, bold, &mut taken),
            "b" | "strong" => bold = true,
            "br" | "p" | "/p" | "div" | "/div" => text.push(' '),
            _ => {}
        }
    }
    out
}

/// Конец тега: знак `>` в кавычках его не закрывает.
fn tag_end(s: &str) -> usize {
    let mut quote = None;
    let at = s.char_indices().skip(1).find(|(_, c)| {
        match quote {
            Some(q) if q == *c => quote = None,
            None if matches!(c, '"' | '\'') => quote = Some(*c),
            _ => {}
        }
        *c == '>' && quote.is_none()
    });
    at.map_or(s.len(), |(i, _)| i)
}

fn attribute<'a>(tag: &'a str, key: &str) -> Option<&'a str> {
    let at = tag.to_ascii_lowercase().find(&format!("{key}="))?;
    let v = tag[at + key.len() + 1..].trim_start_matches(['"', '\'']);
    v.split(['"', '\'', ' ', '>']).next()
}

fn entities(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(at) = rest.find('&') {
        out += &rest[..at];
        rest = &rest[at..];
        let end = rest.char_indices().take(12).find(|(_, c)| *c == ';').map(|(i, _)| i);
        let known = end.and_then(|end| {
            let name = &rest[1..end];
            let code = name.strip_prefix('#').and_then(|n| match n.strip_prefix(['x', 'X']) {
                Some(h) => u32::from_str_radix(h, 16).ok(),
                None => n.parse().ok(),
            });
            match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some('\u{a0}'),
                "laquo" => Some('«'),
                "raquo" => Some('»'),
                "mdash" => Some('—'),
                "ndash" => Some('–'),
                _ => char::from_u32(code?),
            }
        });
        match (known, end) {
            (Some(c), Some(end)) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_saved_as_a_workbook_opens() {
        let page = "<html><head><meta charset=windows-1251><style>td{a:b}</style></head><body><table border=1>\
            <tr><th>Товар</th><th colspan=\"2\">Цена</th></tr><tr><td rowspan=2>Мёд &amp; соты</td><td>1 250,50</td><td>007</td></tr>\
            <tr><td>3,5</td><td><table><tr><td>внутри</td></tr></table></td></tr></table><table><tr><td>Итого</td></tr></table>";
        let bytes = encoding(page);
        assert!(is(&bytes));
        let s = read(&bytes).unwrap().remove(0).body.sheet;
        let at = |a: &str| s.display(Pos::parse(a).unwrap());
        assert_eq!(["A1", "B1", "A2", "B2", "C2", "B3", "C3", "A5"].map(at), ["Товар", "Цена", "Мёд & соты", "1250.5", "007", "3.5", "внутри", "Итого"]);
        assert!(s.style(Pos::new(0, 0)).bold && !s.style(Pos::new(1, 0)).bold);
        assert!(read(b"<html><body>no tables</body></html>").is_err());
    }

    fn encoding(s: &str) -> Vec<u8> {
        Encoding::Cyrillic.encode(s).unwrap()
    }
}
