//! Связь полки с Google: когда проверять чужие правки, когда отправлять свои и что показать.

use std::time::Duration;

use rune::{Tx, WakeKey};

use crate::google::drive::{AGAIN, EVERY, SOON};
use crate::google::{ApiError, Cloud, Drive, Event, Google, IDLE, Job, LONGEST, Link, Opened, Side, Status, Trouble, Wish, full_name};
use crate::lang::{find, is_russian};
use crate::library::{Body, Doc, Library, Notice};

const SYNC: WakeKey = WakeKey::new(0x5359_4E43);
/// Перед отправкой смотрим, что в Google. Более старый взгляд уже не считается.
const FRESH: f64 = 2.0;

use crate::tr;

type Cl<B> = <B as Body>::Cloud;

/// Имя приложения на языке интерфейса.
fn title(app: &str) -> &str {
    if is_russian() { find(app).unwrap_or(app) } else { app }
}

type Browse<'a> = &'a mut dyn FnMut(&str) -> Result<(), String>;

fn notice(title: &str, line: impl Into<String>) -> Option<Notice> {
    Some(Notice { title: title.into(), lines: vec![line.into()] })
}

fn explain<B, C: Cloud<B>>(e: &ApiError) -> String {
    match e {
        ApiError::Offline => tr!("Can’t reach Google. Check the internet connection.").into(),
        ApiError::Busy => tr!("Google is busy. Try again in a minute.").into(),
        ApiError::SignIn => tr!("Sign in to Google again.").into(),
        ApiError::CopyRestricted => tr!("Google Drive didn’t confirm permission to download and copy this file. Check the owner’s settings.").into(),
        ApiError::Missing => tr!("The file was deleted, or access to it ended.").into(),
        // Текст Google называет выключенный API и даёт ссылку, где его включить.
        ApiError::Denied(why) if !why.is_empty() => why.clone(),
        ApiError::Denied(_) => tr!("This Google account can’t change the file.").into(),
        ApiError::Refused(why) => tr!("{} didn’t accept the request: {}", C::PRODUCT, why),
    }
}

/// Без доступа к файлу Google отвечает и «нет такого файла», и запретом. Выключенный API это другое:
/// о нём нужно рассказать словами самого Google.
fn unseen(e: ApiError) -> ApiError {
    match e {
        ApiError::Denied(why) if !why.contains("has not been used") => ApiError::Missing,
        e => e,
    }
}

impl<B: Body> Library<B> {
    pub(crate) fn sync(&mut self, t: f64, tx: &mut Tx) -> bool {
        let now = tx.unix_ms();
        let (changed, next) = self.advance(t, now, &mut |url| tx.open_url_redacted(url).map_err(|e| e.to_string()));
        if next.is_finite() {
            tx.wake_after_key(SYNC, Duration::from_secs_f64((next - t).max(0.0) + 0.001));
        }
        changed
    }

    /// Разбирает ответы Google и решает, что делать дальше. Отдаёт, пора ли перерисовать окно
    /// и когда заглянуть снова.
    fn advance(&mut self, t: f64, now: i64, browse: Browse) -> (bool, f64) {
        // На время работы вынимаем: обработчикам нужны и вход, и документы.
        let Some(mut g) = self.google.take() else { return (false, f64::INFINITY) };
        let mut changed = false;
        while let Some(e) = g.next_event() {
            self.on_event(&mut g, e, t, now, browse);
            changed = true;
        }
        // Окно, закрытое другими, может проспать сигнал фонового потока, а вход всегда идёт в браузере
        // поверх окна. Поэтому пока ждём ответ, заглядываем сами.
        let mut next = if g.is_waiting() { t + 1.0 } else { f64::INFINITY };
        if self.controls.blocked || self.controls.reviewing || g.signing_out || g.committing || g.is_signing() && g.is_draining() {
            self.google = Some(g);
            return (changed, next);
        }
        if let Some(d) = self.drive.as_mut().filter(|d| !d.busy) {
            if t >= d.next {
                d.busy = true;
                g.send::<B>(Job::List { mimes: B::mimes(), catalog: d.catalog, account: d.account.clone() });
            } else {
                next = next.min(d.next);
            }
        }
        for i in 0..self.docs.len() {
            next = next.min(self.step(&mut g, i, t));
        }
        self.google = Some(g);
        (changed, next)
    }

    /// Очередное действие для документа. Отдаёт время, когда к нему вернуться.
    fn step(&mut self, g: &mut Google<Cl<B>>, i: usize, t: f64) -> f64 {
        const NEVER: f64 = f64::INFINITY;
        let current = i == self.current;
        let d = &mut self.docs[i];
        if d.held() { return NEVER; }
        let Some(l) = &mut d.link else { return NEVER };
        if !l.account.is_empty() && self.drive.as_ref().is_none_or(|drive| !drive.account.eq_ignore_ascii_case(&l.account)) {
            l.trouble = Some(Trouble::SignIn);
            return NEVER;
        }
        if l.busy || l.held.is_some() || l.trouble == Some(Trouble::SignIn) {
            return NEVER;
        }
        let quiet = (l.last_edit + IDLE).min(l.first_edit.unwrap_or(l.last_edit) + LONGEST);
        let catalog = self.drive.as_ref().filter(|drive| drive.catalog);
        let writable = catalog.is_none_or(|drive| g.verified && drive.has(&l.file) && drive.can_edit(&l.file));
        let ours = l.clean != Some(d.seen) && l.refused != Some(d.seen) && writable;
        let looked = l.pulled.is_some_and(|p| t - p <= FRESH);
        // Сразу после запуска ещё не знаем, остались ли правки с прошлого раза: сверяемся без сети.
        if ours && (l.clean.is_none() && l.pulled.is_none() || looked && t >= quiet) {
            let mut put_back = false;
            let edits = l.base.edits(&l.tab, &mut d.body, &mut put_back);
            let seen = d.body.revision();
            if seen != d.seen {
                // Документ поправил сам себя, чтобы Google мог принять правки.
                d.seen = seen;
                d.dirty = true;
                self.refreshed |= current;
                self.due.get_or_insert(t);
            }
            if put_back {
                let line = tr!(
                    "{} can’t show complex tables, images and other special items, so they can only be removed in {}.",
                    title(g.app()),
                    d.body.product().unwrap_or(Cl::<B>::PRODUCT)
                );
                self.notice = notice(tr!("Some things were put back"), line);
            }
            let Some(edits) = edits else {
                l.clean = Some(d.seen);
                l.first_edit = None;
                return t;
            };
            if looked {
                l.busy = true;
                l.pulled = None;
                l.first_edit = None;
                g.send::<B>(Job::Push {
                    doc: d.id.clone(),
                    file: l.file.clone(),
                    tab: l.tab.clone(),
                    base: l.base.clone(),
                    edits,
                });
                return NEVER;
            }
            // Сверку с локальной базой прошли, но из сети ещё ничего не пришло.
            // Нельзя подставлять следующую ревизию в clean: после ещё одной правки
            // несохранённый документ выглядел бы готовым к удалению при отзыве.
            l.pulled = Some(f64::NEG_INFINITY);
        }
        let due = match (l.fails > 0, ours, current) {
            (true, true, _) | (true, _, true) => l.next,
            (_, true, _) => quiet,
            (_, _, true) => l.next,
            _ => return NEVER,
        };
        if t < due {
            return due;
        }
        l.busy = true;
        g.send::<B>(Job::Pull { doc: d.id.clone(), file: l.file.clone(), tab: l.tab.clone(), have: l.base.clone() });
        NEVER
    }

