//! Полный путь от HTTP на поддельном Диске до дерева, поиска и списка без сети.

use super::tests::{BOTH, DOC};
use super::*;
use crate::tr;

fn drive() -> Drive {
    Drive { catalog: true, ..Drive::default() }
}

#[test]
fn the_tree_and_search_use_only_metadata() {
    let google = fake_google::start(0);
    google.lock(fake_google::Google::fill_drive);
    let mut d = drive();
    d.fill(Catalog::default().list(&Api::local(google.port), BOTH).unwrap());
    assert_eq!(d.account, "alex@example.com");
    assert_eq!(d.kids(ROOT).map(|i| i.name.as_str()).collect::<Vec<_>>(), [tr!("My Drive"), tr!("Shared with me")]);
    assert_eq!(d.path("night"), format!("{} / Library / Events", tr!("My Drive")));
    assert_eq!(d.path("lisbon"), format!("{} / Travel", tr!("Shared with me")));
    assert_eq!(d.path("costs"), tr!("Shared with me"));
    assert!(!d.has("empty") && !d.has("shortcut"));
    assert!(!d.is_open("events"));
    assert_eq!(d.found("night").map(|i| (&*i.id, i.kind)).collect::<Vec<_>>(), [("night", Some(2))]);
    assert_eq!(d.found("").count(), 9, "один раз на файл, даже если страницы перекрываются");
    assert_eq!(d.found("").filter(|i| i.kind == Some(5)).count(), 3);
    assert!(d.can_edit("night") && d.can_edit("unknown"));
    assert!(!d.can_edit("lisbon") && !d.can_edit("costs"));
    google.lock(|g| {
        assert!(g.calls["list"] > 1);
        assert_eq!(g.calls["startPageToken"], 1);
        assert!(!g.calls.contains_key("get") && !g.calls.contains_key("getByDataFilter"));
    });

    d.reveal("lisbon");
    let cache = d.to_text();
    assert!(!cache.contains("changes+"));
    let mut again = crate::lang::in_russian(|| Drive::from_text(&cache).unwrap());
    assert!(again.catalog && again.is_open("travel") && !again.can_edit("lisbon"));
    assert_eq!(again.path("lisbon"), "Доступные мне / Travel");
    assert_eq!(again.kids(ROOT).next().unwrap().name, "Мой диск");
    again.localize();
    assert_eq!(again.path("lisbon"), d.path("lisbon"));
}

#[test]
fn old_lists_and_non_google_files_remain_editable() {
    let old = r#"{"version":1,"account":"","loaded":true,"items":[["a","A","",false],["b","B","",false,2]],"open":[]}"#;
    let mut d = Drive::from_text(old).unwrap();
    assert!(!d.catalog && d.can_edit("a") && d.can_edit("b"));
    assert_eq!(d.found("b").next().unwrap().kind, Some(2));
    d.fill(tests::listing(&[("google:mine", "", true), ("a", "google:mine", false)]));
    d.localize();
    assert_eq!(d.path("a"), "GOOGLE:MINE");
    assert!(d.can_edit("a"));
}

#[test]
fn changes_move_add_update_and_remove_files_without_another_scan() {
    let google = fake_google::start(0);
    google.lock(fake_google::Google::fill_drive);
    let api = Api::local(google.port);
    let mut catalog = Catalog::default();
    let mut d = drive();
    d.fill(catalog.list(&api, BOTH).unwrap());
    let pages = google.lock(|g| g.calls["list"]);
    let created = api.post(&format!("{}/v1/documents", api.hosts.docs), &json!({ "title": "Map" })).unwrap();
    let id = created.get("documentId").unwrap().as_str().unwrap();
    google.lock(|g| {
        g.drive.parents.insert(id.into(), "empty".into());
        g.drive.parents.insert("events".into(), "travel".into());
        g.drive.folders.insert("travel".into(), "Journeys".into());
        g.drive.read_only.remove("lisbon");
        g.drive.trashed.insert("club".into());
        g.sheets.get_mut("budget").unwrap().title = "Revised".into();
        g.sheets.remove("costs");
        g.docs.remove("hours");
        g.drive.shortcuts.insert("hours".into(), "night".into());
    });
    d.fill(catalog.list(&api, BOTH).unwrap());
    assert_eq!(d.path(id), format!("{} / Empty", tr!("My Drive")));
    assert_eq!(d.path("night"), format!("{} / Journeys / Events", tr!("Shared with me")));
    assert!(d.can_edit("lisbon"));
    assert!(!d.has("club") && !d.has("costs") && !d.has("hours") && !d.has("library"));
    assert_eq!(d.found("revised").next().unwrap().id, "budget");
    let changes = google.lock(|g| g.calls["changes"]);
    assert!(changes > 1);
    d.fill(catalog.list(&api, BOTH).unwrap());
    google.lock(|g| {
        assert_eq!(g.calls["changes"], changes + 1, "уже прочитанные страницы повторять незачем");
        assert_eq!(g.calls["list"], pages);
        assert_eq!(g.calls["startPageToken"], 1);
    });
}

