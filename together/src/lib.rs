//! Проверка, что редакторы не привязаны к своим приложениям: все три работают в одном окне, и
//! документы в нём правят и человек, и команды помощника.
//!
//! Заодно это образец: столько кода нужно окну, чтобы открывать все виды документов сразу.
#![cfg(test)]

use rune::rune_json::{Value, json};
use rune::{Cx, El, Env, Key, KeyEvent, Runtime, Tx};
use shelf::commands::{self, Commands, Turn, version};
use shelf::google::Local;
use shelf::ui::Theme;
use shelf::{Body, Doc, Imported, Kind, Library, Shell, icons};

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
    const KINDS: &'static [Kind] = &[
        Kind { new_doc: "New Document", icon: Some((&icons::FILE_TEXT, 0x2F7DE1)), ..nimi::Text::KINDS[0] },
        Kind { new_doc: "New Sheet", icon: Some((&icons::SUM, 0x3F9B56)), ..leko::Book::KINDS[0] },
        Kind { new_doc: "New Note", icon: Some((&icons::EDIT, 0x7B5CD0)), ..pona::Note::KINDS[0] },
    ];

    fn kind(&self) -> usize {
        match self {
            Self::Text(_) => 0,
            Self::Sheet(_) => 1,
            Self::Note(_) => 2,
        }
    }

    fn blank(kind: usize) -> Self {
        match kind {
            0 => Self::Text(Default::default()),
            1 => Self::Sheet(Default::default()),
            _ => Self::Note(Default::default()),
        }
    }

    fn revision(&self) -> u64 {
        each!(self, b => b.revision())
    }

    fn save(&self) -> Value {
        each!(self, b => b.save())
    }

    fn load(v: &Value) -> Option<Self> {
        Some(if leko::Book::is_saved(v) {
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
        unreachable!("вид документа узнают по расширению")
    }

    fn import_file(ext: &str, bytes: Vec<u8>) -> Result<Vec<Imported<Self>>, String> {
        fn wrap<B: Body>(ext: &str, bytes: Vec<u8>, f: fn(B) -> Any) -> Result<Vec<Imported<Any>>, String> {
            let docs = B::import_file(ext, bytes)?.into_iter();
            Ok(docs.map(|d| Imported { name: d.name, place: d.place, body: f(d.body), notes: d.notes }).collect())
        }
        match Self::kind_of(ext) {
            Some(0) => wrap(ext, bytes, Self::Text),
            Some(1) => wrap(ext, bytes, Self::Sheet),
            _ => wrap(ext, bytes, Self::Note),
        }
    }

    fn export_copy(&self, ext: &str) -> Result<Vec<u8>, String> {
        each!(self, b => b.export_copy(ext))
    }

    fn export(&self, title: &str) -> Result<Vec<u8>, String> {
        each!(self, b => b.export(title))
    }

    fn update(&self, original: Vec<u8>, place: &str) -> Result<Vec<u8>, String> {
        each!(self, b => b.update(original, place))
    }

    fn is_same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Sheet(a), Self::Sheet(b)) => a.is_same(b),
            (Self::Text(a), Self::Text(b)) => a.is_same(b),
            (Self::Note(a), Self::Note(b)) => a.is_same(b),
            _ => false,
        }
    }

    fn part(self, place: &str) -> Self {
        match self {
            Self::Sheet(b) => Self::Sheet(b.part(place)),
            Self::Text(b) => Self::Text(b.part(place)),
            Self::Note(b) => Self::Note(b.part(place)),
        }
    }

    fn shape(&self) -> Option<Value> {
        each!(self, b => b.shape())
    }

    fn synced(&mut self, shape: &Value) {
        each!(self, b => b.synced(shape));
    }

    fn is_outdated(&self) -> bool {
        each!(self, b => b.is_outdated())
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

    fn key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        matches!(&**self.library.doc(), Any::Sheet(_)) && leko::key(self, ev, tx)
    }

    fn theme() -> Theme {
        Theme::plain()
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
        let mut ui = Self(shelf::window(app, view).headless_runtime((1180.0, 696.0), Env::default()));
        ui.settle();
        ui
    }

    fn settle(&mut self) {
        // Ответы фоновых потоков окно разбирает только по просьбе.
        self.0.update(|_: &mut App, tx| tx.request_poll());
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

#[test]
fn files_of_every_kind_open_in_place_and_go_back() {
    let dir = std::env::temp_dir().join(format!("together-{}", std::process::id()));
    let cloud = dir.join("com~apple~CloudDocs");
    std::fs::create_dir_all(&cloud).unwrap();
    let mut book = leko::Book::default();
    book.sheet.set(leko::formula::Pos::new(0, 0), "7");
    std::fs::write(cloud.join("table.xlsx"), book.export("Лист").unwrap()).unwrap();
    let text = nimi::Text::new(rune::TextEdit::new("hello"));
    std::fs::write(cloud.join("letter.docx"), text.export("").unwrap()).unwrap();
    std::fs::write(cloud.join("note.md"), "# hi").unwrap();
    std::fs::write(cloud.join("photo.png"), "").unwrap();

    let mut ui = Ui::new();
    let docs = std::mem::take(&mut ui.0.state.library.docs);
    ui.0.state.library = Library::open(dir.join("home"), || docs).with_icloud(Some(dir.clone()));
    ui.settle();
    ui.click("connect-icloud");
    let wait = |ui: &mut Ui, key: &str| {
        for _ in 0..200 {
            ui.settle();
            if ui.0.find(key).is_some() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("нет элемента {key}");
    };
    for (file, title, kind) in [("table.xlsx", "table", 1), ("letter.docx", "letter", 0), ("note.md", "note", 2)] {
        let key = format!("file-com~apple~CloudDocs/{file}");
        wait(&mut ui, &key);
        ui.click(&key);
        for _ in 0..200 {
            ui.settle();
            if ui.0.state.library.doc().title == title {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let doc = ui.0.state.library.doc();
        assert_eq!((doc.title.as_str(), doc.kind()), (title, kind));
    }
    assert!(ui.0.find("file-com~apple~CloudDocs/photo.png").is_none());
    ui.click("doc-sheet");
    let _ = std::fs::remove_dir_all(dir);
}
