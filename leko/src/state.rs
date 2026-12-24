//! Состояние окна и все действия пользователя. Отрисовка живёт в `view.rs`.

use std::cell::Cell;
use std::rc::Rc;

use rune::{Color, Drag, Key, KeyEvent, Phase, ScrollPos, TextEdit, Tx};
use shelf::ui::Theme;
use shelf::{Doc, Library, Shell, library_folder};

use crate::formula::{COLS, Pos, ROWS, Range};
use crate::samples;
use crate::sheet::{HAlign, Sheet, Style};

pub const GUTTER: f32 = 44.0;
pub const HEADER: f32 = 24.0;
pub const ROW: f32 = 26.0;
pub const MIN_COL: f32 = 28.0;

pub const GRID: &str = "grid";
pub const CELL_FIELD: &str = "cell-field";
pub const BAR_FIELD: &str = "bar-field";

/// Содержимое документа: лист и ширина его столбцов.
pub struct Book {
    pub sheet: Sheet,
    pub widths: [f32; COLS],
}

impl Default for Book {
    fn default() -> Self {
        Self::new(Sheet::default())
    }
}

impl Book {
    pub fn new(sheet: Sheet) -> Self {
        Self { sheet, widths: [104.0; COLS] }
    }

    /// Левый край столбца в координатах области ячеек, без полосы с номерами строк.
    pub fn col_x(&self, col: usize) -> f32 {
        self.widths[..col].iter().sum()
    }

