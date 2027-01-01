//! Строгий режим по выбору приложения. Список Диска живёт только в памяти.
//! При отключении нельзя спутать единственную копию правок с кэшем Google.

use std::{fs, io, path::Path};

use crate::google::Cloud;
use crate::library::{Body, Doc, Library, Notice};
use crate::tr;

// Пустые отметки не содержат ни аккаунта, ни идентификаторов документов. Они не
// зависят от очередного сохранения google.state и переживают остановку обоих потоков.
const REVOKED: &str = ".google-revoked";
const SIGN_OUT: &str = ".google-sign-out";

fn sync_dir(root: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(root)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = root;
    Ok(())
}

fn marked(root: &Path, name: &str) -> io::Result<bool> {
    match root.join(name).symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Ok(m) if m.is_file() && m.len() == 0 => Ok(true),
        Ok(_) => Err(io::ErrorKind::InvalidData.into()),
        Err(e) => Err(e),
    }
}

fn mark(root: &Path, name: &str) -> io::Result<bool> {
    let first = !marked(root, name)?;
    if first {
        fs::File::create_new(root.join(name))?.sync_all()?;
    }
    sync_dir(root)?;
    Ok(first)
}

pub(crate) fn mark_revoked(root: &Path) -> io::Result<()> {
    mark(root, REVOKED).map(|_| ())
}

#[derive(Default)]
pub(crate) struct Controls {
    pub enabled: bool,
    pub ask_copy: Option<(String, String)>,
    pub ask_export: Option<String>,
    pub exports: Vec<crate::google::Export>,
    pub reviewing: bool,
    pub expired: bool,
    /// Старые копии без подключения — не свидетельство отзыва системного ключа.
    revoked: bool,
    /// После начала удаления нельзя отменой снова включить синхронизацию.
    pub committed: bool,
    /// Отзыв не подтверждён. При перезапуске восстанавливаем только общий текст.
    pub sign_out_warning: Option<String>,
    pub check_later: bool,
    /// Не удалось прочесть отметки. Нельзя считать это ни выходом, ни действующим входом.
    pub blocked: bool,
    /// Сначала окно должно завершить ввод, в частности в активной ячейке.
    pub settle: bool,
    /// Решение касается только той редакции, которую человек сохранил или отклонил.
    decisions: Vec<(String, u64, String, bool)>,
}

pub(crate) fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

// Защищённое хранилище разбирает остатки при prepare_google_cleanup.
// Для обычных файлов удаляем лишь точный дубликат, не единственную правку.
fn remove_copy(path: &Path, id: &str) -> io::Result<()> {
    let tmp = path.with_file_name(format!(".{id}.tmp"));
    match tmp.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
        Ok(m) if m.is_file() && fs::read(&tmp)? == fs::read(path)? => remove(&tmp)?,
        Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
    }
    remove(path)
}

impl<B: Body> Doc<B> {
    pub(crate) fn synced_download(&self) -> bool {
        let Some(l) = &self.link else { return false };
        if !self.downloaded || self.held() || l.held.is_some() || self.title != l.name
            || self.is_outdated() || B::Cloud::is_busy(&self.body)
        {
            return false;
        }
        if let Some(clean) = l.clean {
            return clean == self.revision();
        }
        if self.confirmed_download != Some(self.revision()) {
            return false;
        }
        // После загрузки счётчик редактора может начаться заново. Сверяем с
        // сохранённой базой на отдельной копии: edits иногда исправляет ввод.
        let Some(mut body) = B::load(&self.body.save()) else { return false };
        l.base.attach(&mut body);
        let before = body.revision();
        let mut repaired = false;
        l.base.edits(&l.tab, &mut body, &mut repaired).is_none() && !repaired && before == body.revision()
    }
}

