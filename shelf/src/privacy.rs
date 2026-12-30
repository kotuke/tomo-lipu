//! Строгий режим по выбору приложения. Список Диска живёт только в памяти.
//! При отключении нельзя спутать единственную копию правок с кэшем Google.

use std::{fs, io, path::Path};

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
    pub reviewing: bool,
    pub expired: bool,
    /// Старые копии без подключения — не свидетельство отзыва системного ключа.
    revoked: bool,
    /// После начала удаления нельзя отменой снова включить синхронизацию.
    pub committed: bool,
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

impl<B: Body> Doc<B> {
    fn synced_download(&self) -> bool {
        self.downloaded && !self.held() && self.link.as_ref().is_some_and(|l| {
            l.clean == Some(self.revision()) && l.held.is_none() && self.title == l.name
        })
    }
}

impl<B: Body> Library<B> {
    /// До подключения сервера: запретить прямую выгрузку копий Google и отказаться
    /// от дискового индекса Диска. При выходе окно предложит сохранить местные правки.
    pub fn with_google_controls(mut self) -> Self {
        self.controls.enabled = true;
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
            Ok(Some((false, true))) => {
                self.controls.reviewing = true;
                self.controls.committed = true;
                self.controls.settle = !self.docs.iter().any(Doc::google_origin);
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
        let mut lines = vec![tr!("Google access ended. Synced downloads are removed. Save any remaining changes before reconnecting.").into()];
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
        if !self.controls.reviewing || confirmed && self.next_copy().is_some() {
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
        for id in ids {
            if let Some(path) = self.file(&id) {
                let result = remove(&path.with_file_name(format!(".{id}.tmp"))).and_then(|()| remove(&path));
                if result.is_err() {
                    self.cleanup_error(retry);
                    return switched;
                }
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
        if !self.docs.iter().any(Doc::google_origin) {
            self.drive = None;
            self.drive_dirty = true;
        }
        self.save_now(now);
        if self.unsaved() {
            self.cleanup_error(retry);
        } else if !self.docs.iter().any(Doc::google_origin) {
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
