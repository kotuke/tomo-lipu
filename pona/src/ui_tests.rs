//! Сценарии ввода на настоящем рантайме Rune без окна.

use rune::{AccessibilityLink, Env, Key, KeyEvent, Mods, Runtime};
use shelf::Shell;
use shelf::ui::SEARCH_FIELD;

use pona::state::*;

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

    /// Новая пустая заметка с курсором в тексте.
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
        let _ = self.1.service(&mut self.0, "Pona");
    }

    fn click_key(&mut self, key: &str) {
        let (x, y) = self.0.find(key).unwrap_or_else(|| panic!("нет элемента {key}"));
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

    fn select_back(&mut self, n: usize) {
        for _ in 0..n {
            self.key_mods(Key::Left, Mods { shift: true, ..Mods::default() });
        }
    }

    fn text(&self) -> &str {
        &self.0.state.sight().edit().text
    }

    /// Что нарисовано в поле, когда знаки спрятаны.
    fn shown(&self) -> String {
        let all = self.0.elements();
        all.into_iter().find(|e| e.key.as_deref() == Some(EDITOR)).and_then(|e| e.text).unwrap_or_default()
    }
}

#[test]
fn a_list_goes_on_and_ends_from_the_keyboard() {
    let mut ui = Ui::blank();
    ui.type_text("- [ ] one");
    ui.key(Key::Enter);
    ui.type_text("two");
    ui.key(Key::Enter);
    ui.key(Key::Tab);
    ui.type_text("three");
    ui.key(Key::Enter);
    ui.key(Key::Enter);
    ui.type_text("end");
    assert_eq!(ui.text(), "- [ ] one\n- [ ] two\n  - [ ] three\nend");
    assert_eq!(ui.0.state.library.docs.len(), 5);
}

#[test]
fn toolbar_and_shortcuts_keep_the_selection() {
    let mut ui = Ui::blank();
    ui.type_text("plain word");
    ui.select_back(4);
    ui.click_key("bold");
    ui.click_key("strike");
    assert_eq!(ui.text(), "plain ~~**word**~~");
    ui.click_key("strike");
    ui.cmd('b');
    assert_eq!(ui.text(), "plain word");
    ui.cmd('i');
    assert_eq!(ui.text(), "plain *word*");
    ui.click_key("menu-style");
    ui.click_key("item-Title");
    assert_eq!((ui.text(), ui.0.state.sight().kind_name()), ("# plain *word*", "Title"));
    ui.click_key("menu-style");
    ui.click_key("item-Title");
    assert_eq!(ui.text(), "# plain *word*", "повторный выбор не снимает стиль");
    ui.click_key("tasks");
    assert_eq!(ui.text(), "- [ ] plain *word*");
}

#[test]
fn signs_come_back_only_around_the_caret() {
    let mut ui = Ui::blank();
    ui.type_text("**bold** x");
    ui.settle();
    assert_eq!(ui.shown(), "bold x");
    for _ in 0..3 {
        ui.key(Key::Left);
    }
    ui.settle();
    assert_eq!(ui.shown(), "**bold** x");
    ui.cmd('a');
    assert_eq!(ui.0.state.sight().edit().selected(), "**bold** x");
}

#[test]
fn links_apply_and_refuse_nonsense() {
    let mut ui = Ui::blank();
    ui.type_text("see docs");
    ui.select_back(4);
    ui.cmd('k');
    ui.settle();
    ui.type_text("nonsense");
    ui.key(Key::Enter);
    assert!(ui.0.state.sight().bad_link && ui.0.state.sight().menu == Some(Menu::Link));
    ui.cmd('a');
    ui.type_text("./other.md");
    ui.key(Key::Enter);
    ui.settle();
    assert_eq!(ui.text(), "see [docs](./other.md)");
}

