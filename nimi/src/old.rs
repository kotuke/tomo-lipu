//! Форматы прежних программ. Файл открывается копией, поэтому сохранять в них незачем.
//!
//! Расширению верить нельзя: под именем `.doc` часто лежит RTF, веб-страница или новый `.docx`.

use shelf::encoding::Encoding;
use shelf::ooxml::{Losses, Package};
use shelf::{Imported, cfb, tr};

use crate::draft::Draft;
use crate::table::{Cell, MOST, Table};
use crate::text::Text;
use crate::{doc, docx, odt, rtf};

pub fn read(bytes: Vec<u8>) -> Result<Vec<Imported<Text>>, String> {
    if rtf::is(&bytes) {
        return rtf::read(&bytes);
    }
    if cfb::is(&bytes) {
        return doc::read(&bytes);
    }
    if bytes.starts_with(b"PK") {
        let pkg = Package::open(bytes.clone())?;
        return if pkg.has("content.xml") { odt::read(pkg) } else { docx::read(bytes) };
    }
    page(&bytes).ok_or_else(|| tr!("The file isn’t a Word document.").into())
}

/// Веб-страница под именем документа: так сохраняют отчёты многие сайты.
fn page(bytes: &[u8]) -> Option<Vec<Imported<Text>>> {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]).to_lowercase();
    if !head.contains("<html") && !head.contains("<!doctype html") {
        return None;
    }
    let named = head.split_once("charset=").map(|(_, n)| n.trim_start_matches(['"', '\'']));
    let page = named.and_then(|n| match n.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).next()? {
        "windows-1251" => Some(1251),
        "windows-1252" | "iso-8859-1" => Some(1252),
        "koi8-r" => Some(20_866),
        _ => None,
    });
    let html = match page {
        Some(p) => cfb::decode(p, bytes),
        None => Encoding::of(bytes)?.decode(bytes)?,
    };
    let mut body = Text::from_html(&html);
    body.edit.clear_history();
    Some(vec![Imported { name: None, place: String::new(), body, notes: Losses::default() }])
}

/// В Word и RTF свойства ячеек идут отдельно от текста, иногда после него.
#[derive(Default, Clone, Copy)]
pub struct Column {
    /// Правая граница относительно начала строки, в двадцатых долях пункта.
    pub end: i32,
    pub fill: Option<u32>,
    pub from_left: bool,
    pub from_above: bool,
    pub down: bool,
}

#[derive(Default)]
pub struct Row {
    pub columns: Vec<Column>,
    pub lined: bool,
}

#[derive(Default)]
pub struct Grid {
    outer: Option<Draft>,
    cells: Vec<Cell>,
    rows: Vec<(Vec<Cell>, Row)>,
    count: usize,
    pub too_large: bool,
}

impl Grid {
    pub fn start(&mut self, draft: &mut Draft) {
        self.outer.get_or_insert_with(|| draft.cell());
    }

    pub fn end(&mut self, draft: &mut Draft) {
        if let Some(outer) = self.outer.take() {
            let cell = draft.end_cell(outer);
            self.count += 1;
            if self.count > MOST {
                self.too_large = true;
            } else {
                self.cells.push(cell);
            }
        }
    }

    pub fn row(&mut self, draft: &mut Draft, row: Row) {
        self.end(draft);
        if !self.cells.is_empty() {
            self.rows.push((std::mem::take(&mut self.cells), row));
        }
    }

    pub fn finish(&mut self, draft: &mut Draft) {
        self.row(draft, Row::default());
        if self.rows.is_empty() {
            return;
        }
        self.count = 0;
        match grid(std::mem::take(&mut self.rows)) {
            Some(t) => draft.table(t),
            None => self.too_large = true,
        }
    }
}

fn grid(rows: Vec<(Vec<Cell>, Row)>) -> Option<Table> {
    // Если в строках разные наборы границ, широкая ячейка занимает несколько столбцов.
    let mut edges = Vec::new();
    for (cells, row) in &rows {
        let ends = row.columns.iter().map(|c| c.end);
        if cells.len() != row.columns.len() || !std::iter::once(0).chain(ends.clone()).is_sorted_by(|a, b| a < b) {
            edges.clear();
            break;
        }
        edges.extend(ends);
    }
    edges.sort_unstable();
    edges.dedup();
    let count = edges.len().max(rows.iter().map(|(c, _)| c.len()).max()?);
    if count > MOST / rows.len() {
        return None;
    }
    let widths = edges.iter().zip(std::iter::once(0).chain(edges.iter().copied())).map(|(b, a)| (b - a) as f32 / 20.0).collect();
    let mut out: Vec<Vec<Cell>> = Vec::new();
    // Столбец → начало вертикального объединения (строка, номер видимой ячейки).
    let mut above: Vec<Option<(usize, usize)>> = vec![None; count];
    let mut lined = false;
    for (cells, row) in rows {
        lined |= row.lined;
        let mut line: Vec<(usize, Cell, Column)> = Vec::new();
        let mut at = 0;
        for (i, mut cell) in cells.into_iter().enumerate() {
            let col = row.columns.get(i).copied().unwrap_or_default();
            let next = edges.binary_search(&col.end).map_or(i + 1, |j| j + 1);
            if col.from_left
                && cell.edit.text.is_empty()
                && let Some((_, left, _)) = line.last_mut()
            {
                left.span.1 += next - at;
            } else {
                cell.fill = col.fill.filter(|f| *f != 0xFF_FFFF);
                cell.span.1 = next - at;
                line.push((at, cell, col));
            }
            at = next;
        }
        let mut below = vec![None; count];
        let mut visible = Vec::new();
        for (x, cell, col) in line {
            if col.from_above
                && cell.edit.text.is_empty()
                && let Some((r, i)) = above[x]
            {
                let top: &mut Cell = &mut out[r][i];
                if top.span.1 == cell.span.1 {
                    top.span.0 += 1;
                    below[x] = Some((r, i));
                    continue;
                }
            }
            if col.down {
                below[x] = Some((out.len(), visible.len()));
            }
            visible.push(cell);
        }
        above = below;
        out.push(visible);
    }
    Table::checked(widths, out, lined)
}

#[cfg(test)]
#[path = "old_tests.rs"]
mod tests;
