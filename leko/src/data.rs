//! Сортировка и быстрый фильтр по столбцу активной ячейки.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};

use rune::{El, ScrollSpec, Tx, col, text};
use shelf::{Notice, tr, ui};

use crate::formula::{COLS, Expr, Pos, ROWS, Range, Value, col_name, shift};
use crate::sheet::Sheet;
use crate::state::{Host, Sight};

impl Sheet {
    /// От одной ячейки идём до пустой строки или столбца, сверяясь со всей уже найденной
    /// областью: в самом столбце ключа бывают пропуски. Выделенный прямоугольник не расширяем.
    pub fn table(&self, selection: Range, column: usize) -> Range {
        let whole = selection.lo.row == 0 && selection.hi.row == ROWS - 1;
        if !(selection.is_single() || whole) || column >= COLS || selection.hi.row >= ROWS || selection.hi.col >= COLS {
            return selection;
        }
        let filled = |row, col| !self.input(Pos::new(row, col)).trim().is_empty();
        let row = |r: Range, i| (r.lo.col..=r.hi.col).any(|col| filled(i, col));
        let col = |r: Range, i| (r.lo.row..=r.hi.row).any(|row| filled(row, i));
        let mut r = selection;
        // Щелчок по букве столбца не должен отрывать имена от сумм в соседних столбцах.
        if whole {
            let Some(used) = self.filled_rows(r) else { return r };
            r = used;
        } else if !filled(r.lo.row, r.lo.col) {
            // Щелчок в пустом промежутке не должен склеивать соседние таблицы.
            let vertical = r.lo.row > 0 && row(r, r.lo.row - 1) || r.hi.row + 1 < ROWS && row(r, r.hi.row + 1);
            let horizontal = r.lo.col > 0 && col(r, r.lo.col - 1) || r.hi.col + 1 < COLS && col(r, r.hi.col + 1);
            if !vertical || !horizontal {
                return r;
            }
        }
        loop {
            let before = r;
            while r.lo.row > 0 && row(r, r.lo.row - 1) {
                r.lo.row -= 1;
            }
            while r.hi.row + 1 < ROWS && row(r, r.hi.row + 1) {
                r.hi.row += 1;
            }
            while r.lo.col > 0 && col(r, r.lo.col - 1) {
                r.lo.col -= 1;
            }
            while r.hi.col + 1 < COLS && col(r, r.hi.col + 1) {
                r.hi.col += 1;
            }
            if r == before {
                return r;
            }
        }
    }

    /// У листа нет признака шапки. Считаем ею закреплённую строку или текстовые
    /// заголовки, отличающиеся от данных оформлением или типом значений.
    fn header(&self, r: Range) -> bool {
        if r.lo.row < self.layout().frozen.0 {
            return true;
        }
        let mut distinct = false;
        for col in r.lo.col..=r.hi.col {
            let p = Pos::new(r.lo.row, col);
            if self.input(p).trim().is_empty() {
                continue;
            }
            if !matches!(self.value(p), Value::Text(_)) {
                return false;
            }
            let first = self.style(p);
            let next = self.style(Pos::new(p.row + 1, col));
            distinct |= first.bold && !next.bold || first.fill.is_some() && first.fill != next.fill;
            if !distinct {
                distinct = (p.row + 1..=r.hi.row)
                    .map(|row| self.value(Pos::new(row, col)))
                    .find(|v| !matches!(v, Value::Empty))
                    .is_some_and(|v| matches!(v, Value::Num(_) | Value::Bool(_)));
            }
        }
        distinct
    }

    /// Итог бывает без подписи. Ссылка на диапазон строк выше, в отличие от суммы
    /// по горизонтали в каждой строке, тоже выдаёт итоговую строку.
    fn total(&self, r: Range) -> bool {
        (r.lo.col..=r.hi.col).any(|col| {
            let p = Pos::new(r.hi.row, col);
            let input = self.input(p);
            let Some(src) = input.strip_prefix('=') else {
                return matches!(
                    input.trim().trim_end_matches(':').to_lowercase().as_str(),
                    "total" | "totals" | "grand total" | "subtotal" | "итог" | "итого" | "всего" | "общий итог"
                );
            };
            let Ok(expr) = Expr::parse(src) else { return false };
            let mut refs = Vec::new();
            expr.refs(&mut refs);
            refs.iter().any(|(sheet, area)| sheet.is_none() && area.lo.row < area.hi.row && area.hi.row + 1 == p.row && area.meets(r))
        })
    }

