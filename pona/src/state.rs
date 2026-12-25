//! Состояние окна и действия пользователя. Отрисовка живёт в `view.rs`.

use std::rc::Rc;

use rune::{Color, Key, KeyEvent, MenuItem, TextEdit, Tx};
use shelf::ui::{LINK_FIELD, Theme};
use shelf::words::link_url;
use shelf::{Library, Notice, Shell, library_folder};
use shelf::tr;

use crate::edit::{self, Kind};
use crate::note::Note;
use crate::samples;
use crate::scan::{Scan, Style, front_matter};

pub const EDITOR: &str = "editor";
pub const PAGE: &str = "page";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    Style,
    Link,
    More,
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

pub struct App {
    pub library: Library<Note>,
    pub menu: Option<Menu>,
    /// Вместо исходного текста показана готовая страница.
    pub reading: bool,
    /// Адрес в окошке ссылки.
    pub link: TextEdit,
    /// Введённый адрес не похож на адрес.
    pub bad_link: bool,
}

impl Default for App {
    /// Примеры в памяти, без файлов: для тестов и снимков.
    fn default() -> Self {
        Self::new(Library::new(samples::all(0)))
    }
}

/// Адрес для ссылки: кроме сайтов и почты в Markdown бывают соседние файлы и места на странице.
fn address(typed: &str) -> Option<String> {
    let s = typed.trim();
    let near = ["#", "./", "../", "/"].iter().any(|p| s.starts_with(p) && s.len() > p.len());
    if near && !s.contains(['\n', '<', '>']) { Some(s.into()) } else { link_url(s) }
}

impl App {
    /// Заметки пользователя с диска.
    pub fn open() -> Self {
        let now = rune::time::system_now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        match library_folder(Self::NAME) {
            Some(folder) => Self::new(Library::open(folder, || samples::all(now)).with_icloud(None).with_server(Self::NAME).with_updates(Self::NAME)),
            None => Self::default(),
        }
    }

    fn new(library: Library<Note>) -> Self {
        Self { library, menu: None, reading: false, link: TextEdit::default(), bad_link: false }
    }

    pub fn edit(&self) -> &TextEdit {
        &self.library.doc().edit
    }

    pub fn edit_mut(&mut self) -> &mut TextEdit {
        &mut self.library.doc_mut().edit
    }

    pub fn scan(&self) -> Rc<Scan> {
        self.library.doc().scan()
    }

    pub fn has(&self, style: Style) -> bool {
        let (a, b) = self.edit().range();
        self.scan().around(style, a, b).is_some()
    }

    /// Вид строки с курсором. В блоке кода знаки в начале строки ничего не значат.
    pub fn kind(&self) -> Kind {
        if self.in_code() { Kind::Body } else { edit::kind(self.edit()) }
    }

    pub fn in_code(&self) -> bool {
        self.scan().in_code(self.edit().range().0)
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

    /// Меняет текст кнопкой или пунктом меню и возвращает курсор в заметку.
    pub fn change(&mut self, tx: &mut Tx, f: impl FnOnce(&mut TextEdit, &Scan)) {
        self.menu = None;
        self.reading = false;
        self.edit_mut().finish_composition();
        let scan = self.scan();
        f(self.edit_mut(), &scan);
        tx.focus(EDITOR, false);
    }

    pub fn style(&mut self, style: Style, tx: &mut Tx) {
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
        // Выделен заголовок первого столбца: его сразу можно назвать.
        // Выделен первый заголовок: его и переименуют первым.
        let (table, first) = if shelf::lang::is_russian() { (TABLE_RU, 2..16) } else { (TABLE, 2..8) };
        self.change(tx, |e, _| edit::insert_block(e, table, first));
    }

    pub fn divider(&mut self, tx: &mut Tx) {
        self.change(tx, |e, _| edit::insert_block(e, "---\n\n", 5..5));
    }

    pub fn toggle_reading(&mut self, tx: &mut Tx) {
        self.menu = None;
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
        match &ev.key {
            Key::Command('b') => self.style(Style::Bold, tx),
            Key::Command('i') => self.style(Style::Italic, tx),
            Key::Command('k') => self.open_link(tx),
            Key::Enter if !ev.mods.shift && !ev.mods.cmd => {
                let scan = self.scan();
                return edit::enter(self.edit_mut(), &scan);
            }
            Key::Tab => edit::tab(self.edit_mut(), ev.mods.shift),
            _ => return false,
        }
        true
    }

    pub fn open_link(&mut self, tx: &mut Tx) {
        let (a, b) = self.edit().range();
        let url = self.scan().around(Style::Link, a, b).map(|i| i.url.clone()).unwrap_or_default();
        self.link.replace_text(url);
        self.link.set_selection(0, self.link.text.len());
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

    /// Страница для чтения: без шапки с метаданными.
    pub fn page(&self) -> &str {
        let text = &self.edit().text;
        &text[front_matter(text)..]
    }

    /// Нажатие на ссылку в режиме чтения.
    pub fn follow(&mut self, url: &str, tx: &mut Tx) {
        let web = ["https://", "http://", "mailto:"].iter().any(|p| url.to_lowercase().starts_with(p));
        let failed = if web {
            tx.open_url_redacted(url).err().map(|e| e.to_string())
        } else {
            Some(tr!("Pona opens only web and email links.").into())
        };
        if let Some(why) = failed {
            self.library.notice = Some(Notice { title: tr!("Can’t open the link").into(), lines: vec![url.into(), why] });
        }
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

impl Shell for App {
    type Body = Note;
    const NAME: &'static str = "Pona";
    const NOUN: &'static str = "Note";
    const NEW_DOC: &'static str = "New Note";

    fn own_menu() -> Vec<MenuItem<Self>> {
        let item = MenuItem::new(tr!("Reading View"), Self::toggle_reading).id("reading").menu("View");
        vec![item.key_equivalent("cmd+e".parse().expect("сочетание задано верно"))]
    }

    fn theme() -> Theme {
        Theme {
            accent: Color::srgb(0x7B5CD0),
            selected: Color::srgb(0xE2DAF8),
            pressed: Color::srgb(0xEEE9FB),
            pressed_ink: Color::srgb(0x5B3FAE),
        }
    }

    fn library(&self) -> &Library<Note> {
        &self.library
    }

    fn library_mut(&mut self) -> &mut Library<Note> {
        &mut self.library
    }

    fn leave(&mut self, _: &mut Tx) {
        self.menu = None;
        // Незаконченный ввод иероглифов иначе пропал бы при смене заметки.
        self.edit_mut().finish_composition();
    }

    fn enter(&mut self, tx: &mut Tx) {
        tx.scroll_to_y(PAGE, 0.0);
        // Пустую заметку читать незачем: в ней сразу пишут.
        self.reading &= !self.edit().text.is_empty();
        if !self.reading {
            tx.focus(EDITOR, false);
        }
    }
}
