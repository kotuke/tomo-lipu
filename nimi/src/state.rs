//! Состояние редактора текстов и действия пользователя. Отрисовка живёт в `view.rs`.
//!
//! Редактор не знает, в каком окне он стоит: окно реализует [`Host`] и отдаёт ему состояние и
//! открытый документ.

use std::ops::{Deref, DerefMut, Range};
use std::rc::Rc;

use crate::face::{self, Align};
pub use crate::search::finder;
use crate::table::{MOST, Table};
use rune::ClipboardContent;
use rune::{Block, Key, KeyEvent, Mark, TextEdit, Tx};
use shelf::find::Memo;
pub(crate) type CellAt = (u64, (usize, usize));
use shelf::ui::{EDIT_MARK, LINK_FIELD};
use shelf::words::link_url;
use shelf::{Shell, commands};

use crate::text::Text;

pub const EDITOR: &str = "editor";
pub const PAGE: &str = "page";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    Font,
    Size,
    Align,
    Table,
    Style,
    Color,
    Link,
    More,
}

/// Стили абзаца в меню, как в текстовых редакторах.
pub const STYLES: [(&str, Block); 6] = [
    ("Title", Block::Heading(1)),
    ("Heading", Block::Heading(2)),
    ("Subheading", Block::Heading(3)),
    ("Body", Block::Paragraph),
    ("Quote", Block::Quote),
    ("Code", Block::Code),
];

/// Открытое меню и ввод ссылки. Сам документ лежит у окна.
#[derive(Default)]
pub struct Editor {
    pub menu: Option<Menu>,
    /// Адрес в окошке ссылки.
    pub link: TextEdit,
    /// Введённый адрес не похож на адрес.
    pub bad_link: bool,
    /// Что нашлось по запросу.
    pub(crate) found: Memo<Vec<crate::search::Hit>>,
    pub(crate) picked: Option<(Range<usize>, Range<usize>)>,
    pub(crate) size: TextEdit,
}

/// Окно, в котором открыт документ.
pub trait Host: Shell {
    fn parts(&self) -> (&Editor, &Text);
    fn parts_mut(&mut self) -> (&mut Editor, &mut Text);

    fn sight(&self) -> Sight<'_> {
        let (editor, text) = self.parts();
        Sight { editor, text }
    }

    fn desk(&mut self) -> Desk<'_> {
        let (editor, text) = self.parts_mut();
        Desk { editor, text }
    }
}

// --- Поиск ----------------------------------------------------------------------------------------

/// Места, где встретился запрос.
pub fn places<H: Host>(s: &H) -> Rc<Vec<Range<usize>>> {
    Rc::new(crate::search::hits(s).iter().filter(|h| h.cell.is_none()).map(|h| h.range.clone()).collect())
}

fn current(t: &Text) -> &TextEdit {
    t.active_cell().and_then(|(id, at)| t.tables.get(id)?.cell(at)).map_or(&t.edit, |c| &c.edit)
}

pub(crate) fn key(i: usize, (r, c): (usize, usize)) -> String {
    format!("cell-{i}-{r}-{c}")
}

/// Редактор вместе с открытым документом, только для чтения.
#[derive(Clone, Copy)]
pub struct Sight<'a> {
    pub editor: &'a Editor,
    pub text: &'a Text,
}

impl Deref for Sight<'_> {
    type Target = Editor;
    fn deref(&self) -> &Editor {
        self.editor
    }
}

/// Редактор вместе с открытым документом: через него идут все правки человека.
pub struct Desk<'a> {
    pub editor: &'a mut Editor,
    pub text: &'a mut Text,
}

impl Deref for Desk<'_> {
    type Target = Editor;
    fn deref(&self) -> &Editor {
        self.editor
    }
}

impl DerefMut for Desk<'_> {
    fn deref_mut(&mut self) -> &mut Editor {
        self.editor
    }
}

impl<'a> Sight<'a> {
    pub fn edit(&self) -> &'a TextEdit {
        current(self.text)
    }

    pub fn style_name(&self) -> &'static str {
        match self.edit().current_block() {
            Block::Bullet(_) => "Bulleted List",
            Block::Numbered(_) => "Numbered List",
            Block::Rule => "Divider",
            b => STYLES.iter().find(|(_, s)| s.same_kind(b)).map_or("Heading", |(name, _)| name),
        }
    }
}

