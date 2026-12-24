//! Сценарии ввода на настоящем рантайме Rune без окна.

use rune::{AccessibilityLink, Block, ClipboardContent, Env, Key, KeyEvent, Mark, Mods, Runtime};
use shelf::Shell;
use shelf::ui::SEARCH_FIELD;

use crate::state::*;

struct Ui(Runtime<App>, AccessibilityLink);

impl Ui {
    fn new() -> Self {
        let link = AccessibilityLink::new();
        link.activate();
        let mut ui = Self(crate::window().headless_runtime((1180.0, 696.0), Env::default()), link);
        ui.settle();
        ui
    }

    /// Новый пустой документ с курсором в тексте.
    fn blank() -> Self {
        let mut ui = Self::new();
        ui.click_key("new-doc");
        ui
    }

    fn settle(&mut self) {
        for _ in 0..40 {
            self.frame();
        }
    }

    fn frame(&mut self) {
        self.0.frame(1.0 / 60.0);
        let _ = self.1.service(&mut self.0, "Nimi");
    }

    fn click_key(&mut self, key: &str) {
        let (x, y) = self.0.find(key).unwrap_or_else(|| panic!("нет элемента {key}"));
        self.press(x, y);
    }

    fn press(&mut self, x: f32, y: f32) {
        self.0.pointer_move(x, y);
        self.0.pointer_down(x, y);
        self.frame();
        self.0.pointer_up(x, y);
        self.settle();
    }

    fn key_mods(&mut self, key: Key, mods: Mods) {
        self.0.key(KeyEvent { key, mods });
        self.frame();
        self.frame();
    }

    fn key(&mut self, key: Key) {
        self.key_mods(key, Mods::default());
    }

    fn cmd(&mut self, c: char) {
        self.key_mods(Key::Command(c), Mods { cmd: true, ..Mods::default() });
    }

    fn type_text(&mut self, s: &str) {
        for c in s.chars() {
            self.key(Key::Text(c.to_string()));
        }
    }

    /// Выделяет последние `n` знаков с клавиатуры.
    fn select_back(&mut self, n: usize) {
        for _ in 0..n {
            self.key_mods(Key::Left, Mods { shift: true, ..Mods::default() });
        }
    }

    fn text(&self) -> &str {
        &self.0.state.edit().text
    }

    fn html(&self) -> String {
        self.0.state.edit().to_html()
    }
}

#[test]
fn a_new_document_takes_typing_and_enter_starts_a_paragraph() {
    let mut ui = Ui::blank();
    ui.type_text("One");
    ui.key(Key::Enter);
    ui.type_text("Два");
    assert_eq!((ui.text(), ui.0.state.library.doc().title.as_str()), ("One\nДва", "Untitled"));
    assert_eq!(ui.0.state.library.docs.len(), 5);
    ui.cmd('z');
    assert_ne!(ui.text(), "One\nДва");
}

#[test]
fn toolbar_buttons_keep_the_selection_and_typing_goes_on() {
    let mut ui = Ui::blank();
    ui.type_text("plain word");
    ui.select_back(4);
    for (button, mark) in
        [("bold", Mark::Bold), ("italic", Mark::Italic), ("underline", Mark::Underline), ("strike", Mark::Strike)]
    {
        ui.click_key(button);
        assert_eq!(ui.0.state.edit().selected(), "word", "{button}");
        assert!(ui.0.state.edit().has_mark(&mark), "{button}");
    }
    ui.click_key("menu-color");
    ui.click_key("item-Red");
    assert_eq!(ui.0.state.edit().active_color(), Some("#c9342b"));
    ui.key(Key::Right);
    ui.type_text("s");
    assert_eq!(ui.text(), "plain words", "после меню клавиши снова идут в текст");
    ui.cmd('a');
    ui.click_key("menu-more");
    ui.click_key("item-Clear Formatting");
    assert!(ui.0.state.edit().marks().is_empty());
}

#[test]
fn paragraph_styles_and_lists() {
    let mut ui = Ui::blank();
    ui.click_key("menu-style");
    ui.click_key("item-Title");
    ui.type_text("Plan");
    assert_eq!(ui.0.state.style_name(), "Title");
    ui.key(Key::Enter);
    ui.type_text("a");
    assert_eq!(ui.0.state.style_name(), "Body", "после заголовка идёт обычный абзац");
    ui.click_key("bullets");
    ui.key(Key::Enter);
    ui.key(Key::Tab);
    ui.type_text("b");
    let blocks: Vec<_> = ui.0.state.edit().paragraphs().iter().map(|p| p.block).collect();
    assert_eq!(blocks, [Block::Heading(1), Block::Bullet(0), Block::Bullet(1)]);
    ui.click_key("menu-more");
    ui.click_key("item-Insert Divider");
    ui.type_text("end");
    assert!(ui.html().contains("<hr>"), "{}", ui.html());
    assert!(ui.text().ends_with("end"));
}

