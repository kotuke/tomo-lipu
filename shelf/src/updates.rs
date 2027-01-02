//! Обновление самого приложения: из выпусков на GitHub или со своего сервера ([`Feed`]).
//!
//! Новая версия скачивается заранее и встаёт на место старой, когда приложение закрывают или
//! нажимают «Restart Now». На Mac ставится только то, что подписано тем же сертификатом Developer ID
//! и проверено Apple. Выпуск со своего сервера, кроме того, описан в подписанном файле: для Windows,
//! где сертификата нет, это единственная защита. Подмена на сервере или по дороге ничего не даст.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::Duration;

use aws_lc_rs::digest;
use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
use rune::rune_json::{self, Value};
use rune::{Tx, WakeKey};

use crate::browser::Account;
use crate::google::wake;
use crate::library::library_variable;
use crate::tr;

const SITE: &str = "https://github.com/kotuke/tomo-lipu";
const TEAM: &str = "88VB25X5UW";
/// Файл в папке полки. Пока он есть, приложение само обновления не ищет.
const MANUAL_FILE: &str = "manual-updates.state";
/// Версия, чей установщик запустили последним. По этой записи следующий запуск узнаёт, что он не справился.
const TRIED_FILE: &str = "tried-update.state";
/// Сразу после запуска есть дела важнее.
const FIRST: f64 = 10.0;
const EVERY: f64 = 6.0 * 3600.0;
const RETRY: f64 = 3600.0;
/// Приложение в архиве в несколько раз меньше. Больше бывает только по ошибке.
const LARGEST: u64 = 300 << 20;
const WAKE: WakeKey = WakeKey::new(0x5550_4454);

/// Три числа через точку, как их пишет `bundle.sh`. Из них же складываются адреса и пути.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Version([u32; 3]);

impl Version {
    fn parse(text: &str) -> Option<Self> {
        let mut parts = text.trim().split('.').map(|p| {
            p.bytes().all(|b| b.is_ascii_digit()).then(|| p.parse().ok()).flatten()
        });
        let v = [parts.next()??, parts.next()??, parts.next()??];
        parts.next().is_none().then_some(Self(v))
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [a, b, c] = self.0;
        write!(f, "{a}.{b}.{c}")
    }
}

/// Выпуски на своём сервере, а не на GitHub.
///
/// По адресу `site` лежит `{"manifest": "…", "signature": "…"}`. `manifest` это текст, подписанный
/// ключом Ed25519, подпись записана в base64:
///
/// ```json
/// {"app": "com.example.app", "version": "1.2.3",
///  "macos": {"file": "App-1.2.3.zip", "size": 1, "sha256": "…"},
///  "windows": {"file": "App-1.2.3.exe", "size": 1, "sha256": "…"}}
/// ```
///
/// Сами файлы сервер отдаёт по адресу `<site>/<file>`, можно и через перенаправление. На Mac это архив
/// с `<имя приложения>.app`, в Windows установщик NSIS. Ему передаётся `/S`, а если приложение нужно
/// открыть снова, то и `/RESTART`.
///
/// Описание сервер отдаёт всем, а файлы может только своим. Поэтому за файлом программа приходит
/// с учётной записью подключённого сервера, но только если он и раздаёт выпуски ([`pass`]).
#[derive(Clone, Copy, Debug)]
pub struct Feed {
    pub site: &'static str,
    /// Открытый ключ в base64. Закрытый не хранится ни на сервере, ни в репозитории.
    pub key: &'static str,
    /// Идентификатор приложения: он же стоит в подписи Developer ID и в `app` описания.
    pub bundle: &'static str,
    pub version: &'static str,
    /// Файл, который установщик Windows кладёт рядом с программой. Без него копию не ставили, и
    /// обновлять её нельзя.
    pub uninstaller: &'static str,
    /// Страница, где человек скачает приложение сам, если обновиться не вышло.
    pub page: &'static str,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum State {
    /// Ещё не спрашивали.
    Idle,
    Checking,
    Latest,
    Loading(Version),
    /// Лежит рядом, проверено и ждёт перезапуска.
    Ready(Version, PathBuf, Option<(u64, Vec<u8>)>),
    /// Уже на месте старого.
    Installed,
    /// Собрано на этом компьютере, а не выпущено: такую копию сеть не заменяет.
    Local,
    Failed(String),
}

