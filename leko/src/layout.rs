//! Вид листа помимо ячеек: объединения, высота строк, скрытые и закреплённые строки.

use std::collections::{BTreeMap, BTreeSet};

use crate::formula::{COLS, Pos, ROWS, Range};
use crate::lines::{Axis, Op};

/// Высота строки, которую никто не менял.
pub const ROW: f32 = 26.0;
/// Ниже строку мышью не сделать: за край потом не взяться.
pub const MIN_ROW: f32 = 8.0;
pub const MAX_ROW: f32 = 600.0;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub merges: Vec<Range>,
    /// Высота строк, заданная вручную. Остальные подстраиваются под перенос текста.
    pub heights: BTreeMap<usize, f32>,
    pub hidden: BTreeSet<usize>,
    /// Сколько строк сверху и столбцов слева не уезжают при прокрутке.
    pub frozen: (usize, usize),
}

impl Range {
    pub fn crosses(self, (r, c): (usize, usize)) -> bool {
        self.lo.row < r && self.hi.row >= r || self.lo.col < c && self.hi.col >= c
    }
}

impl Layout {
    /// Объединение, в которое входит ячейка.
    pub fn merge_at(&self, p: Pos) -> Option<Range> {
        self.merges.iter().find(|m| m.contains(p)).copied()
    }

    /// Ячейка, которая показана в этом месте: у объединения это левая верхняя.
    pub fn home(&self, p: Pos) -> Pos {
        self.merge_at(p).map_or(p, |m| m.lo)
    }

    /// Закрыта ли ячейка объединением.
    pub fn is_covered(&self, p: Pos) -> bool {
        self.home(p) != p
    }

    /// Диапазон, который не режет объединения.
    pub fn cover(&self, mut r: Range) -> Range {
        loop {
            let whole = self.merges.iter().filter(|m| m.meets(r)).fold(r, |r, m| r.join(*m));
            if whole == r {
                return r;
            }
            r = whole;
        }
    }

    pub fn merge(&mut self, r: Range) {
        self.merges.retain(|m| !m.meets(r));
        if !r.is_single() {
            self.merges.push(r);
            self.merges.sort_by_key(|m| m.lo);
        }
    }

    pub fn unmerge(&mut self, r: Range) {
        self.merges.retain(|m| !m.meets(r));
    }

    pub fn resize(&mut self, row: usize, height: Option<f32>) {
        match height {
            Some(h) => self.heights.insert(row, h.clamp(MIN_ROW, MAX_ROW).round()),
            None => self.heights.remove(&row),
        };
    }

    /// Сдвигается вместе со вставленными и удалёнными строками и столбцами.
    pub fn apply(&mut self, op: Op) {
        let most = Pos::new(ROWS - 1, COLS - 1);
        self.merges = self.merges.iter().filter_map(|m| op.range(*m, most)).filter(|m| !m.is_single()).collect();
        let frozen = if op.axis == Axis::Rows { &mut self.frozen.0 } else { &mut self.frozen.1 };
        *frozen = match op.insert {
            true if op.at < *frozen => *frozen + op.count,
            true => *frozen,
            false => *frozen - (op.at + op.count).min(*frozen).saturating_sub(op.at),
        };
        *frozen = (*frozen).min(op.axis.of(most));
        if op.axis == Axis::Rows {
            let to = |r: usize| op.moved(r).filter(|r| *r < ROWS);
            self.heights = self.heights.iter().filter_map(|(r, h)| Some((to(*r)?, *h))).collect();
            self.hidden = self.hidden.iter().filter_map(|r| to(*r)).collect();
        }
    }
}

/// Где на листе лежат строки и столбцы, в точках.
pub struct Geo {
    /// Верхний край каждой строки и нижний край последней.
    tops: Vec<f32>,
    lefts: Vec<f32>,
    /// Строки, которые видны.
    pub shown: Vec<u32>,
    /// Меняется вместе с раскладкой.
    pub mark: u64,
}

impl Geo {
    pub fn new(mark: u64, widths: &[f32; COLS], layout: &Layout, auto: &BTreeMap<usize, f32>) -> Self {
        let mut tops = Vec::with_capacity(ROWS + 1);
        let mut shown = Vec::with_capacity(ROWS);
        let mut y = 0.0;
        for r in 0..ROWS {
            tops.push(y);
            if !layout.hidden.contains(&r) {
                shown.push(r as u32);
                y += layout.heights.get(&r).or_else(|| auto.get(&r)).copied().unwrap_or(ROW);
            }
        }
        tops.push(y);
        let mut lefts = vec![0.0];
        for w in widths {
            lefts.push(lefts[lefts.len() - 1] + w);
        }
        Self { tops, lefts, shown, mark }
    }

