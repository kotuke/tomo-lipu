//! Порядок после правки. Поле ввода меняет текст само и про таблицы и выравнивание не знает, поэтому
//! приложение приводит документ в порядок сразу после него: новый абзац получает вид прежнего,
//! таблица остаётся на своей строке, а правка в ячейке становится шагом отмены всего документа.

use std::ops::Range;

use rune::{MarkRange, TextEdit};

use crate::face::{Align, Face, Paragraph, face_at, paragraphs, recolor, typing};
use crate::table::{self, Cell, Table, anchors, id_of};
use crate::text::Text;

/// Каким текст был в прошлый раз.
#[derive(Clone, Default)]
pub(crate) struct Seen {
    text: String,
    paragraphs: Vec<Paragraph>,
    headings: Vec<bool>,
    faces: Vec<MarkRange>,
    redo: usize,
    caret: Option<(usize, usize)>,
}

impl Seen {
    pub fn new(edit: &TextEdit) -> Self {
        Self {
            text: edit.text.clone(),
            paragraphs: paragraphs(edit),
            headings: edit.blocks().iter().map(|b| b.is_heading()).collect(),
            faces: edit.marks().iter().filter(|m| m.mark.color_hex().is_some()).cloned().collect(),
            redo: edit.history_len().1,
            caret: Some(edit.range()),
        }
    }

    fn face_at(&self, at: usize) -> Face {
        let i = self.faces.partition_point(|m| m.end <= at);
        self.faces.get(i).filter(|m| m.start <= at).and_then(|m| Face::of_mark(&m.mark)).unwrap_or_default()
    }
}

/// Ячейка, в которой стоит курсор.
pub(crate) struct Active {
    pub id: u64,
    pub at: (usize, usize),
    /// Какая ячейка была до первой правки.
    before: Cell,
    /// Правка уже стала шагом отмены документа.
    noted: bool,
    seen: Seen,
}

#[derive(Default)]
pub(crate) struct Settling {
    seen: Option<Seen>,
    pub active: Option<Active>,
}

/// Поправляет абзацы, которых коснулась правка. `true`, если что-то пришлось менять.
fn mend(edit: &mut TextEdit, seen: &mut Seen, spare: &Face) -> bool {
    if edit.is_composing() {
        return false;
    }
    let caret = edit.range();
    let mut carried = None;
    let mut changed = false;
    if edit.text != seen.text {
        // Отмена возвращает прежний вид сама.
        if edit.history_len().1 <= seen.redo {
            (changed, carried) = follow(edit, seen);
        }
        *seen = Seen::new(edit);
    } else if seen.caret == Some(caret)
        && edit.marks().iter().filter(|m| m.mark.color_hex().is_some()).eq(&seen.faces)
        && edit.blocks().iter().map(|b| b.is_heading()).eq(seen.headings.iter().copied())
    {
        return false;
    } else {
        *seen = Seen::new(edit);
    }
    // Пустой абзац хранит вид в своём переводе строки: курсор берёт его оттуда.
    let (a, b) = caret;
    let line = edit.line_range(edit.line_of_byte(a));
    if a == b && line.is_empty() && typing(edit) == Face::default() {
        let own = if a < edit.text.len() { face_at(edit, a) } else { Face::default() };
        let own = if own == Face::default() { carried.unwrap_or_default() } else { own };
        let own = if own == Face::default() && edit.text.is_empty() { spare.clone() } else { own };
        if let Some(m) = own.mark() {
            edit.set_mark(m);
            changed = true;
        }
    }
    changed
}