    fn on_event(&mut self, g: &mut Google<Cl<B>>, e: Event<Cl<B>>, t: f64, now: i64, browse: Browse) {
        let cant_connect = tr!("Can’t connect to Google");
        if (g.signing_out || self.controls.expired || self.controls.committed) && !matches!(e, Event::SignedOut(_)) {
            return;
        }
        match e {
            Event::SignedOut(warning) => {
                g.signing_out = false;
                if let Some(line) = warning {
                    if self.controls.committed {
                        self.review_sign_out(line);
                    } else {
                        self.notice = notice(tr!("Check Google access"), line);
                    }
                } else if self.controls.committed && self.controls.sign_out_warning.is_none() {
                    self.finish_cleanup();
                }
            }
            Event::AccessEnded(warning) => {
                if self.controls.enabled {
                    g.cancel_sign_in();
                    g.verified = false;
                    self.access_ended(warning);
                } else {
                    self.notice = notice(tr!("Check Google access"), warning.unwrap_or_else(|| tr!("Sign in to Google again.").into()));
                }
            }
            Event::Browse(url) => {
                if let Err(e) = browse(&url) {
                    g.cancel_sign_in();
                    self.notice = notice(cant_connect, tr!("The browser didn’t open: {}", e));
                }
            }
            Event::Authorized(grant) => {
                let catalog = g.wish == Some(Wish::Catalog) || self.catalog();
                g.signed();
                g.committing = true;
                g.send::<B>(Job::SaveLogin { grant, catalog });
            }
            Event::SignInFailed(why) => {
                g.committing = false;
                g.signed();
                g.wish = None;
                self.notice = notice(cant_connect, why);
            }
            Event::SignedIn(files, account) => {
                g.signed();
                self.controls.ask_copy = None;
                self.controls.exports.clear();
                g.verified = false;
                g.committing = false;
                let catalog = g.wish == Some(Wish::Catalog) || self.catalog();
                let reconnect = self.drive.is_none();
                for doc in &mut self.docs {
                    let Some(l) = &mut doc.link else { continue };
                    // После смены аккаунта прежние правки остаются отдельной местной копией.
                    if (!l.account.is_empty() && !l.account.eq_ignore_ascii_case(&account)) || (reconnect && l.account.is_empty()) {
                        doc.from_google = true;
                        doc.link = None;
                        doc.dirty = true;
                        continue;
                    }
                    l.account.clone_from(&account);
                    doc.from_catalog |= catalog;
                    doc.dirty = true;
                    l.pulled = None;
                    if l.trouble.is_some() || l.refused.is_some() {
                        // Доступ мог вернуться без новой локальной правки. Перед повторной
                        // отправкой сверяемся с облаком: за время входа файл мог измениться.
                        l.trouble = None;
                        l.refused = None;
                        l.refusals = 0;
                        l.fails = 0;
                        l.next = t;
                    }
                }
                let d = self.drive.get_or_insert_with(Drive::default);
                // Прежний список из окна выбора не подтверждает отсутствие файла в каталоге.
                if catalog && !d.catalog {
                    d.loaded = false;
                }
                d.catalog = catalog;
                d.account = account;
                d.trouble = None;
                d.next = t;
                d.await_files(files.clone());
                self.keep_drive();
                match (g.wish.take(), files.first()) {
                    (Some(Wish::Upload(id)), _) => self.create(g, &id),
                    // Остальные выбранные файлы ждут в боковой панели: открывать сразу все незачем.
                    (Some(Wish::Pick), Some(first)) => self.download(g, first, false),
                    _ => {}
                }
            }
            Event::Listed(got) => {
                // Пока список шёл, из Google могли выйти.
                let Some(d) = &mut self.drive else { return };
                d.busy = false;
                match got {
                    Ok(l) => {
                        g.verified = true;
                        d.fill(l);
                        if d.catalog {
                            // Заголовки уже открытых файлов участвуют в поиске наравне с новыми.
                            // При переименовании не скачиваем документы ради одного названия.
                            for doc in &mut self.docs {
                                let Some(link) = &mut doc.link else { continue };
                                let Some(item) = d.item(&link.file) else { continue };
                                if link.sole && doc.title == link.name && link.name != item.name {
                                    doc.title.clone_from(&item.name);
                                    link.name.clone_from(&item.name);
                                    doc.dirty = true;
                                }
                                if !d.can_edit(&link.file) {
                                    link.pulled = None;
                                } else if link.trouble == Some(Trouble::Missing) {
                                    // Доступ мог вернуться раньше следующей попытки чтения.
                                    link.next = t;
                                }
                            }
                        }
                        d.trouble = None;
                        d.next = t + if d.is_short() { SOON } else { EVERY };
                        self.keep_drive();
                    }
                    Err(e) => {
                        d.next = if e == ApiError::SignIn { f64::INFINITY } else { t + AGAIN };
                        d.trouble = Some(e);
                    }
                }
            }
            Event::AskCopy { file, title } => {
                self.opening.retain(|f| *f != file);
                if self.is_wanted(&file) && !self.controls.reviewing {
                    self.controls.ask_copy = Some((file, title));
                }
            }
            Event::ExportChecked(export, result) => match result {
                Ok(()) => self.controls.exports.push(export),
                Err(e) => self.notice = notice(tr!("Can’t export"), explain::<B, Cl<B>>(&e)),
            },
            Event::Opened { file, found } => {
                self.opening.retain(|f| *f != file);
                match found {
                    Ok(o) => self.arrived.push((file, o)),
                    Err(e) => {
                        let e = unseen(e);
                        self.notice = notice(tr!("Can’t open the file"), explain::<B, Cl<B>>(&e));
                        if let Some(d) = self.drive.as_mut().filter(|_| e == ApiError::SignIn) {
                            d.trouble = Some(e);
                        }
                    }
                }
            }
            Event::Created { doc, made } => self.created(&doc, made, t),
            Event::Pulled { doc, got } => {
                let Some(i) = self.position(&doc) else { return };
                let Some(l) = &mut self.docs[i].link else { return };
                l.busy = false;
                match got {
                    Ok(p) => {
                        l.fails = 0;
                        l.next = t + l.pause(t);
                        l.pulled = Some(t);
                        if !matches!(l.trouble, Some(Trouble::Refused(_) | Trouble::Denied(_))) {
                            l.trouble = None;
                        }
                        self.retitle(g, i, &p.title, &p.tab, t);
                        if let Some(state) = p.state {
                            self.take_in(i, state, None, t, now);
                        }
                    }
                    Err(e) => {
                        let e = unseen(e);
                        // При смене прав отказ может прийти раньше списка. Повторные
                        // отказы по тому же файлу не должны запускать цикл запросов.
                        if e == ApiError::Missing && l.trouble != Some(Trouble::Missing)
                            && let Some(d) = &mut self.drive
                            && d.catalog && d.has(&l.file) && d.trouble.is_none()
                        {
                            d.next = 0.0;
                        }
                        l.fail(e, t);
                    }
                }
            }
            Event::Pushed { doc, after, shape, done } => {
                let Some(i) = self.position(&doc) else { return };
                if let Some(shape) = shape.filter(|_| done.is_ok()) {
                    self.docs[i].synced(&shape);
                }
                let seen = self.docs[i].seen;
                let Some(l) = &mut self.docs[i].link else { return };
                l.busy = false;
                match done {
                    Ok(fresh) => {
                        l.fails = 0;
                        l.refusals = 0;
                        l.trouble = None;
                        l.active = t;
                        l.next = t + l.pause(t);
                        l.base = after;
                        // Сверка без сети: пока отправляли, документ могли править дальше.
                        l.clean = None;
                        self.keep_soon(i, t);
                        if let Some(p) = fresh {
                            self.retitle(g, i, &p.title, &p.tab, t);
                            if let Some(state) = p.state {
                                self.take_in(i, state, None, t, now);
                            }
                        }
                    }
                    // Файл мог уйти вперёд, пока мы собирались: один раз смотрим заново.
                    Err(ApiError::Refused(_)) if l.refusals == 0 => {
                        l.refusals = 1;
                        l.next = t;
                    }
                    Err(e) => {
                        if matches!(e, ApiError::Refused(_) | ApiError::Denied(_)) {
                            l.refused = Some(seen);
                        }
                        l.fail(e, t);
                    }
                }
            }
            Event::Renamed { doc, title, done } => {
                let Some(i) = self.position(&doc) else { return };
                let d = &mut self.docs[i];
                let Some(l) = &mut d.link else { return };
                l.busy = false;
                match done {
                    Ok(()) => l.name = title,
                    Err(ApiError::Offline | ApiError::Busy) => l.next = t + 5.0,
                    // При invalid_grant следом придёт AccessEnded. Не стираем единственную
                    // местную правку до проверки, можно ли убрать копию без экспорта.
                    Err(ApiError::SignIn) => l.fail(ApiError::SignIn, t),
                    Err(e) => {
                        if d.title == title { d.title.clone_from(&l.name); }
                        self.notice = notice(tr!("Can’t rename the file"), explain::<B, Cl<B>>(&e));
                    }
                }
                self.keep_soon(i, t);
            }
        }
    }

    /// Документ был одной вкладкой файла, а теперь в нём все: соседние больше не нужны.
    fn join(&mut self, i: usize, now: i64) {
        let d = &mut self.docs[i];
        let Some(l) = &mut d.link else { return };
        l.tab.clear();
        l.sole = true;
        // Название станет именем файла при следующем взгляде. Своё имя вкладки файл не переименует.
        d.title.clone_from(&l.name);
        let (id, file) = (d.id.clone(), l.file.clone());
        // Те, где есть неотправленные правки, сначала отправят их и придут сюда сами.
        let twin = |d: &Doc<B>| d.id != id && !d.held() && d.link.as_ref().is_some_and(|l| l.file == file && !l.busy && l.clean == Some(d.seen));
        let gone: Vec<String> = self.docs.iter().filter(|d| twin(d)).map(|d| d.id.clone()).collect();
        for id in gone {
            self.discard(&id, now);
        }
    }

    fn keep_soon(&mut self, i: usize, t: f64) {
        self.docs[i].dirty = true;
        self.due.get_or_insert(t + 0.3);
    }

    /// Сводит название с Google: чужое переименование принимаем, своё отправляем.
    fn retitle(&mut self, g: &mut Google<Cl<B>>, i: usize, file: &str, tab: &str, t: f64) {
        let d = &mut self.docs[i];
        let Some(l) = &mut d.link else { return };
        let title = full_name(l.sole, file, tab);
        if title != l.name {
            if d.title == l.name {
                d.title.clone_from(&title);
            }
            l.name = title;
            d.dirty = true;
            self.due.get_or_insert(t);
        }
        if d.title != l.name && l.sole && !self.drive.as_ref().is_some_and(|drive| drive.catalog) {
            l.busy = true;
            g.send::<B>(Job::Rename { doc: d.id.clone(), file: l.file.clone(), title: d.title.clone() });
        }
    }

    /// Переносит состояние из Google в документ. Столкновения откладывает до ответа пользователя.
    fn take_in(&mut self, i: usize, state: Cl<B>, side: Option<Side>, t: f64, now: i64) {
        let current = i == self.current;
        let d = &mut self.docs[i];
        let held = d.held();
        let Some(l) = &mut d.link else { return };
        if held || Cl::<B>::is_busy(&d.body) {
            // `base` прежний, поэтому следующий взгляд вернёт то же самое.
            l.pulled = None;
            l.next = t + 1.0;
            return;
        }
        let was_clean = l.clean == Some(d.seen);
        match l.base.merge(&state, &mut d.body, side) {
            Ok(()) => {
                l.base = state;
                let seen = d.body.revision();
                if seen != d.seen {
                    d.seen = seen;
                    d.modified = now;
                    l.active = t;
                }
                l.clean = was_clean.then_some(seen);
                self.refreshed |= current;
                let joined = !l.tab.is_empty() && l.base.is_whole();
                self.keep_soon(i, t);
                if joined {
                    self.join(i, now);
                }
            }
            Err(lines) => {
                l.held = Some((state, lines));
                l.asking = true;
            }
        }
    }