    pub fn row_y(&self, row: usize) -> f32 {
        self.tops[row]
    }

    pub fn row_h(&self, row: usize) -> f32 {
        self.tops[row + 1] - self.tops[row]
    }

    /// Строка на высоте `y`. Скрытая сюда не попадает.
    pub fn row_at(&self, y: f32) -> usize {
        let i = self.shown.partition_point(|r| self.tops[*r as usize] <= y.max(0.0));
        self.shown.get(i.max(1) - 1).map_or(0, |r| *r as usize)
    }

    pub fn col_x(&self, col: usize) -> f32 {
        self.lefts[col]
    }

    pub fn col_at(&self, x: f32) -> usize {
        self.lefts[1..].partition_point(|right| *right <= x).min(COLS - 1)
    }

    /// Размер диапазона вместе с крайними ячейками.
    pub fn size(&self, r: Range) -> (f32, f32) {
        (self.lefts[r.hi.col + 1] - self.lefts[r.lo.col], self.tops[r.hi.row + 1] - self.tops[r.lo.row])
    }

    /// Сколько видимых строк раньше этой.
    pub fn before(&self, row: usize) -> usize {
        self.shown.partition_point(|r| (*r as usize) < row)
    }

    /// Ближайшая видимая строка в сторону `down`, начиная с самой `row`.
    pub fn visible(&self, row: usize, down: bool) -> usize {
        let i = self.before(row);
        let near = |i: usize| self.shown.get(i).map(|r| *r as usize);
        let (next, prev) = (near(i), i.checked_sub(1).and_then(near));
        match (next, prev) {
            (Some(n), _) if n == row => n,
            (n, p) => if down { n.or(p) } else { p.or(n) }.unwrap_or(row),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(s: &str) -> Range {
        let (a, b) = s.split_once(':').unwrap_or((s, s));
        Range::new(Pos::parse(a).unwrap(), Pos::parse(b).unwrap())
    }

    #[test]
    fn layout_moves_with_the_rows() {
        let mut l = Layout { merges: vec![r("A1:C1"), r("B4:B5")], frozen: (2, 1), ..Layout::default() };
        l.heights.insert(3, 40.0);
        l.hidden.insert(6);
        l.apply(Op { axis: Axis::Rows, at: 1, count: 2, insert: true });
        assert_eq!((l.merges.clone(), l.frozen), (vec![r("A1:C1"), r("B6:B7")], (4, 1)));
        assert!(l.heights[&5] == 40.0 && l.hidden.contains(&8));
        l.apply(Op { axis: Axis::Rows, at: 1, count: 5, insert: false });
        assert_eq!((l.merges.clone(), l.frozen), (vec![r("A1:C1")], (1, 1)), "от объединения осталась одна ячейка");
        l.apply(Op { axis: Axis::Cols, at: 0, count: 1, insert: false });
        assert_eq!((l.merges, l.frozen), (vec![r("A1:B1")], (1, 0)));
    }

    #[test]
    fn a_range_never_cuts_a_merge() {
        let mut l = Layout::default();
        l.merge(r("B2:C3"));
        l.merge(r("C5:D6"));
        assert_eq!(l.cover(r("C3:C5")), r("B2:D6"));
        assert_eq!((l.home(Pos::parse("C3").unwrap()).to_string(), l.cover(r("A1"))), ("B2".into(), r("A1")));
        l.merge(r("A1:B2"));
        assert_eq!(l.merges, [r("A1:B2"), r("C5:D6")]);
    }

    #[test]
    fn hidden_rows_take_no_room() {
        let mut l = Layout::default();
        l.hidden.extend([1, 2]);
        l.resize(3, Some(50.0));
        let g = Geo::new(0, &[100.0; COLS], &l, &BTreeMap::from([(4, 60.0)]));
        assert_eq!((g.row_y(3), g.row_y(4), g.row_y(5), g.row_h(1)), (26.0, 76.0, 136.0, 0.0));
        assert_eq!([0.0, 25.0, 26.0, 75.9, 76.0, 1e9].map(|y| g.row_at(y)), [0, 0, 3, 3, 4, ROWS - 1]);
        assert_eq!((g.visible(1, true), g.visible(2, false), g.visible(4, true)), (3, 0, 4));
        assert_eq!((g.col_at(99.9), g.col_at(100.0), g.col_at(1e9)), (0, 1, COLS - 1));
    }
}
