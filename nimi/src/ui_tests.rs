//! Сценарии ввода на настоящем рантайме Rune без окна.

use rune::{AccessibilityLink, Block, ClipboardContent, Env, Key, KeyEvent, Mark, Mods, Runtime};
use shelf::Shell;
use shelf::ui::SEARCH_FIELD;

use nimi::state::*;

use crate::App;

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
        &self.0.state.sight().edit().text
    }

    fn html(&self) -> String {
        self.0.state.sight().edit().to_html()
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
    for (button, mark) in [("bold", Mark::Bold), ("italic", Mark::Italic), ("underline", Mark::Underline), ("strike", Mark::Strike)] {
        ui.click_key(button);
        assert_eq!(ui.0.state.sight().edit().selected(), "word", "{button}");
        assert!(ui.0.state.sight().edit().has_mark(&mark), "{button}");
    }
    ui.click_key("menu-color");
    ui.click_key("item-Red");
    assert_eq!(ui.0.state.sight().edit().active_color(), Some("#c9342b"));
    ui.key(Key::Right);
    ui.type_text("s");
    assert_eq!(ui.text(), "plain words", "после меню клавиши снова идут в текст");
    ui.cmd('a');
    ui.click_key("menu-more");
    ui.click_key("item-Clear Formatting");
    assert!(ui.0.state.sight().edit().marks().is_empty());
}