    fn created(&mut self, doc: &str, made: Result<(String, Opened<Cl<B>>), ApiError>, t: f64) {
        self.creating.retain(|id| id != doc);
        match made {
            Ok((file, o)) => {
                let Some(i) = self.position(doc) else { return };
                let Some(tab) = o.tabs.into_iter().next() else { return };
                let mut link = Link::new(file, tab.id, o.title, true, tab.state);
                link.active = t;
                if let Some(d) = &mut self.drive {
                    if d.catalog {
                        d.await_files(vec![link.file.clone()]);
                    }
                    d.next = t;
                    link.account.clone_from(&d.account);
                    self.docs[i].from_catalog |= d.catalog;
                }
                self.docs[i].link = Some(link);
                self.keep_soon(i, t);
            }
            Err(ApiError::SignIn) => {
                self.asking = Some(Wish::Upload(doc.to_owned()));
            }
            Err(e) => self.notice = notice(tr!("Can’t save to Google Drive"), explain::<B, Cl<B>>(&e)),
        }
    }

    fn create(&mut self, g: &mut Google<Cl<B>>, id: &str) {
        let Some(d) = self.docs.iter().find(|d| d.id == id && !d.password_protected() && !d.held() && d.link.is_none() && d.file.is_none() && d.upload.is_none()) else { return };
        if !self.creating.iter().any(|c| c == id) {
            self.creating.push(id.to_owned());
            g.send::<B>(Job::Create { doc: id.to_owned(), title: d.title.clone(), kind: d.body.kind() });
        }
    }

    /// Кладёт на полку файл, пришедший из Google. Уже открытые вкладки просто показывает.
    pub(crate) fn admit(&mut self, file: String, found: Opened<Cl<B>>, now: i64) {
        let sole = found.tabs.len() == 1;
        if let Some(d) = self.drive.as_mut().filter(|_| !sole) {
            d.unfold(&file);
            self.keep_drive();
        }
        let mut lines = Vec::new();
        for tab in found.tabs.into_iter().rev() {
            let about = if sole { String::new() } else { format!("{}: ", tab.title) };
            lines.splice(0..0, tab.notes.into_iter().map(|n| format!("{about}{n}")));
            let known = |l: &Link<Cl<B>>| l.file == file && l.tab == tab.id;
            if let Some(i) = self.docs.iter().position(|d| d.link.as_ref().is_some_and(known)) {
                self.current = i;
                continue;
            }
            let name = full_name(sole, &found.title, &tab.title);
            self.insert(name.clone(), tab.state.body(), now);
            let d = &mut self.docs[0];
            let mut link = Link::new(file.clone(), tab.id, name, sole, tab.state);
            if let Some(drive) = &self.drive {
                link.account.clone_from(&drive.account);
                d.from_catalog = drive.catalog;
            }
            link.clean = Some(d.seen);
            d.downloaded = true;
            d.link = Some(link);
        }
        if !lines.is_empty() {
            self.notice = Some(Notice { title: tr!("Some things aren’t shown here").into(), lines });
        }
    }

    // --- Действия пользователя ----------------------------------------------------------------------

    /// Есть ли смысл говорить о Google: без файла клиента войти нельзя.
    pub(crate) fn has_google(&self) -> bool {
        self.google.as_ref().is_some_and(Google::has_client)
    }

    /// Подключённый Диск, чьё дерево видно в боковой панели.
    pub fn drive(&self) -> Option<&Drive> {
        self.drive.as_ref()
    }

    pub(crate) fn catalog(&self) -> bool {
        self.drive.as_ref().is_some_and(|d| d.catalog)
    }

    pub(crate) fn offer_catalog(&self) -> bool {
        !self.catalog() && self.google.as_ref().is_some_and(|g| g.allow_catalog && g.has_client())
    }

    pub(crate) fn can_rename_google(&self, i: usize) -> bool {
        !self.docs[i].password_protected() && (!self.catalog() || self.docs[i].link.is_none())
    }

    pub(crate) fn google_read_only(&self, i: usize) -> bool {
        self.docs[i].link.as_ref().is_some_and(|l| self.drive.as_ref().is_some_and(|d| d.read_only(&l.file)))
    }

    /// Предлагать ли подключить Google. Пока вход открыт в браузере, об этом говорит строка внизу.
    pub(crate) fn can_connect(&self) -> bool {
        !self.controls.blocked && !self.controls.reviewing && self.drive.is_none() && self.google.as_ref().is_some_and(|g| g.has_client() && !g.is_signing() && !g.committing && !g.signing_out)
    }

    fn keep_drive(&mut self) {
        self.drive_dirty = true;
        self.due = Some(0.0);
    }

    pub(crate) fn toggle(&mut self, folder: &str) {
        if let Some(d) = &mut self.drive {
            d.toggle(folder);
            self.keep_drive();
        }
    }

    pub(crate) fn refresh_drive(&mut self) {
        if let Some(d) = &mut self.drive {
            d.next = 0.0;
        }
    }

    /// Скачивает файл из списка. Покажет его, только если пользователь дождётся на том же документе.
    pub(crate) fn fetch(&mut self, file: &str) {
        if self.controls.blocked || self.controls.reviewing { return; }
        let Some(mut g) = self.google.take() else { return };
        self.download(&mut g, file, false);
        self.google = Some(g);
        self.reveal(file);
    }

    pub(crate) fn confirm_copy(&mut self) {
        let Some((file, _)) = self.controls.ask_copy.take() else { return };
        if self.controls.reviewing || self.controls.blocked || !self.is_wanted(&file) { return; }
        let Some(mut g) = self.google.take() else { return };
        if !g.is_signing() && !g.signing_out && !g.committing {
            self.download(&mut g, &file, true);
        }
        self.google = Some(g);
    }

    fn download(&mut self, g: &mut Google<Cl<B>>, file: &str, confirmed: bool) {
        self.controls.ask_copy = None;
        self.wanted = Some((file.to_owned(), self.docs[self.current].id.clone()));
        if !self.opening.iter().any(|f| f == file) {
            self.opening.push(file.to_owned());
            g.send::<B>(Job::Open { file: file.to_owned(), confirmed });
        }
    }

    pub(crate) fn reveal(&mut self, file: &str) {
        if let Some(d) = &mut self.drive {
            d.reveal(file);
            self.keep_drive();
        }
    }

    pub(crate) fn is_wanted(&self, file: &str) -> bool {
        self.wanted.as_ref().is_some_and(|(f, doc)| f == file && *doc == self.doc().id)
    }

    pub(crate) fn drive_trouble(&mut self) {
        if let Some(e) = self.drive.as_ref().and_then(|d| d.trouble.as_ref()) {
            self.notice = notice(tr!("Can’t list the files in Google Drive"), explain::<B, Cl<B>>(e));
            self.refresh_drive();
        }
    }

    /// Работает ли сейчас вход в Google.
    fn is_connected(&self) -> bool {
        self.drive.as_ref().is_some_and(|d| d.trouble != Some(ApiError::SignIn))
    }

    /// Начинает то, для чего нужен Google. Перед входом сначала объясняет, что будет: окно с вопросом
    /// покажет `asking`, а продолжит [`Self::proceed`].
    pub(crate) fn wish(&mut self, wish: Wish) {
        if self.controls.sign_out_warning.is_some() {
            self.controls.check_later = false;
            return;
        }
        let Some(mut g) = self.google.take() else { return };
        if self.controls.blocked || self.controls.reviewing || g.signing_out || g.committing || wish == Wish::Catalog && !g.allow_catalog {
            self.google = Some(g);
            return;
        }
        if g.has_client() {
            match wish {
                Wish::Pick if self.catalog() => self.refresh_drive(),
                // После выхода нельзя использовать оставшийся в хранилище ключ,
                // даже если прежний клиент сохранил его без метки аккаунта.
                Wish::Upload(_) if self.controls.enabled && !self.is_connected() => self.asking = Some(wish),
                // Возможно, вход уже есть. Если нет, о нём спросит `created`.
                Wish::Upload(id) => self.create(&mut g, &id),
                // Даже повторный Picker требует prompt=consent. Сначала показываем объяснение.
                wish => self.asking = Some(wish),
            }
        } else {
            self.notice = notice(tr!("Google isn’t available"), tr!("This copy of {} was built without Google access.", title(g.app())));
        }
        self.google = Some(g);
    }

    /// Человек прочитал объяснение и согласился открыть браузер.
    pub(crate) fn proceed(&mut self) {
        if self.controls.blocked || self.controls.reviewing { return; }
        let Some(mut g) = self.google.take() else { return };
        if let Some(wish) = self.asking.take() {
            self.sign_in(&mut g, wish);
        }
        self.google = Some(g);
    }

    fn sign_in(&self, g: &mut Google<Cl<B>>, wish: Wish) {
        let catalog = wish == Wish::Catalog || self.catalog();
        g.sign_in(wish, self.drive.as_ref().map_or("", |d| &d.account), catalog, &B::mimes());
    }

    pub(crate) fn sign_out(&mut self) {
        let Some(g) = &mut self.google else { return };
        if g.signing_out { return; }
        g.cancel_sign_in();
        self.closing = None;
        g.signing_out = true;
        g.committing = false;
        g.verified = false;
        g.send::<B>(Job::SignOut);
        self.opening.clear();
        self.creating.clear();
        self.arrived.clear();
        self.controls.ask_copy = None;
        self.controls.exports.clear();
        self.asking = None;
        for doc in &mut self.docs {
            let Some(l) = doc.link.as_mut() else { continue };
            if let Some(drive) = &self.drive {
                l.account.clone_from(&drive.account);
                doc.from_catalog |= drive.catalog;
                doc.dirty = true;
            }
            l.busy = false;
            l.trouble = Some(Trouble::SignIn);
        }
        self.drive = None;
        self.keep_drive();
    }

    /// Документ остаётся на этом компьютере, файл в Google, iCloud или на сервере больше не меняется.
    pub(crate) fn unlink(&mut self, id: &str) {
        if let Some(d) = self.docs.iter_mut().find(|d| d.id == id) {
            d.from_google |= d.link.is_some();
            d.link = None;
            d.file = None;
            d.dirty = true;
            self.due = Some(0.0);
        }
    }

