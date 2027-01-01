//! Документы, которые живут в Google: вход, фоновый поток с запросами и состояние каждой связи.
//!
//! Рядом с документом лежит `base`: каким его в последний раз видели в Google. Неотправленные
//! правки это всегда разница между документом и `base`, поэтому отдельной очереди нет,
//! и правки, сделанные без сети, переживают перезапуск.

mod auth;
pub(crate) mod drive;
mod net;

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, OnceLock};

use rune::credentials::Credentials;
use rune::rune_json::{Value, json};

pub use auth::Client;
use auth::{Ask, Pick};
pub(crate) use auth::Keys;
pub(crate) use drive::{Drive, Listing};
pub(crate) use net::unescape;
pub use net::{Api, ApiError, Hosts, escape};

/// Пауза в работе, после которой правки уходят в Google.
pub(crate) const IDLE: f64 = 1.5;
/// Дольше этого непрерывная работа без отправки не идёт.
pub(crate) const LONGEST: f64 = 10.0;
/// Как часто проверяем чужие правки, пока что-то меняется, и когда давно тихо.
const POLL: f64 = 5.0;
const POLL_QUIET: f64 = 20.0;
const QUIET_AFTER: f64 = 180.0;

const CLIENT_FILE: &str = "google-client.json";

/// Лист или вкладка файла Google.
pub struct Tab<C> {
    pub id: String,
    pub title: String,
    pub state: C,
    /// Чего приложение не покажет.
    pub notes: Vec<String>,
}

pub struct Opened<C> {
    pub title: String,
    pub tabs: Vec<Tab<C>>,
}

pub struct Pulled<C> {
    /// Название файла и его вкладки.
    pub title: String,
    pub tab: String,
    /// `None`, если с прошлого раза ничего не изменилось.
    pub state: Option<C>,
}

/// Название документа: у файла с одной вкладкой её имя ничего не говорит.
pub(crate) fn full_name(sole: bool, file: &str, tab: &str) -> String {
    if sole { file.to_owned() } else { format!("{file} – {tab}") }
}

/// Чья версия побеждает там, где правки столкнулись.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Mine,
    Google,
}

pub struct Edits<C> {
    pub requests: Vec<Value>,
    /// Каким файл станет, когда Google примет правки.
    pub after: C,
    /// Строение документа в этот момент, см. [`Body::shape`](crate::Body::shape).
    pub shape: Option<Value>,
}

/// Состояние файла в Google и всё, что приложение умеет с ним делать. `B` это документ.
pub trait Cloud<B>: Clone + PartialEq + Send + Sized + 'static {
    const MIME: &'static str;
    /// «Google Sheets», «Google Docs». В окне с документами разных видов это «Google Drive», а типы
    /// и названия продуктов берутся из [`Body::KINDS`].
    const PRODUCT: &'static str;

    fn save(&self) -> Value;
    fn load(v: &Value) -> Option<Self>;
    fn url(file: &str, tab: &str) -> String;
    /// То же, когда адрес зависит от вида документа.
    fn address(&self, file: &str, tab: &str) -> String {
        Self::url(file, tab)
    }

    // В фоновом потоке.
    fn create(api: &Api, title: &str) -> Result<String, ApiError>;
    /// То же для документа вида `kind` из [`Body::KINDS`].
    fn create_kind(api: &Api, _kind: usize, title: &str) -> Result<String, ApiError> {
        Self::create(api, title)
    }
    fn open(api: &Api, file: &str) -> Result<Opened<Self>, ApiError>;
    fn pull(api: &Api, file: &str, tab: &str, have: &Self) -> Result<Pulled<Self>, ApiError>;
    fn push(&self, api: &Api, file: &str, requests: Vec<Value>) -> Result<(), ApiError>;

    // В потоке окна.
    fn body(&self) -> B;
    /// Дополняет документ, прочитанный с диска, тем, что хранится только здесь.
    fn attach(&self, _: &mut B) {}
    /// Сейчас документ менять нельзя: идёт ввод.
    fn is_busy(_: &B) -> bool {
        false
    }
    /// Состояние всего файла, хотя документ был одной его вкладкой: так связывали прежние версии.
    fn is_whole(&self) -> bool {
        false
    }
    /// Переносит чужие правки в документ. `self` это прежнее состояние, общее для обеих сторон.
    /// `Err` перечисляет столкновения; документ тогда не меняется.
    fn merge(&self, remote: &Self, body: &mut B, side: Option<Side>) -> Result<(), Vec<String>>;
    /// Что отправить. Правки, которых Google не принял бы, из документа убирает и ставит `put_back`,
    /// если вернул на место то, что удалить нельзя.
    fn edits(&self, tab: &str, body: &mut B, put_back: &mut bool) -> Option<Edits<Self>>;
}

