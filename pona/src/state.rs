//! Состояние редактора Markdown и действия пользователя. Отрисовка живёт в `view.rs`.
//!
//! Редактор не знает, в каком окне он стоит: окно реализует [`Host`] и отдаёт ему состояние и
//! открытую заметку.

use std::ops::{Deref, DerefMut, Range};
use std::rc::Rc;

use rune::{Key, KeyEvent, PointerPress, PopupItem, PopupMenu, TextEdit, Tx};
use rune_kit::{Case, Markdown};
use shelf::find::{self, FOUND_MARK, Finder, Found, Memo};
use shelf::ui::{EDIT_MARK, LINK_FIELD};
use shelf::words::link_url;
use shelf::encoding::Encoding;
use shelf::{Notice, Shell, commands, tr};

use crate::edit::{self, Kind};
use crate::note::{Note, Plain};
use crate::scan::{Scan, Style, front_matter};
use crate::table::{self, Change, Press, Table};

pub const EDITOR: &str = "editor";
pub const PAGE: &str = "page";
pub const CELL: &str = "table-cell";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    Style,
    Link,
    More,
    /// Кодировка простого текста.
    Encoding,
}

/// Виды строк в меню.
pub const KINDS: [(&str, Kind); 4] = [
    ("Title", Kind::Heading(1)),
    ("Heading", Kind::Heading(2)),
    ("Subheading", Kind::Heading(3)),
    ("Body", Kind::Body),
];

const TABLE: &str = "| Column | Column |\n|--------|--------|\n|        |        |";
const TABLE_RU: &str = "| Столбец | Столбец |\n|---------|---------|\n|         |         |";

/// Ячейка таблицы, которую сейчас правят. В заметку текст попадает, когда правка закончена.
pub struct CellEdit {
    /// Номер таблицы среди тех, что показаны сеткой.
    pub table: usize,
    pub row: usize,
    pub column: usize,
    pub edit: TextEdit,
    /// Что лежало в заметке, когда правка началась: чужую правку она не затрёт.
    was: String,
}

/// Открытое меню, вид страницы и ввод ссылки. Сама заметка лежит у окна.
#[derive(Default)]
pub struct Editor {
    pub menu: Option<Menu>,
    /// Вместо исходного текста показана готовая страница.
    pub reading: bool,
    pub cell: Option<CellEdit>,
    /// Адрес в окошке ссылки.
    pub link: TextEdit,
    /// Введённый адрес не похож на адрес.
    pub bad_link: bool,
    /// Что нашлось по запросу.
    found: Memo<Vec<Range<usize>>>,
    pages: Memo<Vec<Vec<Range<usize>>>>,
}

/// Окно, в котором открыта заметка.
pub trait Host: Shell {
    fn parts(&self) -> (&Editor, &Note);
    fn parts_mut(&mut self) -> (&mut Editor, &mut Note);

    fn sight(&self) -> Sight<'_> {
        let (editor, note) = self.parts();
        Sight { editor, note }
    }

    fn desk(&mut self) -> Desk<'_> {
        let (editor, note) = self.parts_mut();
        Desk { editor, note }
    }
}

/// Редактор вместе с открытой заметкой, только для чтения.
#[derive(Clone, Copy)]
pub struct Sight<'a> {
    pub editor: &'a Editor,
    pub note: &'a Note,
}

impl Deref for Sight<'_> {
    type Target = Editor;
    fn deref(&self) -> &Editor {
        self.editor
    }
}

/// Редактор вместе с открытой заметкой: через него идут все правки человека.
pub struct Desk<'a> {
    pub editor: &'a mut Editor,
    pub note: &'a mut Note,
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

/// Адрес для ссылки: кроме сайтов и почты в Markdown бывают соседние файлы и места на странице.
fn address(typed: &str) -> Option<String> {
    let s = typed.trim();
    let near = ["#", "./", "../", "/"].iter().any(|p| s.starts_with(p) && s.len() > p.len());
    if near && !s.contains(['\n', '<', '>']) { Some(s.into()) } else { link_url(s) }
}

