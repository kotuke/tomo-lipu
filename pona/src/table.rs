//! Таблица посреди текста: где лежат её ячейки и как их менять, не ломая остальной Markdown.
//!
//! В режиме правки исходные строки таблицы спрятаны, а на их месте стоит настоящая сетка. Поэтому
//! соседний текст нельзя пускать к таблице вплотную: приставленная строка стала бы её частью, а
//! скрытый текст пользователь не видит. За этим следит [`guard`].

use std::ops::Range;

use rune::TextEdit;

use crate::scan::{Look, Scan};

/// Больше ячеек сетка рисовала бы слишком долго: такая таблица остаётся исходным текстом.
const MOST: usize = 3000;
/// Шире этого столбцы в исходном тексте не выравниваем: строки стали бы нечитаемыми.
const WIDEST: usize = 40;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Side {
    #[default]
    None,
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Table {
    /// Вся таблица без последнего переноса.
    pub range: Range<usize>,
    pub sides: Vec<Side>,
    /// Ячейки вместе с пробелами вокруг, строка за строкой. Первая строка — заголовки. У ячейки,
    /// которой в исходном тексте нет, место пустое.
    pub rows: Vec<Vec<Range<usize>>>,
}

/// Что сделать со строкой или столбцом.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    AddRow(usize),
    AddColumn(usize),
    DropRow(usize),
    DropColumn(usize),
    Drop,
}

impl Table {
    /// Можно ли показать таблицу сеткой, ничего не спрятав.
    pub fn is_shown(&self, src: &str) -> bool {
        let cells: usize = self.rows.iter().map(Vec::len).sum();
        let whole = |row: &Vec<Range<usize>>| {
            let Some(last) = row.last() else { return false };
            let end = src[last.end..].find('\n').map_or(src.len(), |i| last.end + i);
            // Лишние ячейки в сетку не попадают, и пользователь о них не узнал бы.
            src[last.end..end].trim().trim_start_matches('|').trim().is_empty()
        };
        cells <= MOST && self.rows.iter().all(whole)
    }

    /// Что спрятать, чтобы на месте таблицы осталась одна сетка: вместе с переносом перед ней.
    pub fn hidden(&self) -> Range<usize> {
        self.range.start.saturating_sub(1)..self.range.end
    }

    pub fn columns(&self) -> usize {
        self.sides.len()
    }

    pub fn raw<'a>(&self, src: &'a str, row: usize, column: usize) -> &'a str {
        self.rows.get(row).and_then(|r| r.get(column)).map_or("", |r| src[r.clone()].trim())
    }

    /// Записывает ячейку. Остальной текст таблицы не меняется, если место для неё есть.
    pub fn put(&self, e: &mut TextEdit, row: usize, column: usize, raw: &str) {
        let Some(at) = self.rows.get(row).and_then(|r| r.get(column)).cloned() else { return };
        if at.is_empty() {
            let mut cells = self.cells(&e.text);
            cells[row][column] = raw.into();
            return replace(e, self.range.clone(), &print(&cells, &self.sides));
        }
        let old = &e.text[at.clone()];
        // Пробелы вокруг оставляем, как было, но слипнуться с чертой текст не должен.
        let text = if old.trim().is_empty() {
            format!(" {raw} ")
        } else {
            let head = &old[..old.len() - old.trim_start().len()];
            let tail = &old[old.trim_end().len()..];
            format!("{head}{raw}{tail}")
        };
        if text != old {
            replace(e, at, &text);
        }
    }

    fn cells(&self, src: &str) -> Vec<Vec<String>> {
        (0..self.rows.len()).map(|r| (0..self.columns()).map(|c| self.raw(src, r, c).to_owned()).collect()).collect()
    }

    /// Добавляет или убирает строку либо столбец. Без последней строки или столбца уходит и таблица.
    pub fn change(&self, e: &mut TextEdit, change: Change) {
        let mut cells = self.cells(&e.text);
        let mut sides = self.sides.clone();
        match change {
            Change::AddRow(at) => cells.insert(at.clamp(1, cells.len()), vec![String::new(); sides.len()]),
            Change::AddColumn(at) => {
                let at = at.min(sides.len());
                sides.insert(at, Side::None);
                cells.iter_mut().for_each(|r| r.insert(at, String::new()));
            }
            Change::DropRow(at) if at < cells.len() => {
                cells.remove(at);
            }
            Change::DropColumn(at) if at < sides.len() => {
                sides.remove(at);
                cells.iter_mut().for_each(|r| {
                    r.remove(at);
                });
            }
            Change::Drop => cells.clear(),
            _ => return,
        }
        let text = if cells.is_empty() || sides.is_empty() { String::new() } else { print(&cells, &sides) };
        replace(e, self.range.clone(), &text);
    }
}