/// Что и откуда обновлять.
#[derive(Clone, Debug)]
struct Source {
    name: &'static str,
    /// Бандл на Mac, сама программа в Windows.
    app: PathBuf,
    /// Здесь архив распаковывается, сюда же уходит прежняя версия. Диск тот же, что у приложения.
    dir: PathBuf,
    site: String,
    feed: Option<Feed>,
}

/// Что лежит на сервере.
struct Release {
    version: Version,
    url: String,
    /// Размер и SHA-256 из подписанного описания.
    proof: Option<(u64, Vec<u8>)>,
}

pub(crate) struct Updates {
    source: Option<Source>,
    folder: PathBuf,
    /// Известна после первой проверки.
    pub(crate) current: Option<Version>,
    pub(crate) state: State,
    pub(crate) automatic: bool,
    /// Окошко «Check for Updates…».
    pub(crate) shown: bool,
    due: f64,
    relaunch: bool,
    events: (Sender<State>, Receiver<State>),
}

impl Updates {
    pub(crate) fn new(name: &'static str, folder: PathBuf) -> Self {
        Self::with_source(Source::here(name, None), folder)
    }

    pub(crate) fn from_feed(name: &'static str, folder: PathBuf, feed: Feed) -> Self {
        let mut updates = Self::with_source(Source::here(name, Some(feed)), folder);
        updates.current = Version::parse(feed.version);
        updates.recall(&feed);
        updates
    }

    /// Установщик Windows работает, когда приложение уже закрыто, и рассказать о неудаче может только
    /// следующий запуск.
    fn recall(&mut self, feed: &Feed) {
        let file = self.folder.join(TRIED_FILE);
        let Some(tried) = fs::read_to_string(&file).ok().and_then(|t| Version::parse(&t)) else { return };
        let _ = fs::remove_file(file);
        if self.current.is_some_and(|v| v < tried) {
            self.state = State::Failed(tr!("Version {} didn’t install. Try again later or download it from {}", tried, feed.page));
            self.shown = true;
        }
    }

    fn with_source(source: Option<Source>, folder: PathBuf) -> Self {
        let automatic = !folder.join(MANUAL_FILE).exists();
        let state = if source.is_some() { State::Idle } else { State::Local };
        Self { source, folder, current: None, state, automatic, shown: false, due: FIRST, relaunch: false, events: channel() }
    }

    pub(crate) fn ready(&self) -> Option<Version> {
        match self.state {
            State::Ready(v, ..) => Some(v),
            _ => None,
        }
    }