#[test]
fn reading_shows_the_page_and_checks_tasks() {
    let mut ui = Ui::blank();
    ui.0.state.desk().edit_mut().replace_text("---\nid: 1\n---\n# Plan\n\n- [x] done\n- [ ] later\n\n| a | b |\n|---|---|\n| c | d |\n");
    ui.settle();
    ui.click_key("reading");
    assert!(ui.0.state.sight().reading && ui.0.find(EDITOR).is_none() && ui.0.find("bold").is_none());
    let elements = ui.0.elements();
    let texts: Vec<_> = elements.iter().filter_map(|e| e.text.as_deref()).collect();
    assert!(texts.contains(&"Plan") && texts.contains(&"d") && !texts.iter().any(|t| t.contains("id: 1")), "{texts:?}");
    let boxes: Vec<_> = elements.iter().filter(|e| e.role == "checkbox").map(|e| e.rect).collect();
    assert_eq!(boxes.len(), 2);
    let [x, y, w, h] = boxes[1];
    ui.0.pointer_move(x + w / 2.0, y + h / 2.0);
    ui.0.pointer_down(x + w / 2.0, y + h / 2.0);
    ui.frame();
    ui.0.pointer_up(x + w / 2.0, y + h / 2.0);
    ui.settle();
    assert!(ui.text().contains("- [x] done\n- [x] later"), "{}", ui.text());
    ui.click_key("new-doc");
    assert!(!ui.0.state.sight().reading, "новая заметка открывается для письма");
    ui.type_text("hi");
    assert_eq!(ui.text(), "hi");
}

#[test]
fn notes_search_switch_and_have_no_google() {
    let mut ui = Ui::new();
    ui.click_key(SEARCH_FIELD);
    ui.type_text("starter");
    ui.settle();
    assert!(ui.0.find("doc-weekend-sourdough").is_some() && ui.0.find("doc-welcome").is_none());
    ui.click_key("doc-weekend-sourdough");
    assert!(ui.text().starts_with("# Weekend"));
    ui.click_key("menu-more");
    assert!(ui.0.find("item-Export…").is_some() && ui.0.find("item-Save to Google Drive").is_none());
}