/// Меняет кусок одним шагом отмены и оставляет курсор там, где он был.
fn replace(e: &mut TextEdit, r: Range<usize>, with: &str) {
    e.finish_composition();
    let (a, b) = e.range();
    let moved = |p: usize| if p >= r.end { p - r.len() + with.len() } else { p.min(r.start) };
    let (a, b) = (moved(a), moved(b));
    e.undo_group(|e| {
        e.set_selection(r.start, r.end);
        e.insert(with);
    });
    e.set_selection(a, b);
}

/// Исходный текст таблицы с выровненными чертами.
fn print(cells: &[Vec<String>], sides: &[Side]) -> String {
    let width = |c: usize| cells.iter().map(|r| r[c].chars().count()).max().unwrap_or(0).clamp(3, WIDEST);
    let widths: Vec<usize> = (0..sides.len()).map(width).collect();
    let line = |r: &Vec<String>| {
        let cells = r.iter().zip(&widths).map(|(t, w)| format!("{t}{}", " ".repeat(w.saturating_sub(t.chars().count()))));
        format!("| {} |", cells.collect::<Vec<_>>().join(" | "))
    };
    let rule = sides.iter().zip(&widths).map(|(s, w)| match s {
        Side::None => "-".repeat(*w),
        Side::Left => format!(":{}", "-".repeat(w - 1)),
        Side::Center => format!(":{}:", "-".repeat(w - 2)),
        Side::Right => format!("{}:", "-".repeat(w - 1)),
    });
    let mut out = vec![line(&cells[0]), format!("| {} |", rule.collect::<Vec<_>>().join(" | "))];
    out.extend(cells[1..].iter().map(line));
    out.join("\n")
}

/// Как ячейка выглядит в поле правки: черта и перенос строки без своей записи.
pub fn typed(raw: &str) -> String {
    raw.replace("\\|", "|").replace("<br/>", "<br>").replace("<br />", "<br>").replace("<br>", "\n")
}

/// Обратно в исходный текст.
pub fn untyped(text: &str) -> String {
    text.trim().replace('|', "\\|").replace('\n', "<br>")
}

/// Готовый вид ячейки: текст без знаков разметки и оформление его кусков.
pub fn shown(raw: &str) -> (String, Vec<(Range<usize>, Look)>) {
    let src = typed(raw);
    let scan = Scan::new(&src);
    let mut parts: Vec<_> = scan.veils.iter().flat_map(|v| v.parts.iter().cloned()).collect();
    parts.sort_by_key(|(r, _)| (r.start, r.end));
    let mut out = String::with_capacity(src.len());
    let mut at = 0;
    // Сдвиги: до какого байта исходного текста и где он оказался в готовом.
    let mut steps = vec![(0, 0)];
    for (r, with) in parts.into_iter().filter(|(r, _)| r.start < r.end) {
        if r.start < at {
            continue;
        }
        out += &src[at..r.start];
        steps.push((r.start, out.len()));
        out += with;
        at = r.end;
        steps.push((at, out.len()));
    }
    out += &src[at..];
    let place = |p: usize| {
        let i = steps.partition_point(|(from, _)| *from <= p) - 1;
        let (from, to) = steps[i];
        let next = steps.get(i + 1).map_or(out.len(), |s| s.1);
        (to + p - from).min(next)
    };
    let looks = scan.looks.iter().map(|(r, l)| (place(r.start)..place(r.end), *l)).filter(|(r, _)| r.start < r.end);
    let looks = looks.filter(|(_, l)| !matches!(l, Look::Marker)).collect();
    (out, looks)
}

// --- Соседний текст ---------------------------------------------------------------------------------

/// Клавиша, которая сейчас изменит текст рядом с таблицей.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    Insert,
    Back,
    Forward,
}