    pub(crate) fn set_automatic(&mut self, on: bool) -> io::Result<()> {
        let file = self.folder.join(MANUAL_FILE);
        if on {
            fs::remove_file(file).or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) })?;
            self.due = 0.0;
        } else {
            fs::create_dir_all(&self.folder)?;
            fs::write(file, "")?;
        }
        self.automatic = on;
        Ok(())
    }

    /// Узнаёт свою версию, если проверки ещё не было.
    pub(crate) fn learn(&mut self) {
        self.current = self.current.or_else(|| self.source.as_ref()?.current().ok());
    }

    /// Проверяет сейчас. Если проверка уже идёт или обновление готово, новой не начинает.
    pub(crate) fn check(&mut self, account: Option<Account>) {
        if matches!(self.state, State::Checking | State::Loading(_) | State::Ready(..) | State::Installed) {
            return;
        }
        self.learn();
        let Some(source) = self.source.clone() else { return };
        self.state = State::Checking;
        let to = self.events.0.clone();
        thread::spawn(move || {
            let found = source.fetch(account.as_ref(), &|s| tell(&to, s)).unwrap_or_else(|s| s);
            tell(&to, found);
        });
    }

    /// Пора ли проверять самим. `t` это время окна в секундах.
    pub(crate) fn is_due(&self, t: f64) -> bool {
        self.automatic && t >= self.due
    }

    /// `true`, если изменилось то, что видно в окне. Учётная запись нужна, только когда [`Self::is_due`].
    pub(crate) fn tick(&mut self, t: f64, account: Option<Account>, tx: &mut Tx) -> bool {
        let changed = self.step(t, account);
        if self.automatic && self.source.is_some() && self.due.is_finite() {
            tx.wake_after_key(WAKE, Duration::from_secs_f64((self.due - t).max(0.0) + 0.001));
        }
        changed
    }

    fn step(&mut self, t: f64, account: Option<Account>) -> bool {
        let mut changed = false;
        while let Ok(s) = self.events.1.try_recv() {
            self.due = match &s {
                State::Failed(_) => t + RETRY,
                State::Latest => t + EVERY,
                _ => f64::INFINITY,
            };
            self.state = s;
            changed = true;
        }
        if self.is_due(t) {
            self.due = f64::INFINITY;
            self.check(account);
            changed = true;
        }
        changed
    }

    /// Ставит готовое обновление и просит открыть приложение снова. `false`, если ставить нечего.
    pub(crate) fn restart(&mut self) -> bool {
        if cfg!(windows) {
            // Установщик заменит файл, только когда программа закроется, поэтому запускает его `farewell`.
            self.relaunch = self.ready().is_some();
            return self.relaunch;
        }
        self.install();
        self.relaunch = self.state == State::Installed;
        self.relaunch
    }

    /// Приложение закрывается: самое время сменить версию.
    pub(crate) fn farewell(&mut self) {
        self.install();
        if std::mem::take(&mut self.relaunch)
            && !cfg!(windows)
            && let Some(s) = &self.source
        {
            open_after_exit(s);
        }
    }

    fn install(&mut self) {
        let (State::Ready(version, new, proof), Some(s)) = (&self.state, &self.source) else { return };
        let done = if cfg!(windows) {
            // Записи может и не быть: тогда о неудаче скажет только прежний номер версии.
            let _ = fs::write(self.folder.join(TRIED_FILE), version.to_string());
            check_installer(new, proof.as_ref()).and_then(|_| run_installer(new, parent(&s.app), self.relaunch))
        } else {
            swap(&s.app, new, &s.dir.join("old.app"))
        };
        self.state = match done {
            Ok(()) => State::Installed,
            Err(e) => State::Failed(tr!("Can’t replace {} in {}: {}", s.name, parent(&s.app).display(), e)),
        };
    }
}

fn tell(to: &Sender<State>, s: State) {
    // Окно могло закрыться раньше, тогда рассказывать некому.
    let _ = to.send(s);
    wake();
}

fn parent(p: &Path) -> &Path {
    p.parent().unwrap_or(p)
}