impl Desk<'_> {
    pub fn edit(&self) -> &TextEdit {
        current(self.text)
    }

    pub fn edit_mut(&mut self) -> &mut TextEdit {
        if let Some((id, at)) = self.text.active_cell()
            && let Some(c) = self.text.tables.get_mut(id).and_then(|t| t.cell_mut(at))
        {
            return &mut c.edit;
        }
        &mut self.text.edit
    }

    /// Окно сейчас покажет другой документ или закроется.
    pub fn leave(&mut self) {
        self.menu = None;
        // Незаконченный ввод иероглифов иначе пропал бы при смене документа.
        self.edit_mut().finish_composition();
        self.text.leave_cell();
        self.picked = None;
    }

    /// Прокручивает документ к последней правке помощника.
    pub fn follow(&mut self, tx: &mut Tx) {
        if commands::here(&*self.text).is_some() {
            tx.scroll_center_unless_visible_in(PAGE, EDIT_MARK);
        }
    }

    /// Открыт другой документ.
    pub fn enter(&mut self, tx: &mut Tx) {
        tx.scroll_to_y(PAGE, 0.0);
        tx.focus(EDITOR, false);
    }

    /// Меняет текст кнопкой или пунктом меню и возвращает курсор в документ.
    pub fn change(&mut self, tx: &mut Tx, f: impl FnOnce(&mut TextEdit)) {
        self.menu = None;
        self.picked = None;
        f(self.edit_mut());
        if let Some((id, at)) = self.text.active_cell()
            && let Some(c) = self.text.tables.get_mut(id).and_then(|t| t.cell_mut(at))
            && c.edit.text.is_empty()
        {
            c.face = face::typing(&c.edit);
        }
        self.focus(tx);
    }

    pub fn mark(&mut self, m: Mark, tx: &mut Tx) {
        self.change(tx, |e| e.toggle_mark(m));
    }

    pub fn block(&mut self, b: Block, tx: &mut Tx) {
        self.change(tx, |e| e.toggle_block(b));
    }

    /// Убирает начертания, цвет, ссылки и стиль абзаца у выделения.
    pub fn clear_formatting(&mut self, tx: &mut Tx) {
        self.change(tx, |e| {
            e.undo_group(|e| {
                e.set_block(Block::Paragraph);
                for m in [Mark::Bold, Mark::Italic, Mark::Underline, Mark::Strike, Mark::Code] {
                    e.remove_mark(&m);
                }
                e.set_color(None);
                e.set_link(None);
            });
        });
    }

    pub fn open_link(&mut self, tx: &mut Tx) {
        let url = self.edit().active_link().unwrap_or_default().to_owned();
        self.link.replace_text(url);
        let end = self.link.text.len();
        self.link.set_selection(0, end);
        self.bad_link = false;
        self.menu = Some(Menu::Link);
        tx.focus_when_shown(LINK_FIELD, false);
    }

    pub fn link_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        self.bad_link = false;
        if ev.key == Key::Enter {
            self.apply_link(tx);
            return true;
        }
        false
    }

    /// Пустой адрес снимает ссылку. Без выделения адрес вставляется сам и становится ссылкой.
    pub fn apply_link(&mut self, tx: &mut Tx) {
        let typed = self.link.text.trim().to_owned();
        if typed.is_empty() {
            return self.change(tx, |e| e.set_link(None));
        }
        let Some(url) = link_url(&typed) else {
            self.bad_link = true;
            return;
        };
        self.change(tx, |e| {
            e.undo_group(|e| {
                let (a, b) = e.range();
                if a == b && e.active_link().is_none() {
                    e.insert(&typed);
                    e.set_selection(a, a + typed.len());
                    e.set_link(Some(&url));
                    e.set_caret(a + typed.len());
                } else {
                    e.set_link(Some(&url));
                }
            });
        });
    }
}