impl<'a> Sight<'a> {
    pub fn edit(&self) -> &'a TextEdit {
        &self.note.edit
    }

    pub fn scan(&self) -> Rc<Scan> {
        self.note.scan()
    }

    /// Таблицы, которые видны сеткой.
    pub fn tables(&self) -> Vec<Table> {
        table::shown_tables(&self.scan(), &self.edit().text).into_iter().cloned().collect()
    }

    pub fn plain(&self) -> Option<Plain> {
        self.note.plain
    }

    /// Показана страница для чтения. У простого текста её нет.
    pub fn is_reading(&self) -> bool {
        self.editor.reading && self.note.plain.is_none()
    }

    pub fn has(&self, style: Style) -> bool {
        if let Some(c) = &self.editor.cell {
            let (a, b) = c.edit.range();
            return Scan::new(&c.edit.text).around(style, a, b).is_some();
        }
        let (a, b) = self.edit().range();
        self.note.scan().around(style, a, b).is_some()
    }

    /// Вид строки с курсором. В блоке кода знаки в начале строки ничего не значат.
    pub fn kind(&self) -> Kind {
        if self.in_code() { Kind::Body } else { edit::kind(self.edit()) }
    }

    pub fn in_code(&self) -> bool {
        self.note.scan().in_code(self.edit().range().0)
    }

    pub fn kind_name(&self) -> &'static str {
        if self.in_code() {
            return "Code";
        }
        match self.kind() {
            Kind::Bullet => "Bulleted List",
            Kind::Number => "Numbered List",
            Kind::Task => "Task List",
            Kind::Body if edit::is_quote(self.edit()) => "Quote",
            k => KINDS.iter().find(|(_, s)| *s == k).map_or("Heading", |(name, _)| name),
        }
    }

    /// Страница для чтения: без шапки с метаданными.
    pub fn page(&self) -> &'a str {
        let text = &self.edit().text;
        &text[front_matter(text)..]
    }
}

// --- Поиск ----------------------------------------------------------------------------------------

/// Совпадения на странице для чтения. Каждое это несколько кусков, если внутри него сменилось начертание.
pub fn page_places<H: Host>(s: &H) -> Rc<Vec<Vec<Range<usize>>>> {
    let f = &s.library().find;
    if f.query().is_none() {
        return Rc::default();
    }
    let sight = s.sight();
    let (page, case) = (sight.page(), if f.case { Case::Sensitive } else { Case::Insensitive });
    sight.editor.pages.get((page, &f.query.text, f.case), || Markdown::find(page, &f.query.text, case))
}

/// Места, где встретился запрос. В таблице это только текст ячеек: черты между ними не видны.
pub fn places<H: Host>(s: &H) -> Rc<Vec<Range<usize>>> {
    let Some(q) = s.library().find.query() else { return Rc::default() };
    let sight = s.sight();
    let text = &sight.edit().text;
    if sight.is_reading() {
        let skip = front_matter(text);
        let whole = |r: &Vec<Range<usize>>| Some(skip + r.first()?.start..skip + r.last()?.end);
        return Rc::new(page_places(s).iter().filter_map(whole).collect());
    }
    sight.editor.found.get((text, q.key(), sight.plain().is_some()), || {
        let tables = sight.tables();
        let seen = |r: &Range<usize>| {
            let table = tables.iter().find(|t| t.range.start < r.end && r.start < t.range.end);
            table.is_none_or(|t| t.rows.iter().flatten().any(|c| c.start <= r.start && r.end <= c.end))
        };
        q.places(text).into_iter().filter(seen).collect()
    })
}

pub fn finder<H: Host>() -> Finder<H> {
    Finder {
        found: |s| {
            let all = places(s);
            Found { count: all.len(), at: find::at(s.sight().edit(), &all) }
        },
        seek: |s, to, tx| {
            s.desk().store_cell();
            let all = places(s);
            if find::seek(s.desk().edit_mut(), &all, to) {
                tx.scroll_center_unless_visible_in(PAGE, FOUND_MARK);
            }
        },
        swap: |s, all, _| {
            s.desk().store_cell();
            // Меняется исходный текст, поэтому он и должен быть виден.
            s.desk().reading = false;
            let places = places(s);
            let with = s.library().find.with.text.clone();
            let tables = s.sight().tables();
            find::swap(s.desk().edit_mut(), &places, all, |r| {
                let inside = tables.iter().any(|t| t.range.contains(&r.start));
                if inside { table::untyped(&with) } else { with.clone() }
            })
        },
        seed: |s| {
            let s = s.sight();
            match &s.editor.cell {
                Some(c) => c.edit.selected().to_owned(),
                None => s.edit().selected().to_owned(),
            }
        },
        leave: |s, tx| if s.sight().is_reading() { tx.blur() } else { tx.focus(EDITOR, false) },
    }
}

