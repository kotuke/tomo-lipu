//! Таблица внутри документа. В самом тексте на её месте стоит метка, которая занимает строку одна,
//! а ячейки это отдельные тексты. Правка таблицы ставит в текст метку новой копии: так отмена в
//! документе возвращает и таблицу.

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};

use rune::rune_json::{Value, json};
use rune::{Block, Mark, MarkRange, TextEdit};

use crate::face::{Face, face_at};
use crate::text::Text;

/// Знак, на котором держится метка таблицы.
pub const ANCHOR: &str = "\u{FFFC}";
const PREFIX: &str = "table:";
/// Больше ячеек в одной таблице приложение не создаёт.
pub const MOST: usize = 20_000;

#[derive(Clone, Debug)]
pub struct Cell {
    pub edit: TextEdit,
    /// Заливка.
    pub fill: Option<u32>,
    /// Сколько строк и столбцов занимает ячейка. Нули у места, которое закрыла соседняя.
    pub span: (usize, usize),
    /// Вид будущего текста, пока ячейка пуста: в самой ячейке хранить его негде.
    pub face: Face,
}

impl Default for Cell {
    fn default() -> Self {
        Self::new(TextEdit::default())
    }
}

impl PartialEq for Cell {
    fn eq(&self, other: &Self) -> bool {
        self.fill == other.fill
            && self.span == other.span
            && (!self.edit.text.is_empty() || self.face == other.face)
            && same_text(&self.edit, &other.edit)
    }
}

fn same_text(a: &TextEdit, b: &TextEdit) -> bool {
    a.text == b.text && a.marks() == b.marks() && a.blocks() == b.blocks() && a.soft_breaks() == b.soft_breaks()
}

impl Cell {
    pub fn new(edit: TextEdit) -> Self {
        Self { edit: Text::new(edit).edit, fill: None, span: (1, 1), face: Face::default() }
    }

    pub fn is_covered(&self) -> bool {
        self.span.0 == 0
    }

    /// Новая ячейка рядом: тот же вид, но без текста.
    pub fn blank_like(&self) -> Self {
        let mut out = Self { fill: self.fill, face: self.last_face(), ..Self::default() };
        let block = self.edit.blocks()[0];
        out.edit.set_blocks(vec![if block == Block::Rule { Block::Paragraph } else { block }]);
        out
    }

    /// Вид, с которым в ячейке продолжат писать. Цвет не переносим: он выделяет сам текст.
    pub fn last_face(&self) -> Face {
        match self.edit.text.len() {
            0 => self.face.clone(),
            n => {
                let last = self.edit.text.char_indices().next_back().map_or(0, |(i, _)| i).min(n);
                Face { color: None, ..face_at(&self.edit, last) }
            }
        }
    }
}

/// Прямоугольник из ячеек: строки и столбцы.
#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    /// Ширины столбцов в пунктах.
    pub widths: Vec<f32>,
    pub rows: Vec<Vec<Cell>>,
    /// Нарисованы ли в файле границы. Без них показываем бледную сетку.
    pub lined: bool,
}

/// Ширина страницы с полями, как в новых документах, в пунктах.
pub const PAGE_WIDTH: f32 = 453.6;

impl Table {
    pub fn new(rows: usize, columns: usize) -> Self {
        let (rows, columns) = (rows.max(1), columns.max(1));
        Self { widths: vec![PAGE_WIDTH / columns as f32; columns], rows: vec![vec![Cell::default(); columns]; rows], lined: true }
    }

    /// Собирает таблицу из строк файла, где у ячейки известен только размер.
    pub fn build(widths: Vec<f32>, rows: Vec<Vec<Cell>>, lined: bool) -> Self {
        Self::checked(widths, rows, lined).unwrap_or_else(|| Self::new(1, 1))
    }

