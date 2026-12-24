//! Общие для всех приложений действия с документами и сборка окна.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rune::{
    App, AppSpec, CloseResponse, Cx, El, FileDialogOptions, Key, KeyEvent, MenuItem, PointerPress, PopupItem,
    PopupMenu, QuitResponse, Titlebar, Tx,
};

use crate::google::{Cloud, Side, Wish, wake_with};
use crate::icloud::Arrival;
use crate::library::{Body, Doc, Library, Notice, last_placement, library_folder};
use crate::ooxml;
use crate::ui::{TITLE_FIELD, TITLEBAR, Theme};

/// Пункт меню: название и действие.
pub type Command<S> = (&'static str, fn(&mut S, &mut Tx));

pub trait Shell: Sized + 'static {
    type Body: Body;
    const NAME: &'static str;
    /// Как приложение называет свой документ: «Sheet», «Document».
    const NOUN: &'static str;
    const NEW_DOC: &'static str;

    fn theme() -> Theme;
    fn library(&self) -> &Library<Self::Body>;
    fn library_mut(&mut self) -> &mut Library<Self::Body>;
    /// Завершает начатую правку: документ сейчас сменится, сохранится или закроется.
    fn leave(&mut self, tx: &mut Tx);
    /// Текущий документ стал другим.
    fn enter(&mut self, tx: &mut Tx);

    /// Текущий документ тот же, но в него пришли чужие правки.
    fn refreshed(&mut self, _: &mut Tx) {}

    /// `leave` вместе с начатым переименованием: иначе новое название досталось бы следующему документу.
    fn settle(&mut self, tx: &mut Tx) {
        self.leave(tx);
        self.library_mut().rename(tx.unix_ms());
    }

    fn open_doc(&mut self, i: usize, tx: &mut Tx) {
        self.settle(tx);
        tx.blur();
        if i != self.library().current {
            self.library_mut().current = i;
            self.enter(tx);
        }
    }

    /// Открывает файл из дерева Google: сразу, если он уже на полке, иначе после загрузки.
    fn open_file(&mut self, file: &str, tx: &mut Tx) {
        let lib = self.library();
        let here = |d: &Doc<Self::Body>| d.link.as_ref().is_some_and(|l| l.file == file);
        if here(lib.doc()) {
            return;
        }
        if let Some(i) = lib.docs.iter().position(here) {
            return self.open_doc(i, tx);
        }
        self.settle(tx);
        tx.blur();
        self.library_mut().fetch(file);
        tx.request_poll();
    }

    /// Открывает файл из дерева iCloud. У книги с несколькими листами показывает последний, где работали.
    fn open_icloud_file(&mut self, path: &str, tx: &mut Tx) {
        let lib = self.library();
        let here = |d: &Doc<Self::Body>| d.file.as_ref().is_some_and(|l| l.path == path);
        if here(lib.doc()) {
            return;
        }
        if let Some(i) = lib.docs.iter().position(here) {
            return self.open_doc(i, tx);
        }
        self.settle(tx);
        tx.blur();
        self.library_mut().fetch_file(path);
        tx.request_poll();
    }

    fn new_doc(&mut self, tx: &mut Tx) {
        self.settle(tx);
        tx.blur();
        self.library_mut().add(tx.unix_ms());
        self.enter(tx);
    }

    fn start_rename(&mut self, tx: &mut Tx) {
        self.settle(tx);
        let lib = self.library_mut();
        let title = lib.doc().title.clone();
        let len = title.len();
        lib.title.replace_text(title);
        lib.title.set_selection(0, len);
        lib.renaming = true;
        tx.focus(TITLE_FIELD, false);
    }

    fn rename_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        match ev.key {
            Key::Enter => self.library_mut().rename(tx.unix_ms()),
            Key::Escape => self.library_mut().renaming = false,
            _ => return false,
        }
        tx.blur();
        true
    }

    fn ask_delete(&mut self, tx: &mut Tx) {
        self.settle(tx);
        let lib = self.library_mut();
        lib.confirm_delete = Some(lib.doc().id.clone());
    }

    /// Контекстное меню документа в списке. Сам документ открывает только переименование:
    /// поле с названием есть лишь у открытого.
    fn doc_menu(&mut self, id: &str, at: PointerPress, tx: &mut Tx) {
        let mut menu = PopupMenu::new()
            .item(PopupItem::new("rename", "Rename…"))
            .item(PopupItem::new("export", "Export…"));
        let lib = self.library();
        let in_icloud = lib.position(id).is_some_and(|i| lib.docs[i].file.is_some());
        if in_icloud {
            menu = menu
                .separator()
                .item(PopupItem::new("reveal", "Show in Finder"))
                .item(PopupItem::new("unlink", "Disconnect from iCloud"));
        } else if lib.has_google() {
            menu = menu.separator();
            menu = if lib.position(id).is_some_and(|i| lib.docs[i].link.is_some()) {
                menu.item(PopupItem::new("browse", format!("Open in {}", product::<Self>())))
                    .item(PopupItem::new("unlink", "Disconnect from Google"))
            } else {
                menu.item(PopupItem::new("upload", format!("Save to {}", product::<Self>())))
            };
        }
        let menu = menu
            .separator()
            .item(PopupItem::new("delete", "Move to Trash…"));
        self.library_mut().menu_for = Some(id.to_owned());
        let id = id.to_owned();
        tx.popup_menu(menu, at, move |s: &mut Self, picked, tx| {
            s.library_mut().menu_for = None;
            let Some(i) = s.library().position(&id) else { return };
            match picked {
                Some("rename") => {
                    s.open_doc(i, tx);
                    s.start_rename(tx);
                }
                Some("export") => s.export_doc(id, tx),
                Some("browse") => s.browse_doc(&id, tx),
                Some("upload") => s.upload_doc(id, tx),
                Some("reveal") => s.reveal_doc(&id, tx),
                Some("unlink") => s.library_mut().unlink(&id),
                Some("delete") => {
                    s.settle(tx);
                    s.library_mut().confirm_delete = Some(id);
                }
                _ => {}
            }
        });
    }

    /// Отправляет файл документа в Корзину и только после этого убирает его из списка.
    fn delete_doc(&mut self, tx: &mut Tx) {
        let lib = self.library_mut();
        let Some(id) = lib.confirm_delete.take() else { return };
        let Some(path) = lib.leaving(&id, true) else { return self.forget(&id, tx) };
        let kept = id.clone();
        let asked = tx.trash_paths([path], move |s: &mut Self, done, tx| match done {
            Ok(()) => s.forget(&id, tx),
            Err(e) => s.keep(&id, &e.to_string()),
        });
        if let Err(e) = asked {
            self.keep(&kept, &e.to_string());
        }
    }

    fn forget(&mut self, id: &str, tx: &mut Tx) {
        if self.library_mut().remove(id, tx.unix_ms()) {
            tx.blur();
            self.enter(tx);
        }
    }

    fn keep(&mut self, id: &str, why: &str) {
        let lib = self.library_mut();
        lib.leaving(id, false);
        lib.problem = Some(format!("Can’t delete: {why}"));
    }

    fn import(&mut self, tx: &mut Tx) {
        self.settle(tx);
        let options = FileDialogOptions { title: "Import".into(), ..Default::default() }
            .filter(Self::Body::FORMAT, &Self::Body::extensions());
        tx.open_files(options, |s: &mut Self, picked, tx| match picked {
            Ok(Some(paths)) => s.open_paths(&paths, tx),
            Ok(None) => {}
            Err(e) => s.library_mut().notice = Some(failure("Can’t show the Import dialog", &e.to_string())),
        });
    }

    /// Файлы из диалога, перетащенные в окно или открытые через Finder.
    fn open_paths(&mut self, paths: &[PathBuf], tx: &mut Tx) {
        self.settle(tx);
        let lib = self.library_mut();
        lib.dropping = false;
        if lib.import(paths, tx.unix_ms()) {
            tx.blur();
            self.enter(tx);
        }
    }

    fn export(&mut self, tx: &mut Tx) {
        self.export_doc(self.library().doc().id.clone(), tx);
    }

    fn export_doc(&mut self, id: String, tx: &mut Tx) {
        self.settle(tx);
        let lib = self.library();
        let Some(doc) = lib.position(&id).map(|i| &lib.docs[i]) else { return };
        let mut options = FileDialogOptions {
            title: "Export".into(),
            file_name: Some(format!("{}.{}", file_name(&doc.title), Self::Body::EXT)),
            confirm_label: Some("Export".into()),
            ..Default::default()
        }
        .filter(Self::Body::FORMAT, &[Self::Body::EXT]);
        for (ext, name) in Self::Body::COPIES {
            options = options.filter(*name, &[*ext]);
        }
        tx.save_file(options, move |s: &mut Self, picked, _| {
            let done = match picked {
                Ok(Some(path)) => s.export_to(&id, &path),
                Ok(None) => return,
                Err(e) => Err(e.to_string()),
            };
            if let Err(e) = done {
                s.library_mut().notice = Some(failure("Can’t export", &e));
            }
        });
    }

    /// Документ ищем по `id`: пока открыт диалог, текущим мог стать другой.
    fn export_to(&self, id: &str, path: &Path) -> Result<(), String> {
        let doc = self.library().docs.iter().find(|d| d.id == id);
        let doc = doc.ok_or_else(|| format!("The {} no longer exists.", Self::NOUN.to_lowercase()))?;
        let ext = path.extension().unwrap_or_default().to_string_lossy();
        let bytes = if Self::Body::copy_format(&ext).is_some() { doc.export_copy(&ext)? } else { doc.export(&doc.title)? };
        ooxml::write_file(path, &bytes).map_err(|e| e.to_string())
    }

    /// Открывает окно Google, где выбирают файлы. Если Google ещё не подключён, сначала вход.
    fn pick_google(&mut self, tx: &mut Tx) {
        self.settle(tx);
        let lib = self.library_mut();
        lib.sidebar = true;
        lib.wish(Wish::Pick);
        tx.request_poll();
    }

    fn sign_in_google(&mut self, tx: &mut Tx) {
        self.settle(tx);
        self.library_mut().wish(Wish::SignIn);
        tx.request_poll();
    }

    /// Согласие в окошке перед входом.
    fn proceed_google(&mut self, tx: &mut Tx) {
        self.library_mut().proceed();
        tx.request_poll();
    }

    fn show_privacy(&mut self, tx: &mut Tx) {
        if let Err(e) = tx.open_url_redacted(PRIVACY) {
            self.library_mut().notice = Some(failure("Can’t open the browser", &e.to_string()));
        }
    }

    /// Подключает iCloud Drive. Если он уже подключён, показывает дерево и обновляет его.
    fn connect_icloud(&mut self, tx: &mut Tx) {
        self.settle(tx);
        let lib = self.library_mut();
        lib.sidebar = true;
        lib.connect_icloud();
        tx.request_poll();
    }

    /// Меню у заголовка раздела iCloud Drive.
    fn icloud_menu(&mut self, tx: &mut Tx) {
        let menu = PopupMenu::new()
            .item(PopupItem::new("refresh", "Refresh"))
            .separator()
            .item(PopupItem::new("disconnect", "Disconnect iCloud"));
        tx.popup_menu(menu, "icloud", |s: &mut Self, picked, tx| match picked {
            Some("refresh") => s.connect_icloud(tx),
            Some("disconnect") => s.library_mut().disconnect_icloud(),
            _ => {}
        });
    }

    fn reveal_doc(&mut self, id: &str, tx: &mut Tx) {
        let lib = self.library_mut();
        let Some(path) = lib.place_of(id) else { return };
        if let Err(e) = tx.reveal_path(path) {
            lib.notice = Some(failure("Can’t show the file in Finder", &e.to_string()));
        }
    }

    /// Меню под строкой с аккаунтом.
    fn account_menu(&mut self, tx: &mut Tx) {
        let menu = PopupMenu::new()
            .item(PopupItem::new("pick", "Choose Files…"))
            .item(PopupItem::new("refresh", "Refresh"))
            .separator()
            .item(PopupItem::new("sign-out", "Sign Out of Google"));
        tx.popup_menu(menu, "account", |s: &mut Self, picked, tx| match picked {
            Some("pick") => s.pick_google(tx),
            Some("refresh") => {
                s.library_mut().refresh_drive();
                tx.request_poll();
            }
            Some("sign-out") => s.sign_out(tx),
            _ => {}
        });
    }

    fn save_to_google(&mut self, tx: &mut Tx) {
        self.upload_doc(self.library().doc().id.clone(), tx);
    }

    fn upload_doc(&mut self, id: String, tx: &mut Tx) {
        self.settle(tx);
        let lib = self.library_mut();
        if lib.position(&id).is_some_and(|i| lib.docs[i].file.is_some()) {
            let line = "Changes are saved there on their own. To put a copy in Google, choose Disconnect from iCloud first.";
            lib.notice = Some(failure("Already in iCloud", line));
            return;
        }
        if lib.position(&id).is_some_and(|i| lib.docs[i].link.is_some()) {
            let line = "Changes are saved there on their own, a moment after you make them.";
            lib.notice = Some(failure(&format!("Already in {}", product::<Self>()), line));
            return;
        }
        lib.wish(Wish::Upload(id));
        tx.request_poll();
    }

    fn open_in_browser(&mut self, tx: &mut Tx) {
        let id = self.library().doc().id.clone();
        self.browse_doc(&id, tx);
    }

    fn browse_doc(&mut self, id: &str, tx: &mut Tx) {
        let lib = self.library_mut();
        let link = lib.position(id).and_then(|i| lib.docs[i].link.as_ref());
        let Some(l) = link else {
            let line = format!("Choose Save to {} first.", product::<Self>());
            lib.notice = Some(failure(&format!("This {} isn’t in Google", Self::NOUN.to_lowercase()), &line));
            return;
        };
        let url = <Self::Body as Body>::Cloud::url(&l.file, &l.tab);
        if let Err(e) = tx.open_url_redacted(&url) {
            lib.notice = Some(failure("Can’t open the browser", &e.to_string()));
        }
    }

    fn sign_out(&mut self, tx: &mut Tx) {
        self.library_mut().sign_out();
        tx.request_poll();
    }

    /// Пункты меню «More». Пусто там, где Google не подключён: в тестах и снимках.
    fn google_items(&self) -> Vec<Command<Self>> {
        let lib = self.library();
        if !lib.has_google() || lib.doc().file.is_some() {
            return Vec::new();
        }
        let this: Command<Self> = if lib.doc().link.is_some() {
            ("Open in Browser", Self::open_in_browser)
        } else {
            ("Save to Google", Self::save_to_google)
        };
        vec![("Open from Google Drive…", Self::pick_google), this]
    }

    fn answer(&mut self, side: Side, tx: &mut Tx) {
        self.settle(tx);
        self.library_mut().resolve(side, tx.clock(), tx.unix_ms());
        tx.request_poll();
    }

    fn poll(&mut self, t: f64, tx: &mut Tx) -> bool {
        let mut changed = self.library_mut().tick(t, tx);
        changed |= self.library_mut().updates.as_mut().is_some_and(|u| u.tick(t, tx));
        let arrived = std::mem::take(&mut self.library_mut().arrived);
        for (file, found) in arrived {
            changed = true;
            let lib = self.library_mut();
            if !lib.is_wanted(&file) {
                // Пока файл шёл, открыли другой документ: кладём файл на полку, но не мешаем.
                let id = lib.doc().id.clone();
                lib.admit(file, found, tx.unix_ms());
                lib.current = lib.position(&id).unwrap_or(0);
                continue;
            }
            self.settle(tx);
            tx.blur();
            self.library_mut().admit(file, found, tx.unix_ms());
            self.enter(tx);
        }
        let files = self.library_mut().icloud.as_mut().map(|c| std::mem::take(&mut c.arrived)).unwrap_or_default();
        for a in files {
            changed = true;
            if !self.library().is_wanted_file(&a) {
                let lib = self.library_mut();
                let id = lib.doc().id.clone();
                lib.accept(a, t, tx.unix_ms());
                lib.current = lib.position(&id).unwrap_or(0);
                continue;
            }
            let opened = matches!(a, Arrival::Opened { .. });
            self.settle(tx);
            if opened {
                tx.blur();
            }
            self.library_mut().accept(a, t, tx.unix_ms());
            if opened {
                self.enter(tx);
            }
        }
        if std::mem::take(&mut self.library_mut().refreshed) {
            self.refreshed(tx);
            changed = true;
        }
        let lib = self.library_mut();
        if let Some(until) = &mut lib.closing {
            *until = until.min(t + FAREWELL);
            if t >= *until || !lib.is_unsent() {
                lib.closing = None;
                tx.quit();
            } else {
                tx.wake_after(Duration::from_millis(100));
            }
        }
        changed
    }

    /// Приложение закрывают. `true`, если стоит немного подождать: последние правки ещё не в Google.
    fn hold(&mut self, tx: &mut Tx) -> bool {
        self.finish(tx);
        let lib = self.library_mut();
        if lib.closing.is_some() || !lib.is_unsent() {
            return false;
        }
        lib.hurry();
        lib.closing = Some(f64::INFINITY);
        tx.request_poll();
        true
    }

    fn finish(&mut self, tx: &mut Tx) {
        self.settle(tx);
        self.library_mut().save_now(tx.unix_ms());
    }

    fn quit(&mut self, tx: &mut Tx) {
        self.finish(tx);
        if let Some(u) = &mut self.library_mut().updates {
            u.farewell();
        }
    }

    fn check_updates(&mut self, tx: &mut Tx) {
        if let Some(u) = &mut self.library_mut().updates {
            u.shown = true;
            u.check();
        }
        tx.request_poll();
    }

    fn restart_to_update(&mut self, tx: &mut Tx) {
        if let Some(u) = &mut self.library_mut().updates {
            if u.restart() {
                return tx.quit();
            }
            // Не вышло: окошко расскажет почему.
            u.shown = true;
        }
    }

    fn toggle_automatic_updates(&mut self, tx: &mut Tx) {
        let lib = self.library_mut();
        let done = lib.updates.as_mut().map(|u| u.set_automatic(!u.automatic));
        if let Some(Err(e)) = done {
            lib.problem = Some(format!("Can’t save: {e}"));
        }
        tx.request_poll();
    }
}

