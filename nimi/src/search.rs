//! Совпадения идут в порядке чтения. Позиции внутри ячейки относятся к её собственному полю.
use super::state::*;
use rune::Tx;
use shelf::find::{self, FOUND_MARK, Finder, Found};
use std::ops::Range;
use std::rc::Rc;

#[derive(Clone)]
pub(crate) struct Hit {
    pub cell: Option<CellAt>,
    pub range: Range<usize>,
    offset: usize,
}

pub(crate) fn hits<H: Host>(s: &H) -> Rc<Vec<Hit>> {
    let Some(q) = s.library().find.query() else { return Rc::default() };
    let t = s.sight().text;
    let anchors = t.anchors();
    let texts: Vec<_> = anchors.iter().filter_map(|(_, id)| t.tables.get(*id)).flat_map(|t| t.cells().map(|(_, c)| &c.edit.text)).collect();
    s.sight().found.get((&t.edit.text, &anchors, texts, q.key()), || {
        let mut all: Vec<_> = q
            .places(&t.edit.text)
            .into_iter()
            .filter(|r| !t.edit.text[r.clone()].contains(crate::table::ANCHOR))
            .map(|range| Hit { offset: range.start, cell: None, range })
            .collect();
        for (r, id) in &anchors {
            let Some(table) = t.tables.get(*id) else { continue };
            for (at, c) in table.cells() {
                all.extend(q.places(&c.edit.text).into_iter().map(|range| Hit { cell: Some((*id, at)), offset: r.start, range }));
            }
        }
        all.sort_by_key(|h| h.offset);
        all
    })
}

fn selected(s: Sight, all: &[Hit]) -> Option<usize> {
    let (a, b) = s.edit().range();
    all.iter().position(|h| h.cell == s.text.active_cell() && h.range == (a..b))
}

fn seek<H: Host>(s: &mut H, to: find::Seek, tx: &mut Tx) {
    let all = hits(s);
    let now = s.sight();
    let at = now.edit().range().0;
    let (offset, cell) = now
        .text
        .active_cell()
        .and_then(|(id, pos)| now.text.anchors().into_iter().find(|(_, i)| *i == id).map(|(r, _)| (r.start, Some(pos))))
        .unwrap_or((at, None));
    let after = all.partition_point(|h| (h.offset, h.cell.map(|(_, p)| p), h.range.start) < (offset, cell, at));
    let Some(i) = to.pick(all.len(), selected(now, &all), after) else { return };
    let h = &all[i];
    let mut d = s.desk();
    d.picked = None;
    if let Some((id, at)) = h.cell {
        d.text.enter_cell(id, at);
    } else {
        d.text.leave_cell();
    }
    d.edit_mut().set_selection(h.range.start, h.range.end);
    tx.scroll_center_unless_visible_in(PAGE, FOUND_MARK);
}

fn replace<H: Host>(s: &mut H, all: bool, _: &mut Tx) -> usize {
    let places = hits(s);
    let with = s.library().find.with.text.clone();
    let mut d = s.desk();
    if !all {
        let Some(i) = selected(Sight { editor: d.editor, text: d.text }, &places) else { return 0 };
        return find::swap(d.edit_mut(), std::slice::from_ref(&places[i].range), false, |_| with.clone());
    }
    d.text.leave_cell();
    let t = &mut *d.text;
    let anchors = t.anchors();
    let ranges = |cell| places.iter().filter(|h| h.cell == cell).map(|h| h.range.clone()).collect::<Vec<_>>();
    t.edit.undo_group(|e| {
        for (_, id) in anchors {
            let Some(mut table) = t.tables.get(id).cloned() else { continue };
            let mut changed = false;
            for (i, row) in table.rows.iter_mut().enumerate() {
                for (j, c) in row.iter_mut().enumerate() {
                    changed |= find::swap(&mut c.edit, &ranges(Some((id, (i, j)))), true, |_| with.clone()) > 0;
                }
            }
            if changed {
                crate::settle::swap(e, id, t.tables.add(table));
            }
        }
        find::swap(e, &ranges(None), true, |_| with.clone());
    });
    places.len()
}

pub fn finder<H: Host>() -> Finder<H> {
    Finder {
        found: |s| {
            let all = hits(s);
            Found { count: all.len(), at: selected(s.sight(), &all) }
        },
        seek,
        swap: replace,
        seed: |s| s.sight().edit().selected().to_owned(),
        leave: |s, tx| s.desk().focus(tx),
    }
}