impl Source {
    /// `None`, если программу не устанавливали: запустили не из бандла, macOS подсунула временную копию
    /// или рядом нет следов установщика Windows.
    fn here(name: &'static str, feed: Option<Feed>) -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        let (app, dir) = if cfg!(windows) {
            let ours = !cfg!(debug_assertions) && parent(&exe).join(feed?.uninstaller).exists();
            let cache = ours.then(|| std::env::var_os("LOCALAPPDATA")).flatten()?;
            (exe, PathBuf::from(cache).join(name).join("update"))
        } else {
            let app = exe.ancestors().nth(3).filter(|a| a.extension().is_some_and(|e| e == "app"))?.to_path_buf();
            if app.components().any(|c| c.as_os_str() == "AppTranslocation") {
                return None;
            }
            let caches = PathBuf::from(std::env::var_os("HOME")?).join("Library/Caches");
            (app, caches.join(bundle_id(name, feed)).join("update"))
        };
        let site = feed.map_or(SITE, |f| f.site);
        // Подменяется только для проверок и только на этот же компьютер. Подпись нужна и тогда.
        let port = std::env::var("SHELF_UPDATE_PORT").ok().and_then(|p| p.parse::<u16>().ok());
        let site = port.map_or_else(|| site.to_owned(), |p| format!("http://127.0.0.1:{p}{}", feed.map_or("", |f| path_of(f.site))));
        Some(Self { name, app, dir, site, feed })
    }

    fn current(&self) -> Result<Version, String> {
        match self.feed.and_then(|f| Version::parse(f.version)) {
            Some(v) => Ok(v),
            None => version_of(&self.app),
        }
    }

    fn fetch(&self, account: Option<&Account>, tell: &dyn Fn(State)) -> Result<State, State> {
        // Здесь же лежит версия, которую сменило прошлое обновление.
        let _ = fs::remove_dir_all(&self.dir);
        if !cfg!(windows) && self.verify(&self.app).is_err() {
            return Err(State::Local);
        }
        let current = self.current().map_err(State::Failed)?;
        let web = agent(&self.site);
        let Some(release) = self.latest(&web).map_err(State::Failed)?.filter(|r| r.version > current) else {
            return Ok(State::Latest);
        };
        tell(State::Loading(release.version));
        let app = self.download(&web, &release, account);
        if app.is_err() {
            let _ = fs::remove_dir_all(&self.dir);
        }
        app.map(|a| State::Ready(release.version, a, release.proof)).map_err(State::Failed)
    }

    /// `None`, если для этой системы ничего не выпускали.
    fn latest(&self, web: &ureq::Agent) -> Result<Option<Release>, String> {
        let list = match self.feed {
            Some(_) => self.site.clone(),
            None => format!("{}/releases/latest/download/update.json", self.site),
        };
        let mut body = web.get(&list).call().map_err(|_| offline())?.into_body();
        let text = body.with_config().limit(1 << 16).read_to_string().map_err(|_| offline())?;
        let strange = || tr!("The list of versions makes no sense. Try again later.").to_owned();
        let v = rune_json::parse_owned(&text).map_err(|_| strange())?;
        if let Some(feed) = &self.feed {
            return feed.read(&v, &self.site);
        }
        let version = v.get("version").and_then(|v| Version::parse(v.as_str()?)).ok_or_else(strange)?;
        let url = format!("{}/releases/download/v{version}/{}.zip", self.site, self.name);
        Ok(Some(Release { version, url, proof: None }))
    }

    /// Скачивает и проверяет выпуск. Отдаёт бандл, который встанет на место прежнего, или установщик.
    fn download(&self, web: &ureq::Agent, r: &Release, account: Option<&Account>) -> Result<PathBuf, String> {
        let said = |e: io::Error| e.to_string();
        fs::create_dir_all(&self.dir).map_err(said)?;
        let file = self.dir.join(if cfg!(windows) { "setup.exe" } else { "app.zip" });
        let limit = r.proof.as_ref().map_or(LARGEST, |(size, _)| *size);
        let mut ask = web.get(&r.url);
        if let Some(key) = pass(&r.url, account) {
            ask = ask.header("Authorization", key);
        }
        let answer = ask.call().map_err(|e| match (e, &self.feed) {
            (ureq::Error::StatusCode(401 | 403), Some(feed)) => {
                tr!("Version {} is out, but the server didn’t let this app download it. Sign in to your account in the app or download it from {}", r.version, feed.page)
            }
            _ => offline(),
        })?;
        let mut from = answer.into_body().into_with_config().limit(limit.saturating_add(1)).reader();
        let mut to = fs::File::create(&file).map_err(said)?;
        let mut sum = digest::Context::new(&digest::SHA256);
        let mut chunk = vec![0; 64 << 10];
        let mut size = 0;
        loop {
            let n = from.read(&mut chunk).map_err(|_| offline())?;
            if n == 0 {
                break;
            }
            sum.update(&chunk[..n]);
            to.write_all(&chunk[..n]).map_err(said)?;
            size += n as u64;
        }
        to.sync_all().map_err(said)?;
        drop(to);
        if let Some((want, hash)) = &r.proof
            && (size != *want || sum.finish().as_ref() != hash)
        {
            return Err(tr!("The downloaded update is damaged, so it wasn’t installed. Try again later.").into());
        }
        if cfg!(windows) {
            return Ok(file);
        }
        let out = self.dir.join("new");
        run(Command::new("/usr/bin/ditto").args(["-x", "-k"]).arg(&file).arg(&out))?;
        let _ = fs::remove_file(&file);
        let app = out.join(format!("{}.app", self.name));
        // Ссылка вместо папки прошла бы проверку подписи, а потом могла бы указать на другое.
        if !fs::symlink_metadata(&app).is_ok_and(|m| m.is_dir()) || self.verify(&app).is_err() {
            return Err(tr!("The downloaded update isn’t signed by its developer, so it wasn’t installed.").into());
        }
        if run(Command::new("/usr/sbin/spctl").args(["--assess", "--type", "execute"]).arg(&app)).is_err() {
            return Err(tr!("The downloaded update wasn’t checked by Apple, so it wasn’t installed.").into());
        }
        if version_of(&app)? != r.version {
            return Err(tr!("The downloaded update is a different version, so it wasn’t installed.").into());
        }
        Ok(app)
    }

    /// Подписано Developer ID нашей команды, под этим же именем и с тех пор не менялось.
    fn verify(&self, app: &Path) -> Result<(), String> {
        let rule = format!(
            "=identifier \"{}\" and anchor apple generic \
             and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
             and certificate leaf[field.1.2.840.113635.100.6.1.13] exists \
             and certificate leaf[subject.OU] = \"{TEAM}\"",
            bundle_id(self.name, self.feed)
        );
        run(Command::new("/usr/bin/codesign").args(["--verify", "--strict", "--deep", "-R", &rule]).arg(app)).map(drop)
    }
}