    /// Проверяем не только число исходных ячеек, но и всю сетку после раскрытия объединений.
    pub fn checked(widths: Vec<f32>, rows: Vec<Vec<Cell>>, lined: bool) -> Option<Self> {
        if rows.len() > MOST {
            return None;
        }
        let mut grid: Vec<Vec<Option<Cell>>> = vec![Vec::new(); rows.len()];
        let count = rows.len();
        let put = |row: &mut Vec<Option<Cell>>, at: usize, cell: Cell| {
            if row.len() <= at {
                row.resize(at + 1, None);
            }
            row[at] = Some(cell);
        };
        for (r, row) in rows.into_iter().enumerate() {
            let mut c = 0;
            for mut cell in row {
                while grid[r].get(c).is_some_and(Option::is_some) {
                    c += 1;
                }
                let down = cell.span.0.clamp(1, count - r);
                let mut right = cell.span.1.clamp(1, 1000);
                // Соседняя ячейка сверху уже могла занять часть места.
                right = (0..right).take_while(|i| grid[r].get(c + i).is_none_or(Option::is_none)).count().max(1);
                if (c + right) * count > MOST {
                    return None;
                }
                cell.span = (down, right);
                for (i, line) in grid[r..r + down].iter_mut().enumerate() {
                    for j in 0..right {
                        if i + j > 0 && line.get(c + j).is_none_or(Option::is_none) {
                            put(line, c + j, Cell { span: (0, 0), ..Cell::default() });
                        }
                    }
                }
                put(&mut grid[r], c, cell);
                c += right;
            }
        }
        let columns = grid.iter().map(Vec::len).max().unwrap_or(0).max(1);
        if grid.is_empty() {
            grid.push(Vec::new());
        }
        let rows = grid
            .into_iter()
            .map(|mut row| {
                row.resize(columns, None);
                row.into_iter().map(Option::unwrap_or_default).collect()
            })
            .collect();
        let mut out = Self { widths, rows, lined };
        out.fit_widths();
        Some(out)
    }

    fn fit_widths(&mut self) {
        let columns = self.columns();
        self.widths.iter_mut().filter(|w| !w.is_finite() || **w < 0.0).for_each(|w| *w = 0.0);
        self.widths.resize(columns, 0.0);
        let known: Vec<f32> = self.widths.iter().copied().filter(|w| *w > 0.0).collect();
        let spare = if known.is_empty() { PAGE_WIDTH / columns as f32 } else { known.iter().sum::<f32>() / known.len() as f32 };
        self.widths.iter_mut().filter(|w| **w <= 0.0).for_each(|w| *w = spare);
    }

    pub fn columns(&self) -> usize {
        self.rows[0].len()
    }

    pub fn cell(&self, (r, c): (usize, usize)) -> Option<&Cell> {
        self.rows.get(r)?.get(c)
    }

    pub fn cell_mut(&mut self, (r, c): (usize, usize)) -> Option<&mut Cell> {
        self.rows.get_mut(r)?.get_mut(c)
    }

    /// Ячейки, которые видно, по строкам.
    pub fn cells(&self) -> impl Iterator<Item = ((usize, usize), &Cell)> {
        let all = self.rows.iter().enumerate().flat_map(|(r, row)| row.iter().enumerate().map(move |(c, cell)| ((r, c), cell)));
        all.filter(|(_, c)| !c.is_covered())
    }

    pub fn cells_mut(&mut self) -> impl Iterator<Item = &mut Cell> {
        self.rows.iter_mut().flatten().filter(|c| !c.is_covered())
    }

    /// Видимая ячейка, которая закрывает это место.
    pub fn owner(&self, (r, c): (usize, usize)) -> (usize, usize) {
        if self.cell((r, c)).is_none_or(|cell| !cell.is_covered()) {
            return (r, c);
        }
        let holds = |((y, x), cell): &((usize, usize), &Cell)| (*y..y + cell.span.0).contains(&r) && (*x..x + cell.span.1).contains(&c);
        self.cells().find(holds).map_or((r, c), |(at, _)| at)
    }

    /// Следующая или предыдущая ячейка для Tab.
    pub fn step(&self, at: (usize, usize), forward: bool) -> Option<(usize, usize)> {
        let all: Vec<_> = self.cells().map(|(at, _)| at).collect();
        let i = all.iter().position(|a| *a == self.owner(at))?;
        if forward { all.get(i + 1).copied() } else { Some(all[i.checked_sub(1)?]) }
    }