#[test]
fn dropped_files_open_and_leave_unchanged() {
    let dir = std::env::temp_dir().join(format!("pona-files-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (md, txt, out) = (dir.join("Заметка.markdown"), dir.join("b.txt"), dir.join("out.md"));
    std::fs::write(&md, "Привет\n===\n\n* раз\n").unwrap();
    std::fs::write(&txt, "просто").unwrap();
    let mut ui = Ui::new();
    ui.0.drop_files(vec![txt, md.clone()], Some((700.0, 300.0)));
    ui.settle();
    assert_eq!(ui.0.state.library.doc().title, "Заметка");
    let id = ui.0.state.library.doc().id.clone();
    ui.0.state.export_to(&id, &out).unwrap();
    assert_eq!(std::fs::read(&out).unwrap(), std::fs::read(&md).unwrap());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_first_note_opens_at_its_top() {
    let mut ui = Ui::new();
    assert_eq!(ui.0.scroll_offset_f64(PAGE).unwrap().1, 0.0);
    ui.click_key("doc-reading-list");
    ui.click_key("doc-welcome");
    assert_eq!(ui.0.scroll_offset_f64(PAGE).unwrap().1, 0.0);
}

#[test]
fn a_long_title_never_covers_the_toolbar() {
    let mut ui = Ui::new();
    let edges = |ui: &Ui, key: &str| {
        let e = ui.0.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).unwrap_or_else(|| panic!("нет элемента {key}"));
        (e.rect[0], e.rect[0] + e.rect[2])
    };
    let check = |ui: &Ui| {
        let (title, style, bold) = (edges(ui, "title"), edges(ui, "menu-style"), edges(ui, "bold"));
        assert!(title.1 <= style.0 && style.1 <= bold.0, "{title:?} {style:?} {bold:?}");
        assert!(title.1 - title.0 >= 40.0, "от названия ничего не осталось: {title:?}");
    };
    // Самое узкое окно вместе с боковой панелью, затем обычное.
    for width in [760.0, 1180.0] {
        ui.0.set_viewport((width, 420.0), 2.0);
        ui.settle();
        check(&ui);
        ui.click_key("title");
        ui.type_text(&"A very long name ".repeat(8));
        ui.key(Key::Enter);
        ui.settle();
        check(&ui);
        // У списков самые длинные названия стилей.
        ui.click_key("numbers");
        check(&ui);
    }
}

/// Меню и окошки на русском: без перевода отладочная сборка падает.
#[test]
fn everything_is_shown_in_russian() {
    shelf::lang::in_russian(|| {
        let mut ui = Ui::blank();
        assert_eq!(ui.0.state.library.doc().title, "Без названия");
        for menu in ["menu-style", "menu-more", "reading"] {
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
fn a_table_is_edited_cell_by_cell() {
    let mut ui = Ui::new();
    ui.click_key("new-doc");
    ui.0.state.desk().edit_mut().replace_text("# T\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\nend");
    ui.settle();
    ui.click_key("cell-0-1-1");
    ui.type_text("5|");
    ui.key(Key::Tab);
    ui.settle();
    assert!(ui.text().contains("| 1   | 25\\|"), "{}", ui.text());
    ui.type_text("new");
    ui.key(Key::Enter);
    ui.settle();
    assert_eq!(ui.text(), "# T\n\n| a   | b    |\n| --- | ---- |\n| 1   | 25\\| |\n| new |      |\n\nend");
    // Набор в строке перед таблицей не делает её обычным текстом.
    ui.0.state.desk().edit_mut().set_caret(4);
    ui.click_key(EDITOR);
    ui.0.state.desk().edit_mut().set_caret(4);
    ui.type_text("x");
    assert!(ui.text().starts_with("# T\nx\n\n| a "), "{}", ui.text());
    assert!(ui.0.find("cell-0-0-0").is_some());
    // Escape правку отменяет.
    ui.click_key("cell-0-0-0");
    ui.type_text("zzz");
    ui.key(Key::Escape);
    ui.settle();
    assert!(!ui.text().contains("zzz") && ui.0.state.sight().editor.cell.is_none());
}

#[test]
fn finding_sees_tables_and_the_reading_view() {
    let mut ui = Ui::blank();
    ui.0.state.desk().edit_mut().replace_text("Цена **це**на\n\n| цена | b |\n|------|---|\n| 1 | Цена |\n\nконец");
    ui.settle();
    ui.click_key("menu-more");
    ui.click_key("item-Find…");
    ui.type_text("цена");
    let found = |ui: &Ui| (pona::finder().found)(&ui.0.state);
    assert_eq!(found(&ui).count, 3);
    ui.key(Key::Enter);
    ui.click_key("find-replace");
    ui.type_text("a|b");
    ui.click_key("replace-one");
    assert!(ui.text().contains("| a\\|b | b |"), "черта в ячейке не делит её: {}", ui.text());
    ui.cmd('f');
    ui.0.state.desk().toggle_reading(&mut Default::default());
    ui.settle();
    assert_eq!(found(&ui).count, 3, "на готовой странице слово собрано из кусков");
    ui.click_key("find-next");
    assert!(found(&ui).at.is_some());
    ui.click_key("replace-all");
    assert_eq!(ui.text().matches("a|b").count(), 1);
    assert_eq!(ui.text().matches("a\\|b").count(), 2);
    assert!(!ui.0.state.sight().is_reading());
}

#[test]
fn the_table_signs_are_not_found() {
    let mut ui = Ui::blank();
    ui.0.state.desk().edit_mut().replace_text("a-b\n\n| x | y |\n|---|---|\n| 1 | 2-3 |");
    ui.settle();
    ui.click_key("menu-more");
    ui.click_key("item-Find…");
    ui.type_text("-");
    assert_eq!((pona::finder().found)(&ui.0.state).count, 2);
}
