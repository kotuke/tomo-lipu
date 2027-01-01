//! Сценарии ввода на настоящем рантайме Rune без окна: мышь и клавиши идут тем же путём.

use rune::{AccessibilityLink, ClipboardContent, Env, Key, KeyEvent, Mods, Runtime};

use shelf::ui::{SEARCH_FIELD, SIDEBAR, TITLE_FIELD, TITLEBAR};

use leko::formula::{COLS, Pos};
use leko::state::*;
use leko::{Host, samples};

use crate::App;

const LEFT: f32 = SIDEBAR + GUTTER;
const TOP: f32 = TITLEBAR + 33.0 + HEADER;

struct Ui(Runtime<App>, AccessibilityLink);

impl Ui {
    fn new() -> Self {
        let link = AccessibilityLink::new();
        link.activate();
        let mut ui = Self(crate::window().headless_runtime((1180.0, 696.0), Env::default()), link);
        ui.settle();
        let (from, to) = (ui.at("C2"), ui.at("C10"));
        ui.drag(from, to);
        ui
    }

    /// Кадр вместе с деревом доступности: в окне оно строится, как только его спросит VoiceOver
    /// или автоматизация, и Rune уже падал именно там (см. профиль в `Cargo.toml`).
    fn frame(&mut self) {
        self.0.frame(1.0 / 60.0);
        let _ = self.1.service(&mut self.0, "Sheet");
    }

    fn settle(&mut self) {
        for _ in 0..40 {
            self.frame();
        }
    }

    fn at(&self, cell: &str) -> (f32, f32) {
        let p = Pos::parse(cell).unwrap();
        let d = self.0.state.library.doc();
        (LEFT + d.col_x(p.col) + d.widths()[p.col] / 2.0, TOP + (p.row as f32 + 0.5) * ROW)
    }

    fn press(&mut self, (x, y): (f32, f32)) {
        self.0.pointer_move(x, y);
        self.0.pointer_down(x, y);
        self.frame();
        self.0.pointer_up(x, y);
        self.frame();
    }

    fn click(&mut self, cell: &str) {
        self.press(self.at(cell));
        self.settle();
    }

    fn click_key(&mut self, key: &str) {
        let at = self.0.find(key).unwrap_or_else(|| panic!("нет элемента {key}"));
        self.press(at);
        self.settle();
    }

    fn double_click(&mut self, key: &str) {
        let at = self.0.find(key).unwrap();
        self.press(at);
        self.press(at);
        self.settle();
    }