    /// Прямоугольник между двумя ячейками, раздвинутый так, чтобы не резать объединённые.
    pub fn block(&self, a: (usize, usize), b: (usize, usize)) -> (Range<usize>, Range<usize>) {
        let (mut rows, mut cols) = (a.0.min(b.0)..a.0.max(b.0) + 1, a.1.min(b.1)..a.1.max(b.1) + 1);
        loop {
            let was = (rows.clone(), cols.clone());
            for ((r, c), cell) in self.cells() {
                let (down, right) = (r + cell.span.0, c + cell.span.1);
                if r < rows.end && down > rows.start && c < cols.end && right > cols.start {
                    rows = rows.start.min(r)..rows.end.max(down);
                    cols = cols.start.min(c)..cols.end.max(right);
                }
            }
            if (&rows, &cols) == (&was.0, &was.1) {
                return (rows, cols);
            }
        }
    }

    // ── Строки и столбцы ────────────────────────────────────────────────────────────────────────

    /// Вставляет пустую строку перед `at`. Вид берёт у строки `like`.
    pub fn insert_row(&mut self, at: usize, like: usize) {
        let at = at.min(self.rows.len());
        let like = like.min(self.rows.len() - 1);
        let mut row: Vec<Cell> = (0..self.columns())
            .map(|c| {
                let (r, c) = self.owner((like, c));
                self.rows[r][c].blank_like()
            })
            .collect();
        // Ячейка, которая тянется через место вставки, становится выше на строку.
        for (r, c) in self.cells().map(|(at, _)| at).collect::<Vec<_>>() {
            let (down, right) = self.rows[r][c].span;
            if r < at && at < r + down {
                self.rows[r][c].span.0 += 1;
                row[c..c + right].iter_mut().for_each(|c| c.span = (0, 0));
            }
        }
        self.rows.insert(at, row);
    }

    /// Вставляет пустой столбец перед `at`.
    pub fn insert_column(&mut self, at: usize, like: usize) {
        let at = at.min(self.columns());
        let like = like.min(self.columns() - 1);
        let mut column: Vec<Cell> = (0..self.rows.len())
            .map(|r| {
                let (r, c) = self.owner((r, like));
                self.rows[r][c].blank_like()
            })
            .collect();
        for (r, c) in self.cells().map(|(at, _)| at).collect::<Vec<_>>() {
            let (down, right) = self.rows[r][c].span;
            if c < at && at < c + right {
                self.rows[r][c].span.1 += 1;
                column[r..r + down].iter_mut().for_each(|c| c.span = (0, 0));
            }
        }
        for (row, cell) in self.rows.iter_mut().zip(column) {
            row.insert(at, cell);
        }
        // Таблица остаётся прежней ширины: новый столбец берёт место у всех.
        let total: f32 = self.widths.iter().sum();
        self.widths.insert(at, self.widths[like]);
        let scale = total / self.widths.iter().sum::<f32>();
        self.widths.iter_mut().for_each(|w| *w *= scale);
    }

    /// Убирает строки. `false`, если больше ничего не осталось бы.
    pub fn remove_rows(&mut self, gone: Range<usize>) -> bool {
        let gone = gone.start..gone.end.min(self.rows.len());
        if gone.is_empty() || gone.len() >= self.rows.len() {
            return false;
        }
        for (r, c) in self.cells().map(|(at, _)| at).collect::<Vec<_>>() {
            let (down, right) = self.rows[r][c].span;
            let lost = (r..r + down).filter(|i| gone.contains(i)).count();
            if lost == 0 || lost == down {
                continue;
            }
            // Сама ячейка уходит вместе со строкой, но её нижняя часть остаётся.
            let next = if gone.contains(&r) { gone.end } else { r };
            let cell = std::mem::take(&mut self.rows[r][c]);
            self.rows[next][c] = Cell { span: (down - lost, right), ..cell };
        }
        self.rows.drain(gone);
        true
    }

    pub fn remove_columns(&mut self, gone: Range<usize>) -> bool {
        let gone = gone.start..gone.end.min(self.columns());
        if gone.is_empty() || gone.len() >= self.columns() {
            return false;
        }
        for (r, c) in self.cells().map(|(at, _)| at).collect::<Vec<_>>() {
            let (down, right) = self.rows[r][c].span;
            let lost = (c..c + right).filter(|i| gone.contains(i)).count();
            if lost == 0 || lost == right {
                continue;
            }
            let next = if gone.contains(&c) { gone.end } else { c };
            let cell = std::mem::take(&mut self.rows[r][c]);
            self.rows[r][next] = Cell { span: (down, right - lost), ..cell };
        }
        for row in &mut self.rows {
            row.drain(gone.clone());
        }
        self.widths.drain(gone);
        true
    }