#[test]
fn links_apply_to_the_selection_and_refuse_nonsense() {
    let mut ui = Ui::blank();
    ui.type_text("see docs");
    ui.select_back(4);
    ui.click_key("menu-link");
    ui.type_text("nonsense");
    ui.key(Key::Enter);
    assert!(ui.0.state.bad_link && ui.0.state.menu == Some(Menu::Link));
    ui.cmd('a');
    ui.type_text("example.com");
    ui.key(Key::Enter);
    ui.settle();
    assert_eq!(ui.0.state.edit().active_link(), Some("https://example.com"));
    ui.click_key("menu-link");
    ui.key(Key::Backspace);
    ui.click_key("apply-link");
    assert_eq!((ui.0.state.edit().active_link(), ui.text()), (None, "see docs"));
    ui.key(Key::Right);
    ui.type_text(" ");
    ui.click_key("menu-link");
    ui.type_text("a@b.co");
    ui.key(Key::Enter);
    ui.settle();
    assert_eq!(ui.text(), "see docs a@b.co");
    assert!(ui.html().contains("mailto:a@b.co"), "{}", ui.html());
}

#[test]
fn formatted_text_pastes_with_its_formatting() {
    let mut ui = Ui::blank();
    ui.0.paste_content(ClipboardContent::new("Hi there").with_html("<h2>Hi</h2><p><b>there</b></p>"));
    ui.settle();
    assert_eq!(ui.text(), "Hi\nthere");
    assert_eq!(ui.0.state.edit().paragraphs()[0].block, Block::Heading(2));
}

#[test]
fn documents_switch_search_and_keep_their_own_history() {
    let mut ui = Ui::blank();
    ui.type_text("draft");
    ui.click_key("doc-reading-notes");
    ui.type_text("X");
    assert!(ui.text().starts_with("XReading Notes"));
    ui.cmd('z');
    assert!(ui.text().starts_with("Reading"));
    ui.click_key(SEARCH_FIELD);
    ui.type_text("sintra");
    ui.settle();
    assert!(ui.0.find("doc-lisbon-in-april").is_some() && ui.0.find("doc-library-night").is_none());
    assert!(!ui.text().contains("sintra"));
}

#[test]
fn a_long_document_scrolls_to_the_caret() {
    let mut ui = Ui::blank();
    for _ in 0..80 {
        ui.key(Key::Enter);
    }
    ui.type_text("end");
    ui.settle();
    let (_, y) = ui.0.scroll_offset_f64(PAGE).unwrap();
    assert!(y > 1000.0, "страница едет за курсором: {y}");
    ui.click_key("doc-library-night");
    assert_eq!(ui.0.scroll_offset_f64(PAGE).unwrap().1, 0.0);
}