    fn drag(&mut self, from: (f32, f32), to: (f32, f32)) {
        self.0.pointer_move(from.0, from.1);
        self.0.pointer_down(from.0, from.1);
        for i in 1..=8 {
            let t = i as f32 / 8.0;
            self.0.pointer_move(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
            self.frame();
        }
        self.0.pointer_up(to.0, to.1);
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

    fn paste(&mut self, text: &str) {
        self.cmd('v');
        for r in self.0.take_clipboard_read_requests() {
            self.0.complete_clipboard_read(r.id, ClipboardContent::new(text));
        }
        self.settle();
    }

    fn shown(&self, cell: &str) -> String {
        self.0.state.sight().sheet().display(Pos::parse(cell).unwrap())
    }

    fn input(&self, cell: &str) -> String {
        self.0.state.sight().sheet().input(Pos::parse(cell).unwrap()).to_owned()
    }

    fn selection(&self) -> String {
        self.0.state.sight().selection().to_string()
    }
}

#[test]
fn typing_over_a_cell_recalculates_everything_that_depends_on_it() {
    let mut ui = Ui::new();
    ui.click("C2");
    ui.type_text("2500");
    assert_eq!(ui.shown("C2"), "$2,400.00", "до Enter значение не меняется");
    ui.key(Key::Enter);
    assert_eq!(ui.shown("C2"), "$2,500.00");
    assert_eq!(ui.shown("D2"), "-$100.00");
    assert_eq!(ui.shown("C11"), "$4,160.04");
    assert_eq!(ui.shown("H4"), "$2,639.96");
    assert_eq!(ui.shown("H6"), "3");
    assert_eq!(ui.selection(), "C3");
    // Клавиши снова у окна: следующий ввод попадает в новую ячейку.
    ui.type_text("1");
    ui.key(Key::Tab);
    assert_eq!((ui.shown("C3").as_str(), ui.selection().as_str()), ("$1.00", "D3"));
    ui.cmd('z');
    ui.cmd('z');
    assert_eq!(ui.shown("C11"), "$4,060.04");
}

#[test]
fn double_click_edits_in_place_and_escape_cancels() {
    let mut ui = Ui::new();
    let at = ui.at("C3");
    ui.press(at);
    ui.press(at);
    ui.settle();
    assert_eq!(ui.0.state.sight().editing.map(|e| e.place), Some(Place::Cell));
    ui.type_text("9");
    assert_eq!(ui.0.state.sight().field.text, "$583.429", "курсор стоит в конце прежнего текста");
    ui.key(Key::Escape);
    assert_eq!((ui.shown("C3").as_str(), ui.0.state.sight().editing), ("$583.42", None));
}

#[test]
fn the_formula_bar_edits_the_active_cell() {
    let mut ui = Ui::new();
    ui.click("G8");
    ui.click_key(BAR_FIELD);
    ui.type_text("=max(C2:C10)*2");
    ui.key(Key::Enter);
    assert_eq!(ui.shown("G8"), "4800");
    ui.click("G8");
    assert_eq!(ui.0.state.sight().field.text, "=max(C2:C10)*2");
}

#[test]
fn clicking_another_cell_commits_the_edit() {
    let mut ui = Ui::new();
    ui.click("G9");
    ui.type_text("hello");
    ui.click("B2");
    assert_eq!((ui.input("G9").as_str(), ui.selection().as_str()), ("hello", "B2"));
    assert!(ui.0.state.sight().editing.is_none());
}

#[test]
fn dragging_selects_and_the_handle_fills() {
    let mut ui = Ui::new();
    let (from, to) = (ui.at("D2"), ui.at("E4"));
    ui.drag(from, to);
    assert_eq!(ui.selection(), "D2:E4");
    ui.click("D11");
    let handle = ui.0.find("fill-handle").expect("маркер виден у выделения");
    let to = ui.at("D13");
    ui.drag(handle, (handle.0, to.1));
    assert_eq!((ui.input("D12"), ui.input("D13")), ("=B12-C12".into(), "=B13-C13".into()));
    assert_eq!(ui.selection(), "D11:D13");
}

#[test]
fn copy_and_paste_shift_formulas_and_accept_foreign_tables() {
    let mut ui = Ui::new();
    ui.click("D2");
    ui.cmd('c');
    ui.click("D14");
    ui.paste("$0.00");
    assert_eq!(ui.input("D14"), "=B14-C14");
    ui.click("C11");
    ui.cmd('x');
    ui.click("G15");
    ui.paste("$4,060.04");
    assert_eq!((ui.input("C11"), ui.input("G15")), (String::new(), "=SUM(C2:C10)".into()));
    ui.click("A20");
    ui.paste("x\t$5\ny\t$7\n");
    assert_eq!((ui.shown("B21").as_str(), ui.selection().as_str()), ("$7.00", "A20:B21"));
}

#[test]
fn toolbar_formats_the_selection_and_sums_a_column() {
    let mut ui = Ui::new();
    ui.click_key("bold");
    ui.click_key("menu-format");
    ui.click_key("item-Number");
    assert_eq!(ui.shown("C2"), "2,400.00");
    assert!(ui.0.state.sight().sheet().style(Pos::new(9, 2)).bold);
    assert_eq!(ui.0.state.sight().menu, None);
    ui.click("H8");
    ui.type_text("4");
    ui.key(Key::Enter);
    ui.type_text("5");
    ui.key(Key::Enter);
    ui.click_key("sum");
    assert_eq!(ui.0.state.sight().field.text, "=SUM(H8:H9)");
    ui.key(Key::Enter);
    assert_eq!(ui.shown("H10"), "9");
}

#[test]
fn keyboard_moves_scroll_the_grid_and_clear_cells() {
    let mut ui = Ui::new();
    ui.click("A1");
    let cmd = Mods { cmd: true, ..Mods::default() };
    ui.key_mods(Key::Down, cmd);
    assert_eq!(ui.selection(), "A11", "⌘↓ останавливается на краю данных");
    ui.key_mods(Key::Down, cmd);
    ui.settle();
    assert_eq!(ui.selection(), "A10000");
    let (_, y) = ui.0.scroll_offset_f64(GRID).unwrap();
    assert!(y > 25_000.0, "сетка прокрутилась к выделению: {y}");
    ui.key_mods(Key::Up, cmd);
    ui.key(Key::Delete);
    assert_eq!(ui.shown("A11"), "");
}

#[test]
fn keys_do_not_reach_the_sheet_under_a_dialog() {
    let mut ui = Ui::new();
    ui.click("A1");
    let before = ui.shown("A1");
    ui.click_key("settings");
    ui.type_text("x");
    ui.key(Key::Enter);
    assert_eq!(ui.shown("A1"), before);
}

#[test]
fn sheets_switch_search_and_appear() {
    let mut ui = Ui::new();
    ui.click_key("doc-mortgage-calculator");
    assert_eq!(ui.shown("B6"), "$2,561.38");
    ui.click_key("new-doc");
    ui.type_text("=1/3");
    ui.key(Key::Enter);
    assert_eq!((ui.0.state.library.doc().title.as_str(), ui.shown("A1").as_str()), ("Untitled", "0.3333333333"));
    ui.click_key(SEARCH_FIELD);
    ui.type_text("sintra");
    ui.settle();
    assert!(ui.0.find("doc-lisbon-in-april").is_some());
    assert!(ui.0.find("doc-monthly-budget").is_none());
    assert_eq!(ui.input("A2"), "", "текст поиска не попадает в ячейки");
}

#[test]
fn a_column_edge_drag_resizes_it() {
    let mut ui = Ui::new();
    let x = LEFT + 132.0 - 3.0;
    let y = TOP - HEADER / 2.0;
    ui.drag((x, y), (x + 40.0, y));
    assert_eq!(ui.0.state.library.doc().widths()[0], 172.0);
    assert_eq!(ui.selection(), "C2:C10", "изменение ширины не трогает выделение");
}

#[test]
fn moving_focus_to_search_keeps_both_the_edit_and_the_focus() {
    let mut ui = Ui::new();
    ui.click("G9");
    ui.type_text("note");
    ui.click_key(SEARCH_FIELD);
    ui.type_text("lis");
    assert_eq!(ui.input("G9"), "note");
    assert_eq!(ui.0.state.library.search.text, "lis");
}

#[test]
fn a_long_session_keeps_the_accessibility_tree_consistent() {
    let mut ui = Ui::new();
    for (dx, dy) in [(-300.0, -900.0), (0.0, -4000.0), (300.0, 9000.0)] {
        ui.0.wheel_xy(800.0, 400.0, dx, dy);
        ui.settle();
    }
    let at = ui.at("C3");
    ui.press(at);
    ui.press(at);
    ui.type_text("1");
    ui.key(Key::Enter);
    ui.cmd('z');
    ui.click("H9");
    ui.type_text("=SUM(C2:C4)");
    ui.key(Key::Enter);
    let (from, to) = (ui.at("B2"), ui.at("D4"));
    ui.drag(from, to);
    for menu in ["menu-format", "menu-color", "menu-more", "menu-fill"] {
        ui.click_key(menu);
        ui.key(Key::Escape);
        assert_eq!(ui.0.state.sight().menu, None);
    }
    ui.click_key("menu-fill");
    ui.click_key("item-Yellow");
    assert_eq!(ui.0.state.sight().sheet().style(Pos::new(3, 3)).fill, Some(0xFDF3D0));
    ui.click_key("hide-sidebar");
    ui.click_key("show-sidebar");
    ui.click_key("doc-reading-list");
    ui.click("A30");
    ui.key(Key::PageDown);
    ui.settle();
    assert_eq!(ui.0.state.sight().sheet().style(Pos::new(0, 0)).fill, Some(0xF1F1F3));
}

#[test]
fn a_sheet_goes_out_to_a_file_and_comes_back_by_drop() {
    let dir = std::env::temp_dir().join(format!("leko-files-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("Out.xlsx");
    let mut ui = Ui::new();
    ui.click_key("menu-more");
    ui.click_key("item-Export…");
    let (_, options) = ui.0.file_dialog().expect("открылся диалог сохранения");
    assert_eq!(options.file_name.as_deref(), Some("Monthly Budget.xlsx"));
    // Пока диалог открыт, правка идёт дальше, а сохраняется документ, для которого его открыли.
    ui.click_key("new-doc");
    ui.0.resolve_file_dialog(Some(file.clone())).unwrap();
    ui.settle();
    assert!(file.exists() && ui.0.state.library.notice.is_none());

    let docs = ui.0.state.library.docs.len();
    ui.0.drag_files(vec![file.clone()], Some((700.0, 400.0)));
    ui.settle();
    assert!(ui.0.state.library.dropping);
    ui.0.drop_files(vec![file], Some((700.0, 400.0)));
    ui.settle();
    let lib = &ui.0.state.library;
    assert_eq!((lib.docs.len(), lib.current, lib.dropping), (docs + 1, 0, false));
    assert_eq!(lib.doc().title, "Out");
    assert_eq!((ui.shown("A1"), ui.input("D2")), ("Category".into(), "=B2-C2".into()));

    ui.click_key("menu-more");
    ui.click_key("item-Export…");
    let formats: Vec<_> = ui.0.file_dialog().unwrap().1.filters.iter().map(|(name, _)| name.clone()).collect();
    assert_eq!(formats, ["Excel Workbook", "CSV"]);
    ui.0.resolve_file_dialog(Some(dir.join("Budget.CSV"))).unwrap();
    ui.settle();
    assert!(std::fs::read_to_string(dir.join("Budget.CSV")).unwrap().starts_with("Category,Budget,Actual,Left,Used,,Summary,\r\nRent,2400,"));
    ui.0.drop_files(vec![dir.join("Budget.CSV")], Some((700.0, 400.0)));
    ui.settle();
    assert_eq!((ui.0.state.library.doc().title.as_str(), ui.shown("D2"), ui.input("B11")), ("Budget", "0".into(), "4289".into()));
    ui.0.drop_files(vec![dir.join("photo.png")], Some((700.0, 400.0)));
    ui.settle();
    assert_eq!(ui.0.state.library.notice.as_ref().unwrap().lines, ["Leko opens .xlsx, .csv, .xls and .ods files."]);
    ui.click_key("close-notice");
    assert!(ui.0.state.library.notice.is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn renaming_and_deleting_a_sheet() {
    let mut ui = Ui::new();
    ui.click_key("title");
    ui.type_text("Home");
    ui.key(Key::Escape);
    ui.settle();
    assert_eq!(ui.0.state.library.doc().title, "Monthly Budget");
    ui.click_key("title");
    ui.type_text("Home");
    assert!(ui.0.find(TITLE_FIELD).is_some());
    ui.click("B2");
    assert_eq!((ui.0.state.library.doc().title.as_str(), ui.selection().as_str()), ("Home", "B2"));
    ui.click_key("menu-more");
    ui.click_key("item-Move to Trash…");
    ui.click_key("cancel-delete");
    assert_eq!(ui.0.state.library.docs.len(), 4);
    ui.click_key("menu-more");
    ui.click_key("item-Move to Trash…");
    ui.click_key("confirm-delete");
    assert_eq!((ui.0.state.library.docs.len(), ui.0.state.library.doc().title.as_str()), (3, "Lisbon in April"));
    assert_eq!(ui.selection(), "A1");
}

#[test]
fn a_right_click_in_the_list_acts_on_that_sheet() {
    let mut ui = Ui::new();
    let menu = |ui: &mut Ui, doc: &str| {
        let (x, y) = ui.0.find(doc).unwrap();
        ui.0.pointer_move(x, y);
        ui.0.secondary_down(x, y);
        ui.frame();
        ui.0.secondary_up(x, y);
        ui.settle();
    };
    let title = |ui: &Ui| ui.0.state.library.doc().title.clone();

    menu(&mut ui, "doc-reading-list");
    for id in ["rename", "export", "delete"] {
        assert!(ui.0.popup_menu().unwrap().find(id).is_some(), "{id}");
    }
    assert_eq!(ui.0.state.library.menu_for.as_deref(), Some("reading-list"));
    ui.0.resolve_popup(None).unwrap();
    ui.settle();
    assert_eq!((ui.0.state.library.menu_for.as_deref(), title(&ui).as_str()), (None, "Monthly Budget"));

    // Удаление не открывает документ и не трогает тот, что открыт.
    menu(&mut ui, "doc-reading-list");
    ui.0.resolve_popup(Some("delete")).unwrap();
    ui.settle();
    ui.click_key("confirm-delete");
    assert!(ui.0.find("doc-reading-list").is_none());
    assert_eq!((ui.0.state.library.docs.len(), title(&ui).as_str()), (3, "Monthly Budget"));

    // Начатое название остаётся у своего документа, а не у того, что открылся следом.
    ui.click_key("title");
    ui.type_text("Home");
    menu(&mut ui, "doc-lisbon-in-april");
    ui.0.resolve_popup(Some("rename")).unwrap();
    ui.settle();
    ui.type_text("Trip");
    ui.key(Key::Enter);
    let titles: Vec<_> = ui.0.state.library.docs.iter().map(|d| d.title.as_str()).collect();
    assert_eq!(titles, ["Home", "Trip", "Mortgage Calculator"]);
    assert_eq!(title(&ui), "Trip");

    ui.click_key("title");
    ui.type_text("Lisbon");
    // Так срабатывает ⌘N: сочетания из строки меню macOS обрабатывает мимо окна.
    ui.0.update(shelf::Shell::new_doc);
    ui.settle();
    let titles: Vec<_> = ui.0.state.library.docs.iter().map(|d| d.title.as_str()).collect();
    assert_eq!(titles, ["Untitled", "Home", "Lisbon", "Mortgage Calculator"]);
}

/// Меню, окошки и ввод на русском: без перевода отладочная сборка падает.
#[test]
fn everything_works_in_russian() {
    shelf::lang::in_russian(|| {
        let mut ui = Ui::new();
        for menu in ["menu-format", "menu-color", "menu-more", "menu-fill"] {
            ui.click_key(menu);
            ui.key(Key::Escape);
        }
        ui.click("A17");
        ui.type_text("1 234,5 ₽");
        ui.key(Key::Enter);
        ui.type_text("=IF(A17>0,5;A17*1,5;0)");
        ui.key(Key::Enter);
        assert_eq!((ui.input("A17"), ui.input("A18")), ("1234.5₽".into(), "=IF(A17>0.5,A17*1.5,0)".into()));
        assert_eq!((ui.shown("A17"), ui.shown("A18")), ("1\u{A0}234,50\u{A0}₽".into(), "1851,75".into()));
        ui.click("A18");
        assert_eq!(ui.0.state.sight().field.text, "=IF(A17>0,5;A17*1,5;0)");
        // Открыть и закрыть правку, ничего не меняя: в книге всё остаётся как было.
        ui.key(Key::Enter);
        ui.key(Key::Enter);
        assert_eq!(ui.input("A18"), "=IF(A17>0.5,A17*1.5,0)");
        ui.paste("2,5\t10.04.2027");
        assert_eq!((ui.input("A19"), ui.shown("B19")), ("2.5".into(), "10.04.2027".into()));
        ui.click_key("settings");
        ui.settle();
        assert!(ui.0.find("language-ru").is_some());
        ui.click_key("close-settings");
        ui.settle();
        assert!(ui.0.find("settings-dialog").is_none());
        ui.click_key("menu-more");
        ui.click_key("item-Move to Trash…");
        ui.settle();
    });
}

#[test]
fn return_in_the_password_field_connects_to_the_server() {
    let dir = std::env::temp_dir().join(format!("leko-server-{}", std::process::id()));
    let mut ui = Ui::new();
    ui.0.state.library = shelf::Library::open(dir.clone(), || samples::all(0)).with_server("Test");
    ui.settle();
    ui.click_key("settings");
    ui.click_key("settings-server");
    ui.click_key("server-password");
    ui.type_text("x");
    ui.key(Key::Enter);
    ui.settle();
    assert!(ui.0.find("server-said").is_some(), "без адреса подключаться некуда, и окошко об этом говорит");
    let _ = std::fs::remove_dir_all(dir);
}

/// Листы: у каждого свои ячейки и своё место, а формула берёт ссылку щелчком с другого листа.
#[test]
fn sheets_switch_and_formulas_point_across_them() {
    let mut ui = Ui::new();
    ui.0.update(shelf::Shell::new_doc);
    ui.settle();
    let tab = |ui: &Ui, i: usize| format!("sheet-{}", ui.0.state.library.doc().sheet.pages()[i].id);
    ui.click("B2");
    ui.type_text("40");
    ui.key(Key::Enter);
    ui.click_key("add-sheet");
    ui.settle();
    ui.type_text("1");
    ui.key(Key::Enter);
    // Скобка открыта, поэтому и щелчок по листу, и выделение на нём вписывают ссылку.
    ui.type_text("=A1+SUM(");
    ui.settle();
    let first = tab(&ui, 0);
    ui.click_key(&first);
    ui.settle();
    assert_eq!((ui.0.state.library.doc().sheet.here(), ui.0.state.sight().field.text.as_str()), (0, "=A1+SUM("));
    ui.click("B2");
    assert_eq!(ui.0.state.sight().field.text, "=A1+SUM(Sheet1!B2");
    let (from, to) = (ui.at("B2"), ui.at("C3"));
    ui.drag(from, to);
    ui.type_text(")");
    assert_eq!(ui.0.state.sight().field.text, "=A1+SUM(Sheet1!B2:C3)");
    ui.key(Key::Enter);
    ui.settle();
    assert_eq!((ui.0.state.library.doc().sheet.here(), ui.input("A2"), ui.shown("A2")), (1, "=A1+SUM(Sheet1!B2:C3)".into(), "41".into()));
    // Выделение возвращается вместе с листом.
    ui.click_key(&first);
    ui.settle();
    assert_eq!(ui.0.state.sight().selection().to_string(), "B3");
    // Двойной щелчок переименовывает, и формулы переписываются сами.
    ui.double_click(&first);
    ui.type_text("Rent");
    ui.key(Key::Enter);
    ui.settle();
    let names = |ui: &Ui| ui.0.state.library.doc().sheet.pages().iter().map(|p| p.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&ui), ["Rent", "Sheet2"]);
    assert_eq!(ui.0.state.library.doc().sheet.pages()[1].input(Pos::new(1, 0)), "=A1+SUM(Rent!B2:C3)");
    // Занятое имя не проходит молча.
    ui.double_click(&first);
    ui.type_text("sheet2");
    ui.key(Key::Enter);
    assert!(ui.0.state.library.notice.take().unwrap().lines[0].contains("already"));
    ui.settle();
    ui.cmd('z');
    ui.cmd('z');
    ui.cmd('z');
    assert_eq!(names(&ui), ["Sheet1", "Sheet2"]);
    assert_eq!(ui.0.state.library.doc().sheet.here(), 1, "отмена показывает лист, где что-то изменилось");
}

/// Строки и столбцы: меню, клавиши, выделение, копия, снятая до вставки, и отмена.
#[test]
fn rows_and_columns_are_added_where_they_are_needed() {
    let mut ui = Ui::new();
    ui.0.update(shelf::Shell::new_doc);
    ui.settle();
    ui.click("A1");
    ui.paste("Rent\t10\nFood\t20\nTotal\t=SUM(B1:B2)");
    ui.click("B3");
    ui.cmd('c');
    let menu = |ui: &mut Ui, (x, y): (f32, f32), pick: &str| {
        ui.0.pointer_move(x, y);
        ui.0.secondary_down(x, y);
        ui.frame();
        ui.0.secondary_up(x, y);
        ui.settle();
        assert!(ui.0.popup_menu().unwrap().find(pick).is_some(), "{pick}");
        ui.0.resolve_popup(Some(pick)).unwrap();
        ui.settle();
    };
    let at = ui.at("A2");
    menu(&mut ui, at, "above");
    assert_eq!((ui.selection().as_str(), ui.input("A3"), ui.input("B4")), ("A2", "Food".into(), "=SUM(B1:B3)".into()));
    ui.type_text("Gas");
    ui.key(Key::Tab);
    ui.type_text("5");
    ui.key(Key::Enter);
    assert_eq!(ui.shown("B4"), "35");
    // Копию сняли до вставки, а её формула уже знает новые места.
    ui.click("C4");
    ui.paste("30");
    assert_eq!(ui.input("C4"), "=SUM(C1:C3)");
    ui.cmd('z');
    // Номер строки выделяет её всю, и пунктов про столбцы в меню нет.
    let number = (SIDEBAR + 10.0, ui.at("A2").1);
    menu(&mut ui, number, "drop-rows");
    assert_eq!((ui.input("A2"), ui.input("B3")), ("Food".into(), "=SUM(B1:B2)".into()));
    ui.cmd('z');
    assert_eq!(ui.input("A2"), "Gas");
    // ⌥ со стрелкой добавляет столько строк, сколько выделено.
    let (from, to) = (ui.at("A1"), ui.at("A2"));
    ui.drag(from, to);
    let alt = Mods { alt: true, ..Mods::default() };
    ui.key_mods(Key::Down, alt);
    ui.settle();
    assert_eq!((ui.selection().as_str(), ui.input("A5"), ui.input("B6")), ("A3:A4", "Food".into(), "=SUM(B1:B5)".into()));
    ui.click_key("menu-lines");
    ui.click_key("item-Add Column Before");
    ui.settle();
    assert_eq!((ui.input("B5"), ui.input("C6")), ("Food".into(), "=SUM(C1:C5)".into()));
    // Заполненное до края не выталкиваем, а говорим.
    ui.0.update(|s: &mut App, _| s.desk().sheet_mut().set(Pos::new(0, COLS - 1), "x"));
    ui.click_key("menu-lines");
    ui.click_key("item-Add Column Before");
    ui.settle();
    assert!(ui.0.state.library.notice.take().unwrap().lines[0].contains("702"));
}

/// Столбцы за Z рисуются, когда до них докрутили, и в них можно писать.
#[test]
fn far_columns_are_drawn_when_scrolled_to() {
    let mut ui = Ui::new();
    let key = |ui: &Ui, k: &str| ui.0.find(k).is_some();
    assert!(key(&ui, "col-A") && !key(&ui, "col-CZ"));
    let at = Pos::parse("CZ3").unwrap();
    ui.0.update(move |s: &mut App, tx| s.desk().select(at, at, tx));
    ui.settle();
    assert!(key(&ui, "col-CZ") && !key(&ui, "col-A"), "нарисовано только видимое");
    ui.type_text("7");
    ui.key(Key::Enter);
    ui.settle();
    assert_eq!((ui.input("CZ3"), ui.selection()), ("7".into(), "CZ4".to_owned()));
    // Щелчок попадает в тот столбец, что под курсором.
    let label = ui.0.find("CZ3").unwrap();
    ui.press(label);
    ui.settle();
    assert_eq!(ui.selection(), "CZ3");
}

#[test]
fn finding_crosses_sheets_and_replacing_is_one_step() {
    let mut ui = Ui::new();
    ui.click_key("new-doc");
    for (cell, text) in [("A1", "Аванс"), ("B2", "2400"), ("A3", "=B2*2"), ("C1", "остаток аванса")] {
        ui.0.state.desk().sheet_mut().set(Pos::parse(cell).unwrap(), text);
    }
    ui.click_key("add-sheet");
    ui.0.state.desk().sheet_mut().set(Pos::parse("B5").unwrap(), "АВАНС 2400");
    ui.settle();
    ui.click_key("menu-more");
    ui.click_key("item-Find…");
    ui.type_text("аванс");
    let found = |ui: &Ui| (leko::finder().found)(&ui.0.state);
    assert_eq!((found(&ui).count, ui.selection().as_str()), (3, "B5"));
    ui.key(Key::Enter);
    assert_eq!((ui.0.state.sight().sheet().here(), ui.selection().as_str()), (0, "A1"), "по кругу и на другой лист");
    ui.key(Key::Enter);
    assert_eq!(ui.selection(), "C1");
    ui.cmd('a');
    ui.type_text("4800");
    assert_eq!((found(&ui).count, ui.selection().as_str()), (1, "A3"), "формулу находят по результату");
    ui.click_key("find-replace");
    ui.type_text("1");
    ui.click_key("replace-all");
    assert_eq!(ui.input("A3"), "=B2*2", "результат формулы заменить нельзя");
    ui.click_key("find-close");
    ui.0.state.library.find.query.replace_text("2400");
    ui.click_key("menu-more");
    ui.click_key("item-Find…");
    ui.0.state.library.find.query.replace_text("2400");
    ui.0.state.library.find.with.replace_text("100");
    ui.settle();
    ui.click_key("find-replace");
    ui.click_key("replace-all");
    ui.0.state.desk().sheet_mut().open(0);
    assert_eq!((ui.input("B2").as_str(), ui.shown("A3").as_str()), ("100", "200"));
    assert_eq!(ui.0.state.sight().sheet().pages()[1].input(Pos::parse("B5").unwrap()), "АВАНС 100");
    ui.0.state.desk().sheet_mut().undo();
    ui.0.state.desk().sheet_mut().open(0);
    assert_eq!(ui.input("B2"), "2400");
    assert_eq!(ui.0.state.sight().sheet().pages()[1].input(Pos::parse("B5").unwrap()), "АВАНС 2400");
}

#[test]
fn frozen_headers_stay_visible_and_take_clicks_after_scrolling_both_ways() {
    let mut ui = Ui::new();
    ui.click("B2");
    ui.click_key("menu-lines");
    ui.click_key("item-Freeze Above and Left");
    assert_eq!(ui.0.state.sight().sheet().layout().frozen, (1, 1));
    let start = ui.0.find("A1").unwrap();
    let far = Pos::parse("CZ9000").unwrap();
    ui.0.update(move |s: &mut App, tx| {
        let mut d = s.desk();
        d.sheet_mut().set_many([(Pos::new(0, far.col), "Top".into()), (Pos::new(far.row, 0), "Left".into()), (far, "Value".into())]);
        d.select(far, far, tx);
    });
    ui.settle();
    assert_eq!(ui.0.find("A1"), Some(start));
    for k in ["CZ9000", "A9000", "CZ1", "A1"] {
        ui.click_key(k);
        assert_eq!(ui.selection(), k);
    }
    ui.click_key("menu-lines");
    ui.click_key("item-Unfreeze Panes");
    assert_eq!(ui.0.state.sight().sheet().layout().frozen, (0, 0));
}

#[test]
fn rows_resize_and_wrap_without_changing_which_cell_is_under_the_mouse() {
    let mut ui = Ui::new();
    let grip = ui.0.find("row-grip-0").unwrap();
    ui.drag(grip, (grip.0, grip.1 + 36.0));
    let height = |ui: &Ui| ui.0.state.sight().geo().row_h(0);
    assert_eq!(height(&ui), ROW + 36.0);
    ui.click("A2");
    assert_eq!(ui.selection(), "A1");
    ui.click_key("menu-lines");
    ui.click_key("item-Auto Row Height");
    assert_eq!(height(&ui), ROW);
    ui.paste("A very long line of text that needs to wrap to fit within column A.");
    ui.click_key("menu-cells");
    ui.click_key("item-Wrap Text");
    assert!(height(&ui) > 2.0 * ROW);
    ui.click_key("A2");
    assert_eq!(ui.selection(), "A2");
    ui.cmd('z');
    assert_eq!(height(&ui), ROW);
}

#[test]
fn merge_with_borders_and_unmerge_is_safe() {
    let mut ui = Ui::new();
    ui.drag(ui.at("B1"), ui.at("C1"));
    let values = (ui.input("B1"), ui.input("C1"));
    ui.click_key("menu-cells");
    ui.click_key("item-Merge Cells");
    assert!(ui.0.state.library.notice.take().is_some());
    ui.0.update(|_: &mut App, _| {});
    ui.settle();
    assert_eq!(values, (ui.input("B1"), ui.input("C1")));
    ui.click_key("new-doc");
    ui.drag(ui.at("A1"), ui.at("C3"));
    ui.click_key("menu-cells");
    ui.click_key("item-Merge Cells");
    ui.click("B2");
    assert_eq!(ui.selection(), "A1:C3");
    ui.click_key("menu-cells");
    ui.click_key("item-Outside Borders");
    assert!(ui.0.state.sight().sheet().style(Pos::new(2, 2)).borders[1].is_some());
    ui.type_text("ok");
    ui.key(Key::Enter);
    assert_eq!((ui.input("A1").as_str(), ui.selection().as_str()), ("ok", "A4"));
    ui.key(Key::Up);
    ui.key(Key::Right);
    assert_eq!(ui.selection(), "D1");
    ui.key(Key::Left);
    ui.click_key("menu-cells");
    ui.click_key("item-Unmerge Cells");
    assert_eq!(ui.selection(), "A1");
    ui.cmd('z');
    assert_eq!(ui.selection(), "A1:C3");
}

#[test]
fn filtered_rows_are_skipped_by_arrows_and_clicks() {
    let mut ui = Ui::new();
    ui.click_key("new-doc");
    ui.paste("Name\tPrice\nPear\t3\nApple\t2\nPear\t1\nTotal\t=SUM(B2:B4)");
    ui.click("B2");
    ui.click_key("menu-data");
    ui.click_key("item-Sort Ascending");
    assert_eq!((ui.input("B2"), ui.input("B4")), ("1".into(), "3".into()));
    ui.click("A2");
    ui.click_key("menu-data");
    ui.click_key("item-filter-0");
    assert_eq!(ui.0.state.sight().geo().row_h(2), 0.0);
    ui.key(Key::Down);
    assert_eq!(ui.selection(), "A4");
    ui.click("B3");
    assert_eq!(ui.selection(), "B4");
    ui.click_key("menu-data");
    ui.click_key("item-Show All Rows");
    assert_eq!(ui.0.state.sight().geo().row_h(2), ROW);
}

#[test]
fn clipboard_skips_hidden_rows_and_keeps_merged_areas() {
    let mut ui = Ui::new();
    ui.click_key("new-doc");
    ui.paste("one\ntwo\nthree");
    ui.0.update(|s: &mut App, _| s.desk().sheet_mut().lay(|l| { l.hidden.insert(1); }));
    ui.settle();
    ui.cmd('x');
    assert_eq!(ui.input("A2"), "two");
    ui.click("B1");
    ui.paste("one\nthree");
    assert_eq!((ui.input("B2"), ui.input("B3")), (String::new(), "three".into()));
    ui.drag(ui.at("B1"), ui.at("C1"));
    ui.click_key("menu-cells");
    ui.click_key("item-Merge Cells");
    ui.cmd('c');
    ui.click("D1");
    ui.paste("one\t");
    assert_eq!(ui.selection(), "D1:E1");
    ui.click("E1");
    assert_eq!(ui.selection(), "D1:E1");
    ui.cmd('z');
    assert_eq!(ui.input("D1"), "");
    assert_eq!(ui.0.state.sight().sheet().layout().merges.len(), 1);
}

#[test]
fn cell_toolbar_stays_reachable_in_the_smallest_window() {
    let mut ui = Ui(crate::window().headless_runtime((760.0, 420.0), Env::default()), AccessibilityLink::new());
    ui.settle();
    ui.click("B2");
    assert!(ui.0.find("menu-fill").is_none());
    ui.click_key("menu-cells");
    ui.click_key("menu-fill");
    ui.click_key("item-Blue");
    let pos = Pos::parse("B2").unwrap();
    assert!(ui.0.state.sight().sheet().style(pos).fill.is_some());
    ui.click_key("menu-cells");
    ui.click_key("align-left");
    assert_eq!(ui.0.state.sight().sheet().align(pos), leko::sheet::HAlign::Left);
    ui.click_key("menu-cells");
    ui.click_key("item-No Borders");
    assert!(ui.0.state.sight().menu.is_none());
    ui.click_key("menu-more");
    ui.click_key("item-Insert Chart");
    ui.click_key("item-Line chart");
    assert_eq!(ui.0.state.sight().sheet().charts().len(), 1);
}

#[test]
fn completing_a_function_keeps_the_caret_in_its_arguments() {
    let mut ui = Ui::new();
    ui.click("G8");
    ui.click_key(BAR_FIELD);
    ui.type_text("=сум");
    assert!(ui.0.find("hint-SUMIFS").is_some());
    ui.key(Key::Down);
    ui.key(Key::Tab);
    assert_eq!(ui.0.state.sight().field.text, "=SUMIF(");
    ui.type_text("C2:C10,\">2000\")");
    ui.key(Key::Enter);
    assert_eq!(ui.shown("G8"), "2400");
    ui.click("G9");
    ui.type_text("=TOD");
    ui.key(Key::Enter);
    assert_eq!(ui.0.state.sight().field.text, "=TODAY()");
    ui.key(Key::Enter);
    assert_eq!(ui.input("G9"), "=TODAY()");
    ui.click("G10");
    ui.type_text("=\"SUM");
    assert!(ui.0.find("functions").is_none());
}

#[test]
fn insert_drag_resize_delete_and_undo_a_chart() {
    let mut ui = Ui::new();
    ui.click_key("menu-chart");
    ui.click_key("item-Column chart");
    let key = "chart-xl/charts/chart1.xml";
    let rect = |ui: &Ui| {
        let page = &ui.0.state.library.doc().sheet.pages()[0];
        page.charts[0].place.rect(leko::charts::Cells::page(page))
    };
    let old = rect(&ui);
    let (x, y) = ui.0.find(key).unwrap();
    ui.drag((x, y), (x - 30., y + 10.));
    let moved = rect(&ui);
    assert_eq!(moved[0], old[0] - 30.);
    let (x, y) = ui.0.find("grip-bottom-right").unwrap();
    ui.drag((x, y), (x - 50., y - 20.));
    assert_eq!(rect(&ui)[2], old[2] - 50.);
    ui.key(Key::Delete);
    assert!(ui.0.state.library.doc().sheet.charts().is_empty());
    ui.cmd('z');
    ui.cmd('z');
    assert_eq!(rect(&ui), moved);
    ui.cmd('z');
    assert_eq!(rect(&ui), old);
}

fn check_numbers_branch(ui: &Ui, depth: usize) {
    let doc = ui.0.state.library.doc();
    let first = doc.sheet.pages()[0].numbers.as_ref().unwrap();
    let items = ui.0.elements();
    let find = |key: &str| items.iter().position(|e| e.key.as_deref() == Some(key)).unwrap_or_else(|| panic!("нет элемента {key}"));
    let book = find(&format!("doc-{}", doc.id));
    let toggle = &items[find("numbers-fold")];
    let sheet = &items[find(&format!("numbers-sheet-{}", first.sheet_id))];
    let [x, y, _, h] = items[book].rect;
    let [left, top, _, height] = toggle.rect;
    // Стрелка внутри строки книги, первый лист сразу под ней и на ступень глубже.
    assert_eq!(toggle.parent, Some(book));
    assert!(top >= y && top + height <= y + h);
    assert_eq!(left - x, 14.0 * depth as f32);
    assert_eq!(sheet.rect[0] - left, 14.0);
    assert!((0.0..=3.0).contains(&(sheet.rect[1] - y - h)));
}

#[test]
fn numbers_sheets_and_table_tabs_share_one_document() {
    use leko::sheet::{NumbersTable, Page, Sheet};

    let pages = (1..=18).map(|i| {
        let mut p = Page::new(i, format!("Alias{i}"));
        p.numbers = Some(NumbersTable {
            sheet_id: if i < 3 { 101 } else { 202 },
            sheet_name: if i < 3 { "Income".into() } else { "Expenses and reimbursements for the entire year".into() },
            table_id: i.into(),
            table_name: format!("Detailed summary for period {i}"),
        });
        p
    });
    let mut sheet = Sheet::from_pages(pages.collect());
    sheet.on(17, |s| s.set(Pos::parse("B2").unwrap(), "needle"));
    let book = shelf::Doc::new("workbook", "Plan", 1, leko::Book::new(sheet));
    let mut ui = Ui::new();
    ui.0.state = App::new(shelf::Library::new(vec![book]));
    ui.0.update(shelf::Shell::enter);
    ui.settle();
    let here = |ui: &Ui| ui.0.state.library.doc().sheet.here();
    assert!(ui.0.find("add-sheet").is_none());
    assert!(ui.0.find("sheet-3").is_none());
    check_numbers_branch(&ui, 0);
    ui.click_key("sheet-2");
    ui.click_key("numbers-fold");
    assert_eq!(here(&ui), 1);
    assert!(ui.0.find("numbers-outline").is_none());
    assert!(ui.0.find("numbers-sheet-202").is_none());
    ui.click_key("numbers-fold");
    ui.click_key("numbers-sheet-202");
    assert_eq!(here(&ui), 2);
    assert!(ui.0.find("sheet-1").is_none());
    ui.click_key("sheet-4");
    assert_eq!(here(&ui), 3);
    ui.click_key("numbers-sheet-101");
    assert_eq!(here(&ui), 1);

    // Поиск перескакивает на последнюю таблицу другого листа и раскрывает её вкладку.
    ui.click_key("menu-more");
    ui.click_key("item-Find…");
    ui.type_text("needle");
    ui.settle();
    assert_eq!((here(&ui), ui.selection().as_str()), (17, "B2"));
    let last = ui.0.find("sheet-18").unwrap();
    assert!(last.0 > SIDEBAR && last.0 < 1180.0);
    ui.click_key("find-close");
    ui.click_key("hide-sidebar");
    ui.click_key("numbers-list");
    let (x, y) = ui.0.find("numbers-pick-18").unwrap();
    assert!(y > 0.0 && y < 696.0);
    ui.0.wheel(x, y - 40.0, 1000.0);
    ui.settle();
    ui.click_key("numbers-pick-1");
    assert_eq!(here(&ui), 0);
    assert_eq!(ui.0.state.library.docs.len(), 1);
}

/// В книге по две таблицы на каждой странице. Проверяем весь путь:
/// с полки в редактор и обратно, а затем локальный импорт с диска.
#[cfg(target_os = "macos")]
#[test]
fn numbers_package_keeps_every_sheet_and_table() {
    use shelf::Shell;
    use std::fs;

    let dir = std::env::temp_dir().join(format!("leko-package-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let home = dir.join("home");
    let path = "com~apple~CloudDocs/Books/Plan.numbers";
    let source = dir.join(path);
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    let mut doc = iwork::Document::new_spreadsheet("Page 1", "Data 1", 4, 3).unwrap();
    for i in 1..=12 {
        let page = format!("Page {i}");
        if i > 1 {
            doc.add_sheet(&page, &format!("Data {i}"), 4, 3).unwrap();
        }
        doc.sheet_mut(&page).unwrap().add(iwork::Table::new(format!("Total {i}"), 4, 3).at(500.0, 0.0)).unwrap();
        doc.table_mut(format!("Data {i}").as_str()).unwrap().set("B2", iwork::table::Decimal::from_f64(i as f64)).unwrap();
    }
    let single = dir.join("Plan.numbers");
    doc.save(&single).unwrap();
    iwork::Package::read(&single).unwrap().write_as(&source, iwork::Form::Directory).unwrap();

    let mut ui = Ui::new();
    ui.0.state.library = shelf::Library::open(home.clone(), || samples::all(0)).with_icloud(Some(dir.clone()));
    ui.0.update(App::connect_icloud);
    let folder = "fold-com~apple~CloudDocs/Books";
    for _ in 0..100 {
        ui.settle();
        if ui.0.find(folder).is_some() { break; }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    ui.click_key(folder);
    ui.click_key(&format!("file-{path}"));
    for _ in 0..100 {
        ui.settle();
        if ui.0.state.library.doc().file.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let pages = ui.0.state.library.doc().sheet.pages();
    assert_eq!(pages.len(), 24);
    let last_sheet = pages[23].numbers.as_ref().unwrap();
    assert_eq!(last_sheet.sheet_name, "Page 12");
    assert_eq!(last_sheet.table_name, "Total 12");
    let sheet_row = format!("numbers-sheet-{}", last_sheet.sheet_id);
    let tab = format!("sheet-{}", pages[23].id);
    check_numbers_branch(&ui, 1);
    ui.click_key("numbers-fold");
    assert!(ui.0.find(&sheet_row).is_none());
    assert!(ui.0.find(folder).is_some());
    ui.click_key("numbers-fold");
    // В результатах поиска папки нет. При очистке возвращается исходный отступ.
    ui.click_key(SEARCH_FIELD);
    ui.type_text("Plan");
    ui.settle();
    check_numbers_branch(&ui, 0);
    ui.cmd('a');
    ui.key(Key::Backspace);
    ui.settle();
    check_numbers_branch(&ui, 1);
    ui.0.update(|_: &mut App, tx| tx.scroll_into_view(sheet_row.clone()));
    ui.settle();
    ui.click_key(&sheet_row);
    ui.click_key(&tab);
    assert_eq!(ui.0.state.library.doc().sheet.here(), 23);
    let pos = Pos::parse("B2").unwrap();
    ui.0.update(move |s: &mut App, _| {
        for i in 0..12 {
            s.desk().sheet_mut().on(2 * i + 1, |sheet| sheet.set(pos, format!("{}", i + 101)));
        }
    });
    for _ in 0..100 {
        ui.settle();
        if ui.0.state.library.status_text() == "Saved in iCloud" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(source.is_dir());
    let mut local = shelf::Library::<leko::Book>::new(Vec::new());
    assert!(local.import(&[source], 5));
    assert!(local.doc().file.is_none());
    for i in 0..12 {
        let pages = local.doc().sheet.pages();
        assert_eq!(pages[2 * i].display(pos), (i + 1).to_string());
        assert_eq!(pages[2 * i + 1].display(pos), (i + 101).to_string());
    }
    let original = fs::read_dir(home.join("Originals")).unwrap().next().unwrap().unwrap().path();
    assert!(local.import(&[original], 6));
    assert!(local.doc().sheet.pages()[23].display(pos).is_empty());
    drop(ui);
    fs::remove_dir_all(dir).unwrap();
}

/// Публичная демонстрационная книга с известным паролем. На stdin —
/// пароль, нулевой байт и зашифрованный однофайловый документ.
#[test]
#[ignore]
fn numbers_password_keeps_original_protected() {
    use std::io::Read;
    use shelf::Shell;
    let mut data = Vec::new();
    std::io::stdin().read_to_end(&mut data).unwrap();
    let at = data.iter().position(|b| *b == 0).unwrap();
    let password = std::str::from_utf8(&data[..at]).unwrap();
    let file = &data[at+1..];
    let dir = std::env::temp_dir().join(format!("leko-locked-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let source = dir.join("Example.numbers");
    std::fs::write(&source, file).unwrap();
    let fresh = || {
        let mut ui = Ui::new();
        ui.0.state.library = shelf::Library::open(dir.join("local"), || samples::all(0));
        ui
    };
    let mut ui = fresh();
    let before = ui.0.state.library.docs.len();
    let show = |ui: &mut Ui| {
        ui.0.update(|s, tx| s.open_paths(std::slice::from_ref(&source), tx));
        ui.settle();
        assert!(ui.0.find("numbers-password").is_some());
    };
    show(&mut ui);
    ui.key(Key::Escape);
    assert!(ui.0.find("numbers-password").is_none());
    assert_eq!(ui.0.state.library.docs.len(), before);
    show(&mut ui);
    ui.type_text("incorrect");
    ui.key(Key::Enter);
    let wait = |ui: &mut Ui, key| {
        for _ in 0..200 {
            ui.settle();
            if ui.0.find(key).is_some() {return;}
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("missing {key}");
    };
    wait(&mut ui, "numbers-error");
    assert_eq!(ui.0.state.library.docs.len(), before);
    ui.type_text(password);
    ui.click_key("numbers-open");
    wait(&mut ui, "numbers-fold");
    let lib = &ui.0.state.library;
    assert_eq!(lib.docs.len(), before + 1);
    assert!(lib.doc().file.is_none() && lib.doc().link.is_none());
    assert!(lib.doc().sheet.pages()[0].numbers.is_some());
    assert!(std::fs::read(&source).unwrap() == file);
    let edit = |ui: &mut Ui, value: &str| {
        ui.settle();
        ui.click("B2");
        ui.type_text(value);
        ui.key(Key::Enter);
        assert_eq!(ui.input("B2"), value);
        for _ in 0..200 {
            ui.settle();
            if ui.0.find("numbers-failed").is_some() || !ui.0.state.library.doc().pending_book() { return; }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("save did not finish");
    };
    assert!(lib.doc().password_protected());
    let id = lib.doc().id.clone();
    edit(&mut ui, "84720");
    assert!(ui.0.find("numbers-failed").is_none());
    edit(&mut ui, "84721");
    assert!(ui.0.find("numbers-failed").is_none());
    ui.0.state.library.save_now(1);
    assert!(!dir.join("local").join(format!("{id}.json")).exists());
    drop(ui);
    let updated = std::fs::read(&source).unwrap();
    assert!(updated != file);
    let mut ui = fresh();
    assert!(!ui.0.state.library.docs.iter().any(|d| d.title == "Example"));
    show(&mut ui);
    ui.type_text(password);
    ui.key(Key::Enter);
    wait(&mut ui, "numbers-fold");
    assert_eq!(ui.input("B2"), "84721");
    // Внешняя программа восстановила прежнюю версию, пока книга открыта.
    std::fs::write(&source, file).unwrap();
    edit(&mut ui, "11112");
    wait(&mut ui, "numbers-failed");
    ui.click_key("numbers-later");
    ui.0.update(|s,tx| assert!(s.hold(tx)));
    wait(&mut ui, "numbers-failed");
    ui.click_key("numbers-discard");
    assert!(std::fs::read(&source).unwrap() == file);
    assert!(!ui.0.state.library.docs.iter().any(|d| d.title == "Example"));
    drop(ui);
    #[cfg(target_os = "macos")]
    {
        let root = dir.join("com~apple~CloudDocs/Books");
        std::fs::create_dir_all(&root).unwrap();
        let package = root.join("Example.numbers");
        iwork::Package::from_bytes(file).unwrap().write_as(&package, iwork::Form::Directory).unwrap();
        let original = shelf::read_numbers_package(&package).unwrap();
        let mut ui = Ui::new();
        ui.0.state.library = shelf::Library::open(dir.join("home"), || samples::all(0)).with_icloud(Some(dir.clone()));
        ui.0.update(App::connect_icloud);
        let folder = "fold-com~apple~CloudDocs/Books";
        wait(&mut ui, folder);
        ui.click_key(folder);
        ui.click_key("file-com~apple~CloudDocs/Books/Example.numbers");
        wait(&mut ui, "numbers-password");
        ui.type_text(password);
        ui.key(Key::Enter);
        wait(&mut ui, "numbers-fold");
        assert!(ui.0.state.library.doc().file.is_some());
        assert!(shelf::read_numbers_package(&package).unwrap() == original);
        edit(&mut ui, "84721");
        assert!(ui.0.find("numbers-failed").is_none());
        assert!(shelf::read_numbers_package(&package).unwrap() != original);
        drop(ui);
        let mut ui = fresh();
        ui.0.update(|s,tx| s.open_paths(std::slice::from_ref(&package),tx));
        wait(&mut ui, "numbers-password");
        ui.type_text(password);
        ui.key(Key::Enter);
        wait(&mut ui, "numbers-fold");
        assert_eq!(ui.input("B2"), "84721");
    }
    std::fs::remove_dir_all(dir).unwrap();
}