    // ── Обмен и хранение ────────────────────────────────────────────────────────────────────────

    /// Ячейки через табуляцию, строки с новой строки: так таблицу понимают Excel и другие программы.
    pub fn to_plain(&self, rows: Range<usize>, columns: Range<usize>) -> String {
        let cell = |c: &Cell| {
            let t = c.edit.text.trim_end();
            if t.contains(['\n', '\t', '"']) { format!("\"{}\"", t.replace('"', "\"\"")) } else { t.to_owned() }
        };
        let line = |r: &Vec<Cell>| r[columns.clone()].iter().map(cell).collect::<Vec<_>>().join("\t");
        self.rows[rows].iter().map(line).collect::<Vec<_>>().join("\n")
    }

    pub fn to_html(&self, rows: Range<usize>, columns: Range<usize>) -> String {
        let mut out = String::from("<table border=\"1\" style=\"border-collapse:collapse\">");
        for r in &self.rows[rows.clone()] {
            out += "<tr>";
            for c in r[columns.clone()].iter().filter(|c| !c.is_covered()) {
                out += "<td";
                for (name, n, most) in [("rowspan", c.span.0, rows.len()), ("colspan", c.span.1, columns.len())] {
                    if n > 1 {
                        out += &format!(" {name}=\"{}\"", n.min(most));
                    }
                }
                if let Some(f) = c.fill {
                    out += &format!(" style=\"background-color:#{f:06x}\"");
                }
                out += ">";
                out += &crate::face::html(&c.edit);
                out += "</td>";
            }
            out += "</tr>";
        }
        out + "</table>"
    }

    pub fn save(&self) -> Value {
        let cell = |c: &Cell| {
            if c.is_covered() {
                return Value::Null;
            }
            let mut v = crate::text::save_edit(&c.edit);
            if let Some(fields) = v.as_object_mut() {
                if let Some(f) = c.fill {
                    fields.push(("fill".into(), format!("#{f:06x}").into()));
                }
                if c.edit.text.is_empty()
                    && let Some(face) = crate::text::save_face(&c.face)
                {
                    fields.push(("face".into(), face));
                }
                if c.span != (1, 1) {
                    fields.push(("span".into(), json!([c.span.0, c.span.1])));
                }
            }
            v
        };
        let rows: Vec<Value> = self.rows.iter().map(|r| r.iter().map(cell).collect::<Vec<_>>().into()).collect();
        let widths: Vec<Value> = self.widths.iter().map(|w| Value::from(f64::from(*w))).collect();
        json!({ "widths": widths, "rows": rows, "lined": self.lined })
    }

    pub fn load(v: &Value) -> Option<Self> {
        let mut rows = Vec::new();
        for r in v.get("rows")?.as_array()? {
            let mut row = Vec::new();
            for c in r.as_array()? {
                if matches!(c, Value::Null) {
                    row.push(Cell { span: (0, 0), ..Cell::default() });
                    continue;
                }
                let mut cell = Cell::new(crate::text::load_edit(c)?);
                cell.fill = c.get("fill").and_then(Value::as_str).and_then(|s| shelf::ooxml::hex_color(s.trim_start_matches('#')));
                cell.face = c.get("face").map(crate::text::load_face).unwrap_or_default();
                if let Some([down, right]) = c.get("span").and_then(Value::as_array) {
                    cell.span = (down.as_u64()?.max(1) as usize, right.as_u64()?.max(1) as usize);
                }
                row.push(cell);
            }
            rows.push(row);
        }
        let columns = rows.first().map(Vec::len).filter(|n| *n > 0)?;
        if rows.iter().any(|r| r.len() != columns) {
            return None;
        }
        let widths = v.get("widths")?.as_array()?.iter().map(|w| w.as_f64().unwrap_or(0.0) as f32).collect();
        let mut out = Self { widths, rows, lined: v.get("lined").and_then(Value::as_bool).unwrap_or(true) };
        out.fit_widths();
        out.is_sound().then_some(out)
    }

