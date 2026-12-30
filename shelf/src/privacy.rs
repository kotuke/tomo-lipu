//! Строгий режим по выбору приложения. Список Диска живёт только в памяти.
//! При отключении нельзя спутать единственную копию правок с кэшем Google.

use std::{fs, io, path::Path};

use crate::library::{Body, Doc, Library, Notice};
use crate::tr;

#[derive(Default)]
pub(crate) struct Controls {
    pub enabled: bool,
    pub reviewing: bool,
    pub expired: bool,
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
        if self.drive.is_none() && self.docs.iter().any(Doc::google_origin) {
            self.access_ended(None);
        }
        self
    }

    pub(crate) fn access_ended(&mut self, warning: Option<String>) {
        self.controls = Controls { enabled: true, reviewing: true, expired: true, settle: true, ..Default::default() };
        self.closing = None;
        self.asking = None;
        self.creating.clear();
        self.opening.clear();
        self.wanted = None;
        self.arrived.clear();
        self.drive = None;
        self.drive_dirty = true;
        self.due = Some(0.0);
        let mut lines = vec![tr!("Google access ended. Synced downloads are removed. Save any remaining changes before reconnecting.").into()];
        lines.extend(warning);
        self.notice = Some(Notice { title: tr!("Check Google access").into(), lines });
    }

    pub(crate) fn next_copy(&self) -> Option<&Doc<B>> {
        self.docs.iter().find(|d| d.google_origin() && !d.synced_download() && !self.controls.decisions.iter().any(|(id, revision, title, _)| {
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
        if !self.controls.expired {
            self.controls.reviewing = false;
        }
        self.controls.decisions.clear();
    }

    /// Без явного решения удаляем только заведомо синхронизированные загрузки, не исходники.
    /// Ошибка диска оставляет документ на полке для повторной попытки, а не скрывает его.
    pub(crate) fn clean_copies(&mut self, now: i64, confirmed: bool) -> bool {
        let mut switched = false;
        if !self.controls.reviewing || confirmed && self.next_copy().is_some() {
            return false;
        }
        let ids: Vec<_> = self.docs.iter().filter(|d| d.google_origin() && (confirmed || d.synced_download())).map(|d| d.id.clone()).collect();
        for id in ids {
            if let Some(path) = self.file(&id) {
                let result = remove(&path.with_file_name(format!(".{id}.tmp"))).and_then(|()| remove(&path));
                if let Err(e) = result {
                    self.notice = Some(Notice { title: tr!("Can’t delete: {}", e), lines: vec![tr!("Check the library folder and try again.").into()] });
                    return switched;
                }
            }
            switched |= self.remove(&id, now);
        }
        if !self.docs.iter().any(Doc::google_origin) {
            let expired = self.controls.expired;
            self.controls = Controls { enabled: true, ..Default::default() };
            if !expired { self.sign_out(); }
        } else if self.controls.expired {
            // Даже после перезапуска правки не должны попасть в новый аккаунт.
            for d in self.docs.iter_mut().filter(|d| d.link.is_some()) {
                d.from_google = true;
                d.link = None;
                d.dirty = true;
            }
        }
        self.save_now(now);
        switched
    }
}