/// Готовит место под нажатую клавишу. `true` значит, что клавиша сломала бы таблицу и пропускать
/// её нельзя.
pub fn guard(e: &mut TextEdit, scan: &Scan, press: Press) -> bool {
    let tables = shown_tables(scan, &e.text);
    let (mut a, mut b) = e.range();
    // Скрытые строки курсору не видны: он стоит на краю видимого текста, туда его и переносим.
    let out = |p: usize| match tables.iter().find(|t| t.range.start > 0 && t.hidden().start < p && p <= t.range.end) {
        Some(t) => t.hidden().start,
        None => p,
    };
    if a == b && out(a) != a {
        a = out(a);
        b = a;
        e.set_selection(a, a);
    }
    let near = |t: &&Table| t.range.start <= b + 3 && a <= t.range.end + 3;
    if !tables.iter().any(|t| near(&t)) {
        return false;
    }
    let left = |a: usize, b: usize| tables.iter().filter(|t| !(a <= t.range.start && t.range.end <= b)).map(|t| texts(t, &e.text)).collect::<Vec<_>>();
    let keeps = |after: &str, want: &Vec<Vec<Vec<String>>>| {
        let scan = Scan::new(after);
        let now: Vec<_> = shown_tables(&scan, after).into_iter().map(|t| texts(t, after)).collect();
        now == *want
    };
    let cut = |r: Range<usize>, with: &str| format!("{}{with}{}", &e.text[..r.start], &e.text[r.end..]);
    let step = |r: Range<usize>| !keeps(&cut(r.clone(), ""), &left(r.start, r.end));
    match press {
        Press::Back if a == b => {
            let from = e.text[..a].char_indices().next_back().map_or(a, |(i, _)| i);
            a > 0 && step(from..a)
        }
        Press::Forward if a == b => {
            let to = e.text[a..].chars().next().map_or(a, |c| a + c.len_utf8());
            to > a && step(a..to)
        }
        Press::Back | Press::Forward => step(a..b),
        Press::Insert => {
            let want = left(a, b);
            // Пустая строка до или после набранного отделяет его от таблицы.
            let pads = [("", ""), ("\n", ""), ("", "\n"), ("", "\n\n"), ("\n", "\n")];
            let Some((before, after)) = pads.into_iter().find(|(x, y)| keeps(&cut(a..b, &format!("{x}x{y}")), &want)) else {
                return true;
            };
            if !before.is_empty() || !after.is_empty() {
                e.undo_group(|e| {
                    e.insert(&format!("{before}{after}"));
                });
                e.set_caret(a + before.len());
            }
            false
        }
    }
}

pub fn shown_tables<'a>(scan: &'a Scan, src: &str) -> Vec<&'a Table> {
    scan.tables.iter().filter(|t| t.is_shown(src)).collect()
}