impl<B: Body> Library<B> {
    /// До подключения сервера: запретить прямую выгрузку копий Google и отказаться
    /// от дискового индекса Диска. При выходе окно предложит сохранить местные правки.
    pub fn with_google_controls(mut self) -> Self {
        self.controls.enabled = true;
        if let Some(g) = &mut self.google {
            g.check_copies = true;
        }
        self.drive = self.drive.as_ref().map(|d| d.connection_only());
        self.drive_dirty = true;
        self.due = Some(0.0);
        // Старый клиент мог поставить копию в очередь WebDAV. Не возобновляем отправку.
        for d in self.docs.iter_mut().filter(|d| d.google_origin()) {
            if d.upload.is_some() || d.file.is_some() {
                d.upload = None;
                d.file = None;
                d.dirty = true;
            }
        }
        let pending = self.folder.as_ref().map(|root| {
            if let Some(g) = &mut self.google {
                g.cleanup_root = Some(root.path.clone());
            }
            Ok::<_, io::Error>((marked(root, REVOKED)?, marked(root, SIGN_OUT)?))
        }).transpose();
        match pending {
            Err(_) => {
                self.controls.blocked = true;
                self.drive_dirty = false;
                self.notice = Some(Notice {
                    title: tr!("Check Google access").into(),
                    lines: vec![tr!("Can’t check whether Google cleanup finished. Check the library folder and restart the app.").into()],
                });
            }
            Ok(Some((true, _))) => {
                // Возможна остановка и до, и после удаления ключа сетевым потоком.
                let warning = self.google.as_ref().and_then(|g| g.forget_revoked_login().err());
                self.access_ended(warning);
            }
            Ok(Some((false, true))) if !self.docs.iter().any(Doc::google_origin) => {
                // После удаления копий неизвестно, завершился ли сетевой запрос.
                // Новый вход мог заменить старый ключ. Повторять отзыв нельзя.
                let app = self.google.as_ref().map_or("", |g| g.app());
                self.review_sign_out(tr!(
                    "Sign-out was interrupted. Check myaccount.google.com/connections and remove this app’s access if needed. Check the “{} – Google” entry in your computer’s credential store.",
                    app
                ));
            }
            Ok(Some((false, true))) => {
                self.controls.reviewing = true;
                self.controls.committed = true;
                self.notice = Some(Notice {
                    title: tr!("Finish signing out of Google").into(),
                    lines: vec![tr!("Cleanup was interrupted. Copies already removed cannot be restored. Check the remaining copies before continuing.").into()],
                });
            }
            _ if self.drive.is_none() && self.docs.iter().any(Doc::google_origin) => {
                self.access_ended(None);
                self.controls.revoked = false;
                self.controls.settle = false;
                self.notice = Some(Notice {
                    title: tr!("Check Google access").into(),
                    lines: vec![tr!("There are Google copies but no saved connection. Check the copies before reconnecting.").into()],
                });
            }
            _ => {}
        }
        self
    }

    pub(crate) fn access_ended(&mut self, warning: Option<String>) {
        self.controls = Controls { enabled: true, reviewing: true, expired: true, revoked: true, settle: true, ..Default::default() };
        self.closing = None;
        self.asking = None;
        self.creating.clear();
        self.opening.clear();
        self.wanted = None;
        self.arrived.clear();
        self.drive = None;
        // Не удаляем google.state до проверки незавершённых записей хранилища.
        self.drive_dirty = false;
        self.due = Some(0.0);
        let mut lines = vec![tr!("Google access ended.").into()];
        lines.extend(warning);
        self.notice = Some(Notice { title: tr!("Check Google access").into(), lines });
    }

    fn needs_decision(&self, doc: &Doc<B>) -> bool {
        doc.google_origin() && (self.controls.expired && !self.controls.revoked || !doc.synced_download())
    }

    pub(crate) fn next_copy(&self) -> Option<&Doc<B>> {
        self.docs.iter().find(|d| self.needs_decision(d) && !self.controls.decisions.iter().any(|(id, revision, title, _)| {
            d.id == *id && d.revision() == *revision && d.title == *title
        }))
    }

    pub(crate) fn decide_copy(&mut self, id: &str, exported: bool) {
        if self.controls.reviewing && let Some(d) = self.next_copy().filter(|d| d.id == id) {
            let decision = (d.id.clone(), d.revision(), d.title.clone(), exported);
            self.controls.decisions.retain(|(other, ..)| other != id);
            self.controls.decisions.push(decision);
        }
    }

    pub(crate) fn skipped(&self) -> usize {
        self.controls.decisions.iter().filter(|(_, _, _, exported)| !exported).count()
    }

    pub(crate) fn cancel_cleanup(&mut self) {
        if !self.controls.expired && !self.controls.committed {
            self.controls.reviewing = false;
        }
        self.controls.decisions.clear();
    }

    fn cleanup_error(&mut self, line: &str) {
        let mut lines = vec![line.to_owned()];
        if self.controls.committed {
            lines.push(tr!("Cleanup was interrupted. Copies already removed cannot be restored. Check the remaining copies before continuing.").into());
        }
        if let Some(previous) = self.notice.take() { lines.extend(previous.lines); }
        self.notice = Some(Notice { title: tr!("Can’t finish Google cleanup").into(), lines });
    }

    pub(crate) fn review_sign_out(&mut self, warning: String) {
        self.drive = None;
        self.drive_dirty = true;
        self.due = Some(0.0);
        self.controls.reviewing = true;
        self.controls.committed = true;
        self.controls.sign_out_warning = Some(warning);
        self.controls.check_later = false;
    }

