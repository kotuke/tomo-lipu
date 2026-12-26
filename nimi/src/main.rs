//! Nimi: тексты на Rust и Rune.

use nimi::{Editor, Host, Text, samples};
use rune::{Color, Tx};
use shelf::find::Finder;
use shelf::ui::Theme;
use shelf::{Library, Shell, library_folder};

#[cfg(test)]
mod ui_tests;

struct App {
    library: Library<Text>,
    editor: Editor,
}

impl Default for App {
    /// Примеры в памяти, без файлов: для тестов и снимков.
    fn default() -> Self {
        Self::new(Library::new(samples::all(0)))
    }
}

impl App {
    /// Документы пользователя с диска.
    fn open() -> Self {
        let Some(folder) = library_folder(Self::NAME) else { return Self::default() };
        let now = shelf::now();
        let library = Library::open(folder, || samples::all(now)).with_google(Self::NAME).with_icloud(None);
        Self::new(library.with_server(Self::NAME).with_updates(Self::NAME))
    }

    fn new(library: Library<Text>) -> Self {
        Self { library, editor: Editor::default() }
    }
}

impl Host for App {
    fn parts(&self) -> (&Editor, &Text) {
        (&self.editor, self.library.doc())
    }

    fn parts_mut(&mut self) -> (&mut Editor, &mut Text) {
        (&mut self.editor, self.library.doc_mut())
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

    fn finder(&self) -> Option<Finder<Self>> {
        Some(nimi::finder())
    }

    fn leave(&mut self, _: &mut Tx) {
        self.desk().leave();
    }

    fn enter(&mut self, tx: &mut Tx) {
        self.desk().enter(tx);
    }
}

fn window() -> rune::App<App> {
    shelf::window(App::default, nimi::view)
}

fn main() {
    if rune::single_instance("app.nimi.Nimi") {
        shelf::lang::init(App::NAME, &[]);
        shelf::restore(window().init(App::open)).run();
    }
}
