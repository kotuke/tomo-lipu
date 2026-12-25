//! Состояние окна и действия пользователя. Отрисовка живёт в `view.rs`.

use rune::{Block, Color, Key, KeyEvent, Mark, TextEdit, Tx};
use shelf::ui::{LINK_FIELD, Theme};
use shelf::words::link_url;
use shelf::{Library, Shell, library_folder};

use crate::samples;
use crate::text::Text;

pub const EDITOR: &str = "editor";
pub const PAGE: &str = "page";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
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

pub struct App {
    pub library: Library<Text>,
    pub menu: Option<Menu>,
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

impl App {
    /// Документы пользователя с диска.
    pub fn open() -> Self {
        let now = rune::time::system_now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        match library_folder(Self::NAME) {
            Some(folder) => Self::new(Library::open(folder, || samples::all(now)).with_google(Self::NAME).with_icloud(None).with_server(Self::NAME).with_updates(Self::NAME)),
            None => Self::default(),
        }
    }

    fn new(library: Library<Text>) -> Self {
        Self { library, menu: None, link: TextEdit::default(), bad_link: false }
    }

    pub fn edit(&self) -> &TextEdit {
        &self.library.doc().edit
    }

    pub fn edit_mut(&mut self) -> &mut TextEdit {
        &mut self.library.doc_mut().edit
    }

    pub fn style_name(&self) -> &'static str {
        match self.edit().current_block() {
            Block::Bullet(_) => "Bulleted List",
            Block::Numbered(_) => "Numbered List",
            Block::Rule => "Divider",
            b => STYLES.iter().find(|(_, s)| s.same_kind(b)).map_or("Heading", |(name, _)| name),
        }
    }

    /// Меняет текст кнопкой или пунктом меню и возвращает курсор в документ.
    pub fn change(&mut self, tx: &mut Tx, f: impl FnOnce(&mut TextEdit)) {
        self.menu = None;
        f(self.edit_mut());
        tx.focus(EDITOR, false);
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

impl Shell for App {
    type Body = Text;
    const NAME: &'static str = "Nimi";
    const NOUN: &'static str = "Document";
    const NEW_DOC: &'static str = "New Document";

    fn theme() -> Theme {
        Theme {
            accent: Color::srgb(0x2F7DE1),
            selected: Color::srgb(0xCFE3FA),
            pressed: Color::srgb(0xE1EEFC),
            pressed_ink: Color::srgb(0x1F5FB8),
        }
    }

    fn library(&self) -> &Library<Text> {
        &self.library
    }

    fn library_mut(&mut self) -> &mut Library<Text> {
        &mut self.library
    }

    fn leave(&mut self, _: &mut Tx) {
        self.menu = None;
        // Незаконченный ввод иероглифов иначе пропал бы при смене документа.
        self.edit_mut().finish_composition();
    }

    fn enter(&mut self, tx: &mut Tx) {
        tx.scroll_to_y(PAGE, 0.0);
        tx.focus(EDITOR, false);
    }
}
