//! Leko: таблицы на Rust и Rune.

use leko::{Book, Editor, Host, samples};
use rune::{Color, KeyEvent, Tx};
use shelf::find::Finder;
use shelf::ui::Theme;
use shelf::{Library, Shell, library_folder};

#[cfg(test)]
mod ui_tests;

struct App {
    library: Library<Book>,
    editor: Editor,
}

impl Default for App {
    /// Примеры в памяти, без файлов: для тестов и снимков.
    fn default() -> Self {
        Self::new(Library::new(samples::all(0)))
    }
}

impl App {
    /// Листы пользователя с диска.
    fn open() -> Self {
        let Some(folder) = library_folder(Self::NAME) else { return Self::default() };
        let now = shelf::now();
        let library = Library::open(folder, || samples::all(now)).with_google(Self::NAME).with_icloud(None);
        Self::new(library.with_server(Self::NAME).with_updates(Self::NAME))
    }

    fn new(library: Library<Book>) -> Self {
        let mut app = Self { library, editor: Editor::default() };
        app.desk().sync_field();
        app
    }
}

impl Host for App {
    fn parts(&self) -> (&Editor, &Book) {
        (&self.editor, self.library.doc())
    }

    fn parts_mut(&mut self) -> (&mut Editor, &mut Book) {
        (&mut self.editor, self.library.doc_mut())
    }
}

impl Shell for App {
    type Body = Book;
    const NAME: &'static str = "Leko";
    const NOUN: &'static str = "Sheet";
    const NEW_DOC: &'static str = "New Sheet";

    fn key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        leko::key(self, ev, tx)
    }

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

    fn finder(&self) -> Option<Finder<Self>> {
        Some(leko::finder())
    }

    fn leave(&mut self, tx: &mut Tx) {
        self.desk().leave(tx);
    }

    fn enter_language(&mut self) {
        self.desk().sync_field();
    }

    fn refreshed(&mut self, _: &mut Tx) {
        self.desk().refreshed();
    }

    fn enter(&mut self, tx: &mut Tx) {
        self.desk().enter(tx);
    }
}

fn window() -> rune::App<App> {
    shelf::window(App::default, leko::view)
}

fn main() {
    if rune::single_instance("app.leko.Leko") {
        shelf::lang::init(App::NAME, &[]);
        shelf::restore(window().init(App::open)).run();
    }
}