/// Для документов, которых в Google не бывает.
#[derive(Clone, PartialEq)]
pub enum Local {}

impl<B> Cloud<B> for Local {
    const MIME: &'static str = "";
    const PRODUCT: &'static str = "";

    fn save(&self) -> Value {
        match *self {}
    }

    fn load(_: &Value) -> Option<Self> {
        None
    }

    fn url(_: &str, _: &str) -> String {
        String::new()
    }

    fn create(_: &Api, _: &str) -> Result<String, ApiError> {
        Err(ApiError::Missing)
    }

    fn open(_: &Api, _: &str) -> Result<Opened<Self>, ApiError> {
        Err(ApiError::Missing)
    }

    fn pull(_: &Api, _: &str, _: &str, have: &Self) -> Result<Pulled<Self>, ApiError> {
        match *have {}
    }

    fn push(&self, _: &Api, _: &str, _: Vec<Value>) -> Result<(), ApiError> {
        match *self {}
    }

    fn body(&self) -> B {
        match *self {}
    }

    fn merge(&self, _: &Self, _: &mut B, _: Option<Side>) -> Result<(), Vec<String>> {
        match *self {}
    }

    fn edits(&self, _: &str, _: &mut B, _: &mut bool) -> Option<Edits<Self>> {
        match *self {}
    }
}

/// Почему связь сейчас не работает.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    SignIn,
    Offline,
    Missing,
    CopyRestricted,
    Denied(String),
    Refused(String),
}

pub struct Link<C> {
    pub(crate) account: String,
    pub file: String,
    pub tab: String,
    /// Название документа в Google, каким его видели в последний раз.
    pub(crate) name: String,
    /// В файле одна вкладка: тогда название документа и файла это одно и то же.
    pub(crate) sole: bool,
    pub(crate) base: C,
    pub(crate) busy: bool,
    pub(crate) trouble: Option<Trouble>,
    /// Когда в последний раз видели, что в Google.
    pub(crate) pulled: Option<f64>,
    /// Сколько раз подряд Google не принял правки.
    pub(crate) refusals: u32,
    /// Версия документа, в которой правок для Google нет.
    pub(crate) clean: Option<u64>,
    /// Google отказался принять правки этой версии: ждём следующей.
    pub(crate) refused: Option<u64>,
    /// Новое состояние, которое ждёт выбора пользователя, и список столкновений.
    pub(crate) held: Option<(C, Vec<String>)>,
    /// Вопрос о столкновении сейчас на экране.
    pub(crate) asking: bool,
    pub(crate) next: f64,
    pub(crate) fails: i32,
    pub(crate) first_edit: Option<f64>,
    pub(crate) last_edit: f64,
    /// Когда документ в последний раз менялся с любой стороны.
    pub(crate) active: f64,
}

impl<C> Link<C> {
    pub(crate) fn new(file: String, tab: String, name: String, sole: bool, base: C) -> Self {
        Self {
            account: String::new(),
            file,
            tab,
            name,
            sole,
            base,
            busy: false,
            trouble: None,
            pulled: None,
            refusals: 0,
            clean: None,
            refused: None,
            held: None,
            asking: false,
            next: 0.0,
            fails: 0,
            first_edit: None,
            last_edit: 0.0,
            active: 0.0,
        }
    }

    pub(crate) fn save<B>(&self) -> Value
    where
        C: Cloud<B>,
    {
        json!({
            "account": self.account.clone(),
            "file": self.file.clone(),
            "tab": self.tab.clone(),
            "name": self.name.clone(),
            "sole": self.sole,
            "base": self.base.save(),
        })
    }

    pub(crate) fn load<B>(v: &Value) -> Option<Self>
    where
        C: Cloud<B>,
    {
        let text = |key: &str| Some(v.get(key)?.as_str()?.to_owned());
        let base = C::load(v.get("base")?)?;
        let mut link = Self::new(text("file")?, text("tab")?, text("name")?, v.get("sole")?.as_bool()?, base);
        link.account = text("account").unwrap_or_default();
        Some(link)
    }

    pub(crate) fn pause(&self, t: f64) -> f64 {
        if t - self.active > QUIET_AFTER { POLL_QUIET } else { POLL }
    }