#[test]
fn paragraph_styles_and_lists() {
    let mut ui = Ui::blank();
    ui.click_key("menu-style");
    ui.click_key("item-Title");
    ui.type_text("Plan");
    assert_eq!(ui.0.state.sight().style_name(), "Title");
    ui.key(Key::Enter);
    ui.type_text("a");
    assert_eq!(ui.0.state.sight().style_name(), "Body", "после заголовка идёт обычный абзац");
    ui.click_key("bullets");
    ui.key(Key::Enter);
    ui.key(Key::Tab);
    ui.type_text("b");
    let blocks: Vec<_> = ui.0.state.sight().edit().paragraphs().iter().map(|p| p.block).collect();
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
    assert!(ui.0.state.sight().bad_link && ui.0.state.sight().menu == Some(Menu::Link));
    ui.cmd('a');
    ui.type_text("example.com");
    ui.key(Key::Enter);
    ui.settle();
    assert_eq!(ui.0.state.sight().edit().active_link(), Some("https://example.com"));
    ui.click_key("menu-link");
    ui.key(Key::Backspace);
    ui.click_key("apply-link");
    assert_eq!((ui.0.state.sight().edit().active_link(), ui.text()), (None, "see docs"));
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
    assert_eq!(ui.0.state.sight().edit().paragraphs()[0].block, Block::Heading(2));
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

/// Приложение, в котором Google уже подключён, и поддельный Google, где человек выбрал два файла.
fn connected(name: &str) -> (Ui, fake_google::Server, std::path::PathBuf) {
    let google = fake_google::start(0);
    google.lock(|g| {
        g.fill_drive();
        g.picked = Some(["night", "hours"].map(str::to_owned).into());
    });
    let dir = std::env::temp_dir().join(format!("nimi-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut ui = Ui::new();
    let library = std::mem::take(&mut ui.0.state.library.docs);
    ui.0.state.library = shelf::Library::open(dir.clone(), || library).with_local_google("Nimi", google.port);
    ui.wait("file-hours");
    (ui, google, dir)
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

/// Браузер человека: идёт на страницу входа и возвращается в приложение с выбранными файлами.
fn browse(ui: &mut Ui) {
    let mut url = None;
    for _ in 0..400 {
        ui.0.update(|_: &mut App, tx| tx.request_poll());
        ui.frame();
        url = ui.0.take_url_requests().pop();
        if url.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    fake_google::visit(&url.expect("открылся браузер"));
}

#[test]
fn chosen_google_files_are_listed_and_open() {
    let (mut ui, _google, dir) = connected("chosen");
    assert!(ui.0.find("doc-reading-notes").is_some(), "документы этого Mac остались в списке");
    assert!(ui.0.find("file-club").is_none(), "невыбранного файла не видно");
    ui.click_key("file-night");
    ui.wait("cloud-status");
    assert_eq!(ui.0.state.library.doc().title, "Library Night");
    let id = format!("doc-{}", ui.0.state.library.doc().id);
    assert!(ui.0.find(&id).is_some() && ui.0.find("file-night").is_none(), "строка в списке одна");

    ui.click_key(SEARCH_FIELD);
    ui.type_text("opening");
    ui.settle();
    ui.click_key("file-hours");
    ui.wait("pick-google");
    assert_eq!(ui.0.state.library.doc().title, "Opening Hours");

    ui.click_key("settings");
    ui.settle();
    ui.click_key("settings-sign-out");
    ui.settle();
    ui.click_key("close-settings");
    ui.wait("connect-google");
    assert!(ui.0.find("account").is_none() && ui.0.find("tree").is_none());
    assert!(ui.0.find("doc-reading-notes").is_some());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_browser_opens_only_after_an_explanation() {
    let (mut ui, google, dir) = connected("ask");
    google.lock(|g| g.picks = vec!["lisbon".into(), "club".into()]);
    // Picker снова запросит согласие Google, даже если вход уже есть.
    ui.click_key("pick-google");
    assert!(ui.0.find("google-dialog").is_some() && ui.0.take_url_requests().is_empty());
    ui.click_key("open-google");
    browse(&mut ui);
    ui.wait("file-club");
    ui.wait("cloud-status");
    assert_eq!(ui.0.state.library.doc().title, "Lisbon in April", "первый выбранный файл открылся сам");

    ui.click_key("account");
    ui.0.resolve_popup(Some("sign-out")).unwrap();
    ui.settle();
    ui.wait("connect-google");
    ui.click_key("connect-google");
    assert!(ui.0.find("google-dialog").is_some() && ui.0.take_url_requests().is_empty());
    ui.click_key("cancel-google");
    assert!(ui.0.find("google-dialog").is_none() && ui.0.take_url_requests().is_empty());
    ui.click_key("connect-google");
    ui.click_key("privacy");
    assert_eq!(ui.0.take_url_requests(), ["https://kotuke.ru/tomo-lipu/en/privacy/"]);
    ui.click_key("open-google");
    browse(&mut ui);
    ui.wait("account");

    // Доступ к открытому файлу пропал: его можно выбрать заново, а копия остаётся здесь.
    google.lock(|g| {
        g.picked.as_mut().unwrap().remove("lisbon");
        g.picks = vec!["club".into(), "lisbon".into()];
    });
    for _ in 0..4000 {
        ui.0.update(|_: &mut App, tx| tx.request_poll());
        ui.frame();
        if ui.0.state.library.status_text().starts_with("Not found") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_micros(200));
    }
    ui.click_key("cloud-status");
    assert!(ui.0.find("google-dialog").is_some());
    ui.click_key("open-google");
    browse(&mut ui);
    ui.wait("account");
    assert!(google.lock(|g| g.picked.as_ref().unwrap().contains("lisbon")));
    assert_eq!(ui.0.state.library.doc().title, "Lisbon in April");

    // Новый файл приложению доступен и без окна выбора, но вход нужен и здесь.
    ui.click_key("account");
    ui.0.resolve_popup(Some("sign-out")).unwrap();
    ui.settle();
    ui.click_key("doc-reading-notes");
    ui.click_key("menu-more");
    ui.click_key("item-Save to Google Drive");
    ui.wait("google-dialog");
    ui.click_key("open-google");
    browse(&mut ui);
    ui.wait("account");
    for _ in 0..400 {
        ui.0.update(|_: &mut App, tx| tx.request_poll());
        ui.frame();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(ui.0.state.library.status_text(), "Saved in Google Docs");
    assert!(google.lock(|g| g.docs.values().any(|d| d.title == "Reading Notes")));
    let _ = std::fs::remove_dir_all(dir);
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
    // Убранное предложение остаётся в настройках.
    ui.click_key("settings");
    ui.settle();
    ui.click_key("settings-icloud");
    ui.settle();
    ui.click_key("close-settings");
    ui.wait("tree");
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
    let bytes = shelf::Body::export(&nimi::Text::new(rune::TextEdit::new("First line")), "").unwrap();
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
    ui.0.state.desk().edit_mut().set_caret(0);
    ui.0.state.desk().edit_mut().insert("New ");
    for _ in 0..1000 {
        ui.0.update(|_: &mut App, tx| tx.request_poll());
        ui.frame();
        if std::fs::read(&file).unwrap() != bytes {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let now = <nimi::Text as shelf::Body>::import(std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(now[0].body.edit.text, "New First line");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Меню и окошки на русском: без перевода отладочная сборка падает.
#[test]
fn everything_is_shown_in_russian() {
    shelf::lang::in_russian(|| {
        let mut ui = Ui::blank();
        assert_eq!(ui.0.state.library.doc().title, "Без названия");
        for menu in ["menu-style", "menu-color", "menu-more"] {
            ui.click_key(menu);
            ui.settle();
            ui.key(Key::Escape);
            ui.settle();
        }
        ui.click_key("settings");
        ui.settle();
        assert!(ui.0.find("language-ru").is_some());
        ui.click_key("close-settings");
        ui.settle();
        assert!(ui.0.find("settings-dialog").is_none());
        ui.click_key("menu-more");
        ui.settle();
        ui.click_key("item-Move to Trash…");
        ui.settle();
    });
}

#[test]
fn finding_walks_the_document_and_replacing_keeps_the_formatting() {
    let mut ui = Ui::blank();
    ui.type_text("Аванс, аванс и аванс");
    ui.click_key("menu-more");
    ui.click_key("item-Find…");
    ui.type_text("аванс");
    let found = |ui: &Ui| (nimi::finder().found)(&ui.0.state);
    assert_eq!((found(&ui).count, ui.0.state.sight().edit().selected()), (3, "Аванс"));
    ui.key(Key::Enter);
    ui.key(Key::Enter);
    assert_eq!(found(&ui).at, Some(2));
    ui.key_mods(Key::Enter, Mods { shift: true, ..Mods::default() });
    assert_eq!(found(&ui).at, Some(1));
    ui.click_key("find-case");
    assert_eq!(found(&ui).count, 2);
    ui.click_key("find-case");
    ui.click_key("find-replace");
    ui.type_text("Остаток");
    ui.key(Key::Enter);
    assert_eq!((ui.text(), found(&ui).at), ("Аванс, Остаток и аванс", Some(1)), "следующее уже выбрано");
    ui.click_key("replace-all");
    assert_eq!(ui.text(), "Остаток, Остаток и Остаток");
    ui.click_key("find-close");
    assert!(ui.0.find("find-bar").is_none());
    ui.cmd('z');
    assert_eq!(ui.text(), "Аванс, Остаток и аванс", "вся замена это один шаг, и фокус снова в тексте");
}

#[test]
fn table_cells_accept_rich_paragraphs_and_tab() {
    let mut ui = Ui::blank();
    ui.type_text("Before");
    ui.click_key("menu-table");
    ui.type_text("Cell");
    ui.key(Key::Enter);
    ui.type_text("text");
    ui.select_back(4);
    ui.click_key("bold");
    assert_eq!(ui.text(), "Cell\ntext");
    assert!(ui.0.state.sight().edit().has_mark(&Mark::Bold));
    ui.key(Key::Tab);
    ui.type_text("Second");
    assert_eq!(ui.text(), "Second");
    ui.key_mods(Key::Tab, Mods { shift: true, ..Mods::default() });
    assert_eq!(ui.text(), "Cell\ntext");
    ui.click_key("menu-table");
    ui.click_key("item-Add Column After");
    ui.type_text("New");
    assert_eq!(ui.text(), "New");
    let dims = |ui: &Ui| {
        let t = ui.0.state.sight().text;
        let table = t.tables.get(t.anchors()[0].1).unwrap();
        (table.rows.len(), table.columns())
    };
    assert_eq!(dims(&ui), (3, 4));
    ui.click_key("menu-table");
    ui.click_key("item-Delete Column");
    assert_eq!(ui.text(), "Second");
    assert_eq!(dims(&ui), (3, 3));
    ui.click_key("menu-table");
    ui.click_key("item-Add Row Above");
    assert_eq!(dims(&ui), (4, 3));
    ui.key(Key::Escape);
    ui.type_text("After");
    assert_eq!(ui.text(), "Before\n\u{fffc}\nAfter");
    ui.click_key("cell-0-1-1");
    ui.click_key("menu-table");
    ui.click_key("item-Delete Table");
    assert_eq!(ui.text(), "Before\nAfter");
    ui.cmd('z');
    assert_eq!(dims(&ui), (4, 3));
}

#[test]
fn type_and_alignment_work_in_the_document_and_cells() {
    let mut ui = Ui::blank();
    for inside in [false, true] {
        if inside {
            ui.click_key("menu-table");
        }
        ui.type_text("Heading");
        ui.click_key("menu-size");
        ui.type_text("17.5");
        ui.key(Key::Enter);
        ui.key_mods(Key::Command('e'), Mods { cmd: true, shift: true, ..Mods::default() });
        let edit = ui.0.state.sight().edit();
        assert_eq!(nimi::face::face_at(edit, 0).size, Some(35));
        assert_eq!(nimi::face::paragraphs(edit)[0].align, nimi::face::Align::Center);
        ui.click_key("align-right");
        ui.select_back(3);
        ui.click_key("menu-size");
        ui.click_key("item-12");
        let edit = ui.0.state.sight().edit();
        assert_eq!(nimi::face::face_at(edit, 0).size, Some(35));
        assert_eq!(nimi::face::face_at(edit, 5).size, Some(24));
        assert_eq!(nimi::face::paragraphs(edit)[0].align, nimi::face::Align::End);
        ui.key(Key::Right);
    }
}

#[test]
fn pasted_table_participates_in_find_replace_and_undo() {
    let mut ui = Ui::blank();
    ui.0.paste_content(ClipboardContent::new("x\nx\nx").with_html("<p>x</p><table><tr><td>x</td><td><b>x</b></td></tr></table><p>end</p>"));
    ui.settle();
    assert_eq!(ui.0.state.sight().text.plain(), "x\nx\nx\nend");
    ui.click_key("menu-more");
    ui.click_key("item-Find…");
    ui.type_text("x");
    assert_eq!((nimi::finder().found)(&ui.0.state).count, 3);
    ui.key(Key::Enter);
    ui.key(Key::Enter);
    assert!(ui.0.state.sight().text.active_cell().is_some());
    ui.click_key("find-replace");
    ui.type_text("yes");
    ui.click_key("replace-all");
    ui.click_key("find-close");
    assert_eq!(ui.0.state.sight().text.plain(), "yes\nyes\nyes\nend");
    ui.cmd('z');
    assert_eq!(ui.0.state.sight().text.plain(), "x\nx\nx\nend");
}

#[test]
fn copying_a_row_offers_both_text_and_an_html_table() {
    let mut ui = Ui::blank();
    ui.click_key("menu-table");
    ui.type_text("Example");
    ui.click_key("menu-size");
    ui.click_key("item-18");
    ui.key(Key::Tab);
    ui.type_text("2");
    ui.click_key("menu-table");
    ui.click_key("item-Select Row");
    ui.cmd('c');
    let clip = ui.0.take_copy_request().unwrap();
    assert_eq!(clip.content().text(), "Example\t2\t");
    let html = clip.content().html().unwrap();
    assert!(html.contains("<table") && html.contains("18pt"), "{html}");
    let t = nimi::Text::from_html(html);
    let row = t.tables.get(t.anchors()[0].1).unwrap();
    assert_eq!(row.rows.len(), 1);
    assert_eq!(nimi::face::face_at(&row.rows[0][0].edit, 0).size, Some(36), "{html}");
}