    pub(crate) fn resolve(&mut self, side: Side, t: f64, now: i64) {
        self.resolve_file(side, t, now);
        let i = self.current;
        let Some(l) = &mut self.docs[i].link else { return };
        l.asking = false;
        if let Some((state, _)) = l.held.take() {
            self.take_in(i, state, Some(side), t, now);
            if let Some(l) = &mut self.docs[i].link {
                l.pulled = None;
                l.next = t;
            }
        }
    }

    pub(crate) fn postpone(&mut self) {
        let i = self.current;
        if let Some(l) = &mut self.docs[i].link {
            l.asking = false;
        }
        self.postpone_file();
    }

    /// Столкновения, о которых сейчас спрашивает окно.
    pub(crate) fn clash(&self) -> Option<&[String]> {
        let l = self.doc().link.as_ref().filter(|l| l.asking)?;
        l.held.as_ref().map(|(_, lines)| lines.as_slice())
    }

    pub(crate) fn is_ahead(&self, i: usize) -> bool {
        let d = &self.docs[i];
        d.link.as_ref().is_some_and(|l| l.clean != Some(d.seen))
    }

    /// Осталось ли что отправить или дождаться, пока приложение закрывается.
    pub(crate) fn is_unsent(&self) -> bool {
        self.pending_books() || self.is_file_unsent() || (0..self.docs.len()).any(|i| {
            let l = self.docs[i].link.as_ref();
            !self.docs[i].held() && self.is_ahead(i) && !self.google_read_only(i) && l.is_some_and(|l| l.trouble.is_none() && l.fails == 0 && l.held.is_none())
        })
    }

    /// Отправка без ожидания паузы: приложение закрывается.
    pub(crate) fn hurry(&mut self) {
        // Незавершённую правку вправе отпустить только тот, кто её начал.
        self.hurry_files();
        for l in self.docs.iter_mut().filter_map(|d| d.link.as_mut()) {
            l.last_edit = f64::NEG_INFINITY;
            l.first_edit = None;
        }
    }

    /// Что сейчас говорит строка о Google, для тестов.
    #[doc(hidden)]
    pub fn status_text(&self) -> String {
        self.status().map(|s| s.text).unwrap_or_default()
    }

    pub(crate) fn status(&self) -> Option<Status> {
        let calm = |text: String| Some(Status { text, bad: false, more: false });
        let act = |text: &str, bad: bool| Some(Status { text: text.into(), bad, more: true });
        if self.doc().needs_review() {
            return act(tr!("Review unfinished changes"), true);
        }
        if self.google.as_ref().is_some_and(Google::is_signing) {
            return act(tr!("Finish in your browser. Cancel"), false);
        }
        let d = self.doc();
        if self.creating.contains(&d.id) {
            return calm(tr!("Saving to Google Drive…").into());
        }
        let Some(l) = &d.link else { return self.file_status() };
        let ahead = self.is_ahead(self.current);
        let read_only = || calm(tr!("Google Drive: read only").into());
        match &l.trouble {
            _ if l.held.is_some() => act(tr!("Choose which changes to keep"), true),
            Some(Trouble::SignIn) => act(tr!("Sign in to Google again"), true),
            Some(Trouble::Offline) if ahead => act(tr!("Offline. Changes are kept here"), false),
            Some(Trouble::Offline) => act(tr!("Offline"), false),
            Some(Trouble::Missing) => {
                // read_only защищает и исчезнувшие файлы. Для статуса нужно
                // подтверждение, что файл по-прежнему есть в каталоге.
                if let Some(drive) = &self.drive
                    && drive.catalog && drive.has(&l.file) && drive.trouble.is_none()
                {
                    if self.google.as_ref().is_some_and(|g| g.verified) && !drive.can_edit(&l.file) {
                        return read_only();
                    }
                    if drive.busy || drive.next == 0.0 || l.busy {
                        return calm(tr!("Checking Google Drive…").into());
                    }
                }
                act(tr!("Not found in Google Drive"), true)
            }
            Some(Trouble::CopyRestricted) => act(tr!("Google Drive: copying restricted"), true),
            Some(Trouble::Denied(_)) => act(tr!("Google denied access"), true),
            Some(Trouble::Refused(_)) => act(tr!("Changes weren’t accepted"), true),
            None if self.google_read_only(self.current) => read_only(),
            None if ahead => calm(tr!("Saving to Google Drive…").into()),
            None => calm(tr!("Saved in {}", d.product().unwrap_or(Cl::<B>::PRODUCT))),
        }
    }