    /// Пустой хвост до десятитысячной строки не фильтруем, даже если там есть оформление.
    fn filled_rows(&self, r: Range) -> Option<Range> {
        let filled = |row| (r.lo.col..=r.hi.col).any(|col| !self.input(Pos::new(row, col)).trim().is_empty());
        // При открытии меню обычной таблицы достаточно заглянуть в две строки.
        if filled(r.lo.row) && filled(r.hi.row) {
            return Some(r);
        }
        let mut used = self.cells().filter(|(p, input, _)| r.contains(*p) && !input.trim().is_empty());
        let (first, ..) = used.next()?;
        let last = used.last().map_or(first, |c| c.0);
        Some(Range::new(Pos::new(first.row, r.lo.col), Pos::new(last.row, r.hi.col)))
    }

    /// Меню и обе команды работают с одними и теми же строками, в том числе после фильтра.
    fn data_rows(&self, r: Range, column: usize) -> Result<Range, String> {
        if r.hi.row >= ROWS || r.hi.col >= COLS || !(r.lo.col..=r.hi.col).contains(&column) {
            return Err(tr!("Select a column within the data range.").into());
        }
        let Some(mut r) = self.filled_rows(r) else { return Err(tr!("Select rows with data.").into()) };
        if r.lo.row < r.hi.row && self.header(r) {
            r.lo.row = (r.lo.row + 1).max(self.layout().frozen.0);
        }
        if r.lo.row > r.hi.row {
            return Err(tr!("Select rows with data.").into());
        }
        while self.total(r) {
            if r.lo.row == r.hi.row {
                return Err(tr!("Select rows with data.").into());
            }
            r.hi.row -= 1;
        }
        Ok(r)
    }

    /// Скрытые строки остаются на своих местах. Сортировка устойчивая, пустые ключи
    /// в обоих направлениях идут в конец. Даты, проценты и суммы хранятся как числа.
    pub fn sort_rows(&mut self, range: Range, column: usize, descending: bool) -> Result<(), String> {
        let r = self.data_rows(range, column)?;
        if self.layout().merges.iter().any(|m| m.meets(r)) {
            return Err(tr!("Unmerge the cells in the data rows first.").into());
        }
        let rows = || (r.lo.row..=r.hi.row).filter(|row| !self.layout().hidden.contains(row));
        let mut order: Vec<_> = rows()
            .map(|row| {
                let key = match self.value(Pos::new(row, column)) {
                    Value::Text(t) if t.trim().is_empty() => Value::Empty,
                    Value::Text(t) => Value::Text(t.to_lowercase().replace('ё', "е")),
                    v => v,
                };
                (row, key)
            })
            .collect();
        order.sort_by(|a, b| compare(&a.1, &b.1, descending));
        let mut to: Vec<_> = (0..=r.hi.row).collect();
        for ((from, _), dest) in order.into_iter().zip(rows()) {
            to[from] = dest;
        }
        // Переносим только существующие ячейки. Если на место заполненной ячейки
        // приезжает отсутствующая, в этом месте надо сбросить и ввод, и оформление.
        let mut moved = BTreeMap::new();
        for (p, input, style) in self.cells().filter(|(p, ..)| r.contains(*p) && to[p.row] != p.row) {
            moved.entry(p).or_default();
            let dest = Pos::new(to[p.row], p.col);
            let input = if input.starts_with('=') { shift(input, dest.row as isize - p.row as isize, 0) } else { input.to_owned() };
            moved.insert(dest, (input, style));
        }
        if !moved.is_empty() {
            self.paste(moved.into_iter().map(|(p, (input, style))| (p, input, Some(style))).collect());
        }
        Ok(())
    }

    /// Быстрый фильтр заменяет набор скрытых строк только внутри данных. Сравниваем
    /// то, что показано в меню, включая формат числа. Пустая строка означает пустые ячейки.
    pub fn filter_rows(&mut self, range: Range, column: usize, keep: &str) -> Result<(), String> {
        let r = self.data_rows(range, column)?;
        // Фильтр скрывает строку целиком: объединение по вертикали может выступать за выбор.
        if self.layout().merges.iter().any(|m| m.meets(r) || (m.lo.row != m.hi.row && m.lo.row <= r.hi.row && m.hi.row >= r.lo.row)) {
            return Err(tr!("Unmerge the cells in the data rows first.").into());
        }
        let rows = r.lo.row..=r.hi.row;
        let hidden: Vec<_> = rows.clone().filter(|row| self.display(Pos::new(*row, column)) != keep).collect();
        if hidden.len() == r.hi.row - r.lo.row + 1 {
            return Err(tr!("No rows match this value.").into());
        }
        self.lay(|l| {
            l.hidden.retain(|row| !rows.contains(row));
            l.hidden.extend(hidden);
        });
        Ok(())
    }
}