/// Переносит вид через место правки. Возвращает ещё вид для нового пустого абзаца.
fn follow(edit: &mut TextEdit, seen: &Seen) -> (bool, Option<Face>) {
    let (old, new) = (seen.text.as_str(), edit.text.as_str());
    let head: usize = old.chars().zip(new.chars()).take_while(|(a, b)| a == b).map(|(c, _)| c.len_utf8()).sum();
    let rest = old.len().min(new.len()) - head;
    let mut tail = 0;
    for (a, b) in old.chars().rev().zip(new.chars().rev()) {
        if a != b || tail + a.len_utf8() > rest {
            break;
        }
        tail += a.len_utf8();
    }
    let gone = head..old.len() - tail;
    let came = head..new.len() - tail;
    let of = |all: &[Paragraph], at: usize| all.partition_point(|p| p.range.start <= at).saturating_sub(1);
    let was = &seen.paragraphs[of(&seen.paragraphs, head)];
    let now = paragraphs(edit);
    let first = of(&now, head);
    let last = of(&now, came.end).max(first);
    let heading = seen.headings.get(was.lines.start).copied().unwrap_or(false);
    // Абзац убрали целиком: на его месте следующий, со своим видом.
    let whole = was.range.start == head && was.range.end <= gone.end && !was.range.is_empty() && !gone.is_empty();
    let own = |r: Range<usize>| edit.marks().iter().any(|m| m.start < r.end && m.end > r.start && m.mark.color_hex().is_some());
    let bare = !came.is_empty() && !own(came.clone());
    let blocks = edit.blocks();
    let mut wants: Vec<(Range<usize>, Align)> = Vec::new();
    for (i, p) in now.iter().enumerate().take(last + 1).skip(first) {
        let after_heading = heading && i > first && !blocks[p.lines.start].is_heading();
        let align = match () {
            () if was.range.is_empty() && !bare => continue,
            () if whole && i == first && gone.len() > came.len() => continue,
            () if after_heading => Align::Start,
            () if i == first => was.align,
            () if bare => was.align,
            () => continue,
        };
        if p.align != align && !p.range.is_empty() {
            wants.push((p.range.clone(), align));
        }
    }
    let mut faces: Vec<(Range<usize>, Face)> = Vec::new();
    // Набранное перед словом выглядит как это слово.
    let next = seen.face_at(head);
    let starts = head == was.range.start && old[head..].chars().next().is_some_and(|c| c != '\n');
    if bare && starts && (next.font.is_some() || next.size.is_some()) {
        let end = new[came.clone()].find('\n').map_or(came.end, |n| head + n);
        faces.push((head..end, next));
    }
    let carried = (!came.is_empty() && !heading && head > 0).then(|| Face { color: None, ..seen.face_at(head - 1) });
    if wants.is_empty() && faces.is_empty() {
        return (false, carried);
    }
    let mut marks = edit.marks().to_vec();
    for (r, align) in wants {
        recolor(&mut marks, r, |f| f.align = align);
    }
    for (r, face) in faces {
        recolor(&mut marks, r, |f| (f.font, f.size) = (face.font.clone(), face.size));
    }
    edit.set_marks(marks);
    (true, carried)
}

/// Меняет номер у метки таблицы. Это шаг отмены: она вернёт и прежнюю таблицу.
pub(crate) fn swap(edit: &mut TextEdit, from: u64, to: u64) {
    edit.undo_group(|e| {
        let mut marks = e.marks().to_vec();
        for m in marks.iter_mut().filter(|m| id_of(&m.mark) == Some(from)) {
            m.mark = table::mark(to);
        }
        e.set_marks(marks);
    });
}

impl Text {
    /// Приводит документ в порядок после правки. `true`, если окно нужно перерисовать.
    pub(crate) fn mend_all(&mut self) -> bool {
        let mut changed = self.mend_tables();
        let mut seen = self.desk.seen.take().unwrap_or_else(|| Seen::new(&self.edit));
        changed |= mend(&mut self.edit, &mut seen, &Face::default());
        self.desk.seen = Some(seen);
        changed | self.mend_cell()
    }