impl Feed {
    /// Разбирает ответ сервера. До проверки подписи из описания ничего не берём.
    fn read(&self, v: &Value, site: &str) -> Result<Option<Release>, String> {
        let forged = || tr!("The list of versions isn’t signed by the developer, so nothing was downloaded.").to_owned();
        let text = |key: &str| v.get(key).and_then(Value::as_str).ok_or_else(forged);
        let decode = |s: &str| rune_base64::STANDARD.decode(s).map_err(|_| forged());
        let manifest = text("manifest")?;
        UnparsedPublicKey::new(&ED25519, decode(self.key)?)
            .verify(manifest.as_bytes(), &decode(text("signature")?)?)
            .map_err(|_| forged())?;
        let m = rune_json::parse_owned(manifest).unwrap_or(Value::Null);
        let strange = || tr!("The list of versions makes no sense. Try again later.").to_owned();
        if m.get("app").and_then(Value::as_str) != Some(self.bundle) {
            return Err(strange());
        }
        let version = m.get("version").and_then(|v| Version::parse(v.as_str()?)).ok_or_else(strange)?;
        let Some(f) = m.get(if cfg!(windows) { "windows" } else { "macos" }) else { return Ok(None) };
        let part = || {
            let file = f.get("file")?.as_str().filter(|n| is_plain(n))?;
            let size = f.get("size")?.as_u64().filter(|s| *s <= LARGEST)?;
            let hash = unhex(f.get("sha256")?.as_str()?).filter(|h| h.len() == digest::SHA256_OUTPUT_LEN)?;
            Some(Release { version, url: format!("{site}/{file}"), proof: Some((size, hash)) })
        };
        part().map(Some).ok_or_else(strange)
    }
}

/// Имя файла, которое не уведёт адрес в другое место.
fn is_plain(name: &str) -> bool {
    !name.starts_with('.') && !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    let digit = |b: u8| char::from(b).to_digit(16).map(|d| d as u8);
    s.as_bytes().chunks(2).map(|p| Some(digit(p[0])? << 4 | digit(*p.get(1)?)?)).collect()
}

/// Путь из адреса `https://example.com/a/b`.
fn path_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.find('/').map_or("", |i| &rest[i..])
}

fn offline() -> String {
    tr!("Can’t reach the server with updates. Check the connection and try again.").to_owned()
}