impl Desk<'_> {
    pub(crate) fn focus(&self, tx: &mut Tx) {
        if let Some((id, at)) = self.text.active_cell()
            && let Some(i) = self.text.anchors().iter().position(|(_, n)| *n == id)
        {
            tx.focus_when_shown(key(i, at), false);
        } else {
            tx.focus(EDITOR, false);
        }
    }

    pub(crate) fn typeface(&mut self, font: Option<&str>, size: Option<u16>, tx: &mut Tx) {
        let styles = self.text.styles.clone();
        self.change(tx, |e| {
            let (a, b) = e.range();
            let all = face::paragraphs(e);
            let touched = &all[face::touched(&all, (a, b))];
            let apply = |f: &mut face::Face, block: Block| {
                let base = styles.of(block);
                if let Some(font) = font {
                    f.font = (!font.eq_ignore_ascii_case(&base.font)).then(|| font.to_owned());
                }
                if let Some(n) = size {
                    f.size = (n != base.size).then_some(n);
                }
            };
            // У выделенных абзацев могут быть разные шрифты по умолчанию.
            e.undo_group(|e| {
                let mut marks = e.marks().to_vec();
                for p in touched {
                    let r = if a == b { p.range.clone() } else { a.max(p.range.start)..b.min(p.range.end) };
                    face::recolor(&mut marks, r, |f| apply(f, e.blocks()[p.lines.start]));
                }
                e.set_marks(marks);
                if font.is_some() {
                    if a == b {
                        let r = &touched[0].range;
                        e.set_selection(r.start, r.end);
                    }
                    e.remove_mark(&Mark::Code);
                    if a == b {
                        e.set_caret(a);
                    }
                }
                if a == b {
                    let block = e.current_block();
                    face::change(e, |f| apply(f, block));
                }
            });
        });
    }

    pub(crate) fn apply_size(&mut self, tx: &mut Tx) {
        let Ok(n) = self.size.text.trim().replace(',', ".").parse::<f32>() else { return };
        if (1.0..=1638.0).contains(&n) {
            self.typeface(None, Some((n * 2.).round() as u16), tx);
        }
    }

    pub(crate) fn table(&mut self, op: &str, tx: &mut Tx) {
        self.menu = None;
        self.text.mend_all();
        let Some((id, (r, c))) = self.text.active_cell() else {
            if op == "Insert Table" {
                let id = self.text.insert_table(Table::new(3, 3));
                self.text.enter_cell(id, (0, 0));
                self.focus(tx);
            }
            return;
        };
        let Some(t) = self.text.tables.get(id) else { return };
        let (h, w) = (t.rows.len(), t.columns());
        let (rows, cols) = self.editor.picked.take().unwrap_or_else(|| t.block((r, c), (r, c)));
        let mut at = (r, c);
        if op == "Delete Table" || (op == "Delete Row" && rows.len() == h) || (op == "Delete Column" && cols.len() == w) {
            self.text.remove_table(id);
        } else if op.starts_with("Select ") {
            let (a, b) = match op {
                "Select Row" => ((r, 0), (r, w - 1)),
                "Select Column" => ((0, c), (h - 1, c)),
                _ => ((0, 0), (h - 1, w - 1)),
            };
            self.picked = Some(t.block(a, b));
        } else if let Some(next) = self.text.change_table(id, |t| match op {
            "Add Row Above" | "Add Row Below" if (h + 1) * w <= MOST => {
                at.0 = if op == "Add Row Above" { rows.start } else { rows.end };
                t.insert_row(at.0, r);
            }
            "Add Column Before" | "Add Column After" if h * (w + 1) <= MOST => {
                at.1 = if op == "Add Column Before" { cols.start } else { cols.end };
                t.insert_column(at.1, c);
            }
            "Delete Row" => {
                t.remove_rows(rows);
                at.0 = r.min(t.rows.len() - 1);
            }
            "Delete Column" => {
                t.remove_columns(cols);
                at.1 = c.min(t.columns() - 1);
            }
            _ => {}
        }) && let Some(t) = self.text.tables.get(next)
        {
            self.text.enter_cell(next, t.owner(at));
        }
        self.focus(tx);
    }

    pub(crate) fn preview(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if self.menu.is_some() || !tx.focused().is_some_and(|k| k == EDITOR || k.starts_with("cell-")) {
            return false;
        }
        if let Key::Command(c) = ev.key
            && ev.mods.shift
        {
            let a = match c.to_ascii_lowercase() {
                'l' => Align::Start,
                'e' => Align::Center,
                'r' => Align::End,
                'j' => Align::Justify,
                _ => return false,
            };
            self.change(tx, |e| face::set_align(e, a));
            return true;
        }
        let Some((id, at)) = self.text.active_cell() else { return false };
        if matches!(ev.key, Key::Command('z' | 'Z')) && self.edit().history_len().0 == 0 && !ev.mods.shift {
            self.text.leave_cell();
            self.text.edit.undo();
            self.focus(tx);
            return true;
        }
        if self.picked.is_some()
            && let Key::Command(ch @ ('c' | 'x')) = ev.key
            && let Some(content) = self.copy(ch == 'x')
        {
            tx.copy_rich(content);
            return true;
        }
        self.picked = None;
        match ev.key {
            Key::Tab | Key::Escape => {
                if ev.key == Key::Tab
                    && let Some(next) = self.text.tables.get(id).and_then(|t| t.step(at, !ev.mods.shift))
                {
                    self.text.enter_cell(id, next);
                    let e = self.edit_mut();
                    e.set_selection(0, e.text.len());
                } else if ev.key == Key::Tab && !ev.mods.shift {
                    self.table("Add Row Below", tx);
                    if let Some((id, (r, _))) = self.text.active_cell() {
                        self.text.enter_cell(id, (r, 0));
                    }
                } else {
                    self.text.leave_cell();
                    if let Some((r, _)) = self.text.anchors().into_iter().find(|(_, n)| *n == id) {
                        self.text.edit.set_caret(if ev.mods.shift { r.start } else { r.end + 1 });
                    }
                }
                self.focus(tx);
                true
            }
            _ => false,
        }
    }

    pub(crate) fn copy(&mut self, cut: bool) -> Option<ClipboardContent> {
        if let Some((id, _)) = self.text.active_cell()
            && let Some((rows, cols)) = self.picked.clone()
        {
            let t = self.text.tables.get(id)?;
            let out = ClipboardContent::new(t.to_plain(rows.clone(), cols.clone())).with_html(t.to_html(rows.clone(), cols.clone()));
            if cut {
                let (_, at) = self.text.active_cell()?;
                if let Some(next) = self.text.change_table(id, |t| {
                    for row in &mut t.rows[rows] {
                        for c in &mut row[cols.clone()] {
                            c.edit.replace_text("");
                        }
                    }
                }) {
                    self.text.enter_cell(next, at);
                }
                self.picked = None;
            }
            return Some(out);
        }
        let (a, b) = self.edit().range();
        if a == b {
            return None;
        }
        let mut plain = String::new();
        let mut html = String::new();
        let mut from = a;
        if self.text.active_cell().is_none() {
            for (r, id) in self.text.anchors().into_iter().filter(|(r, _)| r.start >= a && r.end <= b) {
                let t = self.text.tables.get(id)?;
                plain += &self.text.edit.text[from..r.start];
                html += &face::html_range(&self.text.edit, from..r.start);
                plain += &t.to_plain(0..t.rows.len(), 0..t.columns());
                html += &t.to_html(0..t.rows.len(), 0..t.columns());
                from = r.end;
            }
        }
        plain += &self.edit().text[from..b];
        html += &face::html_range(self.edit(), from..b);
        if cut {
            self.edit_mut().insert("");
        }
        Some(ClipboardContent::new(plain).with_html(html))
    }

    pub(crate) fn paste(&mut self, c: &ClipboardContent) -> bool {
        let Some(html) = c.html() else { return false };
        let table = html.to_ascii_lowercase().contains("<table");
        if !table && !["font-family:", "font-size:", "text-align:", "color:"].iter().any(|k| html.contains(k)) {
            return false;
        }
        if table && self.text.active_cell().is_some() {
            return false;
        }
        let mut pasted = Text::from_html(html);
        if table && pasted.anchors().is_empty() {
            return false;
        }
        let mut marks = pasted.edit.marks().to_vec();
        for m in &mut marks {
            if let Some(id) = crate::table::id_of(&m.mark)
                && let Some(t) = pasted.tables.get(id)
            {
                m.mark = crate::table::mark(self.text.tables.add(t.clone()));
            }
        }
        pasted.edit.set_marks(marks);
        pasted.edit.set_selection(0, pasted.edit.text.len());
        let Some(slice) = pasted.edit.extract_drag_slice() else { return false };
        self.edit_mut().undo_group(|e| {
            let (a, b) = e.range();
            if a != b {
                e.insert("");
            }
            e.insert_drag_slice_at(a, &slice);
            crate::table::part_lines(e);
        });
        true
    }
}