/// Дольше закрытие не задерживаем: правки уже на диске и уйдут при следующем запуске.
const FAREWELL: f64 = 4.0;

/// Политика конфиденциальности. Тот же адрес указан в Google Cloud.
const PRIVACY: &str = "https://kotuke.ru/tomo-lipu/en/privacy/";

fn product<S: Shell>() -> &'static str {
    <S::Body as Body>::Cloud::PRODUCT
}

fn failure(title: &str, why: &str) -> Notice {
    Notice { title: title.into(), lines: vec![why.into()] }
}

/// Название документа как имя файла: `/` и `:` в macOS разделяют папки.
pub(crate) fn file_name(title: &str) -> String {
    title.trim_start_matches('.').replace(['/', ':'], "-").chars().filter(|c| !c.is_control()).take(120).collect()
}

/// Открывает окно там, где его оставили в прошлый раз, и дальше следит за его положением.
pub fn restore<S: Shell>(app: App<S>) -> App<S> {
    let app = app.on_placement(|s, p, tx| {
        s.library_mut().place(p);
        // Сама по себе перестановка окна не будит `poll`, а сохранение ждёт паузы именно там.
        tx.wake_after(Duration::ZERO);
        false
    });
    let handle = app.handle();
    wake_with(move || {
        handle.wake();
    });
    match library_folder(S::NAME).and_then(|folder| last_placement(&folder)) {
        Some(p) => app.window_placement(p),
        None => app,
    }
}