    /// Каждое место закрыто ровно один раз.
    pub fn is_sound(&self) -> bool {
        let mut seen = vec![vec![0_u8; self.columns()]; self.rows.len()];
        for ((r, c), cell) in self.cells() {
            if cell.span.0 > self.rows.len() - r || cell.span.1 > self.columns() - c {
                return false;
            }
            for y in r..r + cell.span.0 {
                for x in c..c + cell.span.1 {
                    let Some(n) = seen.get_mut(y).and_then(|row| row.get_mut(x)) else { return false };
                    *n = n.saturating_add(1);
                }
            }
        }
        seen.iter().flatten().all(|n| *n == 1)
    }

    pub fn hash_into(&self, h: &mut impl Hasher) {
        self.lined.hash(h);
        for w in &self.widths {
            ((*w * 10.0) as i64).hash(h);
        }
        for row in &self.rows {
            row.len().hash(h);
            for c in row {
                (c.fill, c.span).hash(h);
                crate::text::hash_edit(&c.edit, h);
                if c.edit.text.is_empty() {
                    c.face.hash(h);
                }
            }
        }
    }
}

static LAST: AtomicU64 = AtomicU64::new(0);

/// Таблицы документа по номерам. Номер один на всю программу, поэтому вставленная из другого
/// документа метка никогда не укажет на чужую таблицу. Прежние копии лежат здесь же: их ждёт отмена.
#[derive(Default)]
pub struct Tables(BTreeMap<u64, Table>);

impl Tables {
    pub fn add(&mut self, t: Table) -> u64 {
        let id = LAST.fetch_add(1, Ordering::Relaxed) + 1;
        self.0.insert(id, t);
        id
    }