    pub(crate) fn status_press(&mut self) {
        if self.doc().needs_review() {
            return self.doc_mut().show_review(true);
        }
        if let Some(g) = self.google.as_mut().filter(|g| g.is_signing()) {
            return g.cancel_sign_in();
        }
        let i = self.current;
        let catalog = self.catalog();
        let Some(l) = &mut self.docs[i].link else { return self.file_status_press() };
        if l.held.is_some() {
            l.asking = true;
            return;
        }
        let said = |e: ApiError| explain::<B, Cl<B>>(&e);
        let (title, line) = match l.trouble.clone() {
            Some(Trouble::SignIn) => return self.wish(Wish::SignIn),
            Some(Trouble::Missing) if catalog => (tr!("Not found in Google Drive"), said(ApiError::Missing)),
            Some(Trouble::Missing) => {
                let file = l.file.clone();
                return self.wish(Wish::Again(file));
            }
            Some(Trouble::Offline) => {
                (tr!("You’re offline"), tr!("Keep working: changes are saved on this Mac and go to Google when the connection is back.").into())
            }
            Some(Trouble::CopyRestricted) => (tr!("Google Drive: copying restricted"), said(ApiError::CopyRestricted)),
            Some(Trouble::Denied(why)) => (tr!("Google denied access"), said(ApiError::Denied(why))),
            Some(Trouble::Refused(why)) => (tr!("Changes weren’t accepted"), said(ApiError::Refused(why))),
            None => return,
        };
        l.next = 0.0;
        l.refused = None;
        self.notice = notice(title, line);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;
    use std::sync::{LazyLock, Mutex};
    use std::time::Instant;

    use rune::credentials::Credentials;
    use rune::rune_json::Value;

    use super::*;
    use crate::google::drive::tests::listing;
    use crate::google::{Api, Client, Edits, Hosts, Pulled, Tab};
    use crate::library::Doc;
    use crate::library::tests::{Note, Temp};

    /// Google из одной таблицы в памяти: проверяем порядок действий, а не сами запросы.
    #[derive(Default)]
    struct Server {
        files: BTreeMap<String, (String, String)>,
        fail: BTreeMap<String, ApiError>,
        pushes: BTreeMap<String, usize>,
        reject_once: BTreeMap<String, ApiError>,
    }

    static SERVER: LazyLock<Mutex<Server>> = LazyLock::new(Mutex::default);

    fn server<T>(f: impl FnOnce(&mut Server) -> T) -> T {
        f(&mut SERVER.lock().unwrap())
    }

    #[derive(Clone, PartialEq, Debug)]
    pub(crate) struct Sky(String);

    impl Cloud<Note> for Sky {
        // В имитаторе Диска заметкам соответствуют Google Документы.
        const MIME: &'static str = "application/vnd.google-apps.document";
        const PRODUCT: &'static str = "Google Notes";

        fn save(&self) -> Value {
            self.0.clone().into()
        }
        fn load(v: &Value) -> Option<Self> {
            Some(Self(v.as_str()?.into()))
        }
        fn url(file: &str, _: &str) -> String {
            file.into()
        }
        fn create(_: &Api, title: &str) -> Result<String, ApiError> {
            let file = format!("new-{title}");
            server(|s| s.files.insert(file.clone(), (title.into(), String::new())));
            Ok(file)
        }
        fn open(_: &Api, file: &str) -> Result<Opened<Self>, ApiError> {
            let (title, text) = server(|s| s.files.get(file).cloned()).ok_or(ApiError::Missing)?;
            let tab = Tab { id: "0".into(), title: title.clone(), state: Self(text), notes: vec![] };
            Ok(Opened { title, tabs: vec![tab] })
        }
        fn pull(api: &Api, file: &str, _: &str, have: &Self) -> Result<Pulled<Self>, ApiError> {
            if let Some(e) = server(|s| s.fail.get(file).cloned()) {
                return Err(e);
            }
            let o = Self::open(api, file)?;
            Ok(Pulled { title: o.title, tab: String::new(), state: o.tabs.into_iter().next().map(|t| t.state).filter(|s| s != have) })
        }
        fn push(&self, _: &Api, file: &str, requests: Vec<Value>) -> Result<(), ApiError> {
            server(|s| {
                *s.pushes.entry(file.into()).or_default() += 1;
                if let Some(e) = s.reject_once.remove(file) {
                    return Err(e);
                }
                let (_, text) = s.files.get_mut(file).ok_or(ApiError::Missing)?;
                *text = requests[0].as_str().unwrap().to_owned();
                Ok(())
            })
        }
        fn body(&self) -> Note {
            Note(self.0.clone())
        }
        fn merge(&self, remote: &Self, body: &mut Note, side: Option<Side>) -> Result<(), Vec<String>> {
            if body.0 == self.0 || side == Some(Side::Google) {
                body.0.clone_from(&remote.0);
            } else if remote.0 != self.0 && remote.0 != body.0 && side.is_none() {
                return Err(vec![format!("{} / {}", body.0, remote.0)]);
            }
            Ok(())
        }
        fn edits(&self, _: &str, body: &mut Note, _: &mut bool) -> Option<Edits<Self>> {
            (body.0 != self.0).then(|| Edits { requests: vec![body.0.clone().into()], after: Self(body.0.clone()), shape: None })
        }
    }

    /// Полка с одним документом, связанным с файлом `file`.
    fn linked(dir: &Temp, file: &str, text: &str) -> Library<Note> {
        server(|s| s.files.insert(file.into(), ("Plan".into(), text.into())));
        let mut lib = dir.open();
        lib.drive = Some(Drive::default());
        lib.docs.clear();
        lib.docs.push(Doc::new("other", "Other", 0, Note("local".into())));
        lib.current = 0;
        connect(&mut lib);
        let api = Api::new(Hosts::local(1), crate::google::Keys::new(Credentials::memory(), "Test"));
        lib.admit(file.into(), Sky::open(&api, file).unwrap(), 1);
        lib
    }

    fn connect(lib: &mut Library<Note>) {
        let client = Client { id: "id".into(), secret: "secret".into() };
        lib.google = Some(Google::with("Test", Some(client), Hosts::local(1), Credentials::memory()));
    }

    /// Крутит часы полки, пока не наступит `done`: ответы приходят из другого потока.
    fn run(lib: &mut Library<Note>, t: &mut f64, done: impl Fn(&Library<Note>) -> bool) {
        let limit = Instant::now() + Duration::from_secs(5);
        while !done(lib) {
            assert!(Instant::now() < limit, "не дождались, статус: {:?}", lib.status().map(|s| s.text));
            *t += 0.05;
            pass(lib, *t);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn pass(lib: &mut Library<Note>, t: f64) {
        lib.notice(t, 7);
        lib.advance(t, 7, &mut |_| Ok(()));
    }

    fn text(file: &str) -> String {
        server(|s| s.files[file].1.clone())
    }

    fn says(lib: &Library<Note>, s: &str) -> bool {
        lib.status().is_some_and(|x| x.text.starts_with(s))
    }

    #[test]
    fn edits_go_to_google_after_a_pause_and_come_back_from_it() {
        let dir = Temp::new("sync-both");
        let mut lib = linked(&dir, "both", "one");
        let mut t = 0.0;
        assert!(says(&lib, "Saved in Google Notes"));
        lib.doc_mut().0.push_str(" two");
        pass(&mut lib, t);
        assert!(says(&lib, "Saving"));
        assert_eq!(text("both"), "one", "без паузы не отправляем");
        run(&mut lib, &mut t, |l| says(l, "Saved"));
        assert!(t >= IDLE, "{t}");
        assert_eq!(text("both"), "one two");
        server(|s| s.files.insert("both".into(), ("New plan".into(), "theirs!".into())));
        run(&mut lib, &mut t, |l| l.doc().0 == "theirs!");
        assert_eq!(lib.doc().title, "New plan");
        assert_eq!(server(|s| s.pushes["both"]), 1, "чужую правку назад не отправляем");
        // Со своим названием ничего не случилось: переименование ушло бы запросом к Drive.
        assert!(says(&lib, "Saved"));
    }

    #[test]
    fn google_waits_for_an_explicit_choice_after_a_crash() {
        let dir = Temp::new("sync-interrupted");
        let mut lib = linked(&dir, "interrupted", "one");
        lib.hold_back(Some(lib.doc().id.clone()));
        lib.doc_mut().0.push_str(" partial");
        lib.save_now(9);
        drop(lib);
        let mut lib = dir.open();
        connect(&mut lib);
        let id = lib.current;
        lib.current = lib.position("other").unwrap();
        for t in 1..30 {
            pass(&mut lib, f64::from(t));
        }
        assert!(!lib.is_unsent());
        assert_eq!(text("interrupted"), "one");
        lib.current = id;
        assert!(lib.doc().reviewing());
        lib.decide(true);
        let mut t = 30.0;
        run(&mut lib, &mut t, |l| !l.is_ahead(id));
        assert_eq!(text("interrupted"), "one partial");
    }

    #[test]
    fn unsent_edits_survive_a_restart() {
        let dir = Temp::new("sync-restart");
        let mut lib = linked(&dir, "restart", "one");
        let mut t = 0.0;
        server(|s| s.fail.insert("restart".into(), ApiError::Offline));
        lib.doc_mut().0.push_str(" more");
        run(&mut lib, &mut t, |l| says(l, "Offline. Changes"));
        assert!(!lib.is_unsent(), "без сети закрытие не должно ждать");
        lib.save_now(9);
        drop(lib);
        server(|s| s.fail.remove("restart"));
        let mut lib = dir.open();
        connect(&mut lib);
        let mut t = 0.0;
        let id = lib.docs.iter().position(|d| d.link.is_some()).unwrap();
        // Документ с правками даже не открыт.
        lib.current = 1 - id;
        run(&mut lib, &mut t, |l| !l.is_ahead(id));
        assert_eq!(text("restart"), "one more");
    }

    #[test]
    fn signing_in_again_sends_the_rejected_edit_without_retyping_it() {
        let file = "denied-then-signed-in";
        let dir = Temp::new(file);
        let mut lib = linked(&dir, file, "one");
        server(|s| s.reject_once.insert(file.into(), ApiError::Denied("no access".into())));
        let mut t = 0.0;
        lib.doc_mut().0.push_str(" two");
        run(&mut lib, &mut t, |l| says(l, "Google denied access"));
        assert_eq!(text(file), "one");
        let mut g = lib.google.take().unwrap();
        lib.on_event(&mut g, Event::SignedIn(Vec::new(), "alex@example.com".into()), t, 0, &mut |_| Ok(()));
        lib.google = Some(g);
        run(&mut lib, &mut t, |l| says(l, "Saved"));
        assert_eq!(text(file), "one two");
        assert_eq!(server(|s| s.pushes[file]), 2);
    }

    #[test]
    fn a_changed_sheet_between_pull_and_push_goes_through_conflict_resolution() {
        let file = "busy-before-write";
        let dir = Temp::new(file);
        let mut lib = linked(&dir, file, "initial");
        server(|s| s.reject_once.insert(file.into(), ApiError::Busy));
        let mut t = 0.0;
        lib.doc_mut().0 = "1300".into();
        run(&mut lib, &mut t, |_| server(|s| s.pushes.contains_key(file)));
        server(|s| s.files.get_mut(file).unwrap().1 = "1250".into());
        run(&mut lib, &mut t, |l| l.clash().is_some());
        assert_eq!(text(file), "1250");
        assert_eq!(lib.doc().0, "1300");
        lib.resolve(Side::Google, t, 0);
        run(&mut lib, &mut t, |l| says(l, "Saved"));
        assert_eq!(server(|s| s.pushes[file]), 1);
        assert_eq!(lib.doc().0, "1250");
    }

    #[test]
    fn a_clash_waits_for_an_answer() {
        for (side, want) in [(Side::Mine, "one mine"), (Side::Google, "one google")] {
            let file = format!("clash-{side:?}");
            let dir = Temp::new(&file);
            let mut lib = linked(&dir, &file, "one");
            let mut t = 0.0;
            lib.doc_mut().0.push_str(" mine");
            server(|s| s.files.get_mut(&file).unwrap().1 = "one google".into());
            run(&mut lib, &mut t, |l| l.clash().is_some());
            assert_eq!(lib.clash().unwrap(), ["one mine / one google"]);
            for _ in 0..200 {
                t += 0.05;
                pass(&mut lib, t);
            }
            assert_eq!(text(&file), "one google", "до ответа ничего не перезаписываем");
            lib.resolve(side, t, 0);
            run(&mut lib, &mut t, |l| says(l, "Saved"));
            assert_eq!((text(&file).as_str(), lib.doc().0.as_str()), (want, want));
        }
    }

    #[test]
    fn a_new_file_gets_everything_from_the_document() {
        let dir = Temp::new("sync-create");
        let mut lib = dir.open();
        connect(&mut lib);
        lib.wish(Wish::Upload("a".into()));
        let mut t = 0.0;
        run(&mut lib, &mut t, |l| l.doc().link.is_some() && says(l, "Saved in"));
        assert_eq!(text("new-First"), "one");
        lib.unlink("a");
        assert!(lib.status().is_none());
    }

    #[test]
    fn a_stale_credential_alone_cannot_authorize_an_upload_after_sign_out() {
        let dir = Temp::new("sign-out-upload");
        let mut lib = dir.open().with_google_controls();
        connect(&mut lib);
        lib.wish(Wish::Upload("a".into()));
        assert!(matches!(lib.asking, Some(Wish::Upload(_))));
        assert!(lib.creating.is_empty() && !lib.google.as_ref().unwrap().is_waiting());
    }

    #[test]
    fn strict_storage_drops_the_tree_and_legacy_caches_but_keeps_the_mode() {
        let dir = Temp::new("google-tree");
        let mut lib = linked(&dir, "tree-file", "offline");
        let drive = lib.drive.as_mut().unwrap();
        drive.catalog = true;
        drive.fill(listing(&[("private-folder", "", true), ("tree-file", "private-folder", false)]));
        drive.toggle("private-folder");
        lib.keep_drive();
        lib.save_now(2);
        let cache = dir.0.join("google.state");
        assert!(std::fs::read_to_string(&cache).unwrap().contains("private-folder"));
        let mut lib = dir.open().with_google_controls();
        let old = ["drive.state", ".google.state.tmp", ".drive.state.tmp"];
        for name in old { std::fs::write(dir.0.join(name), "old list").unwrap(); }
        assert!(!lib.drive().unwrap().loaded);
        lib.drive.as_mut().unwrap().fill(listing(&[("private-folder", "", true), ("tree-file", "private-folder", false)]));
        lib.save_now(3);
        let saved = std::fs::read_to_string(cache).unwrap();
        assert!(!saved.contains("private-folder") && !saved.contains("tree-file"));
        assert!(old.iter().all(|name| !dir.0.join(name).exists()));
        let restored = dir.open();
        assert!(restored.catalog() && restored.drive().unwrap().account == "alex@example.com");
        assert!(restored.docs.iter().any(|d| d.google_origin() && d.0 == "offline"));
    }

    #[test]
    fn a_revocation_survives_process_exit_before_the_window_receives_the_reply() {
        const CHILD: &str = "SHELF_TEST_STOP_BEFORE_ACCESS_ENDED";
        if let Some(path) = std::env::var_os(CHILD) {
            let google = fake_google::start(0);
            google.lock(fake_google::Google::revoke_grant);
            let mut lib = Library::<Note>::open(path.into(), Vec::new)
                .with_local_google("Test", google.port).with_google_controls();
            let g = lib.google.as_mut().unwrap();
            g.send::<Note>(Job::List { mimes: vec![], catalog: false, account: "alex@example.com".into() });
            let limit = Instant::now() + Duration::from_secs(5);
            while !matches!(g.next_event(), Some(Event::AccessEnded(None))) {
                assert!(Instant::now() < limit);
                std::thread::sleep(Duration::from_millis(1));
            }
            // Обработчик окна не получил ни событие отзыва, ни шанс вызвать save_now.
            std::process::exit(42);
        }
        let dir = Temp::new("revoked-before-ui");
        let mut lib = linked(&dir, "before-ui", "first").with_google_controls();
        let mut g = lib.google.take().unwrap();
        lib.on_event(&mut g, Event::SignedIn(vec![], "alex@example.com".into()), 0., 1, &mut |_| Ok(()));
        lib.doc_mut().0.push_str(" pending");
        lib.save_now(2);
        drop(lib);
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "sync::tests::a_revocation_survives_process_exit_before_the_window_receives_the_reply"])
            .env(CHILD, &dir.0).status().unwrap();
        assert_eq!(status.code(), Some(42));
        assert!(dir.0.join("google.state").exists());
        assert_eq!(std::fs::metadata(dir.0.join(".google-revoked")).unwrap().len(), 0);
        let google = fake_google::start(0);
        let open = || dir.open().with_local_google("Test", google.port).with_google_controls();
        for _ in 0..2 {
            let mut lib = open();
            lib.wish(Wish::SignIn);
            lib.wish(Wish::Pick);
            lib.wish(Wish::Catalog);
            assert!(lib.asking.is_none() && !lib.can_connect());
            assert!(lib.drive().is_none() && lib.controls.expired);
            for t in 0..10 { pass(&mut lib, f64::from(t)); }
            assert!(!lib.google.as_ref().unwrap().is_waiting());
            lib.clean_copies(12, false);
            assert_eq!(lib.next_copy().unwrap().0, "first pending");
            assert!(lib.docs.iter().all(|d| d.link.is_none()));
            assert_eq!(text("before-ui"), "first");
        }
        let mut lib = open();
        let id = lib.next_copy().unwrap().id.clone();
        lib.decide_copy(&id, true);
        lib.clean_copies(13, true);
        assert!(lib.can_connect() && !dir.0.join(".google-revoked").exists());
        assert!(!dir.0.join("google.state").exists() && google.lock(|g| g.calls.is_empty()));
    }

    #[test]
    fn a_revoked_rename_keeps_the_new_title_for_export_even_after_reopening() {
        for edited in [false, true] {
            let dir = Temp::new("revoked-rename");
            let google = fake_google::start(0);
            google.lock(fake_google::Google::fill_with_samples);
            let mut lib = linked(&dir, "brief", "one").with_local_google("Test", google.port).with_google_controls();
            lib.renaming = true;
            lib.title.replace_text("Unsent title");
            lib.rename(2);
            if edited { lib.doc_mut().0.push_str(" more"); }
            lib.save_now(3);
            assert_eq!(lib.next_copy().unwrap().title, "Unsent title");
            // Права кончились между чтением имени и отправкой переименования.
            google.lock(fake_google::Google::revoke_grant);
            let mut g = lib.google.take().unwrap();
            lib.retitle(&mut g, lib.current, "Plan", "Plan", 1.0);
            lib.google = Some(g);
            run(&mut lib, &mut 1.0, |l| l.controls.expired);
            lib.clean_copies(4, false);
            assert_eq!(lib.next_copy().unwrap().title, "Unsent title");
            drop(lib);
            let lib = dir.open().with_google_controls();
            let d = lib.next_copy().unwrap();
            assert_eq!(d.title, "Unsent title");
            assert_eq!(d.0, if edited { "one more" } else { "one" });
            assert!(d.link.is_none() && d.google_origin());
        }
    }

    #[test]
    fn an_ordinary_rename_denial_is_not_a_revocation_and_respects_a_newer_title() {
        let dir = Temp::new("denied-rename");
        let mut lib = linked(&dir, "denied-rename", "one").with_google_controls();
        let mut g = lib.google.take().unwrap();
        for (local, expected) in [("submitted", "Plan"), ("newer", "newer")] {
            lib.doc_mut().title = local.into();
            let e = Event::Renamed { doc: lib.doc().id.clone(), title: "submitted".into(), done: Err(ApiError::Denied("no".into())) };
            lib.on_event(&mut g, e, 1., 2, &mut |_| Ok(()));
            assert_eq!(lib.doc().title, expected);
            assert!(lib.notice.is_some() && !lib.controls.reviewing && lib.drive.is_some());
        }
    }

    #[test]
    fn unknown_cleanup_state_never_resumes_sync_or_deletes_a_copy() {
        let dir = Temp::new("cleanup-unknown");
        let mut lib = linked(&dir, "unknown", "synced").with_google_controls();
        lib.save_now(1);
        drop(lib);
        let marker = dir.0.join(".google-revoked");
        std::fs::write(&marker, b"not a marker").unwrap();
        let google = fake_google::start(0);
        let mut lib = dir.open().with_local_google("Test", google.port).with_google_controls();
        lib.wish(Wish::Pick);
        pass(&mut lib, 2.0);
        assert!(lib.controls.blocked && lib.asking.is_none() && !lib.google.as_ref().unwrap().is_waiting());
        assert_eq!(std::fs::read(&marker).unwrap(), b"not a marker");
        std::fs::remove_file(marker).unwrap();
        std::fs::remove_file(dir.0.join("google.state")).unwrap();
        let lib = dir.open().with_google_controls();
        assert!(!lib.controls.settle && lib.controls.reviewing);
        assert_eq!(lib.next_copy().unwrap().0, "synced");
    }

    #[test]
    fn failed_or_interrupted_sign_out_waits_for_manual_confirmation() {
        for interrupted in [false, true] {
            let dir = Temp::new("manual-sign-out");
            let server = fake_google::start(0);
            let store = Credentials::memory();
            let open = || {
                let mut lib = dir.open();
                let client = Client { id: "id".into(), secret: "secret".into() };
                lib.google = Some(Google::with("Test", Some(client), Hosts::local(server.port), store.clone()));
                lib.with_google_controls()
            };
            let marker = dir.0.join(".google-sign-out");
            let service = "Test – Google";
            let mut lib = open();
            lib.doc_mut().0.push_str(" local edit");
            lib.drive = Some(Drive::default());
            lib.save_now(1);
            store.write(service, "google", b"rejected").unwrap();
            if interrupted {
                // Остановка до отправки запроса, но уже после последнего удаления.
                std::fs::write(&marker, []).unwrap();
            } else {
                lib.controls.reviewing = true;
                lib.clean_copies(2, true);
                run(&mut lib, &mut 1., |l| l.controls.sign_out_warning.is_some());
                assert!(lib.controls.sign_out_warning.as_ref().unwrap().contains("myaccount.google.com/connections"));
                assert!(store.read(service).unwrap().is_none());
                assert!(!lib.can_connect() && lib.drive.is_none());
            }
            assert_eq!(std::fs::metadata(&marker).unwrap().len(), 0);
            drop(lib);

            // Старая отметка не даёт права удалять или отзывать заменивший ключ.
            store.write(service, "google", b"refresh").unwrap();
            let mut lib = open();
            let warning = lib.controls.sign_out_warning.as_ref().unwrap();
            assert!(warning.contains(service) && warning.contains("myaccount.google.com/connections"));
            assert!(lib.drive.is_none() && !lib.can_connect() && !lib.controls.settle);
            lib.clean_copies(3, true);
            lib.controls.check_later = true;
            lib.acknowledge_sign_out(4);
            assert!(marker.exists());
            lib.wish(Wish::Pick);
            assert!(!lib.controls.check_later && lib.asking.is_none());
            lib.acknowledge_sign_out(5);
            assert!(lib.notice.take().is_some() && marker.exists() && !lib.can_connect());
            for t in 1..=10 { pass(&mut lib, f64::from(t)); }
            assert!(store.read(service).unwrap().is_some());
            assert!(!lib.google.as_ref().unwrap().is_waiting());
            assert_eq!(lib.doc().0, "one local edit");
            assert_eq!(server.lock(|g| g.calls.get("revoke").copied().unwrap_or(0)), if interrupted { 0 } else { 1 });

            store.delete(service).unwrap();
            lib.acknowledge_sign_out(6);
            assert!(lib.can_connect() && !marker.exists());
            drop(lib);
            let mut lib = open();
            assert!(lib.can_connect() && lib.controls.sign_out_warning.is_none());
            assert_eq!(lib.doc().0, "one local edit");
            lib.wish(Wish::Pick);
            assert!(matches!(lib.asking, Some(Wish::Pick)));
        }
    }

    #[test]
    fn partial_sign_out_cannot_resume_sync_after_a_disk_error_or_restart() {
        let dir = Temp::new("interrupted-sign-out");
        let google = fake_google::start(0);
        let mut lib = linked(&dir, "last", "pending").with_local_google("Test", google.port).with_google_controls();
        let last = lib.doc().id.clone();
        lib.unlink(&last);
        let tab = Tab { id: "0".into(), title: "first".into(), state: Sky("saved".into()), notes: vec![] };
        lib.admit("first".into(), Opened { title: "first".into(), tabs: vec![tab] }, 10);
        let first = lib.doc().id.clone();
        lib.save_now(2);
        let bad = dir.0.join(format!(".{last}.tmp"));
        std::fs::create_dir(&bad).unwrap();
        lib.controls.reviewing = true;
        lib.decide_copy(&last, true);
        lib.clean_copies(4, true);
        assert!(lib.position(&first).is_none() && lib.position(&last).is_some());
        assert!(lib.notice.as_ref().unwrap().lines.iter().any(|l| l.contains("already removed")));
        lib.cancel_cleanup();
        assert!(lib.controls.reviewing && lib.controls.committed);
        drop(lib);
        std::fs::remove_dir(bad).unwrap();
        let mut lib = dir.open().with_local_google("Test", google.port).with_google_controls();
        assert!(lib.controls.reviewing && lib.controls.committed);
        lib.wish(Wish::SignIn);
        assert!(lib.asking.is_none());
        assert_eq!(lib.next_copy().unwrap().id, last);
        lib.decide_copy(&last, false);
        lib.clean_copies(5, true);
        run(&mut lib, &mut 1., |l| l.can_connect());
        assert!(!dir.0.join(".google-sign-out").exists());
        assert_eq!(google.lock(|g| g.calls["revoke"]), 1);
    }

    #[test]
    fn an_external_revocation_requires_a_decision_for_every_unconfirmed_change() {
        let dir = Temp::new("google-end");
        let mut lib = linked(&dir, "unchanged", "synced").with_google_controls();
        let synced = lib.doc().id.clone();
        let mut g = lib.google.take().unwrap();
        let mut ids = Vec::new();
        for name in ["pending", "unlinked", "renamed", "original"] {
            let tab = Tab { id: "0".into(), title: name.into(), state: Sky("before".into()), notes: vec![] };
            lib.admit(name.into(), Opened { title: name.into(), tabs: vec![tab] }, 10);
            let id = lib.doc().id.clone();
            match name {
                "pending" => lib.doc_mut().0.push_str(" edit"),
                "unlinked" => lib.unlink(&id),
                "renamed" => lib.doc_mut().title.push('!'),
                _ => lib.doc_mut().downloaded = false,
            }
            ids.push(id);
        }
        lib.save_now(11);
        lib.on_event(&mut g, Event::AccessEnded(Some("remove key manually".into())), 3.0, 12, &mut |_| Ok(()));
        lib.google = Some(g);
        assert!(lib.notice.as_ref().unwrap().lines.iter().any(|s| s == "remove key manually"));
        assert!(lib.controls.settle);
        lib.clean_copies(13, false);
        let lines = &lib.notice.as_ref().unwrap().lines;
        assert!(lines.iter().any(|s| s == "remove key manually"));
        assert!(lines.iter().any(|s| s == "Synced downloads removed this time: 1. Copies left for review: 4."));
        assert!(!lib.can_connect() && lib.drive().is_none() && !dir.0.join("google.state").exists());
        assert!(lib.position(&synced).is_none() && !dir.0.join(format!("{synced}.json")).exists());
        assert!(lib.docs.iter().all(|d| d.link.is_none()));
        let mut lib = dir.open().with_google_controls();
        assert!(lib.controls.reviewing && lib.controls.expired);
        for id in &ids { assert!(lib.docs[lib.position(id).unwrap()].google_origin()); }
        let pending = lib.position(&ids[0]).unwrap();
        assert_eq!(lib.docs[pending].0, "before edit");
        lib.cancel_cleanup();
        assert!(lib.controls.reviewing, "закрытие окна не разрешает синхронизацию");
        while let Some(d) = lib.next_copy() {
            let id = d.id.clone();
            lib.decide_copy(&id, true);
        }
        lib.docs[pending].0.push('!');
        assert!(!lib.clean_copies(14, true), "нельзя удалить более новую редакцию");
        assert_eq!(lib.next_copy().unwrap().id, ids[0]);
        lib.decide_copy(&ids[0], false);
        assert_eq!(lib.skipped(), 1);
        lib.clean_copies(15, true);
        assert!(!lib.controls.reviewing);
        let restored = dir.open();
        assert_eq!(restored.docs.len(), 1);
        assert_eq!(restored.doc().0, "local");
    }

    #[test]
    fn a_failed_removal_keeps_the_copy_and_does_not_claim_success() {
        let dir = Temp::new("google-remove-error");
        let mut lib = linked(&dir, "end-retry", "synced").with_google_controls();
        lib.save_now(2);
        let id = lib.doc().id.clone();
        let tmp = dir.0.join(format!(".{id}.tmp"));
        std::fs::create_dir(&tmp).unwrap();
        lib.controls.reviewing = true;
        assert!(!lib.clean_copies(3, true));
        assert!(lib.notice.is_some() && lib.controls.reviewing && lib.drive.is_some());
        assert_eq!(lib.doc().id, id);
        std::fs::remove_dir(tmp).unwrap();
        assert!(lib.clean_copies(4, true));
        assert!(!lib.controls.reviewing && lib.drive.is_none() && lib.google.unwrap().signing_out);
        assert!(dir.open().position(&id).is_none());
    }

    #[test]
    fn switching_accounts_keeps_unsent_changes_on_this_computer() {
        let dir = Temp::new("different-account");
        let file = "formerly-shared";
        let mut lib = linked(&dir, file, "one");
        let mut g = lib.google.take().unwrap();
        g.wish = Some(Wish::Catalog);
        lib.on_event(&mut g, Event::SignedIn(vec![], "alex@example.com".into()), 0.0, 0, &mut |_| Ok(()));
        lib.google = Some(g);
        lib.doc_mut().0.push_str(" pending");
        lib.sign_out();
        lib.save_now(1);
        drop(lib);
        let mut lib = dir.open();
        lib.current = lib.docs.iter().position(|d| d.link.is_some()).unwrap();
        connect(&mut lib);
        let mut g = lib.google.take().unwrap();
        lib.on_event(&mut g, Event::SignedIn(vec![], "sam@example.com".into()), 2.0, 0, &mut |_| Ok(()));
        assert!(lib.doc().link.is_none() && lib.doc().from_catalog);
        assert_eq!(lib.doc().0, "one pending");
        assert_eq!(text(file), "one");
    }

    #[test]
    fn a_view_only_catalog_entry_distinguishes_a_failed_pull_from_a_lost_file() {
        let file = "access-change";
        let dir = Temp::new(file);
        let mut lib = linked(&dir, file, "one");
        let mut g = lib.google.take().unwrap();
        g.wish = Some(Wish::Catalog);
        lib.on_event(&mut g, Event::SignedIn(vec![], "alex@example.com".into()), 0.0, 0, &mut |_| Ok(()));
        lib.google = Some(g);
        let event = |lib: &mut Library<Note>, e, now: i64| {
            let mut g = lib.google.take().unwrap();
            lib.on_event(&mut g, e, now as f64, now, &mut |_| Ok(()));
            lib.google = Some(g);
        };
        let doc = lib.doc().id.clone();
        let pull = |e| Event::Pulled { doc: doc.clone(), got: Err(e) };
        let list = |items| Event::Listed(Ok(items));
        let only = || list(crate::google::drive::tests::view_only(file));
        let missing = "Not found in Google Drive";
        let reader = "Google Drive: read only";

        // Сначала не удалось прочитать документ, а затем пришли новые права.
        event(&mut lib, list(listing(&[(file, "", false)])), 1);
        event(&mut lib, pull(ApiError::Missing), 2);
        assert_eq!(lib.drive().unwrap().next, 0.0);
        assert_eq!(lib.status_text(), "Checking Google Drive…");
        event(&mut lib, only(), 3);
        assert_eq!(lib.status_text(), reader);

        // Очередной отказ после обновления списка не должен вернуть ошибку.
        event(&mut lib, pull(ApiError::Denied("No permission".into())), 4);
        assert!(lib.drive().unwrap().next > 4.0);
        let status = lib.status().unwrap();
        assert_eq!(status.text, reader);
        assert!(!status.bad && !status.more);
        event(&mut lib, list(listing(&[])), 5);
        assert_eq!(lib.status_text(), missing);
        event(&mut lib, only(), 6);
        event(&mut lib, list(listing(&[(file, "", false)])), 7);
        assert_eq!(lib.doc().link.as_ref().unwrap().next, 7.0);
        event(&mut lib, pull(ApiError::Missing), 8);
        assert_eq!(lib.status_text(), missing);
        event(&mut lib, only(), 9);
        event(&mut lib, pull(ApiError::SignIn), 10);
        assert_eq!(lib.status_text(), "Sign in to Google again");
    }

    #[test]
    fn edits_after_losing_catalog_access_stay_local_even_when_access_returns() {
        for file in ["missing", "view-only"] {
            let dir = Temp::new(file);
            let google = fake_google::start(0);
            google.lock(|g| g.docs.insert(file.into(), fake_google::docs::File::new("Plan")));
            let mut lib = linked(&dir, file, "one").with_local_google("Test", google.port);
            let mut g = lib.google.take().unwrap();
            g.wish = Some(Wish::Catalog);
            lib.on_event(&mut g, Event::SignedIn(vec![], "alex@example.com".into()), 0.0, 0, &mut |_| Ok(()));
            lib.google = Some(g);
            let mut t = 0.0;
            run(&mut lib, &mut t, |l| l.drive().unwrap().has(file));
            google.lock(|g| {
                if file == "view-only" {
                    g.drive.read_only.insert(file.into());
                } else {
                    g.picked = Some(Default::default());
                }
            });
            lib.refresh_drive();
            run(&mut lib, &mut t, |l| says(l, "Google Drive: read only"));
            assert!(lib.doc().link.is_some(), "одна потеря доступа не разрывает связь");
            lib.doc_mut().0.push_str(" local");
            lib.save_now(2);
            google.lock(|g| {
                g.picked = None;
                g.drive.read_only.clear();
            });
            lib.refresh_drive();
            t += LONGEST;
            run(&mut lib, &mut t, |l| !l.google_read_only(l.current) && !l.is_ahead(l.current)
                && l.drive().unwrap().has(file) && l.drive().unwrap().can_edit(file));
            assert_eq!(text(file), "one");
            assert!(!server(|s| s.pushes.contains_key(file)));
            assert_eq!(lib.notice.unwrap().title, "Editing a local copy");
            let saved = dir.open();
            assert!(saved.doc().link.is_none() && saved.doc().from_catalog);
            assert_eq!(saved.doc().0, "one local");
        }
    }

    #[test]
    fn an_edit_before_the_catalog_loaded_survives_loss_and_return_of_access() {
        let file = "catalog-pending";
        let dir = Temp::new(file);
        let mut lib = linked(&dir, file, "one");
        let mut g = lib.google.take().unwrap();
        lib.on_event(&mut g, Event::Listed(Ok(listing(&[]))), 0.0, 0, &mut |_| Ok(()));
        lib.doc_mut().0.push_str(" picker");
        lib.notice(0.0, 0);
        assert!(lib.doc().link.is_some(), "пустой список drive.file не означает потерю доступа");
        g.wish = Some(Wish::Catalog);
        lib.on_event(&mut g, Event::SignedIn(vec![], "alex@example.com".into()), 0.0, 0, &mut |_| Ok(()));
        lib.on_event(&mut g, Event::Listed(Err(ApiError::Offline)), 0.0, 0, &mut |_| Ok(()));
        lib.doc_mut().0.push_str(" offline");
        lib.notice(0.0, 1);
        assert!(lib.doc().link.is_some());
        let listed = || Event::Listed(Ok(listing(&[(file, "", false)])));
        lib.on_event(&mut g, listed(), 1.0, 1, &mut |_| Ok(()));
        lib.on_event(&mut g, Event::Listed(Ok(listing(&[]))), 2.0, 2, &mut |_| Ok(()));
        lib.save_now(3);
        // При новой правке обе части остаются вместе в местной копии.
        lib.doc_mut().0.push_str(" local");
        lib.notice(3.0, 3);
        assert!(lib.doc().link.is_none() && lib.doc().from_catalog);
        assert_eq!(lib.doc().0, "one picker offline local");
        drop(lib);
        // Без новой правки сохранённая до этого версия по-прежнему ждёт отправки.
        let mut lib = dir.open();
        assert!(lib.doc().link.is_some() && lib.doc().from_catalog);
        assert!(says(&lib, "Google Drive: read only") && !lib.is_unsent());
        lib.on_event(&mut g, Event::SignedIn(vec![], "alex@example.com".into()), 3.0, 3, &mut |_| Ok(()));
        lib.on_event(&mut g, listed(), 4.0, 4, &mut |_| Ok(()));
        lib.google = Some(g);
        run(&mut lib, &mut 4.0, |l| says(l, "Saved"));
        assert_eq!(text(file), "one picker offline");
        assert_eq!(server(|s| s.pushes[file]), 1);
    }

    #[test]
    fn the_catalog_tracks_names_and_never_renames_originals() {
        let dir = Temp::new("catalog-rename");
        let mut lib = linked(&dir, "catalog-rename", "one");
        let mut g = lib.google.take().unwrap();
        g.wish = Some(Wish::Catalog);
        lib.on_event(&mut g, Event::SignedIn(vec![], "alex@example.com".into()), 0.0, 0, &mut |_| Ok(()));
        let list = Event::Listed(Ok(listing(&[("catalog-rename", "", false)])));
        lib.on_event(&mut g, list, 0.0, 0, &mut |_| Ok(()));
        assert_eq!(lib.doc().title, "CATALOG-RENAME");
        lib.renaming = true;
        lib.title.replace_text("Local");
        lib.rename(1);
        assert_eq!(lib.doc().title, "CATALOG-RENAME");
        lib.save_now(1);
        let mut lib = dir.open();
        assert!(lib.catalog());
        connect(&mut lib);
        lib.wish(Wish::Pick);
        assert!(lib.asking.is_none() && !lib.google.as_ref().unwrap().is_signing());
    }

    #[test]
    fn restricted_files_never_reach_the_editor_even_when_listed() {
        let google = fake_google::start(0);
        google.lock(|g| {
            g.fill_with_samples();
            let sample = g.docs.remove("brief").unwrap();
            g.docs.insert("guard-file".into(), sample);
        });
        for (index, mode) in ["download", "copy", "unknown"].into_iter().enumerate() {
            let dir = Temp::new(&format!("offline-{index}"));
            let mut lib = dir.open().with_local_google("Test", google.port).with_google_controls();
            google.lock(|g| {
                g.drive.no_download.clear();
                g.drive.no_copy.clear();
                match mode {
                    "download" => &mut g.drive.no_download,
                    "copy" => &mut g.drive.no_copy,
                    _ => &mut g.drive.unknown_permissions,
                }.insert("guard-file".into());
            });
            server(|s| s.files.insert("guard-file".into(), ("Blocked".into(), "private".into())));
            let mut t = 0.0;
            run(&mut lib, &mut t, |l| l.drive().is_some_and(|d| d.has("guard-file")));
            lib.fetch("guard-file");
            run(&mut lib, &mut t, |l| l.opening.is_empty());
            assert!(lib.arrived.is_empty(), "{mode}");
            assert!(lib.notice.as_ref().unwrap().lines[0].contains("permission to download"));
            assert_eq!(google.lock(|g| g.calls["permissions"]), index + 1);
        }
    }

    #[test]
    fn a_build_without_google_says_so() {
        let dir = Temp::new("sync-none");
        let mut lib = dir.open();
        lib.google = Some(Google::with("Test", None, Hosts::local(1), Credentials::memory()));
        lib.wish(Wish::Pick);
        assert_eq!(lib.notice.as_ref().unwrap().title, "Google isn’t available");
        assert!(lib.asking.is_none());
        assert!(!lib.google.as_ref().unwrap().is_signing());
    }

    #[test]
    fn files_from_the_tree_open_only_while_they_are_awaited() {
        let dir = Temp::new("sync-tree");
        let mut lib = linked(&dir, "tree-a", "one");
        lib.save_now(1);
        server(|s| s.files.insert("tree-b".into(), ("Second".into(), "two".into())));
        let mut g = lib.google.take().unwrap();
        lib.on_event(&mut g, Event::SignedIn(Vec::new(), "alex@example.com".into()), 0.0, 0, &mut |_| Ok(()));
        let list = listing(&[("tree-a", "", false), ("tree-b", "", false)]);
        lib.on_event(&mut g, Event::Listed(Ok(list)), 0.0, 0, &mut |_| Ok(()));
        lib.google = Some(g);
        assert!(!lib.can_connect());
        lib.fetch("tree-b");
        lib.fetch("tree-b");
        assert_eq!(lib.opening, ["tree-b"], "двойное нажатие не скачивает дважды");
        assert!(lib.is_wanted("tree-b"));
        let mut t = 0.0;
        run(&mut lib, &mut t, |l| !l.arrived.is_empty());
        assert!(lib.opening.is_empty());
        lib.current = lib.position("other").unwrap();
        assert!(!lib.is_wanted("tree-b"), "пока файл шёл, открыли другой документ");
        lib.save_now(2);
        assert_eq!(dir.open().drive().unwrap().account, "alex@example.com");
        lib.sign_out();
        lib.save_now(3);
        run(&mut lib, &mut t, |l| l.can_connect());
        assert!(dir.open().drive().is_none());
    }

    #[test]
    fn a_lost_file_keeps_its_copy_here() {
        let dir = Temp::new("sync-lost");
        let mut lib = linked(&dir, "lost", "one");
        let mut t = 0.0;
        server(|s| s.files.remove("lost"));
        run(&mut lib, &mut t, |l| says(l, "Not found"));
        assert_eq!(lib.doc().0, "one");
        lib.status_press();
        assert_eq!(lib.asking, Some(Wish::Again("lost".into())), "файл можно выбрать заново");
        assert!(!lib.google.as_ref().unwrap().is_signing(), "браузер без согласия не открываем");
        lib.asking = None;
        // Google мог и запретить: для файла без доступа это то же самое. Выключенный API — нет.
        let same = |why: &str| unseen(ApiError::Denied(why.into())) == ApiError::Missing;
        assert!(same("The caller does not have permission") && !same("Google Docs API has not been used in project 1"));
    }

    #[test]
    fn the_first_chosen_file_opens_and_the_rest_wait() {
        let dir = Temp::new("sync-picked");
        let mut lib = linked(&dir, "picked-a", "one");
        lib.current = lib.position("other").unwrap();
        server(|s| s.files.insert("picked-b".into(), ("Second".into(), "two".into())));
        let mut g = lib.google.take().unwrap();
        g.wish = Some(Wish::Pick);
        lib.on_event(&mut g, Event::SignedIn(vec!["picked-b".into(), "picked-c".into()], "alex@example.com".into()), 0.0, 0, &mut |_| Ok(()));
        assert_eq!(lib.opening, ["picked-b"]);
        assert!(lib.is_wanted("picked-b"));
        let list = |ids: &[(&str, &str, bool)]| Event::Listed(Ok(listing(ids)));
        lib.on_event(&mut g, list(&[("picked-b", "", false)]), 1.0, 0, &mut |_| Ok(()));
        assert_eq!(lib.drive.as_ref().unwrap().next, 1.0 + SOON, "второй файл в список ещё не попал");
        lib.on_event(&mut g, list(&[("picked-b", "", false), ("picked-c", "", false)]), 4.0, 0, &mut |_| Ok(()));
        assert_eq!(lib.drive.as_ref().unwrap().next, 4.0 + EVERY);
        // Повторный выбор возвращает доступ к документу, который уже на полке: открывать его незачем.
        g.wish = Some(Wish::Again("picked-a".into()));
        lib.on_event(&mut g, Event::SignedIn(vec!["picked-a".into()], "alex@example.com".into()), 5.0, 0, &mut |_| Ok(()));
        assert_eq!(lib.opening, ["picked-b"]);
        lib.google = Some(g);
        lib.wish(Wish::Pick);
        assert_eq!(lib.asking, Some(Wish::Pick));
        assert!(!lib.google.as_ref().unwrap().is_signing());
        lib.proceed();
        assert!(lib.google.as_ref().unwrap().is_signing());
        lib.sign_out();
        run(&mut lib, &mut 5.0, |l| l.can_connect());
        lib.wish(Wish::Pick);
        assert_eq!(lib.asking, Some(Wish::Pick));
    }
}