    pub(crate) fn acknowledge_sign_out(&mut self, now: i64) {
        if self.controls.sign_out_warning.is_none() || self.controls.check_later || self.docs.iter().any(Doc::google_origin) {
            return;
        }
        if !self.google.as_ref().is_some_and(|g| g.login_removed()) {
            self.notice = Some(Notice {
                title: tr!("Check Google access").into(),
                lines: vec![tr!("The Google sign-in is still saved or the credential store is unavailable. Check the entry and try again.").into()],
            });
            return;
        }
        self.save_now(now);
        if self.unsaved() {
            self.cleanup_error(tr!("Check the library folder and try again."));
            return;
        }
        self.finish_cleanup();
    }

    /// Снять отметки можно только после сохранения полки и завершения выхода.
    pub(crate) fn finish_cleanup(&mut self) {
        if let Some(root) = &self.folder {
            let clear = || {
                for name in [REVOKED, SIGN_OUT] {
                    if marked(root, name)? { remove(&root.join(name))?; }
                }
                sync_dir(root)
            };
            if clear().is_err() {
                self.controls.reviewing = true;
                self.controls.expired = true;
                self.cleanup_error(tr!("Check the library folder and try again."));
                return;
            }
        }
        self.controls = Controls { enabled: true, ..Default::default() };
    }

