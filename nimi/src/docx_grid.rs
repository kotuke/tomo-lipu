//! В нетронутых ячейках сохраняется весь XML, в том числе то, чего на странице не видно.
use super::*;

fn width(w: f32) -> i32 {
    (w * 20.0).round() as i32
}

fn columns(t: &Table) -> String {
    let cols: String = t.widths.iter().map(|w| format!(r#"<w:gridCol w:w="{}"/>"#, width(*w))).collect();
    format!("<w:tblGrid>{cols}</w:tblGrid>")
}

fn cell(t: &Table, r: usize, c: usize, body: &mut impl FnMut(&Cell) -> Result<String, String>) -> Result<String, String> {
    let (y, x) = t.owner((r, c));
    if x != c {
        return Ok(String::new());
    }
    let cell = &t.rows[y][x];
    let (down, right) = cell.span;
    let w = width(t.widths[x..x + right].iter().sum());
    let mut pr = format!(r#"<w:tcW w:w="{w}" w:type="dxa"/>"#);
    if right > 1 {
        let _ = write!(pr, r#"<w:gridSpan w:val="{right}"/>"#);
    }
    if down > 1 {
        pr += if r == y { r#"<w:vMerge w:val="restart"/>"# } else { "<w:vMerge/>" };
    }
    if let Some(fill) = cell.fill {
        let _ = write!(pr, r#"<w:shd w:val="clear" w:fill="{fill:06X}"/>"#);
    }
    let inside = if r == y { body(cell)? } else { "<w:p/>".into() };
    Ok(format!("<w:tc><w:tcPr>{pr}</w:tcPr>{inside}</w:tc>"))
}

fn row(t: &Table, r: usize, body: &mut impl FnMut(&Cell) -> Result<String, String>) -> Result<String, String> {
    let mut xml = String::from("<w:tr>");
    for c in 0..t.columns() {
        xml += &cell(t, r, c, body)?;
    }
    Ok(xml + "</w:tr>")
}

pub(in crate::docx) fn render(t: &Table, mut body: impl FnMut(&Cell) -> Result<String, String>) -> Result<String, String> {
    let mut xml = String::from(r#"<w:tbl><w:tblPr><w:tblW w:w="0" w:type="auto"/>"#);
    if t.lined {
        xml += "<w:tblBorders>";
        for edge in ["top", "left", "bottom", "right", "insideH", "insideV"] {
            let _ = write!(xml, r#"<w:{edge} w:val="single" w:sz="4" w:color="A6ADB8"/>"#);
        }
        xml += "</w:tblBorders>";
    }
    xml += r#"<w:tblLayout w:type="fixed"/></w:tblPr>"#;
    xml += &columns(t);
    for r in 0..t.rows.len() {
        xml += &row(t, r, &mut body)?;
    }
    Ok(xml + "</w:tbl>")
}

/// Новое место каждой прежней строки (столбца). При неоднозначности нельзя угадать,
/// какие именно невидимые свойства ячеек хочет сохранить человек.
fn pairs(old: &Table, new: &Table, rows: bool) -> Result<Vec<Option<usize>>, String> {
    let n = if rows { old.rows.len() } else { old.columns() };
    let mut result = vec![None; n];
    for (j, i) in crate::table::mapping(old, new, rows).ok_or_else(unknown)?.into_iter().enumerate() {
        if let Some(i) = i {
            result[i] = Some(j);
        }
    }
    Ok(result)
}

/// Места для добавленных строк или столбцов: перед ближайшим оставшимся либо в конце.
fn added(map: &[Option<usize>], n: usize, ranges: &[Range<usize>]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut next = 0;
    for (y, range) in map.iter().zip(ranges) {
        if let Some(y) = *y {
            out.extend((next..y).map(|i| (i, range.start)));
            next = y + 1;
        }
    }
    if let Some(last) = ranges.last() {
        out.extend((next..n).map(|i| (i, last.end)));
    }
    out
}

impl Patcher<'_> {
    fn cell_body(&mut self, c: &Cell) -> Result<String, String> {
        of_cell(c).iter().map(|p| self.new_para(p, None, &[], 0)).collect()
    }

    pub(super) fn new_table(&mut self, t: &Table) -> Result<String, String> {
        render(t, |c| self.cell_body(c))
    }

    fn remove(&self, range: Range<usize>, edits: &mut Splices) -> Result<(), String> {
        let node = parse(&self.xml[range.clone()])?;
        if is_precious(&node) {
            return Err(hidden());
        }
        edits.replace(range, "");
        Ok(())
    }

    pub(super) fn table(&mut self, g: &Grid, a: &Table, b: &Table, edits: &mut Splices) -> Result<(), String> {
        let resize = a.columns() != b.columns();
        let structure = resize || a.rows.len() != b.rows.len();
        if g.rows.len() != a.rows.len()
            || !b.is_sound()
            || (structure && (g.rows.iter().any(|r| r.precious) || a.cells().any(|(_, c)| c.span != (1, 1))))
        {
            return Err(unknown());
        }
        let rows = pairs(a, b, true)?;
        let cols = pairs(a, b, false)?;
        if resize {
            if let Some(range) = g.columns.clone() {
                let raw = parse(&self.xml[range.clone()])?;
                if raw.nodes().any(|c| c.name != "gridCol") {
                    return Err(unknown());
                }
                edits.replace(range, columns(b));
            } else {
                edits.insert(g.rows[0].range.start, columns(b));
            }
            if let Some(range) = g.width.clone() {
                let w = width(b.widths.iter().sum());
                edits.replace(range, format!(r#"<w:tblW w:w="{w}" w:type="dxa"/>"#));
            }
        }
        let ranges: Vec<_> = g.rows.iter().map(|r| r.range.clone()).collect();
        for (r, at) in added(&rows, b.rows.len(), &ranges) {
            edits.insert(at, row(b, r, &mut |c| self.cell_body(c))?);
        }
        for (r, line) in g.rows.iter().enumerate() {
            let Some(y) = rows[r] else {
                self.remove(line.range.clone(), edits)?;
                continue;
            };
            if resize {
                if line.cells.len() != cols.len() || line.cells.iter().enumerate().any(|(i, c)| i != c.column) {
                    return Err(unknown());
                }
                let ranges: Vec<_> = line.cells.iter().map(|s| s.range.clone()).collect();
                for (c, at) in added(&cols, b.columns(), &ranges) {
                    edits.insert(at, cell(b, y, c, &mut |c| self.cell_body(c))?);
                }
            }
            for slot in &line.cells {
                let c = slot.column;
                let Some(&col) = cols.get(c) else { return Err(unknown()) };
                let Some(x) = col else {
                    self.remove(slot.range.clone(), edits)?;
                    continue;
                };
                let (old, new) = (&a.rows[r][c], &b.rows[y][x]);
                if old.span != new.span || old.fill != new.fill {
                    return Err(unknown());
                }
                if !same_cell(old, new) {
                    self.body(&slot.units, &of_cell(new), edits)?;
                }
                if resize {
                    let tc = parse(&self.xml[slot.range.clone()])?;
                    if let Some(w) = tc.find(&["tcPr", "tcW"]) {
                        let at = slot.range.start;
                        edits.replace(
                            at + w.range.start..at + w.range.end,
                            format!(r#"<w:tcW w:w="{}" w:type="dxa"/>"#, width(b.widths[x])),
                        );
                    }
                }
            }
        }
        Ok(())
    }
}