    /// Запоминает неудачу и назначает повтор: через 2, 4, 8… секунд, но не реже раза в минуту.
    pub(crate) fn fail(&mut self, e: ApiError, t: f64) {
        self.fails = (self.fails + 1).min(6);
        let soon = f64::from(2_i32.pow(self.fails as u32)).min(60.0);
        let (trouble, wait) = match e {
            ApiError::Offline => (Some(Trouble::Offline), soon),
            ApiError::Busy => (self.trouble.take(), soon),
            ApiError::SignIn => (Some(Trouble::SignIn), f64::INFINITY),
            ApiError::CopyRestricted => (Some(Trouble::CopyRestricted), 60.0),
            ApiError::Missing => (Some(Trouble::Missing), 60.0),
            ApiError::Denied(why) => (Some(Trouble::Denied(why)), 60.0),
            ApiError::Refused(why) => (Some(Trouble::Refused(why)), 30.0),
        };
        self.trouble = trouble;
        self.next = t + wait;
    }
}

/// Строка внизу боковой панели.
pub struct Status {
    pub text: String,
    pub bad: bool,
    /// Есть что рассказать или сделать по нажатию.
    pub more: bool,
}

pub(crate) struct Export {
    pub doc: String,
    pub file: String,
    pub account: String,
    pub revision: u64,
    pub title: String,
    pub path: std::path::PathBuf,
    pub reviewing: bool,
}

pub(crate) enum Job<C> {
    SaveLogin { grant: auth::Grant, catalog: bool },
    SignOut,
    /// Файлы этих типов, см. [`Body::mimes`].
    List { mimes: Vec<(&'static str, usize)>, catalog: bool, account: String },
    Open { file: String, confirmed: bool },
    CheckExport(Export),
    Create { doc: String, title: String, kind: usize },
    Pull { doc: String, file: String, tab: String, have: C },
    Push { doc: String, file: String, tab: String, base: C, edits: Edits<C> },
    Rename { doc: String, file: String, title: String },
}

pub(crate) enum Event<C> {
    Browse(String),
    Authorized(auth::Grant),
    /// Вход удался. Здесь же файлы, которые человек выбрал.
    SignedIn(Vec<String>, String),
    /// Предупреждение, если не удалось удалить ключ или Google не подтвердил отзыв.
    SignedOut(Option<String>),
    /// Google отклонил ключ обновления. Предупреждение только при ошибке удаления.
    AccessEnded(Option<String>),
    SignInFailed(String),
    Listed(Result<Listing, ApiError>),
    AskCopy { file: String, title: String },
    ExportChecked(Export, Result<(), ApiError>),
    Opened { file: String, found: Result<Opened<C>, ApiError> },
    Created { doc: String, made: Result<(String, Opened<C>), ApiError> },
    Pulled { doc: String, got: Result<Pulled<C>, ApiError> },
    /// `fresh` это файл уже после правок. Его может не быть, если связь пропала сразу после отправки.
    Pushed { doc: String, after: C, shape: Option<Value>, done: Result<Option<Pulled<C>>, ApiError> },
    Renamed { doc: String, title: String, done: Result<(), ApiError> },
}

/// Зачем нужен вход.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Wish {
    /// Подключить дерево файлов без окна выбора.
    Catalog,
    /// Выбрать файлы.
    Pick,
    /// Выбрать заново этот файл: Google больше не даёт его открыть.
    Again(String),
    /// Создать в Google файл для этого документа.
    Upload(String),
    /// Прежний вход больше не действует.
    SignIn,
}

enum Login {
    Browse(String),
    Done(Result<auth::Grant, String>),
}

struct Attempt {
    stop: Arc<AtomicBool>,
    replies: Receiver<Login>,
}

/// Один ответ на одно задание. Между результатом и уведомлением об отзыве
/// нельзя успеть принять новый вход или потерять уведомление при остановке потока.
struct Reply<C> {
    event: Event<C>,
    ended: Option<Result<(), String>>,
}

/// Вход и фоновый поток. Поток запускается, когда впервые понадобится.
pub(crate) struct Google<C> {
    app: &'static str,
    hosts: Hosts,
    keys: Keys,
    pub(crate) cleanup_root: Option<std::path::PathBuf>,
    client: Option<Client>,
    jobs: Option<Sender<Job<C>>>,
    sender: Sender<Reply<C>>,
    events: Receiver<Reply<C>>,
    ended: Option<Result<(), String>>,
    /// Сколько ответов ещё придёт.
    pending: usize,
    /// Флаг, который прерывает начатый вход.
    signing: Option<Attempt>,
    pub signing_out: bool,
    pub committing: bool,
    pub allow_catalog: bool,
    pub check_copies: bool,
    pub verified: bool,
    /// Ради чего сейчас входят.
    pub wish: Option<Wish>,
}

static WAKE: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// Как фоновому потоку разбудить окно, когда пришёл ответ.
pub(crate) fn wake_with(f: impl Fn() + Send + Sync + 'static) {
    let _ = WAKE.set(Box::new(f));
}

pub fn wake() {
    if let Some(wake) = WAKE.get() {
        wake();
    }
}

fn tell<C>(to: &Sender<Reply<C>>, reply: Reply<C>) -> bool {
    let sent = to.send(reply).is_ok();
    wake();
    sent
}

/// Приложение для Google одно на всех пользователей, его кладёт в бандл `bundle.sh`. В Windows файл
/// лежит рядом с программой. Скрытым его `client_secret` не считается: у программ на чужом компьютере
/// Google на это и не рассчитывает.
fn built_in(exe: &Path) -> Option<Client> {
    let folder = exe.parent()?;
    let folder = if cfg!(windows) { folder.to_owned() } else { folder.parent()?.join("Resources") };
    Client::parse(&fs::read_to_string(folder.join(CLIENT_FILE)).ok()?).ok()
}

impl<C> Google<C> {
    /// `SHELF_GOOGLE_PORT` подменяет Google поддельным на этом же компьютере.
    pub fn new(app: &'static str) -> Self {
        let port = std::env::var("SHELF_GOOGLE_PORT").ok().and_then(|p| p.parse().ok());
        match port {
            // Ключу от поддельного Google нечего делать в «Связке ключей» пользователя.
            Some(port) => {
                Self::local(app, port)
            }
            None => {
                let memory = std::env::var_os("SHELF_KEYS").is_some_and(|v| v == "memory");
                let store = if memory { Credentials::memory() } else { Credentials::system() };
                Self::with(app, std::env::current_exe().ok().and_then(|exe| built_in(&exe)), Hosts::google(), store)
            }
        }
    }