    /// Без явного решения удаляем только заведомо синхронизированные загрузки, не исходники.
    /// При ошибке не включаем синхронизацию между частичным удалением и повтором.
    pub(crate) fn clean_copies(&mut self, now: i64, confirmed: bool) -> bool {
        if !self.controls.reviewing || self.controls.sign_out_warning.is_some() || confirmed && self.next_copy().is_some() {
            return false;
        }
        let expired = self.controls.expired;
        let retry = tr!("Check the library folder and try again.");
        if let Some(root) = &self.folder && let Some(storage) = &root.storage
            && storage.prepare_google_cleanup(root).is_err()
        {
            self.cleanup_error(tr!("An interrupted save needs recovery. Keep the files and key. Make a protected backup of the whole library folder and contact support."));
            return false;
        }
        self.save_now(now);
        if self.unsaved() {
            self.cleanup_error(retry);
            return false;
        }
        if let Some(root) = &self.folder && (!expired || self.controls.revoked) {
            let name = if expired { REVOKED } else { SIGN_OUT };
            let Ok(first) = mark(root, name) else {
                self.cleanup_error(retry);
                return false;
            };
            // Повтор после сбоя записи отметки: сетевой поток не мог удалить ключ раньше.
            if expired && first && let Some(g) = &self.google
                && let Err(warning) = g.forget_revoked_login()
            {
                self.notice = Some(Notice { title: tr!("Check Google access").into(), lines: vec![warning] });
            }
        }
        self.controls.committed = true;
        let mut switched = false;
        let ids: Vec<_> = self.docs.iter().filter(|d| d.google_origin() && (confirmed || !self.needs_decision(d))).map(|d| d.id.clone()).collect();
        let removed = ids.len();
        for id in ids {
            if let Some(path) = self.file(&id) && remove_copy(&path, &id).is_err() {
                self.cleanup_error(retry);
                return switched;
            }
            switched |= self.remove(&id, now);
        }
        if expired {
            self.drive_dirty = true;
            for d in self.docs.iter_mut().filter(|d| d.link.is_some()) {
                d.from_google = true;
                d.link = None;
                d.dirty = true;
            }
        }
        let remaining = self.docs.iter().filter(|d| d.google_origin()).count();
        if remaining == 0 {
            self.drive = None;
            self.drive_dirty = true;
        }
        self.save_now(now);
        if self.unsaved() {
            self.cleanup_error(retry);
            return switched;
        }
        // Считаем только этот проход. При возобновлении после сбоя прежнее число неизвестно.
        if expired && self.controls.revoked && !confirmed {
            let notice = self.notice.get_or_insert_with(|| Notice { title: tr!("Check Google access").into(), lines: vec![] });
            notice.lines.push(tr!("Synced downloads removed this time: {}. Copies left for review: {}.", removed, remaining));
        }
        if remaining == 0 {
            if expired {
                self.finish_cleanup();
            } else {
                self.controls.reviewing = false;
                self.sign_out();
            }
        }
        switched
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::google::{Drive, Opened, Tab};
    use crate::library::tests::Temp;
    use crate::sync::tests::Sky;

    fn sky(text: &str) -> Sky {
        Sky::load(&text.into()).unwrap()
    }

    fn download(dir: &Temp) -> String {
        let mut lib = dir.open().with_google_controls();
        lib.drive = Some(Drive::default());
        let tab = Tab { id: "0".into(), title: "Plan".into(), state: sky("one"), notes: vec![] };
        lib.admit("file".into(), Opened { title: "Plan".into(), tabs: vec![tab] }, 8);
        lib.save_now(9);
        lib.doc().id.clone()
    }

    #[test]
    fn revocation_after_restart_removes_only_a_confirmed_download() {
        let dir = Temp::new("confirmed-download");
        let id = download(&dir);
        let mut lib = dir.open().with_google_controls();
        let i = lib.position(&id).unwrap();
        assert!(lib.docs[i].link.as_ref().unwrap().clean.is_none(), "перед отправкой по-прежнему нужна сверка");
        lib.docs[i].dirty = true;
        lib.save_now(10);
        drop(lib);

        mark_revoked(&dir.0).unwrap();
        let mut lib = dir.open().with_google_controls();
        lib.clean_copies(11, false);
        assert!(lib.position(&id).is_none() && !dir.0.join(format!("{id}.json")).exists());
        assert!(!lib.controls.reviewing && !dir.0.join(REVOKED).exists());
        assert!(lib.notice.as_ref().unwrap().lines.iter().any(|s| s == "Synced downloads removed this time: 1. Copies left for review: 0."));
        assert_eq!(lib.doc().0, "one");
    }

    #[test]
    fn an_interrupted_edit_is_not_a_disposable_copy() {
        let dir = Temp::new("pending-edit");
        let id = download(&dir);
        let path = dir.0.join(format!("{id}.json"));
        let tmp = dir.0.join(format!(".{id}.tmp"));
        let original = fs::read(&path).unwrap();
        fs::write(&tmp, b"different").unwrap();
        mark_revoked(&dir.0).unwrap();
        let mut lib = dir.open().with_google_controls();
        lib.clean_copies(11, false);
        assert!(lib.controls.reviewing && lib.position(&id).is_some());
        assert_eq!(fs::read(&tmp).unwrap(), b"different");
        assert_eq!(fs::read(&path).unwrap(), original);
        fs::write(&tmp, original).unwrap();
        lib.clean_copies(12, false);
        assert!(!tmp.exists() && !path.exists() && lib.position(&id).is_none());
    }

    #[test]
    fn revoked_download_needs_a_decision_if_the_saved_confirmation_is_uncertain() {
        for case in ["edit", "same-length", "rename", "detach", "original", "conflict", "legacy", "stale"] {
            let dir = Temp::new(&format!("unconfirmed-{case}"));
            let id = download(&dir);
            let mut lib = dir.open().with_google_controls();
            let i = lib.position(&id).unwrap();
            let d = &mut lib.docs[i];
            match case {
                "edit" => d.0.push('!'),
                // У Note ревизия равна длине. Одного совпадения номера недостаточно.
                "same-length" => d.0 = "two".into(),
                "rename" => d.title.push('!'),
                "detach" => d.link = None,
                "original" => d.downloaded = false,
                "conflict" => d.link.as_mut().unwrap().held = Some((sky("other"), vec![])),
                "legacy" | "stale" => {
                    let path = dir.0.join(format!("{id}.json"));
                    let mut v = rune::rune_json::parse_owned(&fs::read_to_string(&path).unwrap()).unwrap();
                    let fields = v.as_object_mut().unwrap();
                    if case == "legacy" {
                        fields.retain(|(k, _)| k != "googleSynced");
                    } else {
                        // Признак сохранился, но тело уже расходится с базой.
                        fields.iter_mut().find(|(k, _)| k == "body").unwrap().1 = "two".into();
                    }
                    fs::write(path, v.to_string()).unwrap();
                }
                _ => unreachable!(),
            }
            if !matches!(case, "legacy" | "stale") {
                d.dirty = true;
                lib.save_now(10);
            }
            drop(lib);
            mark_revoked(&dir.0).unwrap();
            let mut lib = dir.open().with_google_controls();
            lib.clean_copies(11, false);
            let kept = lib.next_copy().unwrap_or_else(|| panic!("{case}"));
            assert_eq!(kept.id, id, "{case}");
            if matches!(case, "same-length" | "stale") { assert_eq!(kept.0, "two"); }
            if case == "edit" { assert_eq!(kept.0, "one!"); }
            if case == "rename" { assert_eq!(kept.title, "Plan!"); }
            assert!(kept.link.is_none() && lib.controls.reviewing);
            assert!(dir.0.join(format!("{id}.json")).exists());
        }
    }
}