    /// У каждой метки своя таблица и своя строка.
    fn mend_tables(&mut self) -> bool {
        let all = anchors(&self.edit);
        if all.is_empty() || self.edit.is_composing() {
            return false;
        }
        let mut changed = false;
        let mut known: Vec<u64> = Vec::new();
        let mut marks = None;
        for (r, id) in &all {
            if known.contains(id) {
                // Метку вставили второй раз: копия живёт отдельно.
                if let Some(copy) = self.tables.get(*id).cloned() {
                    let new = self.tables.add(copy);
                    let marks: &mut Vec<MarkRange> = marks.get_or_insert_with(|| self.edit.marks().to_vec());
                    for m in marks.iter_mut().filter(|m| m.range() == *r && id_of(&m.mark).is_some()) {
                        m.mark = table::mark(new);
                    }
                }
            }
            known.push(*id);
        }
        if let Some(marks) = marks {
            self.edit.set_marks(marks);
            changed = true;
        }
        changed | table::part_lines(&mut self.edit)
    }

    fn mend_cell(&mut self) -> bool {
        let Some(active) = &mut self.desk.active else { return false };
        let Some(cell) = self.tables.get_mut(active.id).and_then(|t| t.cell_mut(active.at)) else {
            self.desk.active = None;
            return true;
        };
        let was = &active.before;
        // Ячейку очистили: вид запоминает она сама.
        if cell.edit.text.is_empty() && !active.seen.text.is_empty() {
            let face = Face { color: None, ..active.seen.face_at(active.seen.text.len() - 1) };
            cell.face = Face { align: active.seen.paragraphs.last().map_or(face.align, |p| p.align), ..face };
        }
        let spare = cell.face.clone();
        let mut changed = mend(&mut cell.edit, &mut active.seen, &spare);
        if !active.noted && *cell != *was {
            let new = self.tables.get(active.id).cloned().map(|t| self.tables.add(t));
            if let (Some(new), Some(old)) = (new, self.tables.get_mut(active.id).and_then(|t| t.cell_mut(active.at))) {
                *old = active.before.clone();
                swap(&mut self.edit, active.id, new);
                active.id = new;
                active.noted = true;
                changed = true;
            }
        }
        changed
    }

    /// Курсор встал в ячейку.
    pub fn enter_cell(&mut self, id: u64, at: (usize, usize)) {
        if self.desk.active.as_ref().is_some_and(|a| a.id == id && a.at == at) {
            return;
        }
        self.leave_cell();
        let Some(t) = self.tables.get(id) else { return };
        let Some(cell) = t.cell(at) else { return };
        let mut seen = Seen::new(&cell.edit);
        // Первый проход ещё должен дать пустой ячейке её вид.
        seen.caret = None;
        self.desk.active = Some(Active { id, at, before: cell.clone(), noted: false, seen });
    }

    /// Курсор ушёл из ячейки: её правки уже шаг отмены документа.
    pub fn leave_cell(&mut self) {
        self.mend_cell();
        let Some(a) = self.desk.active.take() else { return };
        if let Some(c) = self.tables.get_mut(a.id).and_then(|t| t.cell_mut(a.at)) {
            c.edit.finish_composition();
            c.edit.clear_history();
            let (_, end) = c.edit.range();
            c.edit.set_caret(end);
        }
    }

    /// Номер таблицы и место ячейки, где стоит курсор.
    pub fn active_cell(&self) -> Option<(u64, (usize, usize))> {
        self.desk.active.as_ref().map(|a| (a.id, a.at))
    }

    /// Правит таблицу как один шаг отмены. Возвращает её новый номер.
    pub fn change_table(&mut self, id: u64, f: impl FnOnce(&mut Table)) -> Option<u64> {
        let place = self.anchors().into_iter().position(|(_, i)| i == id)?;
        self.leave_cell();
        let id = self.anchors().get(place)?.1;
        let mut t = self.tables.get(id)?.clone();
        f(&mut t);
        if self.tables.get(id) == Some(&t) {
            return Some(id);
        }
        let new = self.tables.add(t);
        swap(&mut self.edit, id, new);
        Some(new)
    }

