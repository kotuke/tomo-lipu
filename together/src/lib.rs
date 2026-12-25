//! Проверка, что редакторы не привязаны к своим приложениям: все три работают в одном окне, и
//! документы в нём правят и человек, и команды помощника.
//!
//! Заодно это образец: столько кода нужно окну, чтобы открывать все виды документов сразу.
#![cfg(test)]

use rune::rune_json::{Value, json};
use rune::{Color, Cx, El, Env, Key, KeyEvent, Runtime, Tx};
use shelf::commands::{self, Commands, Turn, version};
use shelf::google::Local;
use shelf::ui::Theme;
use shelf::{Body, Doc, Imported, Library, Shell};

enum Any {
    Sheet(leko::Book),
    Text(nimi::Text),
    Note(pona::Note),
}

/// То же действие с документом любого вида.
macro_rules! each {
    ($any:expr, $b:ident => $do:expr) => {
        match $any {
            Any::Sheet($b) => $do,
            Any::Text($b) => $do,
            Any::Note($b) => $do,
        }
    };
}

impl Default for Any {
    fn default() -> Self {
        Self::Note(pona::Note::default())
    }
}

impl Body for Any {
    type Cloud = Local;
    const EXT: &'static str = "md";
    const FORMAT: &'static str = "Document";

    fn revision(&self) -> u64 {
        each!(self, b => b.revision())
    }

    fn save(&self) -> Value {
        each!(self, b => b.save())
    }

    fn load(v: &Value) -> Option<Self> {
        Some(if v.get("cells").is_some() {
            Self::Sheet(Body::load(v)?)
        } else if v.get("marks").is_some() {
            Self::Text(Body::load(v)?)
        } else {
            Self::Note(Body::load(v)?)
        })
    }

    fn preview(&self) -> String {
        each!(self, b => b.preview())
    }

    fn contains(&self, lower: &str) -> bool {
        each!(self, b => b.contains(lower))
    }

    fn import(_: Vec<u8>) -> Result<Vec<Imported<Self>>, String> {
        Err(String::new())
    }

    fn export(&self, title: &str) -> Result<Vec<u8>, String> {
        each!(self, b => b.export(title))
    }

    fn update(&self, original: Vec<u8>, place: &str) -> Result<Vec<u8>, String> {
        each!(self, b => b.update(original, place))
    }

    fn is_same(&self, _: &Self) -> bool {
        false
    }
}

struct App {
    library: Library<Any>,
    sheet: leko::Editor,
    text: nimi::Editor,
    note: pona::Editor,
}

macro_rules! host {
    ($part:ident, $kind:ident, $body:ident, $field:ident) => {
        impl $part::Host for App {
            fn parts(&self) -> (&$part::Editor, &$part::$body) {
                match &**self.library.doc() {
                    Any::$kind(b) => (&self.$field, b),
                    _ => unreachable!("редактор рисуется только для своего документа"),
                }
            }

            fn parts_mut(&mut self) -> (&mut $part::Editor, &mut $part::$body) {
                match &mut **self.library.doc_mut() {
                    Any::$kind(b) => (&mut self.$field, b),
                    _ => unreachable!("редактор рисуется только для своего документа"),
                }
            }
        }
    };
}

host!(leko, Sheet, Book, sheet);
host!(nimi, Text, Text, text);
host!(pona, Note, Note, note);

impl Shell for App {
    type Body = Any;
    const NAME: &'static str = "Together";
    const NOUN: &'static str = "Document";
    const NEW_DOC: &'static str = "New Document";

    fn theme() -> Theme {
        let c = Color::srgb(0x333333);
        Theme { accent: c, selected: c, pressed: c, pressed_ink: c }
    }

    fn library(&self) -> &Library<Any> {
        &self.library
    }

    fn library_mut(&mut self) -> &mut Library<Any> {
        &mut self.library
    }

    fn leave(&mut self, tx: &mut Tx) {
        match &**self.library.doc() {
            Any::Sheet(_) => leko::Host::desk(self).leave(tx),
            Any::Text(_) => nimi::Host::desk(self).leave(),
            Any::Note(_) => pona::Host::desk(self).leave(),
        }
    }

    fn enter(&mut self, tx: &mut Tx) {
        match &**self.library.doc() {
            Any::Sheet(_) => leko::Host::desk(self).enter(tx),
            Any::Text(_) => nimi::Host::desk(self).enter(tx),
            Any::Note(_) => pona::Host::desk(self).enter(tx),
        }
    }
}

