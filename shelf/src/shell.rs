//! Общие для всех приложений действия с документами и сборка окна.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use rune::{
    App, AppSpec, CloseResponse, Cx, El, FileDialogOptions, Key, KeyEvent, MenuItem, PointerPress, PopupItem,
    PopupMenu, QuitResponse, Titlebar, Tx,
};

use crate::find::{self, Finder, Seek};
use crate::google::{Cloud, Export, Job, Side, Wish, wake_with};
use crate::icloud::{Arrival, Spot};
use crate::library::{Body, Doc, Kind, Library, Notice, last_placement, library_folder};
use crate::lang::{self, is_russian, t};
use crate::ooxml;
use crate::tr;
use crate::ui::{TITLE_FIELD, TITLEBAR, Theme, go_plain};

/// Первое поле окошка «Connect to a Server».
pub(crate) const SERVER_FIELD: &str = "server-address";
/// Поиск папки в окошке «куда сохранить».
pub(crate) const FOLDER_FIELD: &str = "folder-search";

/// Пункт меню: название и действие.
pub type Command<S> = (&'static str, fn(&mut S, &mut Tx));

pub trait Shell: Sized + 'static {
    type Body: Body;
    const NAME: &'static str;
    /// Как приложение называет свой документ: «Sheet», «Document».
    const NOUN: &'static str;
    const NEW_DOC: &'static str;

    /// Идентификатор программы: под ним macOS хранит её язык.
    fn bundle() -> String {
        format!("app.{}.{}", Self::NAME.to_lowercase(), Self::NAME)
    }

    /// Версия для настроек. Пусто, если её показывает строка об обновлениях.
    fn version() -> &'static str {
        ""
    }

    /// Имя приложения на языке интерфейса. В путях и идентификаторах остаётся `NAME`.
    fn title() -> &'static str {
        t(Self::NAME)
    }

    /// Политика конфиденциальности на языке интерфейса.
    fn privacy() -> &'static str {
        if is_russian() { PRIVACY_RU } else { PRIVACY }
    }

    /// Куда уходят копии файлов Google. Приложение, которое отправляет их ещё куда-то, обязано это назвать.
    fn google_copies() -> &'static str {
        tr!("Copies of these files stay on this Mac so you can work offline. They are sent only to Google.")
    }

    fn catalog_copies() -> &'static str {
        tr!("Only documents and sheets appear in the catalog. This computer stores the list and copies of files you open. Changes sync with Google.")
    }

    fn theme() -> Theme;
    fn library(&self) -> &Library<Self::Body>;
    fn library_mut(&mut self) -> &mut Library<Self::Body>;
    /// Завершает начатую правку: документ сейчас сменится, сохранится или закроется.
    fn leave(&mut self, tx: &mut Tx);
    /// Текущий документ стал другим.
    fn enter(&mut self, tx: &mut Tx);

    /// Текущий документ тот же, но в него пришли чужие правки.
    fn refreshed(&mut self, _: &mut Tx) {}

    /// Как искать в открытом документе. `None`, если в нём не ищут.
    fn finder(&self) -> Option<Finder<Self>> {
        None
    }

    fn start_find(&mut self, tx: &mut Tx) {
        find::open(self, false, tx);
    }

    fn start_replace(&mut self, tx: &mut Tx) {
        find::open(self, true, tx);
    }

    fn find_next(&mut self, tx: &mut Tx) {
        find::go(self, Seek::Next, tx);
    }

    fn find_previous(&mut self, tx: &mut Tx) {
        find::go(self, Seek::Back, tx);
    }

    /// Кнопки самого приложения в конце панели инструментов.
    fn corner(&self) -> Option<El> {
        None
    }

    /// Стоит ли справа от документа панель приложения.
    fn has_aside(&self) -> bool {
        self.aside_width() > 0.0
    }

    /// Сколько места сейчас занимает правая панель приложения.
    fn aside_width(&self) -> f32 {
        0.0
    }

    /// Сама панель справа. `trailing` это место, которое в Windows занимают кнопки окна.
    fn aside(&self, _trailing: f32) -> Option<El> {
        None
    }

    /// Работа приложения, которая идёт сама: ответы из сети и тому подобное. `true`, если пора перерисовать окно.
    fn tick(&mut self, _t: f64, _: &mut Tx) -> bool {
        false
    }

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

    /// Открывает файл из дерева iCloud или сервера. У книги с несколькими листами показывает последний, где работали.
    fn open_placed_file(&mut self, path: &str, tx: &mut Tx) {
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

    /// Кнопка «New». Если видов документа несколько, спрашивает какой.
    fn new_doc(&mut self, tx: &mut Tx) {
        if let [_] = Self::Body::KINDS {
            return self.new_doc_of(0, tx);
        }
        let menu = made::<Self>().fold(PopupMenu::new(), |m, (i, k)| m.item(PopupItem::new(i.to_string(), t(k.new_doc))));
        tx.popup_menu(menu, "new-doc", |s: &mut Self, picked, tx| {
            if let Some(kind) = picked.and_then(|p| p.parse().ok()) {
                s.new_doc_of(kind, tx);
            }
        });
    }

    fn new_doc_of(&mut self, kind: usize, tx: &mut Tx) {
        self.settle(tx);
        tx.blur();
        self.library_mut().add(kind, tx.unix_ms());
        self.enter(tx);
    }

    fn start_rename(&mut self, tx: &mut Tx) {
        self.settle(tx);
        let lib = self.library_mut();
        if !lib.can_rename_google(lib.current) {
            lib.notice = Some(failure(tr!("Can’t rename the file"), tr!("Rename this file in Google Drive.")));
            return;
        }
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
        if lib.doc().password_protected() {
            let id = lib.doc().id.clone();
            return self.forget(&id, tx);
        }
        lib.confirm_delete = Some(lib.doc().id.clone());
    }

    /// Контекстное меню документа в списке. Сам документ открывает только переименование:
    /// поле с названием есть лишь у открытого.
    fn doc_menu(&mut self, id: &str, at: PointerPress, tx: &mut Tx) {
        let lib = self.library();
        if lib.position(id).is_some_and(|i| lib.docs[i].password_protected()) {
            let id = id.to_owned();
            let menu = PopupMenu::new().item(PopupItem::new("close", tr!("Close")));
            return tx.popup_menu(menu, at, move |s: &mut Self, picked, tx| {
                if picked == Some("close") {
                    s.settle(tx);
                    s.forget(&id, tx);
                }
            });
        }
        let mut menu = PopupMenu::new();
        if lib.position(id).is_some_and(|i| lib.can_rename_google(i)) {
            menu = menu.item(PopupItem::new("rename", tr!("Rename…")));
        }
        menu = menu.item(PopupItem::new("export", tr!("Export…")));
        let spot = lib.position(id).and_then(|i| lib.docs[i].file.as_ref()).map(|l| l.spot());
        if spot == Some(Spot::Server) {
            let name = lib.place_name(Spot::Server).words("Disconnect from {}", "Disconnect from the Server");
            menu = menu.separator().item(PopupItem::new("unlink", name));
        } else if spot.is_some() {
            menu = menu
                .separator()
                .item(PopupItem::new("reveal", tr!("Show in Finder")))
                .item(PopupItem::new("unlink", lib.place_name(Spot::Icloud).words("Disconnect from {}", "Disconnect from the Server")));
        } else if let Some(d) = lib.position(id).map(|i| &lib.docs[i])
            && d.upload.is_none()
            && let Some(name) = d.product().map(t).filter(|_| lib.has_google() || d.link.is_some())
        {
            menu = menu.separator();
            menu = if d.link.is_some() {
                menu.item(PopupItem::new("browse", tr!("Open in {}", name)))
                    .item(PopupItem::new("unlink", tr!("Disconnect from Google Drive")))
            } else {
                menu.item(PopupItem::new("upload", tr!("Save to {}", name)))
            };
        }
        if lib.can_put(id) {
            menu = menu.separator().item(PopupItem::new("put", t(lib.service().map_or("Save to the Server…", |s| s.save))));
        }
        let menu = menu
            .separator()
            .item(PopupItem::new("delete", tr!("Move to Trash…")));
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
                Some("put") => s.ask_folder(id, tx),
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
        let lib = self.library_mut();
        if lib.position(id).is_some_and(|i| lib.docs[i].pending_book()) {
            if !lib.show_book_error() {
                lib.notice = Some(failure(tr!("Saving protected spreadsheet…"), tr!("Wait for the protected spreadsheet to finish saving.")));
            }
            tx.request_poll();
            return;
        }
        if self.library_mut().remove(id, tx.unix_ms()) {
            tx.blur();
            self.enter(tx);
        }
    }

    fn keep(&mut self, id: &str, why: &str) {
        let lib = self.library_mut();
        lib.leaving(id, false);
        lib.problem = Some(tr!("Can’t delete: {}", why));
    }

    fn import(&mut self, tx: &mut Tx) {
        self.settle(tx);
        let kinds = Self::Body::KINDS;
        let name = if let [one] = kinds { t(one.format) } else { tr!("Documents") };
        let options = FileDialogOptions { title: tr!("Import").into(), ..Default::default() }.filter(name, &Self::Body::extensions());
        tx.open_files(options, |s: &mut Self, picked, tx| match picked {
            Ok(Some(paths)) => s.open_paths(&paths, tx),
            Ok(None) => {}
            Err(e) => s.library_mut().notice = Some(failure(tr!("Can’t show the Import dialog"), &e.to_string())),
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
        let lib = self.library_mut();
        if lib.position(&id).is_some_and(|i| lib.docs[i].password_protected()) {
            lib.notice = Some(failure(tr!("Can’t save the file"), tr!("Export is unavailable for password-protected spreadsheets.")));
            return;
        }
        // Даже исходно местный документ после синхронизации может содержать
        // правки из Google. Признак загрузки нужен только для автоудаления.
        if lib.controls.enabled && lib.docs.iter().any(|d| d.id == id && d.google_origin() && d.link.is_none()) {
            lib.controls.ask_export = Some(id);
            return;
        }
        self.choose_export(id, tx);
    }

    fn choose_export(&mut self, id: String, tx: &mut Tx) {
        let lib = self.library();
        let Some(doc) = lib.position(&id).map(|i| &lib.docs[i]) else { return };
        let kind = &Self::Body::KINDS[doc.kind()];
        let (ext, format) = doc.format();
        let mut options = FileDialogOptions {
            title: tr!("Export").into(),
            file_name: Some(format!("{}.{}", file_name(&doc.title), ext)),
            confirm_label: Some(tr!("Export").into()),
            ..Default::default()
        }
        .filter(t(format), &[ext]);
        for (ext, name) in kind.copies {
            options = options.filter(*name, &[*ext]);
        }
        let reviewing = lib.controls.reviewing;
        let linked = doc.link.is_some();
        tx.save_file(options, move |s: &mut Self, picked, tx| {
            let done = match picked {
                Ok(Some(path)) => {
                    let lib = s.library_mut();
                    if lib.controls.enabled && lib.docs.iter().any(|d| d.id == id && d.link.is_some() != linked) {
                        Err(tr!("The file or connection changed. Try exporting again.").into())
                    } else if let Some(doc) = lib.docs.iter().find(|d| d.id == id)
                        && lib.controls.enabled && doc.google_origin()
                        && let Some(link) = &doc.link
                    {
                        // Проверка идёт в фоновом потоке после выбора места. Ответ
                        // годится только для прежнего файла, аккаунта и редакции.
                        let export = Export {
                            doc: id.clone(), file: link.file.clone(), account: link.account.clone(),
                            title: doc.title.clone(), revision: doc.revision(), path, reviewing,
                        };
                        if export.matches(lib) && let Some(g) = lib.google.as_mut() {
                            g.send::<Self::Body>(Job::CheckExport(export));
                            tx.request_poll();
                            return;
                        }
                        Err(tr!("The file or connection changed. Try exporting again.").into())
                    } else {
                        s.export_to(&id, &path)
                    }
                }
                Ok(None) => return,
                Err(e) => Err(e.to_string()),
            };
            if let Err(e) = done {
                s.library_mut().notice = Some(failure(tr!("Can’t export"), &e));
            } else if reviewing {
                s.library_mut().decide_copy(&id, true);
                tx.request_poll();
            }
        });
    }

    /// Документ ищем по `id`: пока открыт диалог, текущим мог стать другой.
    fn export_to(&self, id: &str, path: &Path) -> Result<(), String> {
        let doc = self.library().docs.iter().find(|d| d.id == id);
        let doc = doc.ok_or_else(|| tr!("The {} no longer exists.", Self::NOUN.to_lowercase()))?;
        if self.library().controls.enabled && doc.google_origin() && doc.link.is_some() {
            return Err(tr!("Google Drive didn’t confirm permission to download and copy this file. Check the owner’s settings.").into());
        }
        write_copy(doc, path)
    }

    /// Открывает окно Google, где выбирают файлы. Если Google ещё не подключён, сначала вход.
    fn pick_google(&mut self, tx: &mut Tx) {
        self.settle(tx);
        let lib = self.library_mut();
        lib.sidebar = true;
        lib.wish(Wish::Pick);
        tx.request_poll();
    }

    fn connect_catalog(&mut self, tx: &mut Tx) {
        self.settle(tx);
        let lib = self.library_mut();
        lib.sidebar = true;
        lib.wish(Wish::Catalog);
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
        if let Err(e) = tx.open_url_redacted(Self::privacy()) {
            self.library_mut().notice = Some(failure(tr!("Can’t open the browser"), &e.to_string()));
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
            .item(PopupItem::new("refresh", tr!("Refresh")))
            .separator()
            .item(PopupItem::new("disconnect", tr!("Disconnect iCloud")));
        tx.popup_menu(menu, "icloud", |s: &mut Self, picked, tx| match picked {
            Some("refresh") => s.connect_icloud(tx),
            Some("disconnect") => s.library_mut().disconnect(Spot::Icloud),
            _ => {}
        });
    }

    /// Спрашивает адрес и пароль сервера WebDAV.
    fn connect_server(&mut self, tx: &mut Tx) {
        self.settle(tx);
        let lib = self.library_mut();
        lib.settings = false;
        if lib.service().is_some() {
            return self.sign_in_service(tx);
        }
        lib.ask_server();
        tx.focus(SERVER_FIELD, true);
    }

    /// Открывает страницу входа в браузере.
    fn sign_in_service(&mut self, tx: &mut Tx) {
        let lib = self.library_mut();
        let opened = lib.sign_in_service().and_then(|url| tx.open_url_redacted(&url).map_err(|e| e.to_string()));
        if let Err(why) = opened {
            lib.notice = Some(failure(tr!("Can’t open the browser"), &why));
        }
        tx.request_poll();
    }

    /// Спрашивает, в какую папку сервера положить документ.
    fn ask_folder(&mut self, id: String, tx: &mut Tx) {
        self.settle(tx);
        let lib = self.library_mut();
        if lib.controls.enabled && lib.position(&id).is_some_and(|i| lib.docs[i].google_origin()) {
            lib.notice = Some(failure(tr!("Can’t save to the server"), tr!("Google copies can’t be uploaded directly. Use Export to save a file on this computer.")));
            return;
        }
        lib.ask_folder(id);
        tx.focus(FOLDER_FIELD, true);
        tx.request_poll();
    }

    fn put_open_doc(&mut self, tx: &mut Tx) {
        self.ask_folder(self.library().doc().id.clone(), tx);
    }

    fn put_doc(&mut self, folder: &str, tx: &mut Tx) {
        let lib = self.library_mut();
        if let Some(id) = lib.putting.doc.clone() {
            lib.put(&id, folder);
        }
        tx.request_poll();
    }

    /// Меню папки в дереве: новый документ сразу в ней.
    fn folder_menu(&mut self, folder: &str, at: PointerPress, tx: &mut Tx) {
        let menu = if Self::Body::KINDS.len() == 1 {
            PopupMenu::new().item(PopupItem::new("0", t(Self::NEW_DOC)))
        } else {
            made::<Self>().fold(PopupMenu::new(), |m, (i, k)| m.item(PopupItem::new(i.to_string(), t(k.new_doc))))
        };
        let folder = folder.to_owned();
        tx.popup_menu(menu, at, move |s: &mut Self, picked, tx| {
            let Some(kind) = picked.and_then(|p| p.parse().ok()) else { return };
            s.new_doc_of(kind, tx);
            let lib = s.library_mut();
            let id = lib.doc().id.clone();
            lib.put(&id, &folder);
            tx.request_poll();
        });
    }

    fn join_server(&mut self, tx: &mut Tx) {
        self.library_mut().join_server();
        tx.request_poll();
    }

    /// Меню у заголовка с адресом сервера.
    fn server_menu(&mut self, tx: &mut Tx) {
        let named = self.library().service().is_some();
        let (change, off) = if named {
            (tr!("Sign In Again…"), tr!("Sign Out"))
        } else {
            (tr!("Change Address or Password…"), tr!("Disconnect the Server"))
        };
        let menu = PopupMenu::new()
            .item(PopupItem::new("refresh", tr!("Refresh")))
            .item(PopupItem::new("change", change))
            .separator()
            .item(PopupItem::new("disconnect", off));
        tx.popup_menu(menu, "server", |s: &mut Self, picked, tx| match picked {
            Some("refresh") => {
                s.library_mut().refresh_server();
                tx.request_poll();
            }
            Some("change") => s.connect_server(tx),
            Some("disconnect") => s.library_mut().disconnect(Spot::Server),
            _ => {}
        });
    }

    fn reveal_doc(&mut self, id: &str, tx: &mut Tx) {
        let lib = self.library_mut();
        let Some(path) = lib.place_of(id) else { return };
        if let Err(e) = tx.reveal_path(path) {
            lib.notice = Some(failure(tr!("Can’t show the file in Finder"), &e.to_string()));
        }
    }

    /// Меню под строкой с аккаунтом.
    fn account_menu(&mut self, tx: &mut Tx) {
        let mut menu = PopupMenu::new();
        if !self.library().catalog() {
            menu = menu.item(PopupItem::new("pick", tr!("Choose Files…")));
        }
        if self.library().offer_catalog() {
            menu = menu.item(PopupItem::new("catalog", tr!("Connect Catalog…")));
        }
        let menu = menu.item(PopupItem::new("refresh", tr!("Refresh")))
            .separator()
            .item(PopupItem::new("sign-out", tr!("Sign Out of Google")));
        tx.popup_menu(menu, "account", |s: &mut Self, picked, tx| match picked {
            Some("pick") => s.pick_google(tx),
            Some("catalog") => s.connect_catalog(tx),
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
        if lib.position(&id).is_some_and(|i| lib.docs[i].password_protected()) { return; }
        if let Some(l) = lib.position(&id).and_then(|i| lib.docs[i].file.as_ref()) {
            let (title, line) = match l.spot() {
                Spot::Icloud => (
                    tr!("Already in iCloud"),
                    tr!("Changes are saved there on their own. To put a copy in Google Drive, choose Disconnect from iCloud first."),
                ),
                Spot::Server => (
                    tr!("Already on the server"),
                    tr!("Changes are saved there on their own. To put a copy in Google Drive, choose Disconnect from the Server first."),
                ),
            };
            lib.notice = Some(failure(title, line));
            return;
        }
        let Some(d) = lib.position(&id).map(|i| &lib.docs[i]) else { return };
        let Some(name) = d.product().map(t) else {
            let line = tr!("Only documents and sheets can be kept there.");
            lib.notice = Some(failure(tr!("Can’t save to Google Drive"), line));
            return;
        };
        if d.link.is_some() {
            let line = tr!("Changes are saved there on their own, a moment after you make them.");
            lib.notice = Some(failure(&tr!("Already in {}", name), line));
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
            let line = tr!("Choose Save to {} first.", lib.doc().product().map_or(product::<Self>(), t));
            lib.notice = Some(failure(&tr!("This {} isn’t in Google Drive", Self::NOUN.to_lowercase()), &line));
            return;
        };
        let url = l.base.address(&l.file, &l.tab);
        if let Err(e) = tx.open_url_redacted(&url) {
            lib.notice = Some(failure(tr!("Can’t open the browser"), &e.to_string()));
        }
    }

    fn sign_out(&mut self, tx: &mut Tx) {
        self.settle(tx);
        let lib = self.library_mut();
        if lib.controls.blocked || lib.controls.reviewing || lib.google.as_ref().is_none_or(|g| g.signing_out) { return; }
        if lib.controls.enabled {
            lib.controls.ask_copy = None;
            lib.controls.ask_export = None;
            lib.controls.reviewing = true;
            lib.closing = None;
            if lib.docs.iter().any(Doc::google_origin) {
                lib.save_now(tx.unix_ms());
            } else {
                lib.clean_copies(tx.unix_ms(), true);
            }
        } else {
            lib.sign_out();
        }
        tx.request_poll();
    }

    fn remove_google_copies(&mut self, confirmed: bool, tx: &mut Tx) {
        self.settle(tx);
        if self.library_mut().clean_copies(tx.unix_ms(), confirmed) {
            tx.blur();
            self.enter(tx);
        }
        tx.request_poll();
    }

    /// Пункты меню «More» о местах, где документ может лежать.
    fn cloud_items(&self) -> Vec<Command<Self>> {
        let lib = self.library();
        let put: Command<Self> = (lib.service().map_or("Save to the Server…", |s| s.save), Self::put_open_doc);
        let mut items: Vec<_> = lib.can_put(&lib.doc().id).then_some(put).into_iter().collect();
        if lib.doc().link.is_some() {
            items.push(("Open in Browser", Self::open_in_browser));
        } else if !lib.doc().password_protected() && lib.has_google() && lib.doc().file.is_none() && lib.doc().upload.is_none() && lib.doc().product().is_some() {
            items.push(("Save to Google Drive", Self::save_to_google));
        }
        items
    }

    fn answer(&mut self, side: Side, tx: &mut Tx) {
        self.settle(tx);
        self.library_mut().resolve(side, tx.clock(), tx.unix_ms());
        tx.request_poll();
    }

    fn poll(&mut self, t: f64, tx: &mut Tx) -> bool {
        let mut changed = self.tick(t, tx);
        changed |= self.library_mut().tick(t, tx);
        changed |= crate::numbers_lock::poll(self, tx);
        if std::mem::take(&mut self.library_mut().controls.settle) {
            self.remove_google_copies(false, tx);
            changed = true;
        }
        for export in std::mem::take(&mut self.library_mut().controls.exports) {
            changed = true;
            let lib = self.library_mut();
            let result = if export.matches(lib) {
                let i = lib.position(&export.doc).unwrap();
                write_copy(&lib.docs[i], &export.path)
            } else {
                Err(tr!("The file or connection changed. Try exporting again.").into())
            };
            if let Err(e) = result {
                lib.notice = Some(failure(tr!("Can’t export"), &e));
            } else if export.reviewing {
                lib.decide_copy(&export.doc, true);
            }
        }
        let lib = self.library_mut();
        let account = if lib.updates.as_ref().is_some_and(|u| u.is_due(t)) { lib.account() } else { None };
        changed |= lib.updates.as_mut().is_some_and(|u| u.tick(t, account, tx));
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
        let files = self.library_mut().take_arrived();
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
            let expired = t >= *until;
            if !lib.pending_books() && (expired || !lib.is_unsent()) {
                lib.closing = None;
                tx.quit();
            } else {
                tx.wake_after(Duration::from_millis(100));
            }
        }
        changed
    }

    /// При обычном выходе даём помощнику закончить, чтобы не пришлось выбирать версию.
    fn editing_on_exit(&mut self, tx: &mut Tx) -> bool {
        let lib = self.library_mut();
        if !lib.editing() {
            return false;
        }
        if let Some(u) = &mut lib.updates {
            u.shown = false;
        }
        lib.notice = Some(failure(tr!("The assistant is still working"), tr!("Wait for the reply or stop the assistant before closing the app.")));
        tx.request_poll();
        true
    }

    /// Приложение закрывают. `true`, если стоит оставить окно открытым.
    fn hold(&mut self, tx: &mut Tx) -> bool {
        if self.library().google.as_ref().is_some_and(|g| g.signing_out) {
            tx.request_poll();
            return true;
        }
        if self.editing_on_exit(tx) {
            return true;
        }
        self.finish(tx);
        let lib = self.library_mut();
        if lib.unsaved() {
            tx.request_poll();
            return true;
        }
        if lib.show_book_error() || lib.closing.is_some() && lib.pending_books() {
            tx.request_poll();
            return true;
        }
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

    /// Клавиши, которые не забрало поле с курсором. `true`, если клавиша пригодилась.
    fn key(&mut self, _: &KeyEvent, _: &mut Tx) -> bool {
        false
    }

    /// Сочетания из строки меню. У окна со своим заголовком в Windows её нет, и сочетания остались бы без неё.
    fn shortcut(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if self.library().has_dialog() {
            return false;
        }
        match (&ev.key, ev.mods.shift) {
            (Key::Command('n'), false) => self.new_doc_of(0, tx),
            (Key::Command('o'), false) => self.import(tx),
            (Key::Command('o'), true) if !product::<Self>().is_empty() => self.pick_google(tx),
            (Key::Command('e'), true) => self.export(tx),
            (Key::Command(','), false) => self.show_settings(tx),
            (Key::Command('f'), false) if !ev.mods.alt => self.start_find(tx),
            // Ctrl+H это замена во всех редакторах Windows.
            (Key::Command('f' | 'h'), false) => self.start_replace(tx),
            (Key::Command('g'), false) => self.find_next(tx),
            (Key::Command('g'), true) => self.find_previous(tx),
            _ => return self.own_shortcut(ev, tx),
        }
        true
    }

    /// То же для [`Self::own_menu`].
    fn own_shortcut(&mut self, _: &KeyEvent, _: &mut Tx) -> bool {
        false
    }

    /// Пункты строки меню, которые есть только у этого приложения.
    fn own_menu() -> Vec<MenuItem<Self>> {
        Vec::new()
    }

    fn show_settings(&mut self, tx: &mut Tx) {
        self.settle(tx);
        tx.blur();
        let lib = self.library_mut();
        lib.settings = true;
        if let Some(u) = &mut lib.updates {
            u.learn();
        }
    }

    fn switch_language(&mut self, tx: &mut Tx) {
        self.settle(tx);
        lang::switch(&Self::bundle(), Self::NAME);
        if let Some(drive) = &mut self.library_mut().drive {
            drive.localize();
        }
        self.enter_language();
        if let Some(f) = REMENU.get() {
            f();
        }
    }

    /// Язык сменился: пора обновить то, что показано не прямо из документа.
    fn enter_language(&mut self) {}

    fn check_updates(&mut self, tx: &mut Tx) {
        let account = self.library().account();
        if let Some(u) = &mut self.library_mut().updates {
            u.shown = true;
            u.check(account);
        }
        tx.request_poll();
    }

    fn restart_to_update(&mut self, tx: &mut Tx) {
        if self.library().google.as_ref().is_some_and(|g| g.signing_out) || self.editing_on_exit(tx) {
            return;
        }
        // При ошибке записи оставляем окно открытым и показываем причину вместо перезапуска.
        self.finish(tx);
        if self.library().unsaved() || self.library().pending_books() {
            self.library_mut().show_book_error();
            tx.request_poll();
            if let Some(u) = &mut self.library_mut().updates {
                u.shown = false;
            }
            return;
        }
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
            lib.problem = Some(tr!("Can’t save: {}", e));
        }
        tx.request_poll();
    }
}

/// Собирает строку меню заново, когда сменился язык.
static REMENU: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// Дольше закрытие не задерживаем: правки уже на диске и уйдут при следующем запуске.
const FAREWELL: f64 = 4.0;

/// Политика конфиденциальности. Английский адрес указан в Google Cloud.
const PRIVACY: &str = "https://kotuke.ru/tomo-lipu/en/privacy/";
const PRIVACY_RU: &str = "https://kotuke.ru/tomo-lipu/privacy/";

/// Виды документов, которые создаёт само приложение, и их номера. Они стоят раньше остальных.
fn made<S: Shell>() -> impl Iterator<Item = (usize, &'static Kind)> {
    S::Body::KINDS.iter().enumerate().filter(|(_, k)| !k.new_doc.is_empty())
}

fn product<S: Shell>() -> &'static str {
    let name = <S::Body as Body>::Cloud::PRODUCT;
    if name.is_empty() { name } else { t(name) }
}

impl Export {
    fn matches<B: Body>(&self, lib: &Library<B>) -> bool {
        !lib.controls.blocked && !lib.controls.expired && !lib.controls.committed
            && lib.controls.reviewing == self.reviewing
            && lib.drive().is_some_and(|d| !d.account.is_empty() && d.account.eq_ignore_ascii_case(&self.account))
            && lib.google.as_ref().is_some_and(|g| !g.signing_out && !g.is_signing() && !g.committing)
            && lib.docs.iter().any(|d| d.id == self.doc && d.revision() == self.revision && d.title == self.title
                && d.link.as_ref().is_some_and(|l| l.file == self.file && l.account == self.account))
    }
}

fn write_copy<B: Body>(doc: &Doc<B>, path: &Path) -> Result<(), String> {
    if doc.password_protected() { return Err(tr!("Export is unavailable for password-protected spreadsheets.").into()); }
    let ext = path.extension().unwrap_or_default().to_string_lossy();
    let copy = B::KINDS[doc.kind()].copies.iter().any(|(e, _)| e.eq_ignore_ascii_case(&ext));
    let bytes = if copy { doc.export_copy(&ext)? } else { doc.export(&doc.title)? };
    ooxml::write_file(path, &bytes).map_err(|e| e.to_string())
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
    let handle = app.handle();
    let _ = REMENU.set(Box::new(move || {
        let _ = handle.set_menu(menu::<S>());
    }));
    match library_folder(S::NAME).and_then(|folder| last_placement(&folder)) {
        Some(p) => app.window_placement(p),
        None => app,
    }
}

/// В Windows файл приходит в аргументе запуска, а второй запуск Rune передаёт первому только
/// ссылки. Поэтому «Открыть с помощью» должно вызывать программу так: `"App.exe" "open-file://%1"`.
/// Путь стоит как есть, без кодирования. В системе эта схема не зарегистрирована: сайту её не открыть.
pub const OPEN_FILE: &str = "open-file://";

/// Окно приложения с меню File и автосохранением.
pub fn window<S: Shell>(
    init: fn() -> S,
    view: fn(&S, &mut Cx<S>) -> El,
) -> App<S> {
    if S::Body::KINDS.len() > 1 {
        go_plain();
    }
    let app = App::new(AppSpec::<S> {
        on_key: Some(|s, ev, tx| !cfg!(target_os = "macos") && s.shortcut(ev, tx) || s.key(ev, tx)),
        poll: Some(S::poll),
        min_size: Some((760.0, 420.0)),
        ..AppSpec::new(S::title(), (1180.0, 696.0), init, view)
    })
    .titlebar(Titlebar::new(TITLEBAR).traffic_lights(15.0, 19.0))
    .on_open_files(S::open_paths)
    .on_open_url(|s, url, tx| {
        if let Some(path) = url.strip_prefix(OPEN_FILE) {
            s.open_paths(&[path.into()], tx);
            tx.focus_window("main");
        }
    })
    .on_close_request(|s, tx| if s.hold(tx) { CloseResponse::Defer } else { CloseResponse::Close })
    .on_quit_request(|s, tx| if s.hold(tx) { QuitResponse::Defer } else { QuitResponse::Quit })
    .on_close(S::finish)
    .on_quit(S::quit);
    menu::<S>().into_iter().fold(app, App::menu_item)
}

/// Строка меню на языке интерфейса.
fn menu<S: Shell>() -> Vec<MenuItem<S>> {
    // `mod` это Cmd в macOS и Ctrl в Windows.
    let key = |k: &str| k.parse().expect("сочетание задано верно");
    let file = |name: &'static str, id: &str, f: fn(&mut S, &mut Tx)| MenuItem::new(t(name), f).id(id).menu("File");
    let mut items = Vec::new();
    if let [_] = S::Body::KINDS {
        items.push(file(S::NEW_DOC, "new-doc", S::new_doc).key_equivalent(key("mod+n")));
    } else {
        // Пункт меню принимает только функцию, поэтому номер вида в ней постоянный.
        let make: [fn(&mut S, &mut Tx); 4] =
            [|s, tx| s.new_doc_of(0, tx), |s, tx| s.new_doc_of(1, tx), |s, tx| s.new_doc_of(2, tx), |s, tx| s.new_doc_of(3, tx)];
        for ((i, k), f) in made::<S>().zip(make) {
            let item = file(k.new_doc, &format!("new-doc-{i}"), f);
            items.push(if i == 0 { item.key_equivalent(key("mod+n")) } else { item });
        }
    }
    items.extend([
        file("Import…", "import", S::import).key_equivalent(key("mod+o")),
        file("Export…", "export", S::export).key_equivalent(key("mod+shift+e")),
    ]);
    if !product::<S>().is_empty() {
        items.extend([
            file("Open from Google Drive…", "open-google", S::pick_google).key_equivalent(key("mod+shift+o")),
            file("Save to Google Drive", "save-google", S::save_to_google),
            file("Open in Browser", "browse", S::open_in_browser),
            file("Sign Out of Google", "sign-out", S::sign_out),
        ]);
    }
    items.push(file("Connect iCloud…", "connect-icloud", S::connect_icloud));
    items.push(file("Connect to a Server…", "connect-server", S::connect_server));
    items.push(file("Save to the Server…", "save-server", S::put_open_doc));
    let edit = |name: &'static str, id: &str, f: fn(&mut S, &mut Tx)| MenuItem::new(t(name), f).id(id).menu("Edit");
    items.extend([
        edit("Find…", "find", S::start_find).key_equivalent(key("mod+f")),
        edit("Find Next", "find-next", S::find_next).key_equivalent(key("mod+g")),
        edit("Find Previous", "find-previous", S::find_previous).key_equivalent(key("mod+shift+g")),
        edit("Find and Replace…", "find-replace", S::start_replace).key_equivalent(key("mod+alt+f")),
    ]);
    let about = "orderFrontStandardAboutPanel:";
    items.push(MenuItem::new(tr!("Check for Updates…"), S::check_updates).id("updates").after(about));
    let settings = MenuItem::new(tr!("Settings…"), S::show_settings).id("settings").after(about);
    items.push(settings.key_equivalent(key("mod+,")));
    items.push(file("Rename…", "rename", S::start_rename));
    items.push(file("Move to Trash…", "delete", S::ask_delete));
    items.extend(S::own_menu());
    items
}