    /// Вставляет таблицу у курсора отдельной строкой. Возвращает её номер.
    pub fn insert_table(&mut self, t: Table) -> u64 {
        let id = self.tables.add(t);
        self.edit.undo_group(|e| {
            let line = e.line_range(e.line_of_byte(e.range().1));
            // Пустую строку таблица занимает, а у начатой встаёт ниже.
            if !line.is_empty() {
                let prior = face_at(e, line.end.min(e.text.len().saturating_sub(1)));
                e.set_caret(line.end);
                e.clear_typing_style();
                e.insert("\n");
                let mut marks = e.marks().to_vec();
                recolor(&mut marks, line.end..line.end + 1, |f| *f = prior.clone());
                e.set_marks(marks);
            }
            put_anchor(e, id);
            table::part_lines(e);
        });
        id
    }

    pub fn remove_table(&mut self, id: u64) {
        self.leave_cell();
        let Some((r, _)) = anchors(&self.edit).into_iter().find(|(_, i)| *i == id) else { return };
        self.edit.undo_group(|e| {
            // Строку метки забираем вместе с ней.
            let end = if e.text[r.end..].starts_with('\n') { r.end + 1 } else { r.end };
            e.set_selection(r.start, end);
            e.insert("");
        });
    }
}

fn put_anchor(e: &mut TextEdit, id: u64) {
    let (a, b) = e.range();
    e.insert_pill(
        match table::mark(id) {
            rune::Mark::Pill(id) => id,
            _ => String::new(),
        },
        table::ANCHOR,
    );
    // Метка не наследует вид соседнего текста.
    let mut marks = e.marks().to_vec();
    let at = a.min(b);
    recolor(&mut marks, at..at + table::ANCHOR.len(), |f| *f = Face::default());
    e.set_marks(marks);
}