#[test]
fn a_document_dropped_on_the_page_opens_as_a_new_one() {
    let dir = std::env::temp_dir().join(format!("nimi-files-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("Письмо.docx");
    let mut ui = Ui::new();
    let html = ui.html();
    ui.0.state.export_to(&ui.0.state.library.doc().id.clone(), &file).unwrap();
    // Над самим полем текста: оно не должно перехватить файл.
    ui.0.drop_files(vec![file], Some((700.0, 300.0)));
    ui.settle();
    assert_eq!(ui.0.state.library.doc().title, "Письмо");
    assert_eq!(ui.html(), html);
    ui.type_text("новое ");
    assert!(ui.text().contains("новое"), "после открытия можно сразу печатать");
    std::fs::write(dir.join("bad.docx"), "junk").unwrap();
    ui.0.drop_files(vec![dir.join("bad.docx")], Some((700.0, 300.0)));
    ui.settle();
    assert_eq!(ui.0.state.library.notice.as_ref().unwrap().title, "Can’t open the file");
    ui.key(Key::Escape);
    assert!(ui.0.state.library.notice.is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rename_and_delete_from_the_menu() {
    let mut ui = Ui::new();
    ui.click_key("menu-more");
    ui.click_key("item-Rename…");
    ui.type_text("Night");
    ui.key(Key::Enter);
    assert_eq!(ui.0.state.library.doc().title, "Night");
    ui.click_key("menu-more");
    ui.click_key("item-Move to Trash…");
    ui.key(Key::Escape);
    ui.settle();
    assert_eq!(ui.0.state.library.docs.len(), 4);
    ui.click_key("menu-more");
    ui.click_key("item-Move to Trash…");
    ui.click_key("confirm-delete");
    assert_eq!(ui.0.state.library.doc().title, "Lisbon in April");
}

#[test]
fn renaming_from_the_list_opens_the_document_and_its_title() {
    let mut ui = Ui::new();
    let (x, y) = ui.0.find("doc-reading-notes").unwrap();
    ui.0.pointer_move(x, y);
    ui.0.secondary_down(x, y);
    ui.0.secondary_up(x, y);
    ui.settle();
    ui.0.resolve_popup(Some("rename")).unwrap();
    ui.settle();
    ui.type_text("Books");
    ui.key(Key::Enter);
    assert_eq!(ui.0.state.library.doc().title, "Books", "набранное попало в название, а не в текст");
}

/// Приложение, в котором Google уже подключён, и поддельный Google с папками.
fn connected(name: &str) -> Ui {
    let google = fake_google::start(0);
    google.lock(fake_google::Google::fill_drive);
    let dir = std::env::temp_dir().join(format!("nimi-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut ui = Ui::new();
    let library = std::mem::take(&mut ui.0.state.library.docs);
    ui.0.state.library = shelf::Library::open(dir, || library).with_local_google("Nimi", google.port);
    ui.wait("fold-library");
    ui
}

impl Ui {
    /// Ответы Google приходят из другого потока.
    fn wait(&mut self, key: &str) {
        for _ in 0..400 {
            if self.0.find(key).is_some() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            // Без окна приложение просыпается только от ввода.
            self.0.update(|_: &mut App, tx| tx.request_poll());
            self.frame();
        }
        panic!("не дождались {key}");
    }
}

#[test]
fn google_folders_unfold_and_their_documents_open() {
    let mut ui = connected("tree");
    assert!(ui.0.find("doc-reading-notes").is_some(), "документы этого Mac остались в списке");
    assert!(ui.0.find("fold-photos").is_none(), "папка без документов не нужна");
    assert!(ui.0.find("fold-events").is_none() && ui.0.find("file-club").is_none());
    ui.click_key("fold-library");
    ui.click_key("fold-events");
    ui.click_key("file-night");
    ui.wait("cloud-status");
    assert_eq!(ui.0.state.library.doc().title, "Library Night");
    let id = format!("doc-{}", ui.0.state.library.doc().id);
    assert!(ui.0.find(&id).is_some() && ui.0.find("file-night").is_none(), "строка в дереве одна");
    ui.click_key("shared");
    assert!(ui.0.find("file-club").is_some());
    ui.click_key("fold-library");
    assert!(ui.0.find("fold-events").is_none());

    ui.click_key(SEARCH_FIELD);
    ui.type_text("lisbon");
    ui.settle();
    assert!(ui.0.find("file-lisbon").is_some() && ui.0.find("doc-lisbon-in-april").is_some());
    ui.click_key("file-lisbon");
    ui.wait("fold-travel");
    assert_eq!(ui.0.state.library.doc().title, "Lisbon in April");
    assert!(ui.0.state.library.drive().unwrap().is_open("travel"), "папка найденного файла раскрыта");

    ui.click_key("account");
    ui.0.resolve_popup(Some("sign-out")).unwrap();
    ui.settle();
    ui.wait("connect-google");
    assert!(ui.0.find("account").is_none() && ui.0.find("tree").is_none());
    assert!(ui.0.find("doc-reading-notes").is_some());
    let _ = std::fs::remove_dir_all(std::env::temp_dir().join(format!("nimi-tree-{}", std::process::id())));
}

#[test]
fn an_offer_to_connect_can_be_hidden_for_good() {
    let dir = std::env::temp_dir().join(format!("nimi-offers-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut ui = Ui::new();
    let open = |docs| shelf::Library::open(dir.join("home"), || docs).with_icloud(Some(dir.join("Mobile")));
    let docs = std::mem::take(&mut ui.0.state.library.docs);
    ui.0.state.library = open(docs);
    ui.wait("hide-connect-icloud");
    ui.click_key("hide-connect-icloud");
    ui.frame();
    assert!(ui.0.find("connect-icloud").is_none());
    assert!(ui.0.find("tree").is_none(), "крестик не подключает iCloud");
    ui.0.state.library.save_now(1);
    ui.0.state.library = open(Vec::new());
    ui.frame();
    assert!(ui.0.find("connect-icloud").is_none(), "предложение не возвращается после перезапуска");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn icloud_folders_unfold_and_edits_reach_the_file() {
    let dir = std::env::temp_dir().join(format!("nimi-icloud-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let work = dir.join("Mobile/com~apple~CloudDocs/Work");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(dir.join("home")).unwrap();
    let file = work.join("Plan.docx");
    let bytes = shelf::Body::export(&crate::text::Text::new(rune::TextEdit::new("First line")), "").unwrap();
    std::fs::write(&file, &bytes).unwrap();
    let mut ui = Ui::new();
    let docs = std::mem::take(&mut ui.0.state.library.docs);
    ui.0.state.library = shelf::Library::open(dir.join("home"), || docs).with_icloud(Some(dir.join("Mobile")));
    ui.wait("connect-icloud");
    ui.click_key("connect-icloud");
    ui.wait("fold-com~apple~CloudDocs/Work");
    ui.click_key("fold-com~apple~CloudDocs/Work");
    ui.click_key("file-com~apple~CloudDocs/Work/Plan.docx");
    ui.wait("cloud-status");
    assert_eq!(ui.0.state.library.doc().title, "Plan");
    ui.0.state.edit_mut().set_caret(0);
    ui.0.state.edit_mut().insert("New ");
    for _ in 0..1000 {
        ui.0.update(|_: &mut App, tx| tx.request_poll());
        ui.frame();
        if std::fs::read(&file).unwrap() != bytes {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let now = <crate::text::Text as shelf::Body>::import(std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(now[0].body.edit.text, "New First line");
    let _ = std::fs::remove_dir_all(&dir);
}
