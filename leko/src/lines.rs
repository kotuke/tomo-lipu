//! Вставка и удаление строк и столбцов: как от неё сдвигаются адреса и как узнать, что вставили.
//!
//! Файл Excel или таблицу Google мы не переписываем целиком, поэтому мало знать новое содержимое: графики,
//! объединения и правила в них сдвигать надо вместе со строками. Для этого у каждой строки и столбца
//! есть номер, который не меняется. Сравнив номера здесь и в файле, видно, что появилось и что пропало.

use rune::rune_json::Value as Json;

use crate::formula::{COLS, Pos, ROWS, Range, sheet_prefix};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Rows,
    Cols,
}

impl Axis {
    pub fn count(self) -> usize {
        if self == Self::Rows { ROWS } else { COLS }
    }

    pub fn of(self, p: Pos) -> usize {
        if self == Self::Rows { p.row } else { p.col }
    }

    pub fn with(self, p: Pos, i: usize) -> Pos {
        if self == Self::Rows { Pos::new(i, p.col) } else { Pos::new(p.row, i) }
    }
}

impl Range {
    /// Сколько здесь строк или столбцов. `None`, если выделены все: столбец целиком это не строки.
    pub fn picked(self, axis: Axis) -> Option<usize> {
        Some(axis.of(self.hi) - axis.of(self.lo) + 1).filter(|n| *n < axis.count())
    }
}

/// Вставка или удаление `count` строк или столбцов, начиная с места `at`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Op {
    pub axis: Axis,
    pub at: usize,
    pub count: usize,
    pub insert: bool,
}

impl Op {
    /// Новое место строки или столбца. `None`, если их удалили.
    pub fn moved(self, i: usize) -> Option<usize> {
        match (self.insert, i < self.at) {
            (_, true) => Some(i),
            (true, false) => Some(i + self.count),
            (false, false) if i < self.at + self.count => None,
            (false, false) => Some(i - self.count),
        }
    }

    /// Новые границы диапазона. Вставка внутрь его растягивает, удаление части сжимает. `most` это
    /// последнее место на листе: столбец целиком остаётся целым.
    pub fn span(self, lo: usize, hi: usize, most: usize) -> Option<(usize, usize)> {
        if lo == 0 && hi >= most {
            return Some((lo, hi));
        }
        let (a, b) = if self.insert {
            (self.moved(lo)?, self.moved(hi)?.min(most))
        } else {
            let end = self.at + self.count;
            let a = if (self.at..end).contains(&lo) { self.at } else { self.moved(lo)? };
            let b = if (self.at..end).contains(&hi) { self.at.checked_sub(1)? } else { self.moved(hi)? };
            (a, b)
        };
        (a <= b && a <= most).then_some((a, b))
    }

    pub fn pos(self, p: Pos) -> Option<Pos> {
        Some(self.axis.with(p, self.moved(self.axis.of(p))?))
    }

    /// `most` это последняя строка и последний столбец листа.
    pub fn range(self, r: Range, most: Pos) -> Option<Range> {
        let (lo, hi) = self.span(self.axis.of(r.lo), self.axis.of(r.hi), self.axis.of(most))?;
        Some(Range { lo: self.axis.with(r.lo, lo), hi: self.axis.with(r.hi, hi) })
    }
}

/// Номера строк или столбцов: отрезки подряд идущих номеров. Последний тянется до конца листа и дальше.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lines(Vec<(u32, u32)>);

/// С этого числа начинаются номера вставленного: родных строк столько не бывает.
pub const FRESH: u32 = 1 << 24;
const REST: u32 = u32::MAX;

impl Default for Lines {
    fn default() -> Self {
        Self(vec![(0, REST)])
    }
}

impl Lines {
    pub fn insert(&mut self, at: usize, count: usize, fresh: u32) {
        let i = self.split(at);
        self.0.insert(i, (fresh, count as u32));
    }

    pub fn delete(&mut self, at: usize, count: usize) {
        let from = self.split(at);
        let to = self.split(at + count);
        self.0.drain(from..to);
    }

    /// Делит отрезки так, чтобы один из них начинался с места `at`, и отдаёт его номер в списке.
    fn split(&mut self, at: usize) -> usize {
        let mut left = at as u32;
        for i in 0..self.0.len() {
            let (id, len) = self.0[i];
            if left == 0 {
                return i;
            }
            if left < len {
                self.0[i].1 = left;
                self.0.insert(i + 1, (id + left, if len == REST { REST } else { len - left }));
                return i + 1;
            }
            left -= len;
        }
        self.0.len()
    }

    /// Наибольший выданный номер, не считая родных.
    pub fn last(&self) -> u32 {
        self.0.iter().filter(|(_, len)| *len != REST).map(|(id, len)| id + len).max().unwrap_or(0)
    }