/// Меню ячейки: строки, столбцы и вся таблица.
pub fn cell_menu<H: Host>(_: &mut H, table: usize, row: usize, column: usize, at: PointerPress, tx: &mut Tx) {
    let mut menu = PopupMenu::new();
    // Над заголовками строк не бывает.
    if row > 0 {
        menu = menu.item(PopupItem::new("above", tr!("Add Row Above")));
    }
    let menu = menu
        .item(PopupItem::new("below", tr!("Add Row Below")))
        .item(PopupItem::new("before", tr!("Add Column Before")))
        .item(PopupItem::new("after", tr!("Add Column After")))
        .separator()
        .item(PopupItem::new("row", tr!("Delete Row")))
        .item(PopupItem::new("column", tr!("Delete Column")))
        .item(PopupItem::new("table", tr!("Delete Table")));
    tx.popup_menu(menu, at, move |s: &mut H, picked, tx| {
        let change = match picked {
            Some("above") => Change::AddRow(row),
            Some("below") => Change::AddRow(row + 1),
            Some("before") => Change::AddColumn(column),
            Some("after") => Change::AddColumn(column + 1),
            Some("row") => Change::DropRow(row),
            Some("column") => Change::DropColumn(column),
            Some("table") => Change::Drop,
            _ => return,
        };
        s.desk().change_table(table, change, tx);
    });
}

/// Нажатие на ссылку в режиме чтения.
pub fn follow<H: Host>(s: &mut H, url: &str, tx: &mut Tx) {
    let web = ["https://", "http://", "mailto:"].iter().any(|p| url.to_lowercase().starts_with(p));
    let failed = if web {
        tx.open_url_redacted(url).err().map(|e| e.to_string())
    } else {
        Some(tr!("{} opens only web and email links.", H::title()))
    };
    if let Some(why) = failed {
        s.library_mut().notice = Some(Notice { title: tr!("Can’t open the link").into(), lines: vec![url.into(), why] });
    }
}

