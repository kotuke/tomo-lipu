//! Pona: заметки в Markdown на Rust и Rune.

use pona::{Editor, Host, Note, samples};
use rune::{Color, Key, KeyEvent, MenuItem, Tx};
use shelf::find::Finder;
use shelf::ui::Theme;
use shelf::{Library, Shell, library_folder, tr};

#[cfg(test)]
mod ui_tests;

struct App {
    library: Library<Note>,
    editor: Editor,
}

impl Default for App {
    /// Примеры в памяти, без файлов: для тестов и снимков.
    fn default() -> Self {
        Self::new(Library::new(samples::all(0)))
    }
}

impl App {
    /// Заметки пользователя с диска.
    fn open() -> Self {
        let Some(folder) = library_folder(Self::NAME) else { return Self::default() };
        let now = shelf::now();
        let library = Library::open(folder, || samples::all(now)).with_icloud(None);
        Self::new(library.with_server(Self::NAME).with_updates(Self::NAME))
    }

    fn new(library: Library<Note>) -> Self {
        Self { library, editor: Editor::default() }
    }
}

impl Host for App {
    fn parts(&self) -> (&Editor, &Note) {
        (&self.editor, self.library.doc())
    }

    fn parts_mut(&mut self) -> (&mut Editor, &mut Note) {
        (&mut self.editor, self.library.doc_mut())
    }
}

impl Shell for App {
    type Body = Note;
    const NAME: &'static str = "Pona";
    const NOUN: &'static str = "Note";
    const NEW_DOC: &'static str = "New Note";

    fn own_menu() -> Vec<MenuItem<Self>> {
        let item = MenuItem::new(tr!("Reading View"), |s: &mut Self, tx| s.desk().toggle_reading(tx)).id("reading").menu("View");
        vec![item.key_equivalent("mod+e".parse().expect("сочетание задано верно"))]
    }

    fn own_shortcut(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let ours = ev.key == Key::Command('e') && !ev.mods.shift;
        if ours {
            self.desk().toggle_reading(tx);
        }
        ours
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

    fn finder(&self) -> Option<Finder<Self>> {
        Some(pona::finder())
    }

    fn leave(&mut self, _: &mut Tx) {
        self.desk().leave();
    }

    fn enter(&mut self, tx: &mut Tx) {
        self.desk().enter(tx);
    }
}

fn window() -> rune::App<App> {
    shelf::window(App::default, pona::view)
}

fn main() {
    if rune::single_instance("app.pona.Pona") {
        shelf::lang::init(App::NAME, &[]);
        shelf::restore(window().init(App::open)).run();
    }
}