    pub fn get(&self, id: u64) -> Option<&Table> {
        self.0.get(&id)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut Table> {
        self.0.get_mut(&id)
    }
}

pub fn mark(id: u64) -> Mark {
    Mark::Pill(format!("{PREFIX}{id}"))
}

pub fn id_of(m: &Mark) -> Option<u64> {
    parse_id(m.pill_id()?)
}

pub fn parse_id(pill: &str) -> Option<u64> {
    pill.strip_prefix(PREFIX)?.parse().ok()
}

/// Метки таблиц по порядку: место в тексте и номер.
pub fn anchors(edit: &TextEdit) -> Vec<(Range<usize>, u64)> {
    edit.marks().iter().filter_map(|m| Some((m.range(), id_of(&m.mark)?))).collect()
}

/// Ставит каждую таблицу отдельной строкой: у соседнего текста должна быть своя. `true`, если пришлось править.
pub fn part_lines(edit: &mut TextEdit) -> bool {
    let bad = |edit: &TextEdit| {
        anchors(edit).into_iter().find_map(|(r, _)| {
            let text = &edit.text;
            if !text[..r.start].is_empty() && !text[..r.start].ends_with('\n') {
                return Some((r.start, 1));
            }
            // За таблицей всегда есть куда поставить курсор.
            if !text[r.end..].starts_with('\n') {
                return Some((r.end, 0));
            }
            None
        })
    };
    if bad(edit).is_none() {
        return false;
    }
    let (a, b) = edit.range();
    let mut moved = (a, b);
    edit.undo_group(|e| {
        while let Some((at, before)) = bad(e) {
            e.set_caret(at);
            e.clear_typing_style();
            e.insert("\n");
            let shift = |p: usize| if p > at || (p == at && before == 0) { p + 1 } else { p };
            moved = (shift(moved.0), shift(moved.1));
        }
        let lines: Vec<usize> = anchors(e).iter().map(|(r, _)| e.line_of_byte(r.start)).collect();
        let mut blocks = e.blocks().to_vec();
        lines.iter().for_each(|l| blocks[*l] = Block::Paragraph);
        let soft: Vec<u32> =
            e.soft_breaks().iter().copied().filter(|l| !lines.iter().any(|t| *t == *l as usize || *t + 1 == *l as usize)).collect();
        e.set_blocks(blocks);
        e.set_soft_breaks(soft);
        e.set_selection(moved.0, moved.1);
    });
    true
}

/// Метка таблицы для сборки текста из файла.
pub fn anchor(at: usize, id: u64) -> MarkRange {
    MarkRange::new(at..at + ANCHOR.len(), mark(id))
}

/// Таблица из строк, где ячейки разделены табуляцией.
pub fn of_plain(rows: &[Vec<String>]) -> Table {
    let cell = |s: &String| Cell::new(TextEdit::new(s.clone()));
    Table::build(Vec::new(), rows.iter().map(|r| r.iter().map(cell).collect()).collect(), true)
}

/// Куски HTML: обычный текст и таблицы верхнего уровня.
pub enum Piece {
    Html(String),
    Table(Table),
}

/// Ищет в HTML таблицы. `None`, если их там нет.
pub fn of_html(html: &str) -> Option<Vec<Piece>> {
    let lower = html.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(start) = find_tag(&lower, "table", at) {
        let Some(end) = closing(&lower, "table", start) else { break };
        out.push(Piece::Html(html[at..start].to_owned()));
        if let Some(t) = read_html(&html[start..end], &lower[start..end]) {
            out.push(Piece::Table(t));
        }
        at = end;
    }
    if !out.iter().any(|p| matches!(p, Piece::Table(_))) {
        return None;
    }
    out.push(Piece::Html(html[at..].to_owned()));
    Some(out)
}

/// Начало тега `<name` не раньше `from`.
fn find_tag(lower: &str, name: &str, from: usize) -> Option<usize> {
    let open = format!("<{name}");
    let mut at = from;
    loop {
        at += lower.get(at..)?.find(&open)?;
        match lower.as_bytes().get(at + open.len()) {
            Some(b'>' | b' ' | b'\n' | b'\t' | b'\r' | b'/') => return Some(at),
            _ => at += open.len(),
        }
    }
}

/// Место сразу за парным закрывающим тегом.
fn closing(lower: &str, name: &str, start: usize) -> Option<usize> {
    let close = format!("</{name}");
    let (mut deep, mut at) = (1, start + name.len() + 1);
    while deep > 0 {
        let end = at + lower.get(at..)?.find(&close)?;
        match find_tag(lower, name, at).filter(|o| *o < end) {
            Some(open) => (deep, at) = (deep + 1, open + name.len() + 1),
            None => (deep, at) = (deep - 1, end + lower[end..].find('>')? + 1),
        }
    }
    Some(at)
}

fn read_html(html: &str, lower: &str) -> Option<Table> {
    // Содержимое вложенных таблиц пропускаем целиком: их теги не должны попасть в эту.
    let inner = lower.find('>')? + 1;
    let next = |names: &[&str], from: usize, to: usize| {
        let skip = |at: usize| {
            let mut at = at;
            loop {
                let found = names.iter().filter_map(|n| Some((find_tag(&lower[..to], n, at)?, *n))).collect::<Vec<_>>();
                let (pos, name) = found.into_iter().min_by_key(|(p, _)| *p)?;
                match find_tag(&lower[..to], "table", at).filter(|t| *t < pos) {
                    Some(t) => at = closing(lower, "table", t)?,
                    None => return Some((pos, name.to_owned())),
                }
            }
        };
        skip(from)
    };
    let attr = |tag: &str, name: &str| -> Option<String> {
        let at = tag.find(&format!("{name}="))? + name.len() + 1;
        let rest = &tag[at..];
        Some(match rest.chars().next()? {
            q @ ('"' | '\'') => rest[1..].split(q).next()?.to_owned(),
            _ => rest.split([' ', '>']).next()?.to_owned(),
        })
    };
    let to = lower.len();
    let mut rows = Vec::new();
    let mut at = next(&["tr"], inner, to).map(|(p, _)| p);
    while let Some(row) = at {
        let following = next(&["tr"], row + 3, to).map(|(p, _)| p);
        let end = following.unwrap_or(to);
        let mut cells = Vec::new();
        let mut cell = next(&["td", "th"], row + 3, end);
        while let Some((start, name)) = cell {
            let after = next(&["td", "th"], start + 3, end);
            let body = start + lower[start..].find('>')? + 1;
            let mut stop = after.as_ref().map_or(end, |(p, _)| *p);
            if let Some(close) = closing(lower, &name, start).filter(|c| *c <= stop) {
                stop = lower[..close].rfind("</")?;
            }
            let tag = &lower[start..body];
            let mut c = Cell::new(crate::face::import_html(html.get(body..stop.max(body))?));
            let span = |n: &str| attr(tag, n).and_then(|v| v.parse().ok()).unwrap_or(1).clamp(1, 1000);
            c.span = (span("rowspan"), span("colspan"));
            let fill = attr(tag, "style").and_then(|s| {
                let s = s.split(';').find_map(|p| {
                    p.trim().strip_prefix("background-color:").or_else(|| p.trim().strip_prefix("background:")).map(str::to_owned)
                })?;
                css_color(s.trim())
            });
            c.fill = fill.or_else(|| css_color(attr(tag, "bgcolor")?.trim())).filter(|f| *f != 0xFF_FFFF);
            cells.push(c);
            cell = after;
        }
        if !cells.is_empty() {
            rows.push(cells);
        }
        at = following;
    }
    let size: usize = rows.iter().map(Vec::len).sum();
    if size == 0 || size > MOST {
        return None;
    }
    Table::checked(Vec::new(), rows, true)
}

pub(crate) fn css_color(s: &str) -> Option<u32> {
    if let Some(rgb) = s.strip_prefix("rgb(") {
        let mut n = rgb.trim_end_matches(')').split(',').map(|p| p.trim().parse::<u8>().ok());
        let (r, g, b) = (n.next()??, n.next()??, n.next()??);
        return Some(u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b));
    }
    shelf::ooxml::hex_color(s.trim_start_matches('#'))
}