fn compare(a: &Value, b: &Value, descending: bool) -> Ordering {
    use Value::*;
    let rank = |v: &Value| match v {
        Num(_) => 0,
        Text(_) => 1,
        Bool(_) => 2,
        Err(_) => 3,
        Empty => 4,
    };
    let order = match (a, b) {
        (Empty, _) | (_, Empty) => return rank(a).cmp(&rank(b)),
        (Num(x), Num(y)) => x.total_cmp(y),
        (Text(x), Text(y)) => x.cmp(y),
        (Bool(x), Bool(y)) => x.cmp(y),
        _ => rank(a).cmp(&rank(b)),
    };
    if descending { order.reverse() } else { order }
}

fn apply<H: Host>(s: &mut H, tx: &mut Tx, f: impl FnOnce(&mut Sheet, Range, usize) -> Result<(), String>) {
    let mut d = s.desk();
    d.menu = None;
    d.commit(tx);
    let column = d.anchor.col;
    let range = d.sheet().table(d.selection(), column);
    if let Err(why) = f(d.sheet_mut(), range, column) {
        s.library_mut().notice = Some(Notice { title: tr!("Can’t sort or filter").into(), lines: vec![why] });
        return;
    }
    // Если прежняя ячейка исчезла, остаёмся на первом совпадении, а не на шапке или за таблицей.
    if d.anchor == d.head
        && d.sheet().layout().hidden.contains(&d.anchor.row)
        && let Ok(body) = d.sheet().data_rows(range, column)
        && let Some(row) = (body.lo.row..=body.hi.row).find(|i| !d.sheet().layout().hidden.contains(i))
    {
        let p = Pos::new(row, column);
        d.select(p, p, tx);
    } else {
        d.sync_field();
    }
}

fn choices(sheet: &Sheet, range: Range, column: usize) -> Vec<String> {
    let Ok(r) = sheet.data_rows(range, column) else { return Vec::new() };
    let mut seen = HashSet::new();
    (r.lo.row..=r.hi.row).map(|row| sheet.display(Pos::new(row, column))).filter(|v| seen.insert(v.clone())).collect()
}