impl Desk<'_> {
    pub fn edit(&self) -> &TextEdit {
        &self.note.edit
    }

    pub fn edit_mut(&mut self) -> &mut TextEdit {
        &mut self.note.edit
    }

    /// Окно сейчас покажет другую заметку или закроется.
    pub fn leave(&mut self) {
        self.menu = None;
        self.store_cell();
        // Незаконченный ввод иероглифов иначе пропал бы при смене заметки.
        self.edit_mut().finish_composition();
    }

    /// Прокручивает документ к последней правке помощника.
    pub fn follow(&mut self, tx: &mut Tx) {
        if commands::here(&*self.note).is_some() {
            tx.scroll_center_unless_visible_in(PAGE, EDIT_MARK);
        }
    }

    /// Открыта другая заметка.
    pub fn enter(&mut self, tx: &mut Tx) {
        tx.scroll_to_y(PAGE, 0.0);
        // Пустую заметку читать незачем: в ней сразу пишут.
        let empty = self.edit().text.is_empty();
        self.reading &= !empty;
        if !self.reading || self.note.plain.is_some() {
            tx.focus(EDITOR, false);
        }
    }

    /// Читает файл в другой кодировке. `false`, если текст в ней не получается.
    pub fn reread(&mut self, encoding: Encoding, tx: &mut Tx) -> bool {
        self.menu = None;
        tx.focus(EDITOR, false);
        self.note.reread(encoding)
    }

    /// Дальше файл сохраняется в UTF-8.
    pub fn modernize(&mut self, tx: &mut Tx) {
        self.menu = None;
        if let Some(p) = &mut self.note.plain {
            p.encoding = Encoding::Utf8;
        }
        tx.focus(EDITOR, false);
    }

    /// Меняет текст кнопкой или пунктом меню и возвращает курсор в заметку.
    pub fn change(&mut self, tx: &mut Tx, f: impl FnOnce(&mut TextEdit, &Scan)) {
        self.menu = None;
        self.store_cell();
        self.reading = false;
        self.edit_mut().finish_composition();
        let scan = self.note.scan();
        f(self.edit_mut(), &scan);
        tx.focus(EDITOR, false);
    }

    pub fn style(&mut self, style: Style, tx: &mut Tx) {
        if let Some(c) = &mut self.cell {
            c.edit.finish_composition();
            let scan = Scan::new(&c.edit.text);
            edit::toggle(&mut c.edit, &scan, style);
            return tx.focus(CELL, false);
        }
        self.change(tx, |e, s| edit::toggle(e, s, style));
    }

    pub fn set_kind(&mut self, kind: Kind, tx: &mut Tx) {
        self.change(tx, |e, _| edit::set_kind(e, kind));
    }

    pub fn quote(&mut self, tx: &mut Tx) {
        self.change(tx, |e, _| edit::toggle_quote(e));
    }

    pub fn code_block(&mut self, tx: &mut Tx) {
        self.change(tx, edit::toggle_code_block);
    }

    pub fn table(&mut self, tx: &mut Tx) {
        let table = if shelf::lang::is_russian() { TABLE_RU } else { TABLE };
        self.change(tx, |e, _| {
            edit::insert_block(e, table, 0..0);
        });
        let at = self.edit().range().0;
        let Some(i) = self.tables().iter().position(|t| t.range.start == at) else { return };
        // Первый заголовок выделен целиком: его и назовут первым.
        self.edit_cell(i, 0, 0, tx);
        if let Some(c) = &mut self.cell {
            let end = c.edit.text.len();
            c.edit.set_selection(0, end);
        }
    }

    pub fn divider(&mut self, tx: &mut Tx) {
        self.change(tx, |e, _| edit::insert_block(e, "---\n\n", 5..5));
    }

    pub fn toggle_reading(&mut self, tx: &mut Tx) {
        if self.note.plain.is_some() {
            return;
        }
        self.menu = None;
        self.store_cell();
        self.edit_mut().finish_composition();
        self.reading = !self.reading;
        tx.scroll_to_y(PAGE, 0.0);
        if self.reading { tx.blur() } else { tx.focus(EDITOR, false) }
    }

    pub fn editor_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        // Enter и Tab во время ввода иероглифов принадлежат списку вариантов.
        if self.edit().is_composing() {
            return false;
        }
        if self.note.plain.is_some() {
            let tab = ev.key == Key::Tab && !ev.mods.shift;
            if tab {
                self.edit_mut().insert("\t");
            }
            return tab;
        }
        let press = match &ev.key {
            Key::Backspace => Some(Press::Back),
            Key::Delete => Some(Press::Forward),
            Key::Enter | Key::Command('v') => Some(Press::Insert),
            Key::Text(t) if !ev.mods.cmd && !ev.mods.ctrl && !t.chars().any(char::is_control) => Some(Press::Insert),
            _ => None,
        };
        if let Some(press) = press {
            let scan = self.note.scan();
            if !scan.tables.is_empty() && table::guard(self.edit_mut(), &scan, press) {
                return true;
            }
        }
        match &ev.key {
            Key::Command('b') => self.style(Style::Bold, tx),
            Key::Command('i') => self.style(Style::Italic, tx),
            Key::Command('k') => self.open_link(tx),
            Key::Enter if !ev.mods.shift && !ev.mods.cmd => {
                let scan = self.note.scan();
                return edit::enter(self.edit_mut(), &scan);
            }
            Key::Tab => edit::tab(self.edit_mut(), ev.mods.shift),
            _ => return false,
        }
        true
    }

    // --- Таблицы --------------------------------------------------------------------------------

    fn tables(&self) -> Vec<Table> {
        table::shown_tables(&self.note.scan(), &self.edit().text).into_iter().cloned().collect()
    }

    /// Начинает правку ячейки. Незаконченная правка другой ячейки сначала записывается.
    pub fn edit_cell(&mut self, table: usize, row: usize, column: usize, tx: &mut Tx) {
        self.store_cell();
        self.menu = None;
        let tables = self.tables();
        let Some(t) = tables.get(table).filter(|t| row < t.rows.len() && column < t.columns()) else { return };
        let was = t.raw(&self.edit().text, row, column).to_owned();
        let mut edit = TextEdit::new(table::typed(&was));
        let end = edit.text.len();
        edit.set_caret(end);
        self.cell = Some(CellEdit { table, row, column, edit, was });
        tx.focus_when_shown(CELL, false);
    }

    /// Записывает правку ячейки, не трогая фокус.
    pub fn store_cell(&mut self) {
        let Some(mut c) = self.cell.take() else { return };
        c.edit.finish_composition();
        let raw = table::untyped(&c.edit.text);
        if raw == table::untyped(&table::typed(&c.was)) {
            return;
        }
        let tables = self.tables();
        // Пока ячейку правили, таблица могла прийти другой: в чужую ячейку не пишем.
        if let Some(t) = tables.get(c.table).filter(|t| t.raw(&self.edit().text, c.row, c.column) == c.was) {
            t.put(self.edit_mut(), c.row, c.column, &raw);
        }
    }

    pub fn cell_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(c) = &self.cell else { return false };
        if c.edit.is_composing() {
            return false;
        }
        let (table, row, column) = (c.table, c.row, c.column);
        let shift = ev.mods.shift;
        match &ev.key {
            Key::Command('b') => self.style(Style::Bold, tx),
            Key::Command('i') => self.style(Style::Italic, tx),
            Key::Escape => {
                self.cell = None;
                tx.focus(EDITOR, false);
            }
            // С Shift Enter переносит строку внутри ячейки.
            Key::Enter if !shift && !ev.mods.cmd => {
                self.store_cell();
                if self.tables().get(table).is_some_and(|t| row + 1 < t.rows.len()) {
                    self.edit_cell(table, row + 1, column, tx);
                } else {
                    tx.focus(EDITOR, false);
                }
            }
            Key::Tab => {
                self.store_cell();
                let Some(t) = self.tables().get(table).cloned() else { return true };
                let (n, at) = (t.columns(), row * t.columns() + column);
                if shift && at == 0 {
                    self.edit_cell(table, 0, 0, tx);
                } else if shift {
                    self.edit_cell(table, (at - 1) / n, (at - 1) % n, tx);
                } else {
                    // За последней ячейкой начинается новая строка.
                    if at + 1 == t.rows.len() * n {
                        t.change(self.edit_mut(), Change::AddRow(t.rows.len()));
                    }
                    self.edit_cell(table, (at + 1) / n, (at + 1) % n, tx);
                }
            }
            _ => return false,
        }
        true
    }

    /// Меняет строку или столбец таблицы.
    pub fn change_table(&mut self, table: usize, change: Change, tx: &mut Tx) {
        self.store_cell();
        let Some(t) = self.tables().get(table).cloned() else { return };
        t.change(self.edit_mut(), change);
        match change {
            Change::AddRow(at) => self.edit_cell(table, at.max(1), 0, tx),
            Change::AddColumn(at) => self.edit_cell(table, 0, at, tx),
            _ => tx.focus(EDITOR, false),
        }
    }

    pub fn open_link(&mut self, tx: &mut Tx) {
        self.store_cell();
        let (a, b) = self.edit().range();
        let url = self.note.scan().around(Style::Link, a, b).map(|i| i.url.clone()).unwrap_or_default();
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
        let url = address(&typed);
        if url.is_none() && !typed.is_empty() {
            self.bad_link = true;
            return;
        }
        self.change(tx, |e, s| edit::set_link(e, s, &typed, url.as_deref()));
    }

    /// Отмечает задачу в режиме чтения. `at` это место `[` на странице.
    pub fn check(&mut self, at: usize, done: bool) {
        let e = self.edit_mut();
        let at = front_matter(&e.text) + at + 1;
        // Страница могла устареть на кадр: чужой знак не трогаем.
        if !matches!(e.text.as_bytes().get(at), Some(b' ' | b'x' | b'X')) {
            return;
        }
        let (a, b) = e.range();
        e.undo_group(|e| {
            e.set_selection(at, at + 1);
            e.insert(if done { "x" } else { " " });
            e.set_selection(a, b);
        });
    }
}