    /// Сколько номеров от `id` подряд лежат здесь (`true`) или, наоборот, отсутствуют.
    fn run(&self, id: u32) -> (bool, u32) {
        // Родные номера кончаются там, где начинаются вставленные.
        let end = |(from, len): &(u32, u32)| if *len == REST { FRESH } else { from + len };
        if let Some(r) = self.0.iter().find(|r| r.0 <= id && id < end(r)) {
            return (true, if r.1 == REST { REST } else { end(r) - id });
        }
        let next = self.0.iter().map(|r| r.0).filter(|from| *from > id).min();
        (false, next.map_or(REST, |n| n - id))
    }

    /// Чем `now` отличается: шаги по порядку, каждый в местах, которые получились после предыдущих.
    pub fn ops(&self, now: &Self, axis: Axis) -> Vec<Op> {
        let mut out: Vec<Op> = Vec::new();
        let (mut a, mut b) = (self.0.clone().into_iter(), now.0.clone().into_iter());
        let (mut x, mut y) = (a.next(), b.next());
        let mut at = 0_usize;
        let shorten = |r: &mut Option<(u32, u32)>, n: u32, rest: &mut std::vec::IntoIter<(u32, u32)>| {
            if let Some((id, len)) = r {
                if *len != REST && n >= *len {
                    *r = rest.next();
                } else {
                    *r = Some((*id + n, if *len == REST { REST } else { *len - n }));
                }
            }
        };
        while let (Some((old, old_len)), Some((new, new_len))) = (x, y) {
            let (kept, same) = now.run(old);
            let (known, seen) = self.run(new);
            // Вставка раньше удаления: так диапазон, внутрь которого вставили, остаётся растянутым.
            if !known {
                let n = seen.min(new_len);
                out.push(Op { axis, at, count: n as usize, insert: true });
                shorten(&mut y, n, &mut b);
                at += n as usize;
            } else if !kept {
                let n = same.min(old_len);
                out.push(Op { axis, at, count: n as usize, insert: false });
                shorten(&mut x, n, &mut a);
            } else {
                // Порядок строк не меняется, поэтому общие номера идут рядом.
                let n = old_len.min(new_len).min(same).min(seen);
                if old != new || n == REST {
                    break;
                }
                shorten(&mut x, n, &mut a);
                shorten(&mut y, n, &mut b);
                at += n as usize;
            }
        }
        // Соседние вставки разных раз это одна вставка.
        out.dedup_by(|b, a| {
            let joined = a.insert && b.insert && a.at + a.count == b.at || !a.insert && !b.insert && a.at == b.at;
            if joined {
                a.count += b.count;
            }
            joined
        });
        out
    }

    pub fn save(&self) -> Json {
        self.0.iter().map(|(id, len)| Json::from(vec![Json::from(i64::from(*id)), Json::from(i64::from(*len))])).collect::<Vec<_>>().into()
    }

    pub fn load(v: &Json) -> Option<Self> {
        let number = |v: &Json| u32::try_from(v.as_u64()?).ok();
        let list = v.as_array()?.iter().map(|r| Some((number(r.as_array()?.first()?)?, number(r.as_array()?.get(1)?)?)));
        let list = list.collect::<Option<Vec<_>>>()?;
        // Последний отрезок бесконечный, остальные нет: на этом держится весь счёт.
        let good = list.last().is_some_and(|r| r.1 == REST) && list.iter().rev().skip(1).all(|(id, len)| *len > 0 && id.checked_add(*len).is_some_and(|e| e < REST));
        good.then_some(Self(list))
    }
}

/// Конец ссылки: столбец, строка или то и другое, с их знаками `$`.
#[derive(Clone, Copy)]
struct End {
    col: Option<(bool, usize)>,
    row: Option<(bool, usize)>,
}

fn end(s: &str) -> Option<(End, usize)> {
    let b = s.as_bytes();
    let mut i = 0;
    let sign = |i: &mut usize| {
        let on = b.get(*i) == Some(&b'$');
        *i += usize::from(on);
        on
    };
    let first = sign(&mut i);
    let letters = b[i..].iter().take_while(|c| c.is_ascii_alphabetic()).count();
    if letters > 3 {
        return None;
    }
    let col = (letters > 0).then(|| b[i..i + letters].iter().fold(0, |n, c| n * 26 + usize::from(c.to_ascii_uppercase() - b'A') + 1) - 1);
    i += letters;
    let second = if letters > 0 { sign(&mut i) } else { first };
    let digits = b[i..].iter().take_while(|c| c.is_ascii_digit()).count();
    let row = if digits > 0 { Some(s[i..i + digits].parse::<usize>().ok()?.checked_sub(1)?) } else { None };
    if row.is_none() && (letters == 0 || second) {
        return None;
    }
    i += digits;
    Some((End { col: col.map(|c| (first, c)), row: row.map(|r| (second, r)) }, i))
}