fn view(s: &App, cx: &mut Cx<App>) -> El {
    match &**s.library.doc() {
        Any::Sheet(_) => leko::view(s, cx),
        Any::Text(_) => nimi::view(s, cx),
        Any::Note(_) => pona::view(s, cx),
    }
}

fn key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    matches!(&**s.library.doc(), Any::Sheet(_)) && leko::key(s, ev, tx)
}

fn app() -> App {
    let docs = vec![
        Doc::new("sheet", "Sheet", 0, Any::Sheet(leko::Book::default())),
        Doc::new("text", "Text", 0, Any::Text(nimi::Text::default())),
        Doc::new("note", "Note", 0, Any::Note(pona::Note::default())),
    ];
    App { library: Library::new(docs), sheet: Default::default(), text: Default::default(), note: Default::default() }
}

struct Ui(Runtime<App>);

impl Ui {
    fn new() -> Self {
        let mut ui = Self(shelf::window(app, view, Some(key)).headless_runtime((1180.0, 696.0), Env::default()));
        ui.settle();
        ui
    }

    fn settle(&mut self) {
        for _ in 0..40 {
            self.0.frame(1.0 / 60.0);
        }
    }

    fn click(&mut self, key: &str) {
        let (x, y) = self.0.find(key).unwrap_or_else(|| panic!("нет элемента {key}"));
        self.0.pointer_move(x, y);
        self.0.pointer_down(x, y);
        self.0.frame(1.0 / 60.0);
        self.0.pointer_up(x, y);
        self.settle();
    }

    fn type_text(&mut self, s: &str) {
        for c in s.chars() {
            self.0.key(KeyEvent { key: Key::Text(c.to_string()), mods: Default::default() });
            self.0.frame(1.0 / 60.0);
        }
    }

    fn enter(&mut self) {
        self.0.key(KeyEvent { key: Key::Enter, mods: Default::default() });
        self.settle();
    }

    /// Команда помощника, пока окно открыто.
    fn ask(&mut self, name: &str, mut args: Value) {
        fn go<B: Commands>(b: &mut B, name: &str, args: &mut Value) {
            args.as_object_mut().unwrap().push(("version".to_owned(), version(b).into()));
            let turn = Turn::begin(b);
            commands::run(b, name, args).unwrap();
            turn.finish(b);
        }
        each!(&mut **self.0.state.library.doc_mut(), b => go(b, name, &mut args));
        self.settle();
    }

    fn saved(&self) -> String {
        self.0.state.library.doc().save().to_string()
    }
}

#[test]
fn three_editors_live_in_one_window() {
    let mut ui = Ui::new();
    ui.type_text("5");
    ui.enter();
    ui.type_text("=A1*2");
    ui.enter();
    ui.ask("write", json!({ "at": "A3", "rows": [["=A2+1"]] }));
    let Any::Sheet(b) = &**ui.0.state.library.doc() else { panic!() };
    assert_eq!(b.sheet.display(leko::formula::Pos::new(2, 0)), "11");

    ui.click("doc-text");
    ui.click(nimi::state::EDITOR);
    ui.type_text("typed");
    ui.click("bold");
    ui.ask("insert", json!({ "after": 1, "html": "<h1>asked</h1>" }));
    assert!(ui.saved().contains(r"typed\nasked") && ui.saved().contains("heading1"), "{}", ui.saved());

    ui.click("doc-note");
    ui.click(pona::state::EDITOR);
    ui.type_text("# typed");
    ui.ask("insert", json!({ "after": 1, "text": "asked" }));
    ui.type_text("!");
    assert!(ui.saved().contains(r"# typed!\nasked"), "курсор человека остался на месте: {}", ui.saved());

    ui.click("doc-sheet");
    assert!(ui.saved().contains("=A2+1"));
}

/// Модель получает эти описания как есть, поэтому они должны быть полными.
#[test]
fn every_command_describes_itself() {
    let all = [leko::Book::commands(), nimi::Text::commands(), pona::Note::commands()];
    for c in all.into_iter().flatten() {
        let schema = c.schema();
        let f = schema.get("function").unwrap();
        assert!(f.get("description").unwrap().as_str().unwrap().ends_with('.'), "{}", c.name);
        let params = f.get("parameters").unwrap();
        let fields = params.get("properties").unwrap().as_object().unwrap();
        assert!(fields.iter().all(|(_, p)| p.get("description").is_some_and(|d| d.as_str().unwrap().ends_with('.'))));
        let required = params.get("required").unwrap().as_array().unwrap();
        assert_eq!(required.iter().any(|r| r.as_str() == Some("version")), c.edits, "{}", c.name);
    }
}