/// Заголовок с учётной записью, если её выдал тот же сервер, что раздаёт выпуски. Другому пароль
/// не показываем.
fn pass(url: &str, account: Option<&Account>) -> Option<String> {
    account.filter(|a| origin_of(&a.address).eq_ignore_ascii_case(origin_of(url))).map(Account::authorization)
}

/// `https://example.com` из адреса `https://example.com/a/b`.
fn origin_of(url: &str) -> &str {
    &url[..url.len() - path_of(url).len()]
}

fn agent(site: &str) -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(site.starts_with("https:"))
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(Duration::from_secs(1800)))
        .max_redirects(5)
        // Сам файл часто лежит в хранилище: туда учётная запись уйти не должна.
        .redirect_auth_headers(ureq::config::RedirectAuthHeaders::Never)
        .user_agent("shelf")
        .build()
        .new_agent()
}

fn bundle_id(name: &str, feed: Option<Feed>) -> String {
    feed.map_or_else(|| format!("app.{}.{name}", name.to_lowercase()), |f| f.bundle.to_owned())
}

fn run(c: &mut Command) -> Result<String, String> {
    let out = c.stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

fn version_of(app: &Path) -> Result<Version, String> {
    let text = run(Command::new("/usr/bin/plutil")
        .args(["-extract", "CFBundleShortVersionString", "raw", "-o", "-"])
        .arg(app.join("Contents/Info.plist")))?;
    Version::parse(&text).ok_or_else(|| tr!("“{}” isn’t a version.", text))
}

/// Старое уходит в `old`, новое встаёт на его место. Если не встало, старое возвращается.
fn swap(app: &Path, new: &Path, old: &Path) -> io::Result<()> {
    let _ = fs::remove_dir_all(old);
    fs::rename(app, old)?;
    fs::rename(new, app).inspect_err(|_| {
        let _ = fs::rename(old, app);
    })
}

// Между скачиванием и выходом могут пройти дни. Установщик из кеша снова сверяем с подписью.
fn check_installer(file: &Path, proof: Option<&(u64, Vec<u8>)>) -> io::Result<()> {
    let bad = || io::Error::from(io::ErrorKind::InvalidData);
    let (size, hash) = proof.ok_or_else(bad)?;
    let mut src = fs::File::open(file)?.take(size + 1);
    let mut sum = digest::Context::new(&digest::SHA256);
    let mut chunk = vec![0; 64 << 10];
    loop {
        let n = src.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        sum.update(&chunk[..n]);
    }
    (src.limit() == 1 && sum.finish().as_ref() == hash).then_some(()).ok_or_else(bad)
}

/// Запускает установщик Windows. Он сам дождётся, пока программа закроется.
fn run_installer(setup: &Path, folder: &Path, restart: bool) -> io::Result<()> {
    let mut c = Command::new(setup);
    c.arg("/S");
    if restart {
        c.arg("/RESTART");
    }
    // Программа могла стоять не там, куда её поставили бы сейчас.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // NSIS ждёт этот параметр последним и без кавычек, даже если в пути есть пробелы.
        c.raw_arg(format!("/D={}", folder.display()));
    }
    #[cfg(not(windows))]
    let _ = folder;
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map(drop)
}

/// Открывает приложение, когда закончится этот процесс: второй копии рядом с собой оно не допускает.
fn open_after_exit(s: &Source) {
    let mut open = Command::new("/bin/sh");
    open.args(["-c", "pid=$1; shift; while /bin/kill -0 \"$pid\" 2>/dev/null; do /bin/sleep 0.1; done; exec /usr/bin/open \"$@\"", "sh"])
        .arg(std::process::id().to_string());
    // Проверочная копия и после перезапуска не должна трогать настоящую полку.
    let shared = ["SHELF_GOOGLE_PORT", "SHELF_ICLOUD", "SHELF_KEYS", "SHELF_UPDATE_PORT"].map(String::from);
    for var in shared.into_iter().chain([library_variable(s.name)]) {
        if let Ok(value) = std::env::var(&var) {
            open.arg("--env").arg(format!("{var}={value}"));
        }
    }
    let _ = open.arg(&s.app).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

#[cfg(test)]
#[path = "updates_tests.rs"]
mod tests;