/// Окно приложения с меню File и автосохранением.
pub fn window<S: Shell>(
    init: fn() -> S,
    view: fn(&S, &mut Cx<S>) -> El,
    on_key: Option<fn(&mut S, &KeyEvent, &mut Tx) -> bool>,
) -> App<S> {
    let app = App::new(AppSpec::<S> {
        on_key,
        poll: Some(S::poll),
        min_size: Some((760.0, 420.0)),
        ..AppSpec::new(S::NAME, (1180.0, 696.0), init, view)
    })
    .titlebar(Titlebar::new(TITLEBAR).traffic_lights(15.0, 19.0))
    .menu_item(
        MenuItem::new(S::NEW_DOC, S::new_doc)
            .id("new-doc")
            .menu("File")
            .key_equivalent("cmd+n".parse().expect("сочетание задано верно")),
    )
    .menu_item(
        MenuItem::new("Import…", S::import)
            .id("import")
            .menu("File")
            .key_equivalent("cmd+o".parse().expect("сочетание задано верно")),
    )
    .menu_item(
        MenuItem::new("Export…", S::export)
            .id("export")
            .menu("File")
            .key_equivalent("cmd+shift+e".parse().expect("сочетание задано верно")),
    );
    let app = if product::<S>().is_empty() { app } else { google_menu(app) };
    let app = app.menu_item(MenuItem::new("Connect iCloud…", S::connect_icloud).id("connect-icloud").menu("File"));
    app.menu_item(MenuItem::new("Check for Updates…", S::check_updates).id("updates").after("orderFrontStandardAboutPanel:"))
    .menu_item(MenuItem::new("Rename…", S::start_rename).id("rename").menu("File"))
    .menu_item(MenuItem::new("Move to Trash…", S::ask_delete).id("delete").menu("File"))
    .on_open_files(S::open_paths)
    .on_close_request(|s, tx| if s.hold(tx) { CloseResponse::Defer } else { CloseResponse::Close })
    .on_quit_request(|s, tx| if s.hold(tx) { QuitResponse::Defer } else { QuitResponse::Quit })
    .on_close(S::finish)
    .on_quit(S::quit)
}

fn google_menu<S: Shell>(app: App<S>) -> App<S> {
    app.menu_item(
        MenuItem::new("Open from Google Drive…", S::pick_google)
            .id("open-google")
            .menu("File")
            .key_equivalent("cmd+shift+o".parse().expect("сочетание задано верно")),
    )
    .menu_item(MenuItem::new("Save to Google", S::save_to_google).id("save-google").menu("File"))
    .menu_item(MenuItem::new("Open in Browser", S::open_in_browser).id("browse").menu("File"))
    .menu_item(MenuItem::new("Sign Out of Google", S::sign_out).id("sign-out").menu("File"))
}