/// Прежнее место каждой строки (или столбца). При вставке берём индексы, которых не было,
/// при удалении — те, которых не стало. Если есть два допустимых ответа, не гадаем.
pub(crate) fn mapping(old: &Table, new: &Table, rows: bool) -> Option<Vec<Option<usize>>> {
    let size = |t: &Table| if rows { t.rows.len() } else { t.columns() };
    if size(old) == size(new) {
        return Some((0..size(old)).map(Some).collect());
    }
    let (small, large) = if size(old) < size(new) { (old, new) } else { (new, old) };
    let axis = |(r, c)| if rows { r } else { c };
    // При правке в редакторе ячейки сохраняют идентичность даже после смены текста.
    let mut ids = std::collections::HashMap::new();
    for (pos, c) in large.cells() {
        ids.entry(c.edit.model_id()).and_modify(|v| *v = None).or_insert(Some(axis(pos)));
    }
    let mut matched = vec![None; size(small)];
    for (pos, c) in small.cells() {
        if let Some(Some(i)) = ids.get(&c.edit.model_id()) {
            let found = &mut matched[axis(pos)];
            if found.is_some_and(|j| j != *i) {
                return None;
            }
            *found = Some(*i);
        }
    }
    // После перезапуска номера уже другие. Сопоставляем по непустому тексту в обе стороны:
    // только при единственном ответе можно удалять строку с не видимыми редактору свойствами.
    if matched.contains(&None) {
        let labels = |t: &Table| {
            let mut text = vec![Vec::new(); size(t)];
            for (pos, c) in t.cells().filter(|(_, c)| !c.edit.text.is_empty()) {
                text[axis(pos)].push(c.edit.text.clone());
            }
            text
        };
        let (a, b) = (labels(small), labels(large));
        let fits = |i: usize, j: usize| matched[i].map_or(a[i] == b[j], |v| v == j);
        let mut forward = 0..b.len();
        let mut backward = (0..b.len()).rev();
        let first = (0..a.len()).map(|i| forward.find(|j| fits(i, *j))).collect::<Option<Vec<_>>>()?;
        for i in (0..a.len()).rev() {
            if backward.find(|j| fits(i, *j))? != first[i] {
                return None;
            }
        }
        matched = first.into_iter().map(Some).collect();
    }
    if matched.windows(2).any(|w| w[0] >= w[1]) {
        return None;
    }
    if size(old) > size(new) {
        return Some(matched);
    }
    let mut result = vec![None; size(new)];
    for (i, j) in matched.into_iter().enumerate() {
        result[j?] = Some(i);
    }
    Some(result)
}

#[cfg(test)]
#[path = "table_tests.rs"]
mod tests;