    fn col_at(&self, x: f32) -> usize {
        let mut right = 0.0;
        self.widths
            .iter()
            .position(|w| {
                right += w;
                x < right
            })
            .unwrap_or(COLS - 1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Cell,
    Bar,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Editing {
    pub pos: Pos,
    pub place: Place,
    /// Правка началась с набора текста: стрелки завершают её, а не двигают курсор.
    pub quick: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    Format,
    Color,
    Fill,
    More,
}

struct Copied {
    from: Range,
    /// Показанный текст: так узнаём, что в системном буфере всё ещё наша копия.
    text: String,
    cells: Vec<Vec<(String, Style)>>,
    /// Вырезанные формулы переезжают как есть, скопированные сдвигают ссылки.
    cut: bool,
}

pub struct App {
    pub library: Library<Book>,
    /// Активная ячейка: с неё началось выделение.
    pub anchor: Pos,
    /// Противоположный угол выделения.
    pub head: Pos,
    pub editing: Option<Editing>,
    /// Текст строки формул. Вне правки совпадает с содержимым активной ячейки.
    pub field: TextEdit,
    pub menu: Option<Menu>,
    /// Область, на которую сейчас тянут маркер заполнения.
    pub filling: Option<Range>,
    /// Положение прокрутки: пишет сам Rune в момент кадра, читают обработчики.
    pub scroll: Rc<Cell<ScrollPos>>,
    /// Что скопировано изнутри приложения: по нему вставка сдвигает формулы.
    copied: Option<Copied>,
}

impl Default for App {
    /// Примеры в памяти, без файлов: для тестов и снимков.
    fn default() -> Self {
        Self::new(Library::new(samples::all(0)))
    }
}

impl App {
    /// Листы пользователя с диска.
    pub fn open() -> Self {
        let now = rune::time::system_now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        match library_folder(Self::NAME) {
            Some(folder) => Self::new(Library::open(folder, || samples::all(now)).with_google(Self::NAME).with_icloud(None).with_updates(Self::NAME)),
            None => Self::default(),
        }
    }

    fn new(library: Library<Book>) -> Self {
        let mut app = Self {
            library,
            anchor: Pos::default(),
            head: Pos::default(),
            editing: None,
            field: TextEdit::default(),
            menu: None,
            filling: None,
            scroll: Rc::default(),
            copied: None,
        };
        app.sync_field();
        app
    }
}

impl App {
    pub fn doc(&self) -> &Doc<Book> {
        self.library.doc()
    }

    pub fn sheet(&self) -> &Sheet {
        &self.doc().sheet
    }

    pub fn sheet_mut(&mut self) -> &mut Sheet {
        &mut self.library.doc_mut().sheet
    }

    pub fn selection(&self) -> Range {
        Range::new(self.anchor, self.head)
    }

    fn sync_field(&mut self) {
        let text = self.sheet().input(self.anchor).to_owned();
        self.field.replace_text(text);
    }

    pub fn select(&mut self, anchor: Pos, head: Pos, tx: &mut Tx) {
        self.commit(tx);
        self.anchor = anchor;
        self.head = head;
        self.sync_field();
        self.reveal(head, tx);
    }

    /// Прокручивает сетку ровно настолько, чтобы ячейка вышла из-под закреплённых заголовков.
    fn reveal(&self, p: Pos, tx: &mut Tx) {
        let ScrollPos { offset: [ox, oy], viewport: [vw, vh], .. } = self.scroll.get();
        if vw <= 0.0 || vh <= 0.0 {
            return;
        }
        let shift = |start: f32, size: f32, offset: f32, room: f32| {
            if start < offset || size > room {
                Some(start)
            } else if start + size > offset + room {
                Some(start + size - room)
            } else {
                None
            }
        };
        let doc = self.doc();
        if let Some(x) = shift(doc.col_x(p.col), doc.widths[p.col], ox, vw - GUTTER) {
            tx.scroll_to_x(GRID, x);
        }
        if let Some(y) = shift(p.row as f32 * ROW, ROW, oy, vh - HEADER) {
            tx.scroll_to_y(GRID, y);
        }
    }

    // --- Правка -----------------------------------------------------------------------------

    /// Открывает редактор в ячейке. `typed` заменяет содержимое, `None` правит то, что есть.
    pub fn edit_cell(&mut self, typed: Option<&str>, tx: &mut Tx) {
        self.head = self.anchor;
        self.editing = Some(Editing { pos: self.anchor, place: Place::Cell, quick: typed.is_some() });
        self.sync_field();
        if let Some(t) = typed {
            self.field.replace_text(t);
        }
        self.field.set_caret(self.field.text.len());
        self.reveal(self.anchor, tx);
        tx.focus(CELL_FIELD, false);
    }

    /// Поле строки формул получило фокус.
    pub fn edit_bar(&mut self) {
        if self.editing.is_none() {
            self.editing = Some(Editing { pos: self.anchor, place: Place::Bar, quick: false });
        }
    }

    pub fn commit(&mut self, tx: &mut Tx) {
        if self.editing.is_some() {
            self.store();
            tx.blur();
        }
    }

    /// Записывает правку, не трогая фокус: нужно, когда его уже забрало другое поле.
    pub fn store(&mut self) {
        let Some(e) = self.editing.take() else { return };
        let text = self.field.text.trim_end().to_owned();
        if text != self.sheet().input(e.pos) {
            self.sheet_mut().set(e.pos, text);
        }
        self.sync_field();
    }

    fn cancel(&mut self, tx: &mut Tx) {
        self.editing = None;
        self.sync_field();
        tx.blur();
    }

    /// Клавиши внутри поля ввода. `true` значит, что поле эту клавишу не получит.
    pub fn field_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(e) = self.editing else { return false };
        let (dr, dc) = match ev.key {
            Key::Escape => {
                self.cancel(tx);
                return true;
            }
            Key::Enter => (if ev.mods.shift { -1 } else { 1 }, 0),
            Key::Tab => (0, if ev.mods.shift { -1 } else { 1 }),
            Key::Up if e.quick => (-1, 0),
            Key::Down if e.quick => (1, 0),
            Key::Left if e.quick => (0, -1),
            Key::Right if e.quick => (0, 1),
            _ => return false,
        };
        self.commit(tx);
        self.step(dr, dc, false, tx);
        true
    }

    // --- Клавиатура ---------------------------------------------------------------------------

    fn step(&mut self, dr: isize, dc: isize, extend: bool, tx: &mut Tx) {
        let from = if extend { self.head } else { self.anchor };
        let to = Pos::new(
            from.row.saturating_add_signed(dr).min(ROWS - 1),
            from.col.saturating_add_signed(dc).min(COLS - 1),
        );
        self.select(if extend { self.anchor } else { to }, to, tx);
    }

    /// Край блока данных в заданном направлении, как ⌘+стрелка в других таблицах.
    fn edge(&self, from: Pos, dr: isize, dc: isize) -> Pos {
        let next = |p: Pos| {
            let q = Pos::new(p.row.checked_add_signed(dr)?, p.col.checked_add_signed(dc)?);
            (q.row < ROWS && q.col < COLS).then_some(q)
        };
        let full = |p: Pos| !self.sheet().input(p).is_empty();
        let Some(mut p) = next(from) else { return from };
        let inside = full(from) && full(p);
        while let Some(q) = next(p) {
            if inside && !full(q) || !inside && full(p) {
                break;
            }
            p = q;
        }
        p
    }

    /// Клавиши окна, когда ни одно текстовое поле их не забрало.
    pub fn key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if self.menu.is_some() || tx.text_focused() {
            return false;
        }
        let shift = ev.mods.shift;
        let page = ((self.scroll.get().viewport[1] - HEADER) / ROW).max(2.0) as isize - 1;
        match &ev.key {
            Key::Command('z') if shift => return self.travel(Sheet::redo),
            Key::Command('z') => return self.travel(Sheet::undo),
            Key::Command('c') => self.copy(tx),
            Key::Command('x') => {
                self.copy(tx);
                if let Some(c) = &mut self.copied {
                    c.cut = true;
                }
                self.clear();
            }
            Key::Command('v') => tx.read_clipboard(|s: &mut Self, c, tx| s.paste(c.text(), tx)),
            Key::Command('a') => {
                self.anchor = Pos::default();
                self.head = Pos::new(ROWS - 1, COLS - 1);
                self.sync_field();
            }
            Key::Command('b') => self.toggle(|st| &mut st.bold),
            Key::Command('i') => self.toggle(|st| &mut st.italic),
            Key::Backspace | Key::Delete => self.clear(),
            Key::Enter if shift => self.step(-1, 0, false, tx),
            Key::Enter => self.edit_cell(None, tx),
            Key::Tab => self.step(0, if shift { -1 } else { 1 }, false, tx),
            Key::Escape => self.head = self.anchor,
            Key::Home => {
                let p = Pos::new(self.anchor.row, 0);
                self.select(p, p, tx);
            }
            Key::PageUp => self.step(-page, 0, shift, tx),
            Key::PageDown => self.step(page, 0, shift, tx),
            Key::Up => self.arrow(-1, 0, ev, tx),
            Key::Down => self.arrow(1, 0, ev, tx),
            Key::Left => self.arrow(0, -1, ev, tx),
            Key::Right => self.arrow(0, 1, ev, tx),
            Key::Text(t) if !ev.mods.cmd && !ev.mods.ctrl && !t.chars().any(char::is_control) => {
                self.edit_cell(Some(t), tx);
            }
            _ => return false,
        }
        true
    }

    fn arrow(&mut self, dr: isize, dc: isize, ev: &KeyEvent, tx: &mut Tx) {
        let extend = ev.mods.shift;
        if ev.mods.cmd {
            let to = self.edge(if extend { self.head } else { self.anchor }, dr, dc);
            self.select(if extend { self.anchor } else { to }, to, tx);
        } else {
            self.step(dr, dc, extend, tx);
        }
    }

    // --- Мышь ---------------------------------------------------------------------------------

    fn pos_at(&self, d: &Drag) -> Pos {
        let row = (d.y / ROW).floor().clamp(0.0, (ROWS - 1) as f32) as usize;
        Pos::new(row, self.doc().col_at(d.x))
    }

    pub fn drag_cells(&mut self, d: &Drag, tx: &mut Tx) {
        let p = self.pos_at(d);
        match d.phase {
            Phase::Down if d.clicks >= 2 => {
                self.select(p, p, tx);
                self.edit_cell(None, tx);
            }
            Phase::Down if d.press_mods().shift => self.select(self.anchor, p, tx),
            Phase::Down => self.select(p, p, tx),
            // Второй щелчок уже открыл редактор: дрожание мыши не должно его закрыть.
            Phase::Move if self.editing.is_none() && p != self.head => self.select(self.anchor, p, tx),
            _ => {}
        }
    }

    pub fn drag_rows(&mut self, row: usize, d: &Drag, tx: &mut Tx) {
        let to = (row as f32 + (d.y / ROW).floor()).clamp(0.0, (ROWS - 1) as f32) as usize;
        if d.phase == Phase::Down {
            self.commit(tx);
            let from = if d.press_mods().shift { self.anchor.row } else { row };
            self.anchor = Pos::new(from, 0);
        }
        if d.phase != Phase::Up {
            self.head = Pos::new(to, COLS - 1);
            self.sync_field();
        }
    }

    pub fn drag_cols(&mut self, col: usize, d: &Drag, tx: &mut Tx) {
        let to = self.doc().col_at(self.doc().col_x(col) + d.x);
        if d.phase == Phase::Down {
            self.commit(tx);
            let from = if d.press_mods().shift { self.anchor.col } else { col };
            self.anchor = Pos::new(0, from);
        }
        if d.phase != Phase::Up {
            self.head = Pos::new(ROWS - 1, to);
            self.sync_field();
        }
    }

    pub fn resize_col(&mut self, col: usize, d: &mut Drag) {
        if d.phase == Phase::Down {
            d.data = self.doc().widths[col];
        }
        // `dx` считается от точки нажатия в координатах окна, поэтому сам сдвиг края его не меняет.
        let width = if d.cancelled() { d.data } else { d.data + d.dx };
        self.library.doc_mut().widths[col] = width.max(MIN_COL).round();
    }

    /// Маркер заполнения тянет выделение вдоль одной оси, той, где указатель ушёл дальше.
    pub fn drag_fill(&mut self, d: &Drag, tx: &mut Tx) {
        let sel = self.selection();
        if d.phase == Phase::Up {
            if let Some(to) = self.filling.take().filter(|_| !d.cancelled()) {
                self.sheet_mut().fill(sel, to);
                self.anchor = to.lo;
                self.head = to.hi;
                self.sync_field();
            }
            return;
        }
        let right = self.doc().col_x(sel.hi.col) + self.doc().widths[sel.hi.col];
        let bottom = (sel.hi.row + 1) as f32 * ROW;
        let row = ((bottom + d.dy) / ROW).floor().clamp(0.0, (ROWS - 1) as f32) as usize;
        let p = Pos::new(row, self.doc().col_at(right + d.dx));
        let beyond = |v: usize, lo: usize, hi: usize| v.saturating_sub(hi).max(lo.saturating_sub(v));
        let (rows, cols) =
            (beyond(p.row, sel.lo.row, sel.hi.row), beyond(p.col, sel.lo.col, sel.hi.col));
        self.filling = (rows + cols > 0).then(|| {
            let (a, b) = if rows >= cols {
                (Pos::new(p.row.min(sel.lo.row), sel.lo.col), Pos::new(p.row.max(sel.hi.row), sel.hi.col))
            } else {
                (Pos::new(sel.lo.row, p.col.min(sel.lo.col)), Pos::new(sel.hi.row, p.col.max(sel.hi.col)))
            };
            Range::new(a, b)
        });
        if self.filling.is_some() {
            self.reveal(p, tx);
        }
    }

    // --- Команды ------------------------------------------------------------------------------

    fn travel(&mut self, f: fn(&mut Sheet) -> bool) -> bool {
        f(self.sheet_mut());
        self.sync_field();
        true
    }

    pub fn undo(&mut self, tx: &mut Tx) {
        self.commit(tx);
        self.travel(Sheet::undo);
    }

    pub fn redo(&mut self, tx: &mut Tx) {
        self.commit(tx);
        self.travel(Sheet::redo);
    }

    pub fn clear(&mut self) {
        let r = self.selection();
        self.sheet_mut().clear(r);
        self.sync_field();
    }

    /// Меняет оформление выделения. Незаконченная правка сначала записывается.
    pub fn restyle(&mut self, tx: &mut Tx, f: impl Fn(&mut Style)) {
        self.commit(tx);
        self.menu = None;
        let r = self.used(self.selection());
        self.sheet_mut().restyle(r, f);
    }

    /// Выделение целых столбцов не должно заводить по тысяче пустых ячеек на столбец: оформляем
    /// до последней заполненной строки, но не меньше одной.
    fn used(&self, r: Range) -> Range {
        if r.hi.row - r.lo.row + 1 < ROWS && r.hi.col - r.lo.col + 1 < COLS {
            return r;
        }
        let last = self.sheet().last_used();
        let hi = Pos::new(r.hi.row.min(last.row).max(r.lo.row), r.hi.col.min(last.col).max(r.lo.col));
        Range::new(r.lo, hi)
    }

    fn toggle(&mut self, field: fn(&mut Style) -> &mut bool) {
        let mut st = self.sheet().style(self.anchor);
        let on = !*field(&mut st);
        let r = self.used(self.selection());
        self.sheet_mut().restyle(r, |st| *field(st) = on);
    }

    pub fn toggle_bold(&mut self, tx: &mut Tx) {
        self.commit(tx);
        self.toggle(|st| &mut st.bold);
    }

    pub fn toggle_italic(&mut self, tx: &mut Tx) {
        self.commit(tx);
        self.toggle(|st| &mut st.italic);
    }

    pub fn set_align(&mut self, a: HAlign, tx: &mut Tx) {
        self.restyle(tx, |st| st.align = Some(a));
    }

    /// Σ. Под выделенным столбцом чисел появляется `SUM`; из одной ячейки сумма берёт числа над ней.
    pub fn auto_sum(&mut self, tx: &mut Tx) {
        self.commit(tx);
        let sel = self.selection();
        let is_num = |p: Pos| matches!(self.sheet().value(p), crate::formula::Value::Num(_));
        if !sel.is_single() {
            if sel.hi.row + 1 >= ROWS {
                return;
            }
            let row = sel.hi.row + 1;
            let sums: Vec<_> = (sel.lo.col..=sel.hi.col)
                .filter(|c| (sel.lo.row..=sel.hi.row).any(|r| is_num(Pos::new(r, *c))))
                .map(|c| {
                    let r = Range::new(Pos::new(sel.lo.row, c), Pos::new(sel.hi.row, c));
                    (Pos::new(row, c), format!("=SUM({r})"), self.sheet().style(r.lo).format)
                })
                .collect();
            let Some((first, _, _)) = sums.first() else { return };
            let first = *first;
            // Не затираем чужие данные под выделением: просто переходим к уже занятой ячейке.
            if sums.iter().all(|(p, _, _)| self.sheet().input(*p).is_empty()) {
                self.sheet_mut().set_formulas(sums);
            }
            self.select(first, first, tx);
            return;
        }
        let p = sel.lo;
        let above = (0..p.row).rev().take_while(|r| is_num(Pos::new(*r, p.col))).last();
        let text = match above {
            Some(top) => format!("=SUM({})", Range::new(Pos::new(top, p.col), Pos::new(p.row - 1, p.col))),
            None => "=SUM()".into(),
        };
        self.edit_cell(Some(&text), tx);
        // Без чисел сверху диапазон впишет пользователь: курсор ждёт его внутри скобок.
        if above.is_none() {
            self.field.set_caret(text.len() - 1);
        }
        if let Some(e) = &mut self.editing {
            e.quick = false;
        }
    }

    // --- Буфер обмена -------------------------------------------------------------------------

    fn copy(&mut self, tx: &mut Tx) {
        let r = self.used(self.selection());
        let rows = |f: &dyn Fn(Pos) -> String| {
            (r.lo.row..=r.hi.row)
                .map(|row| {
                    (r.lo.col..=r.hi.col).map(|c| f(Pos::new(row, c))).collect::<Vec<_>>().join("\t")
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let sheet = self.sheet();
        let text = rows(&|p| quote_tsv(&sheet.display(p)));
        let cells = (r.lo.row..=r.hi.row)
            .map(|row| {
                (r.lo.col..=r.hi.col)
                    .map(|c| Pos::new(row, c))
                    .map(|p| (sheet.input(p).to_owned(), sheet.style(p)))
                    .collect()
            })
            .collect();
        self.copied = Some(Copied { from: r, text: text.clone(), cells, cut: false });
        tx.copy(text);
    }

    fn paste(&mut self, text: &str, tx: &mut Tx) {
        let o = self.selection().lo;
        let inside = |p: &Pos| p.row < ROWS && p.col < COLS;
        // Если в буфере всё ещё наша копия, вставляем формулы и оформление, а не показанный текст.
        let own = self.copied.as_ref().filter(|c| c.text == text);
        let cells: Vec<(Pos, String, Option<Style>)> = if let Some(Copied { from, cells, cut, .. }) = own {
            let (dr, dc) = (
                o.row as isize - from.lo.row as isize,
                o.col as isize - from.lo.col as isize,
            );
            grid(o, cells.iter().map(|r| r.iter().cloned()))
                .map(|(p, (input, style))| {
                    let input =
                        if input.starts_with('=') && !cut { crate::formula::shift(&input, dr, dc) } else { input };
                    (p, input, Some(style))
                })
                .collect()
        } else {
            grid(o, parse_tsv(text).into_iter().map(Vec::into_iter)).map(|(p, t)| (p, t, None)).collect()
        };
        let cells: Vec<_> = cells.into_iter().filter(|(p, _, _)| inside(p)).collect();
        let Some(hi) = cells.iter().map(|(p, _, _)| *p).reduce(|a, b| Range::new(a, b).hi) else { return };
        self.sheet_mut().paste(cells);
        self.select(o, hi, tx);
    }
}

impl Shell for App {
    type Body = Book;
    const NAME: &'static str = "Leko";
    const NOUN: &'static str = "Sheet";
    const NEW_DOC: &'static str = "New Sheet";

    fn theme() -> Theme {
        Theme {
            accent: Color::srgb(0x3F9B56),
            selected: Color::srgb(0xD2E5D8),
            pressed: Color::srgb(0xE4F1E7),
            pressed_ink: Color::srgb(0x2F7A44),
        }
    }

    fn library(&self) -> &Library<Book> {
        &self.library
    }

    fn library_mut(&mut self) -> &mut Library<Book> {
        &mut self.library
    }

    fn leave(&mut self, tx: &mut Tx) {
        self.menu = None;
        self.commit(tx);
    }

    fn refreshed(&mut self, _: &mut Tx) {
        if self.editing.is_none() {
            self.sync_field();
        }
    }

    fn enter(&mut self, tx: &mut Tx) {
        self.anchor = Pos::default();
        self.head = Pos::default();
        self.sync_field();
        tx.scroll_to_x(GRID, 0.0);
        tx.scroll_to_y(GRID, 0.0);
    }
}

/// Раскладывает строки по ячейкам, начиная с `o`.
fn grid<T>(
    o: Pos,
    rows: impl Iterator<Item = impl Iterator<Item = T>>,
) -> impl Iterator<Item = (Pos, T)> {
    rows.enumerate().flat_map(move |(r, row)| {
        row.enumerate().map(move |(c, v)| (Pos::new(o.row + r, o.col + c), v))
    })
}

fn quote_tsv(s: &str) -> String {
    if s.contains(['\t', '\n', '"']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.into() }
}

/// Таблица из буфера: поля через табуляцию, поле с переводом строки взято в кавычки.
fn parse_tsv(text: &str) -> Vec<Vec<String>> {
    let text = text.replace("\r\n", "\n");
    let mut rows = vec![vec![String::new()]];
    let mut chars = text.strip_suffix('\n').unwrap_or(&text).chars().peekable();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        let row = rows.last_mut().expect("в таблице всегда есть строка");
        let cell = row.last_mut().expect("в строке всегда есть поле");
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if cell.is_empty() => quoted = true,
            '\t' if !quoted => row.push(String::new()),
            '\n' if !quoted => rows.push(vec![String::new()]),
            c => cell.push(c),
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tsv_round_trips_awkward_cells() {
        let cells = ["plain", "two\nlines", "tab\there", "say \"hi\"", ""];
        let text = cells.map(quote_tsv).join("\t") + "\r\nnext";
        assert_eq!(parse_tsv(&text), vec![cells.map(String::from).to_vec(), vec!["next".into()]]);
        // Кавычка в середине поля (дюймы) не открывает цитату.
        assert_eq!(parse_tsv("5\" pipe\tx"), vec![vec!["5\" pipe".to_owned(), "x".into()]]);
    }
}