    /// Поддельный Google, в который уже вошли: проверки не должны открывать браузер.
    pub fn local(app: &'static str, port: u16) -> Self {
        let client = Client { id: "id".into(), secret: "secret".into() };
        let g = Self::with(app, Some(client), Hosts::local(port), Credentials::memory());
        g.keys.write("refresh").expect("хранилище в памяти доступно");
        g
    }

    pub fn with(app: &'static str, client: Option<Client>, hosts: Hosts, store: Credentials) -> Self {
        let (sender, events) = channel();
        Self {
            app,
            hosts,
            keys: Keys::new(store, app),
            cleanup_root: None,
            client,
            jobs: None,
            sender,
            events,
            ended: None,
            pending: 0,
            signing: None,
            signing_out: false,
            committing: false,
            allow_catalog: false,
            check_copies: false,
            verified: false,
            wish: None,
        }
    }

    pub fn app(&self) -> &'static str {
        self.app
    }

    /// Без этого файла приложение собрали не для работы с Google.
    pub fn has_client(&self) -> bool {
        self.client.is_some()
    }

    pub(crate) fn login_removed(&self) -> bool {
        self.keys.absent()
    }

    pub(crate) fn forget_revoked_login(&self) -> Result<(), String> {
        self.keys.delete()
    }

    pub fn next_event(&mut self) -> Option<Event<C>> {
        if let Some(result) = self.ended.take() {
            return Some(Event::AccessEnded(result.err()));
        }
        if let Ok(reply) = self.events.try_recv() {
            self.pending = self.pending.saturating_sub(1);
            self.ended = reply.ended;
            return Some(reply.event);
        }
        // При смене разрешений прежние задания должны закончиться со старым ключом.
        if self.pending > 0 {
            return None;
        }
        match self.signing.as_ref()?.replies.try_recv().ok()? {
            Login::Browse(url) => Some(Event::Browse(url)),
            Login::Done(Err(why)) => Some(Event::SignInFailed(why)),
            Login::Done(Ok(grant)) => Some(Event::Authorized(grant)),
        }
    }

    pub fn is_draining(&self) -> bool {
        self.pending > 0 || self.ended.is_some()
    }