fn write(e: End) -> String {
    let sign = |on: bool| if on { "$" } else { "" };
    let mut out = String::new();
    if let Some((on, mut c)) = e.col {
        let mut name = String::new();
        loop {
            name.insert(0, char::from(b'A' + (c % 26) as u8));
            if c < 26 {
                break;
            }
            c = c / 26 - 1;
        }
        out = out + sign(on) + &name;
    }
    if let Some((on, r)) = e.row {
        out = out + sign(on) + &(r + 1).to_string();
    }
    out
}

/// Знаки, из которых складываются адреса и имена.
fn is_word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '$' | '_' | '.' | '\\')
}

/// Ссылка в начале текста и её длина: ячейка, диапазон, столбцы или строки целиком.
fn reference(s: &str) -> Option<(End, Option<End>, usize)> {
    let (a, mut len) = end(s)?;
    let mut b = None;
    if let Some(rest) = s[len..].strip_prefix(':')
        && let Some((e, n)) = end(rest)
        && (e.col.is_some(), e.row.is_some()) == (a.col.is_some(), a.row.is_some())
    {
        b = Some(e);
        len += 1 + n;
    }
    // Столбец или строка без пары это имя или число.
    let whole = a.col.is_some() && a.row.is_some() || b.is_some();
    let free = !s[len..].starts_with(|c: char| is_word(c) || matches!(c, '(' | '!' | '['));
    (whole && free).then_some((a, b, len))
}

/// Переписывает ссылки формулы после вставки или удаления на листе `sheet` (имя строчными буквами).
/// `here` говорит, что сама формула стоит на нём. `most` это последняя строка и последний столбец листа:
/// в Excel они дальше, чем у нас. Понимает и то, чего у нас нет: ссылки на столбцы и строки целиком,
/// таблицы и другие книги.
pub fn reline(src: &str, sheet: &str, here: bool, op: Op, most: Pos) -> String {
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    // Имя листа относится только к ссылке сразу за ним.
    let mut named: Option<bool> = None;
    while let Some(c) = rest.chars().next() {
        let ours = named.take();
        let skip = match c {
            '"' => rest[1..].find('"').map_or(rest.len(), |i| i + 2),
            '[' => {
                let mut deep = 0;
                let end = rest.char_indices().find_map(|(i, c)| {
                    deep += i32::from(c == '[') - i32::from(c == ']');
                    (deep == 0).then_some(i + 1)
                });
                let end = end.unwrap_or(rest.len());
                // `[1]Лист!A1` это лист другой книги.
                if let Some((_, len)) = sheet_prefix(&rest[end..]) {
                    named = Some(false);
                    end + len
                } else {
                    end
                }
            }
            _ if rest.starts_with("#REF!") => {
                5 + rest[5..].find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '$' | ':'))).unwrap_or(rest.len() - 5)
            }
            _ => match sheet_prefix(rest) {
                Some((name, len)) => {
                    named = Some(name.to_lowercase() == sheet);
                    len
                }
                None => 0,
            },
        };
        if skip > 0 {
            out += &rest[..skip];
            rest = &rest[skip..];
            continue;
        }
        if let Some((a, b, len)) = reference(rest) {
            if ours.unwrap_or(here) {
                match changed(a, b, op, most) {
                    Some((a, b)) => {
                        out += &write(a);
                        if let Some(b) = b {
                            out.push(':');
                            out += &write(b);
                        }
                    }
                    None => out += "#REF!",
                }
            } else {
                out += &rest[..len];
            }
            rest = &rest[len..];
            continue;
        }
        let len = rest.find(|c| !is_word(c)).unwrap_or(rest.len()).max(c.len_utf8());
        out += &rest[..len];
        rest = &rest[len..];
    }
    out
}