#[cfg(test)]
fn is_face_default(edit: &TextEdit) -> bool {
    typing(edit) == Face::default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::face;
    use rune::Block;

    fn aligns(t: &Text) -> Vec<&'static str> {
        paragraphs(&t.edit).into_iter().map(|p| p.align.name()).collect()
    }

    fn text(s: &str) -> Text {
        let mut t = Text::new(TextEdit::new(s));
        t.mend_all();
        t
    }

    fn typed(t: &mut Text, s: &str) {
        t.edit.insert(s);
        t.mend_all();
    }

    #[test]
    fn new_paragraphs_keep_the_look_of_the_previous_one() {
        let mut t = text("one");
        t.edit.set_selection(0, 3);
        face::set_align(&mut t.edit, Align::Center);
        face::change(&mut t.edit, |f| f.size = Some(30));
        t.edit.set_caret(3);
        t.mend_all();
        typed(&mut t, "\n");
        assert_eq!(typing(&t.edit).size, Some(30));
        typed(&mut t, "two");
        assert_eq!(aligns(&t), ["center", "center"]);
        assert_eq!(face_at(&t.edit, 5).size, Some(30));
        // Слово в начале абзаца перенимает вид следующего за ним.
        t.edit.set_caret(4);
        t.mend_all();
        typed(&mut t, "a ");
        assert_eq!(face_at(&t.edit, 4).size, Some(30));
        // Соединённый абзац выровнен как первый.
        t.edit.set_selection(4, 4);
        t.edit.toggle_mark(rune::Mark::Bold);
        t.edit.set_selection(0, 0);
        let mut t = text("left\nright");
        t.edit.set_caret(6);
        face::set_align(&mut t.edit, Align::End);
        t.mend_all();
        t.edit.set_selection(4, 5);
        typed(&mut t, "");
        assert_eq!((t.edit.text.as_str(), aligns(&t)), ("leftright", vec!["left"]));
        t.edit.undo();
        t.mend_all();
        assert_eq!(aligns(&t), ["left", "right"]);
        // А убранный целиком абзац своего вида следующему не оставляет.
        t.edit.set_selection(0, 5);
        typed(&mut t, "");
        assert_eq!(aligns(&t), ["right"]);
    }

    #[test]
    fn text_after_a_centred_title_is_plain() {
        let mut t = text("Title");
        t.edit.set_block(Block::Heading(1));
        face::set_align(&mut t.edit, Align::Center);
        t.edit.set_caret(5);
        t.mend_all();
        t.edit.key(&rune::KeyEvent { key: rune::Key::Enter, mods: Default::default() }, None);
        t.mend_all();
        typed(&mut t, "body");
        assert_eq!(t.edit.blocks(), [Block::Heading(1), Block::Paragraph]);
        assert_eq!(aligns(&t), ["center", "left"]);
    }

    #[test]
    fn a_table_keeps_its_line_and_undo_brings_everything_back() {
        let mut t = text("above\nbelow");
        t.edit.set_caret(2);
        let id = t.insert_table(Table::new(2, 2));
        t.mend_all();
        assert_eq!(t.edit.text, "above\n\u{FFFC}\nbelow");
        t.edit.undo();
        assert_eq!((t.edit.text.as_str(), t.anchors().len()), ("above\nbelow", 0));
        t.edit.redo();
        t.mend_all();
        // Текст, попавший на строку таблицы, уходит на свою.
        t.edit.set_caret(9);
        typed(&mut t, "x");
        assert_eq!(t.edit.text, "above\n\u{FFFC}\nx\nbelow");
        // Правка в ячейке это шаг отмены документа.
        t.enter_cell(id, (0, 0));
        t.tables.get_mut(id).unwrap().cell_mut((0, 0)).unwrap().edit.insert("cell");
        assert!(t.mend_all());
        t.leave_cell();
        let now = t.anchors()[0].1;
        assert_ne!(now, id);
        assert_eq!(t.tables.get(now).unwrap().rows[0][0].edit.text, "cell");
        t.edit.undo();
        assert_eq!(t.tables.get(t.anchors()[0].1).unwrap().rows[0][0].edit.text, "");
        t.edit.redo();
        let now = t.anchors()[0].1;
        let wide = t.change_table(now, |t| t.insert_column(1, 0)).unwrap();
        assert_eq!(t.tables.get(wide).unwrap().columns(), 3);
        t.edit.undo();
        assert_eq!(t.tables.get(t.anchors()[0].1).unwrap().columns(), 2);
        t.remove_table(now);
        assert_eq!(t.edit.text, "above\nx\nbelow");
        t.edit.undo();
        assert_eq!(t.anchors().len(), 1);
    }

    #[test]
    fn a_copied_table_is_a_separate_one() {
        let mut t = text("a");
        let id = t.insert_table(Table::new(1, 1));
        t.mend_all();
        let r = t.anchors()[0].0.clone();
        let slice = {
            t.edit.set_selection(r.start, r.end);
            t.edit.extract_drag_slice().unwrap()
        };
        let end = t.edit.text.len();
        t.edit.insert_drag_slice_at(end, &slice);
        t.mend_all();
        let ids: Vec<u64> = t.anchors().into_iter().map(|(_, i)| i).collect();
        assert_eq!(ids.len(), 2);
        assert!(ids[0] == id && ids[1] != id);
        assert!(t.edit.text.ends_with('\n'), "за таблицей есть куда поставить курсор");
    }

    #[test]
    fn an_empty_cell_remembers_its_look() {
        let mut t = text("");
        let mut table = Table::new(1, 1);
        table.rows[0][0].face = Face { size: Some(28), align: Align::End, ..Face::default() };
        let id = t.insert_table(table);
        t.enter_cell(id, (0, 0));
        t.mend_all();
        let cell = |t: &Text| t.tables.get(t.active_cell().unwrap().0).unwrap().rows[0][0].clone();
        assert!(!is_face_default(&cell(&t).edit));
        let edit = |t: &mut Text, s: &str| {
            let id = t.active_cell().unwrap().0;
            t.tables.get_mut(id).unwrap().cell_mut((0, 0)).unwrap().edit.insert(s);
            t.mend_all();
        };
        edit(&mut t, "12");
        assert_eq!((cell(&t).last_face().size, paragraphs(&cell(&t).edit)[0].align), (Some(28), Align::End));
        let now = t.active_cell().unwrap().0;
        t.tables.get_mut(now).unwrap().cell_mut((0, 0)).unwrap().edit.set_selection(0, 2);
        edit(&mut t, "");
        assert_eq!(cell(&t).face.align, Align::End);
    }
}