    pub fn is_waiting(&self) -> bool {
        self.is_draining() || self.is_signing()
    }

    pub fn is_signing(&self) -> bool {
        self.signing.is_some()
    }

    pub fn signed(&mut self) {
        self.signing = None;
    }
}

impl<C: Send + 'static> Google<C> {
    /// Показывает страницу входа в браузере, а если нужно, и окно выбора файлов. Прежняя
    /// незаконченная попытка отменяется.
    pub fn sign_in(&mut self, wish: Wish, account: &str, catalog: bool, mimes: &[(&'static str, usize)]) {
        let Some(client) = self.client.clone() else { return };
        let stop = Arc::new(AtomicBool::new(false));
        self.cancel_sign_in();
        let (to, replies) = channel();
        self.signing = Some(Attempt { stop: stop.clone(), replies });
        let mime = mimes.iter().map(|(m, _)| *m).collect::<Vec<_>>().join(",");
        let ask = Ask {
            hosts: self.hosts.clone(),
            client,
            catalog,
            app: self.app,
            account: account.to_owned(),
            pick: match &wish {
                Wish::Pick => Some(Pick { mime, files: Vec::new() }),
                Wish::Again(file) => Some(Pick { mime, files: vec![file.clone()] }),
                Wish::Upload(_) | Wish::SignIn | Wish::Catalog => None,
            },
        };
        self.wish = Some(wish);
        std::thread::spawn(move || {
            let done = auth::sign_in(&ask, &stop, |url| {
                let _ = to.send(Login::Browse(url));
                wake();
            });
            if let Some(result) = done {
                let _ = to.send(Login::Done(result));
                wake();
            }
        });
    }

    pub fn cancel_sign_in(&mut self) {
        if let Some(stop) = self.signing.take() {
            stop.stop.store(true, Ordering::Relaxed);
        }
        self.wish = None;
    }

    pub fn send<B: 'static>(&mut self, job: Job<C>)
    where
        C: Cloud<B>,
    {
        let jobs = self.jobs.get_or_insert_with(|| {
            let (jobs, work) = channel();
            let check_copies = self.check_copies;
            let mut api = Api::new(self.hosts.clone(), self.keys.clone());
            api.cleanup_root.clone_from(&self.cleanup_root);
            if let Some(c) = &self.client {
                api.client(c.clone());
            }
            let to = self.sender.clone();
            std::thread::spawn(move || {
                // Поток заканчивается вместе с полкой: у канала не остаётся отправителя.
                let mut catalog = drive::Catalog::default();
                while let Ok(job) = work.recv() {
                    let event = run::<B, C>(&mut api, &mut catalog, job, check_copies);
                    // Даже если после успешной отправки не удалась необязательная сверка,
                    // сохраняем и успех отправки, и факт прекращения доступа.
                    let ended = api.take_access_ended();
                    if ended.is_some() {
                        catalog = drive::Catalog::default();
                    }
                    if !tell(&to, Reply { event, ended }) {
                        break;
                    }
                }
            });
            jobs
        });
        if jobs.send(job).is_ok() {
            self.pending += 1;
        }
    }
}

fn run<B, C: Cloud<B>>(api: &mut Api, index: &mut drive::Catalog, job: Job<C>, check_copies: bool) -> Event<C> {
    let check = |file: &str, ask| {
        if check_copies { drive::check_copy(api, file, ask) } else { Ok(None) }
    };
    match job {
        Job::SaveLogin { grant, catalog } => match api.accept(catalog, &grant) {
            Ok(()) => {
                *index = drive::Catalog::default();
                Event::SignedIn(grant.files, grant.account)
            }
            Err(why) => Event::SignInFailed(why),
        },
        Job::SignOut => {
            *index = drive::Catalog::default();
            Event::SignedOut(api.sign_out())
        }
        Job::List { mimes, catalog, account } => {
            api.select(catalog, &account);
            let result = if catalog { index.list(api, &mimes) } else { drive::list(api, &mimes) };
            Event::Listed(result.and_then(|listing| {
                if !account.is_empty() && !listing.account.eq_ignore_ascii_case(&account) {
                    *index = drive::Catalog::default();
                    return Err(ApiError::SignIn);
                }
                Ok(listing)
            }))
        }
        Job::CheckExport(export) => {
            let result = drive::check_copy(api, &export.file, false).map(|_| ());
            Event::ExportChecked(export, result)
        }
        Job::Open { file, confirmed } => {
            let found = match check(&file, !confirmed) {
                Ok(Some(title)) => return Event::AskCopy { file, title },
                Ok(None) => C::open(api, &file),
                Err(e) => Err(e),
            };
            Event::Opened { file, found }
        }
        Job::Create { doc, title, kind } => {
            let made = C::create_kind(api, kind, &title).and_then(|file| {
                check(&file, false)?;
                let opened = C::open(api, &file)?;
                Ok((file, opened))
            });
            Event::Created { doc, made }
        }
        Job::Pull { doc, file, tab, have } => {
            let got = check(&file, false).and_then(|_| C::pull(api, &file, &tab, &have));
            Event::Pulled { got, doc }
        }
        Job::Push { doc, file, tab, base, edits } => {
            let Edits { requests, after, shape } = edits;
            let done = check(&file, false).and_then(|_| base.push(api, &file, requests))
                .map(|()| C::pull(api, &file, &tab, &after).ok());
            Event::Pushed { doc, after, shape, done }
        }
        Job::Rename { doc, file, title } => {
            let url = format!("{}/drive/v3/files/{}?fields=id", api.hosts.drive, escape(&file));
            let done = api.patch(&url, &json!({ "name": title.clone() })).map(|_| ());
            Event::Renamed { doc, title, done }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::tests::Temp;

    fn next(google: &mut Google<Local>) -> Event<Local> {
        let limit = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if let Some(event) = google.next_event() {
                return event;
            }
            assert!(std::time::Instant::now() < limit, "нет ответа от фонового потока");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn access_ended_follows_the_failed_job_and_does_not_consume_the_next_reply() {
        let server = fake_google::start(0);
        let mut google = Google::<Local>::local("Test", server.port);
        google.keys.write("not-valid").unwrap();
        for catalog in [true, false] {
            google.send::<()>(Job::List { mimes: vec![], catalog, account: String::new() });
        }
        assert!(matches!(next(&mut google), Event::Listed(Err(ApiError::SignIn))));
        assert!(matches!(next(&mut google), Event::AccessEnded(None)));
        assert!(google.is_waiting());
        assert!(matches!(next(&mut google), Event::Listed(Err(ApiError::SignIn))));
        assert!(!google.is_waiting() && google.next_event().is_none());
        assert!(google.keys.read().is_none());
    }

    #[test]
    fn access_ended_reports_a_failed_deletion_before_a_new_login() {
        let server = fake_google::start(0);
        let mut google = Google::<Local>::local("Test", server.port);
        google.keys.deny_delete = true;
        google.keys.write("not-valid").unwrap();
        google.send::<()>(Job::List { mimes: vec![], catalog: false, account: String::new() });
        let (to, replies) = channel();
        google.signing = Some(Attempt { stop: Arc::new(AtomicBool::new(false)), replies });
        to.send(Login::Done(Err("cancelled".into()))).unwrap();
        assert!(matches!(next(&mut google), Event::Listed(Err(ApiError::SignIn))));
        assert!(google.is_draining());
        assert!(matches!(next(&mut google), Event::AccessEnded(Some(warning)) if warning.contains("Test – Google")));
        assert!(!google.is_draining());
        assert!(matches!(next(&mut google), Event::SignInFailed(_)));
    }

    #[test]
    fn sign_out_delivers_its_own_warning_even_when_the_worker_stops() {
        let server = fake_google::start(0);
        let mut google = Google::<Local>::local("Test", server.port);
        google.keys.deny_delete = true;
        google.send::<()>(Job::SignOut);
        google.jobs = None;
        assert!(matches!(next(&mut google), Event::SignedOut(Some(warning)) if warning.contains("Google confirmed")));
        assert!(!google.is_waiting() && google.next_event().is_none());
        assert_eq!(server.lock(|g| g.calls["revoke"]), 1);
    }

    #[test]
    fn the_client_comes_from_the_bundle() {
        let app = Temp::new("bundle");
        let (program, resources) = if cfg!(windows) {
            ("Leko.exe", "")
        } else {
            ("Contents/MacOS/Leko", "Contents/Resources")
        };
        let exe = app.0.join(program);
        assert!(built_in(&exe).is_none());
        fs::create_dir_all(app.0.join(resources)).unwrap();
        let text = r#"{"installed":{"client_id":"i","client_secret":"s"}}"#;
        fs::write(app.0.join(resources).join(CLIENT_FILE), text).unwrap();
        assert_eq!(built_in(&exe).unwrap().id, "i");
    }
}