pub fn menu<H: Host>(s: Sight) -> El {
    let column = s.anchor.col;
    let range = s.sheet().table(s.selection(), column);
    let caption = tr!("Column {}", col_name(column));
    let mut list = col().child(text(caption).font(ui::font(12.0, 500.0)).color(ui::muted()).px(9.0).py(5.0));
    for (label, descending) in [("Sort Ascending", false), ("Sort Descending", true)] {
        list = list.child(ui::menu_item(H::theme(), label, false, None, move |s: &mut H, tx| {
            apply(s, tx, |sheet, r, c| sheet.sort_rows(r, c, descending));
        }));
    }
    if !s.sheet().layout().hidden.is_empty() {
        // В файле хранится только видимость строк, поэтому сброс доступен и после открытия книги.
        list = list.child(ui::menu_line()).child(ui::menu_item(H::theme(), "Show All Rows", false, None, |s: &mut H, tx| {
            apply(s, tx, |sheet, _, _| {
                sheet.lay(|l| l.hidden.clear());
                Ok(())
            });
        }));
    }
    let values = choices(s.sheet(), range, column);
    if values.is_empty() {
        return list;
    }
    // Список не ограничивает число значений: строим только видимую часть.
    let height = 28.0 * values.len().min(6) as f32;
    let rows = col().key("filter-rows").w_full().growth(rune::GrowthSpec::default()).virtual_rows(
        values.len(),
        28.0,
        |_: &H, i| format!("item-filter-{i}").into(),
        move |_: &H, i| {
            let value = values[i].clone();
            let name = if value.is_empty() { "Blanks" } else { "Only" };
            let label = value.clone();
            let item = ui::menu_item(H::theme(), name, false, None, move |s: &mut H, tx| {
                apply(s, tx, |sheet, r, c| sheet.filter_rows(r, c, &value));
            });
            if label.is_empty() {
                return item;
            }
            // Текст из ячейки не переводим, даже когда он совпадает с командой меню.
            item.label(format!("{} {label}", tr!("Only")))
                .help(label.clone())
                .child(text(label).font(ui::font(13.0, 400.0)).grow(1.0).min_w(0.0).truncate())
        },
    );
    list.child(ui::menu_line()).child(col().key("filter-values").w_full().h(height).scroll(ScrollSpec::default()).child(rows))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::Format;
    use crate::sheet::Style;
    use crate::state::Book;
    use shelf::Body;

    fn at(s: &str) -> Pos {
        Pos::parse(s).unwrap()
    }

    fn r(s: &str) -> Range {
        let (a, b) = s.split_once(':').unwrap_or((s, s));
        Range::new(at(a), at(b))
    }

    fn sheet(cells: &[(&str, &str)]) -> Sheet {
        let mut s = Sheet::default();
        s.set_many(cells.iter().map(|(p, input)| (at(p), input.to_string())));
        s.forget_history();
        s
    }

    #[test]
    fn table_stops_at_blank_lines_not_missing_keys_or_styles() {
        let mut s = sheet(&[
            ("A2", "Name"),
            ("B2", "Score"),
            ("C2", "Team"),
            ("A3", "Ann"),
            ("C3", "Red"),
            ("A4", "Ben"),
            ("B4", "8"),
            ("C4", "Green"),
            ("E3", "Other"),
            ("A6", "Below"),
        ]);
        s.restyle(r("D3"), |st| st.bold = true);
        s.restyle(r("B88"), |st| st.italic = true);
        for start in ["A2", "B3", "B4", "B1:B10000"] {
            assert_eq!(s.table(r(start), 1), r("A2:C4"));
        }
        assert_eq!(s.table(r("A3:B4"), 1), r("A3:B4"));
        assert_eq!(s.table(r("D3"), 3), r("D3"));
        s.sort_rows(s.table(r("B1:B10000"), 1), 1, true).unwrap();
        assert_eq!(["A3", "B3", "C3", "A4", "B4", "E3"].map(|p| s.input(at(p))), ["Ben", "8", "Green", "Ann", "", "Other"]);
    }

    #[test]
    fn stable_sort_moves_rows_with_styles_and_relative_formulas_in_one_step() {
        let mut s = sheet(&[
            ("A1", "Name"),
            ("B1", "Price"),
            ("C1", "Amount"),
            ("E1", "3"),
            ("A2", "First"),
            ("B2", "$10"),
            ("C2", "=$B2*E$1"),
            ("D2", "Note"),
            ("A3", "Second"),
            ("B3", "2"),
            ("C3", "=$B3*E$1"),
            ("A4", "Third"),
            ("B4", "=1+1"),
            ("C4", "=$B4*E$1"),
            ("A5", "Итого"),
            ("C5", "=SUM(C2:C4)"),
            ("E2", "=C2"),
        ]);
        s.restyle(r("B2"), |st| (st.italic, st.format) = (true, Format::General));
        s.restyle(r("D3"), |st| st.fill = Some(0xABCDEF));
        let before = s.depth();
        s.sort_rows(r("A1:D5"), 1, false).unwrap();
        assert_eq!(s.depth(), before + 1);
        assert_eq!(["A1", "A2", "A3", "A4", "A5"].map(|p| s.input(at(p))), ["Name", "Second", "Third", "First", "Итого"]);
        assert_eq!(["B3", "C4", "D2", "D4", "C5"].map(|p| s.input(at(p))), ["=1+1", "=$B4*E$1", "", "Note", "=SUM(C2:C4)"]);
        assert_eq!(s.style(at("B4")), Style { italic: true, ..Style::default() });
        assert_eq!(s.style(at("D2")).fill, Some(0xABCDEF));
        assert_eq!(s.style(at("D3")), Style::default());
        assert_eq!(["C4", "C5", "E2"].map(|p| s.display(at(p))), ["30", "42", "6"]);
        s.sort_rows(r("A1:D5"), 1, false).unwrap();
        assert_eq!(s.depth(), before + 1, "уже отсортировано");
        assert!(s.undo());
        assert_eq!(["A2", "B2", "D2"].map(|p| s.input(at(p))), ["First", "$10", "Note"]);
        assert_eq!(s.style(at("D3")).fill, Some(0xABCDEF));
        assert!(s.redo());
        assert_eq!(s.display(at("E2")), "6");
    }

    #[test]
    fn dates_sort_as_numbers_hidden_rows_stay_put_and_blanks_go_last() {
        let mut s = sheet(&[
            ("A1", "2026-12-01"),
            ("B1", "Old"),
            ("A2", "2020-01-01"),
            ("B2", "Hidden"),
            ("A3", "=\"\""),
            ("B3", "Missing"),
            ("A4", "2027-04-01"),
            ("B4", "New"),
        ]);
        s.lay(|l| {
            l.hidden.insert(1);
        });
        for (descending, want) in [(true, ["New", "Hidden", "Old", "Missing"]), (false, ["Old", "Hidden", "New", "Missing"])] {
            s.sort_rows(r("A1:B4"), 0, descending).unwrap();
            assert_eq!(["B1", "B2", "B3", "B4"].map(|p| s.input(at(p))), want);
            assert_eq!(s.input(at("A2")), "2020-01-01");
            assert_eq!(s.input(at("A4")), "=\"\"");
            assert!(s.layout().hidden.contains(&1));
        }
    }

    #[test]
    fn filter_shows_distinct_display_values_including_blanks_and_can_change_after_reload() {
        let mut s = sheet(&[
            ("A1", "Item"),
            ("B1", "Share"),
            ("A2", "a"),
            ("B2", "50%"),
            ("A3", "b"),
            ("B3", "25%"),
            ("A4", "c"),
            ("A5", "d"),
            ("B5", "50%"),
            ("B6", "=SUM(B2:B5)"),
        ]);
        s.lay(|l| {
            l.hidden.insert(40);
        });
        let area = s.table(r("B2"), 1);
        let before = s.depth();
        assert_eq!(choices(&s, area, 1), ["50%", "25%", ""]);
        s.filter_rows(area, 1, "25%").unwrap();
        assert_eq!(s.layout().hidden, [1, 3, 4, 40].into());
        assert_eq!(s.depth(), before + 1);
        assert!(s.undo());
        assert_eq!(s.layout().hidden, [40].into());
        assert!(s.redo());
        let mut s = Book::load(&Book::new(s).save()).unwrap().sheet;
        assert_eq!(s.layout().hidden, [1, 3, 4, 40].into());
        assert_eq!(choices(&s, area, 1), ["50%", "25%", ""]);
        s.filter_rows(area, 1, "").unwrap();
        assert_eq!(s.layout().hidden, [1, 2, 4, 40].into());
        s.lay(|l| l.hidden.clear());
        assert!(s.layout().hidden.is_empty());
        assert!(s.undo());
        assert_eq!(s.layout().hidden, [1, 2, 4, 40].into());
    }

    #[test]
    fn text_header_and_totals_stay_visible_and_in_place() {
        let mut s = sheet(&[("A1", "Имя"), ("A2", "Яна"), ("A3", "ёж"), ("A4", "Анна"), ("A5", "ВСЕГО:")]);
        s.restyle(r("A1"), |st| st.bold = true);
        s.sort_rows(r("A1:A5"), 0, false).unwrap();
        assert_eq!(["A1", "A2", "A3", "A4", "A5"].map(|p| s.input(at(p))), ["Имя", "Анна", "ёж", "Яна", "ВСЕГО:"]);
        s.restyle(r("A1"), |st| st.bold = false);
        s.lay(|l| l.frozen.0 = 1);
        s.filter_rows(r("A1:A5"), 0, "ёж").unwrap();
        assert_eq!(s.layout().hidden, [1, 3].into());
    }

    #[test]
    fn invalid_operations_leave_cells_layout_and_history_untouched() {
        let mut s = sheet(&[("A1", "2"), ("A2", "1"), ("B2", "Merged")]);
        let area = r("A1:B2");
        assert!(s.sort_rows(area, 2, false).is_err());
        assert!(s.filter_rows(area, 0, "not there").is_err());
        assert!(s.sort_rows(r("D1:D8"), 3, false).is_err());
        assert_eq!(s.depth(), 0);
        s.lay(|l| l.merge(r("B2:C2")));
        let revision = s.revision();
        assert!(s.sort_rows(area, 0, false).is_err());
        assert!(s.filter_rows(area, 0, "2").is_err());
        assert_eq!(s.revision(), revision);
        assert!(s.layout().hidden.is_empty());
        assert_eq!(["A1", "A2", "B2"].map(|p| s.input(at(p))), ["2", "1", "Merged"]);
    }
}
