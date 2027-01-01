//! Разблокированная книга живёт только до закрытия. Даже в библиотеку с собственным
//! шифрованием не пишем ни тело книги, ни пароль, ни очередь повторной отправки.
use super::*;
use std::sync::{Arc, mpsc::TryRecvError};
use zeroize::Zeroizing;

#[derive(Clone)]
pub(crate) struct Source {
    pub path: String,
    pub local: Option<PathBuf>,
    pub account: Option<String>,
    pub stamp: Stamp,
}

struct Writing {
    seen: u64,
    shape: Option<Value>,
    result: Receiver<Result<Stamp, String>>,
}

pub(crate) struct Session {
    source: Source,
    password: Arc<Zeroizing<String>>,
    clean: u64,
    kept: bool,
    next: f64,
    first: Option<f64>,
    writing: Option<Writing>,
    error: Option<String>,
    pub show: bool,
}

impl Session {
    pub fn edited(&mut self, t: f64) {
        self.next = (t + IDLE).min(*self.first.get_or_insert(t) + LONGEST);
        self.error = None;
    }

    pub fn retry(&mut self) {
        self.error = None;
        self.next = 0.0;
    }
}

impl<B: Body> Doc<B> {
    pub(crate) fn unlock(&mut self, source: Source, password: Zeroizing<String>) {
        if source.local.is_none() {
            let mut link = FileLink::new(source.path.clone(), String::new(), self.title.clone(), true, source.stamp);
            link.clean = Some(self.seen);
            self.file = Some(link);
        }
        self.locked = Some(Session {
            source, password: Arc::new(password), clean: self.seen, kept: false,
            next: 0.0, first: None, writing: None, error: None, show: false,
        });
    }

    pub fn password_protected(&self) -> bool { self.locked.is_some() }

    /// Документы, для которых нужно отключить внешних помощников.
    pub fn private_document(&self) -> bool { self.password_protected() || self.google_origin() }

    /// Изменения, которые ещё не подтверждены записью в защищённый оригинал.
    pub fn pending_book(&self) -> bool {
        self.locked.as_ref().is_some_and(|s| s.writing.is_some() || s.clean != self.body.revision())
    }

    pub(super) fn book_status(&self) -> Option<Status> {
        let s = self.locked.as_ref()?;
        let bad = s.error.is_some();
        let text = if bad { tr!("Can’t save") }
            else if self.pending_book() { tr!("Saving protected spreadsheet…") }
            else { tr!("Saved with password") };
        Some(Status { text: text.into(), bad, more: bad })
    }
}

fn write<B: Body>(job: &Save, password: &str) -> Result<Stamp, String> {
    match save_with::<B>(job, Some(password)) {
        Ok(Saved::Done(stamp)) => Ok(stamp),
        Ok(Saved::Ready { .. }) => unreachable!(),
        Err(Fail::Changed) => Err(tr!("The original changed elsewhere. Reopen it to see the new version.").into()),
        Err(Fail::Refused(why)) => Err(why),
        Err(Fail::Disk(why)) => Err(why.text()),
    }
}

impl<B: Body> Library<B> {
    pub(crate) fn pending_books(&self) -> bool { self.docs.iter().any(Doc::pending_book) }

    pub(crate) fn book_error(&self) -> Option<(usize, &str)> {
        self.docs.iter().enumerate().find_map(|(i,d)| {
            let s = d.locked.as_ref()?;
            s.error.as_deref().filter(|_| s.show).map(|e| (i,e))
        })
    }

    pub(crate) fn show_book_error(&mut self) -> bool {
        for s in self.docs.iter_mut().filter_map(|d| d.locked.as_mut()) {
            if s.error.is_some() {
                s.show = true;
                self.closing = None;
                return true;
            }
        }
        false
    }

    pub(super) fn watch_books(&mut self, t: f64, tx: &mut Tx) -> bool {
        let mut changed = false;
        for d in &mut self.docs {
            let Some(s) = &mut d.locked else { continue };
            if let Some(w) = &s.writing {
                let result = match w.result.try_recv() {
                    Ok(r) => r,
                    Err(TryRecvError::Empty) => {
                        tx.wake_after(Duration::from_millis(100));
                        continue;
                    }
                    Err(TryRecvError::Disconnected) => Err(tr!("Can’t save").into()),
                };
                let w = s.writing.take().unwrap();
                changed = true;
                match result {
                    Ok(stamp) => {
                        s.clean = w.seen;
                        s.kept = true;
                        s.source.stamp = stamp;
                        if let Some(l) = &mut d.file {
                            l.stamp = stamp;
                            l.clean = Some(w.seen);
                        }
                        if let Some(shape) = w.shape { d.synced(&shape); }
                        tx.request_poll();
                    }
                    Err(why) => {
                        s.show = true;
                        s.error = Some(why);
                        self.closing = None;
                    }
                }
                continue;
            }
            if s.clean == d.seen || s.error.is_some() { continue; }
            if self.closing.is_none() && t < s.next {
                tx.wake_after(Duration::from_secs_f64(s.next - t));
                continue;
            }
            let at = if let Some(base) = &s.source.local {
                Some(Place::Disk(base.clone()))
            } else {
                d.file.as_ref().and_then(|l| match l.spot() {
                    Spot::Icloud => self.icloud.as_ref(),
                    Spot::Server => self.server.as_ref().filter(|c| {
                        matches!(&c.place, Place::Server(Some(server)) if s.source.account.as_ref() == Some(&server.to_text()))
                    }),
                }).map(|c| c.place.clone())
            };
            let Some((at, home)) = at.zip(self.folder.clone()) else {
                s.error = Some(tr!("Can’t reach the file").into());
                s.show = true;
                self.closing = None;
                changed = true;
                continue;
            };
            let job = Save {
                at, path: s.source.path.clone(), home, place: String::new(),
                body: d.body.save(), old: s.source.stamp, kept: s.kept, sole: true, sent: None,
            };
            let (send, result) = channel();
            s.first = None;
            s.writing = Some(Writing { seen: d.seen, shape: d.body.shape(), result });
            let password = s.password.clone();
            let ru = crate::lang::is_russian();
            thread::spawn(move || {
                let run = || write::<B>(&job, &password);
                let _ = send.send(if ru { crate::lang::in_russian(run) } else { run() });
                wake();
            });
            tx.wake_after(Duration::from_millis(100));
        }
        changed
    }
}