fn changed(a: End, b: Option<End>, op: Op, most: Pos) -> Option<(End, Option<End>)> {
    let part = |e: End| if op.axis == Axis::Rows { e.row } else { e.col };
    let with = |e: End, v: Option<(bool, usize)>| if op.axis == Axis::Rows { End { row: v, ..e } } else { End { col: v, ..e } };
    let most = op.axis.of(most);
    let Some((sign, first)) = part(a) else { return Some((a, b)) };
    let Some((last_sign, last)) = b.and_then(part) else {
        let to = op.moved(first).filter(|i| *i <= most)?;
        return Some((with(a, Some((sign, to))), None));
    };
    let (lo, hi) = op.span(first.min(last), first.max(last), most)?;
    let (x, y) = if first <= last { (lo, hi) } else { (hi, lo) };
    Some((with(a, Some((sign, x))), b.map(|b| with(b, Some((last_sign, y))))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(axis: Axis, at: usize, count: usize, insert: bool) -> Op {
        Op { axis, at, count, insert }
    }

    #[test]
    fn references_follow_the_rows_and_columns() {
        const EXCEL: Pos = Pos { row: 1_048_575, col: 16_383 };
        let down = op(Axis::Rows, 2, 1, true);
        let gone = op(Axis::Rows, 2, 2, false);
        let right = op(Axis::Cols, 1, 2, true);
        let cut = op(Axis::Cols, 1, 1, false);
        for (src, op, want) in [
            ("A2+A3+$A$3+A$10", down, "A2+A4+$A$4+A$11"),
            ("SUM(B1:B5)+SUM(B3:B5)+SUM(B1:B2)", down, "SUM(B1:B6)+SUM(B4:B6)+SUM(B1:B2)"),
            ("SUM(B:B)+SUM(2:4)+SUM(3:3)", down, "SUM(B:B)+SUM(2:5)+SUM(4:4)"),
            ("A3+A5+SUM(A1:A3)+SUM(A3:A4)+SUM(A4:A9)", gone, "#REF!+A3+SUM(A1:A2)+SUM(#REF!)+SUM(A3:A7)"),
            ("Q3+Мой!A3+'Мой'!A3:B4+Other!A3", down, "Q4+Мой!A4+'Мой'!A4:B5+Other!A3"),
            ("[1]Мой!A3+Table1[[#All],[A3]]+\"A3\"+LOG10(A3)+rate3", down, "[1]Мой!A3+Table1[[#All],[A3]]+\"A3\"+LOG10(A4)+rate3"),
            ("A1+B1+$C2+SUM(A1:C1)+SUM(A:B)", right, "A1+D1+$E2+SUM(A1:E1)+SUM(A:D)"),
            ("A1+B1+C1+SUM(A1:B1)+SUM(B1:B9)", cut, "A1+#REF!+B1+SUM(A1:A1)+SUM(#REF!)"),
            ("#REF!A3+Мой!#REF!", down, "#REF!A3+Мой!#REF!"),
            ("B5:B1", down, "B6:B1"),
        ] {
            assert_eq!(reline(src, "мой", true, op, EXCEL), want, "{src}");
        }
        assert_eq!(reline("A3+Мой!A3", "мой", false, down, EXCEL), "A3+Мой!A4");
        // Наш лист короче, и столбец целиком здесь записан до его конца.
        let ours = Pos::new(ROWS - 1, COLS - 1);
        assert_eq!(reline("SUM(B$1:B$10000)+A10000+SUM(A2:A10000)", "x", true, down, ours), "SUM(B$1:B$10000)+#REF!+SUM(A2:A10000)");
    }

    #[test]
    fn what_changed_is_known_from_the_numbers() {
        let mut a = Lines::default();
        let mut seed = 9_u32;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 8) as usize % n
        };
        let mut fresh = FRESH;
        // Содержимое строк при каждом шаге: по нему видно, верно ли восстановлены правки.
        let mut rows: Vec<u32> = (0..60).collect();
        for _ in 0..300 {
            let (mut b, mut now) = (a.clone(), rows.clone());
            for _ in 0..next(5) {
                let (at, n) = (next(40), 1 + next(4));
                if next(2) == 0 {
                    b.insert(at, n, fresh);
                    now.splice(at..at, fresh..fresh + n as u32);
                    fresh += n as u32;
                } else {
                    b.delete(at, n);
                    now.drain(at..at + n);
                    now.extend((0..n as u32).map(|i| 1_000_000 + fresh + i));
                }
            }
            let mut got = rows.clone();
            for o in a.ops(&b, Axis::Rows) {
                if o.insert {
                    got.splice(o.at..o.at, now[o.at..o.at + o.count].iter().copied());
                } else {
                    got.drain(o.at..o.at + o.count);
                }
            }
            assert_eq!(got[..35], now[..35]);
            assert_eq!(Lines::load(&b.save()), Some(b.clone()));
            // Обратный путь тоже находится: так работает отмена после сохранения.
            let back = b.ops(&a, Axis::Rows);
            assert_eq!(back.iter().map(|o| if o.insert { o.count as i64 } else { -(o.count as i64) }).sum::<i64>(), -a.ops(&b, Axis::Rows).iter().map(|o| if o.insert { o.count as i64 } else { -(o.count as i64) }).sum::<i64>());
            (a, rows) = (b, now);
            rows.truncate(60);
            while rows.len() < 60 {
                rows.push(2_000_000 + rows.len() as u32);
            }
        }
    }
}