#[test]
fn empty_pages_late_parents_and_cycles_do_not_hide_documents() {
    let google = fake_google::start(0);
    let api = Api::local(google.port);
    let mut catalog = Catalog::default();
    let mut d = drive();
    d.fill(catalog.list(&api, DOC).unwrap());
    assert!(d.loaded && d.kids(ROOT).next().is_none());
    d.await_files(vec!["d".into()]);
    assert!(d.is_short() && !d.read_only("d"), "нового документа ещё нет в списке");
    google.lock(|g| {
        for id in ["a", "b", "c"] {
            g.sheets.insert(id.into(), fake_google::sheets::Book::new(id));
        }
        g.docs.insert("d".into(), fake_google::docs::File::new("D"));
        g.drive.parents.insert("d".into(), "folder".into());
        g.drive.shared.insert("d".into());
    });
    d.fill(catalog.list(&api, DOC).unwrap());
    assert_eq!(d.path("d"), tr!("Shared with me"));
    assert_eq!(d.found("").count(), 1);
    d.fill(Catalog::default().list(&api, DOC).unwrap());
    assert!(d.has("d"), "первая страница пустая, документ на второй");
    google.lock(|g| {
        g.drive.folders.insert("folder".into(), "Parent".into());
        g.drive.folders.insert("x".into(), "X".into());
        g.drive.folders.insert("y".into(), "Y".into());
        for (id, parent) in [("folder", "x"), ("x", "y"), ("y", "x")] {
            g.drive.parents.insert(id.into(), parent.into());
        }
    });
    d.fill(catalog.list(&api, DOC).unwrap());
    assert_eq!(d.path("d"), format!("{} / X / Parent", tr!("My Drive")));
    d.fill(catalog.list(&api, BOTH).unwrap());
    assert_eq!(d.found("").count(), 4, "при добавлении типа нужен новый полный список");
}

#[test]
fn trash_and_restore_apply_to_the_whole_branch() {
    let google = fake_google::start(0);
    google.lock(fake_google::Google::fill_drive);
    let api = Api::local(google.port);
    let mut catalog = Catalog::default();
    let mut d = drive();
    d.fill(catalog.list(&api, BOTH).unwrap());
    google.lock(|g| g.drive.trashed.insert("library".into()));
    d.fill(catalog.list(&api, BOTH).unwrap());
    assert!(!d.has("library") && !d.has("night") && !d.has("fund"));
    assert!(d.has("lisbon"));
    google.lock(|g| {
        g.drive.trashed.clear();
        g.drive.repeat_page = true;
    });
    // Цикл в журнале приводит к полному перечитыванию. Цикл и там — к ошибке, а не к неполному списку.
    assert_eq!(catalog.list(&api, BOTH).err(), Some(ApiError::Busy));
    google.lock(|g| {
        assert_eq!(g.calls["startPageToken"], 2);
        g.drive.repeat_page = false;
    });
    d.fill(catalog.list(&api, BOTH).unwrap());
    assert_eq!(d.found("").count(), 9);
}

#[test]
fn a_bad_cursor_restarts_once_but_transient_failures_keep_the_cursor() {
    let google = fake_google::start(0);
    google.lock(fake_google::Google::fill_drive);
    let api = Api::local(google.port);
    let mut catalog = Catalog::default();
    let mut d = drive();
    d.fill(catalog.list(&api, DOC).unwrap());
    google.lock(|g| {
        g.drive.refuse_changes = Some((503, "Later".into()));
        g.docs.remove("brief");
    });
    assert_eq!(catalog.list(&api, DOC).err(), Some(ApiError::Busy));
    d.fill(catalog.list(&api, DOC).unwrap());
    assert!(!d.has("brief"));
    google.lock(|g| {
        assert_eq!(g.calls["startPageToken"], 1);
        g.drive.refuse_changes = Some((410, "Invalid page token".into()));
        g.drive.incomplete_search = true;
    });
    assert_eq!(catalog.list(&api, DOC).err(), Some(ApiError::Busy));
    google.lock(|g| {
        assert_eq!(g.calls["startPageToken"], 2);
        g.drive.incomplete_search = false;
        g.drive.repeat_page = true;
    });
    assert_eq!(catalog.list(&api, DOC).err(), Some(ApiError::Busy));
    google.lock(|g| g.drive.repeat_page = false);
    d.fill(catalog.list(&api, DOC).unwrap());
    assert_eq!(d.found("").count(), 5);
    google.lock(|g| g.drive.refuse_changes = Some((403, "Request had insufficient authentication scopes.".into())));
    assert_eq!(catalog.list(&api, DOC).err(), Some(ApiError::SignIn));
}