fn texts(t: &Table, src: &str) -> Vec<Vec<String>> {
    t.cells(src)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = "x\n\n| a | **b** |\n|:--|--:|\n| c \\| d |  |\n| e\n\nend";

    fn edit(src: &str) -> TextEdit {
        TextEdit::new(src)
    }

    fn table(src: &str) -> Table {
        Scan::new(src).tables.remove(0)
    }

    #[test]
    fn cells_are_found_where_they_lie() {
        let t = table(SRC);
        assert_eq!((t.sides.as_slice(), t.rows.len()), ([Side::Left, Side::Right].as_slice(), 3));
        assert_eq!((t.raw(SRC, 0, 1), t.raw(SRC, 1, 0), t.raw(SRC, 1, 1), t.raw(SRC, 2, 1)), ("**b**", "c \\| d", "", ""));
        assert!(t.is_shown(SRC));
        assert_eq!(&SRC[t.range.clone()], "| a | **b** |\n|:--|--:|\n| c \\| d |  |\n| e");
        for raw in ["| a |\n|-|\n| 1 | 2 |", "> | a |\n> |-|", "- | a |\n  |-|\n"] {
            let scan = Scan::new(raw);
            assert!(shown_tables(&scan, raw).is_empty(), "{raw}");
        }
    }

    #[test]
    fn a_cell_changes_alone() {
        let mut e = edit(SRC);
        e.set_caret(e.text.len());
        let t = table(SRC);
        t.put(&mut e, 0, 0, "Имя");
        assert_eq!(e.text, SRC.replace("| a |", "| Имя |"));
        assert_eq!(e.range().0, e.text.len());
        table(&e.text).put(&mut e, 1, 1, &untyped("1|2\nдве"));
        assert!(e.text.contains("| c \\| d | 1\\|2<br>две |"));
        table(&e.text).put(&mut e, 2, 1, "новая");
        assert_eq!(table(&e.text).raw(&e.text, 2, 1), "новая", "места не было, и таблица переписана");
        assert_eq!(typed(table(&e.text).raw(&e.text, 1, 1)), "1|2\nдве");
        for _ in 0..3 {
            e.undo();
        }
        assert_eq!(e.text, SRC);
    }

    #[test]
    fn rows_and_columns_come_and_go() {
        let src = "| a | b |\n|:-:|---|\n| 1 | 2 |";
        let go = |change: Change| {
            let mut e = edit(src);
            table(src).change(&mut e, change);
            e.text.clone()
        };
        assert_eq!(go(Change::AddRow(2)), "| a   | b   |\n| :-: | --- |\n| 1   | 2   |\n|     |     |");
        assert_eq!(go(Change::AddColumn(1)), "| a   |     | b   |\n| :-: | --- | --- |\n| 1   |     | 2   |");
        assert_eq!(go(Change::DropColumn(0)), "| b   |\n| --- |\n| 2   |");
        assert_eq!(go(Change::DropRow(0)), "| 1   | 2   |\n| :-: | --- |");
        let mut e = edit("| a |\n|---|");
        table(&e.text).change(&mut e, Change::DropRow(0));
        assert_eq!(e.text, "");
    }

    #[test]
    fn a_cell_shows_without_signs() {
        let (text, looks) = shown("**Итог** `x` [ссылка](https://a.b)<br>и \\|");
        assert_eq!(text, "Итог x ссылка\nи |");
        let of = |l: Look| looks.iter().find(|(_, k)| *k == l).map(|(r, _)| &text[r.clone()]);
        assert_eq!((of(Look::Bold), of(Look::Code), of(Look::Link)), (Some("Итог"), Some("x"), Some("ссылка")));
    }

    /// `^` отмечает курсор.
    fn press(src: &str, press: Press) -> Option<String> {
        let at = src.find('^').unwrap();
        let mut e = edit(&src.replace('^', ""));
        e.set_caret(at);
        let scan = Scan::new(&e.text);
        if guard(&mut e, &scan, press) {
            return None;
        }
        let at = e.range().0;
        Some(format!("{}^{}", &e.text[..at], &e.text[at..]))
    }

    #[test]
    fn text_nearby_does_not_become_a_part_of_the_table() {
        const T: &str = "| a |\n|---|\n| 1 |";
        let go = |s: &str, p: Press| press(&s.replace('T', T), p).map(|s| s.replace(T, "T"));
        assert_eq!(go("x\n^\nT\n\nend", Press::Insert).unwrap(), "x\n^\n\nT\n\nend");
        assert_eq!(go("x\n\nT\n^\nend", Press::Insert).unwrap(), "x\n\nT\n\n^\nend");
        assert_eq!(go("x\n\nT\n^", Press::Insert).unwrap(), "x\n\nT\n\n^");
        assert_eq!(go("x^\n\nT\n\nend", Press::Insert).unwrap(), "x^\n\nT\n\nend");
        assert_eq!(go("^T\n\nend", Press::Insert).unwrap(), "^\n\nT\n\nend");
        assert_eq!(go("x\n\nT^\n\nend", Press::Insert).unwrap(), "x\n^\n\nT\n\nend", "курсор стоял в скрытом тексте");
        assert_eq!(go("x\n\nT\n\n^end", Press::Back), None);
        assert_eq!(go("x\n\nT\n^\nend", Press::Back), None);
        assert_eq!(go("x^\n\nT\n\nend", Press::Forward), None);
        assert_eq!(go("x\n\nT\n\ne^nd", Press::Back).unwrap(), "x\n\nT\n\ne^nd");
        assert_eq!(go("далеко^\n\n\n\n\nT", Press::Back).unwrap(), "далеко^\n\n\n\n\nT");
    }

    #[test]
    fn a_selected_table_can_still_be_deleted() {
        let mut e = edit(SRC);
        e.set_selection(0, SRC.len() - 3);
        let scan = Scan::new(SRC);
        assert!(!guard(&mut e, &scan, Press::Back));
        assert!(!guard(&mut e, &scan, Press::Insert));
        assert_eq!(e.text, SRC);
    }
}
