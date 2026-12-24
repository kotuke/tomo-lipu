//! Обновление самого приложения из выпусков на GitHub.
//!
//! Новая версия скачивается заранее и встаёт на место старой, когда приложение закрывают или
//! нажимают «Restart Now». Ставится только то, что подписано тем же сертификатом Developer ID:
//! подмена архива на сервере или по дороге ничего не даст.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::Duration;

use rune::rune_json;
use rune::{Tx, WakeKey};

use crate::google::wake;
use crate::tr;

const SITE: &str = "https://github.com/kotuke/tomo-lipu";
const TEAM: &str = "88VB25X5UW";
/// Файл в папке полки. Пока он есть, приложение само обновления не ищет.
const MANUAL_FILE: &str = "manual-updates.state";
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

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum State {
    /// Ещё не спрашивали.
    Idle,
    Checking,
    Latest,
    Loading(Version),
    /// Лежит рядом, проверено и ждёт перезапуска.
    Ready(Version, PathBuf),
    /// Уже на месте старого.
    Installed,
    /// Собрано на этом Mac, а не выпущено: такую копию сеть не заменяет.
    Local,
    Failed(String),
}

/// Что и откуда обновлять.
#[derive(Clone, Debug)]
struct Source {
    name: &'static str,
    app: PathBuf,
    /// Здесь архив распаковывается, сюда же уходит прежняя версия. Диск тот же, что у приложения.
    dir: PathBuf,
    site: String,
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
        Self::with_source(Source::here(name), folder)
    }

    fn with_source(source: Option<Source>, folder: PathBuf) -> Self {
        let automatic = !folder.join(MANUAL_FILE).exists();
        let state = if source.is_some() { State::Idle } else { State::Local };
        Self { source, folder, current: None, state, automatic, shown: false, due: FIRST, relaunch: false, events: channel() }
    }

    pub(crate) fn ready(&self) -> Option<Version> {
        match self.state {
            State::Ready(v, _) => Some(v),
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
        self.current = self.current.or_else(|| version_of(&self.source.as_ref()?.app).ok());
    }

    /// Проверяет сейчас. Если проверка уже идёт или обновление готово, новой не начинает.
    pub(crate) fn check(&mut self) {
        if matches!(self.state, State::Checking | State::Loading(_) | State::Ready(..) | State::Installed) {
            return;
        }
        self.learn();
        let Some(source) = self.source.clone() else { return };
        self.state = State::Checking;
        let to = self.events.0.clone();
        thread::spawn(move || {
            let found = source.fetch(&|s| tell(&to, s)).unwrap_or_else(|s| s);
            tell(&to, found);
        });
    }

    /// `true`, если изменилось то, что видно в окне. `t` это время окна в секундах.
    pub(crate) fn tick(&mut self, t: f64, tx: &mut Tx) -> bool {
        let changed = self.step(t);
        if self.automatic && self.source.is_some() && self.due.is_finite() {
            tx.wake_after_key(WAKE, Duration::from_secs_f64((self.due - t).max(0.0) + 0.001));
        }
        changed
    }

    fn step(&mut self, t: f64) -> bool {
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
        if self.automatic && t >= self.due {
            self.due = f64::INFINITY;
            self.check();
            changed = true;
        }
        changed
    }

    /// Ставит готовое обновление и просит открыть приложение снова. `false`, если ставить нечего.
    pub(crate) fn restart(&mut self) -> bool {
        self.install();
        self.relaunch = self.state == State::Installed;
        self.relaunch
    }

    /// Приложение закрывается: самое время сменить версию.
    pub(crate) fn farewell(&mut self) {
        self.install();
        if std::mem::take(&mut self.relaunch)
            && let Some(s) = &self.source
        {
            open_after_exit(s);
        }
    }

    fn install(&mut self) {
        let (State::Ready(_, new), Some(s)) = (&self.state, &self.source) else { return };
        self.state = match swap(&s.app, new, &s.dir.join("old.app")) {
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
    /// `None`, если программа запущена не из бандла или macOS подсунула ей временную копию.
    fn here(name: &'static str) -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        let app = exe.ancestors().nth(3).filter(|a| a.extension().is_some_and(|e| e == "app"))?.to_path_buf();
        if app.components().any(|c| c.as_os_str() == "AppTranslocation") {
            return None;
        }
        // Подменяется только для проверок и только на этот же компьютер. Подпись нужна и тогда.
        let port = std::env::var("SHELF_UPDATE_PORT").ok().and_then(|p| p.parse::<u16>().ok());
        let site = port.map_or_else(|| SITE.to_owned(), |p| format!("http://127.0.0.1:{p}"));
        let dir = PathBuf::from(std::env::var_os("HOME")?).join("Library/Caches").join(bundle_id(name)).join("update");
        Some(Self { name, app, dir, site })
    }

    fn fetch(&self, tell: &dyn Fn(State)) -> Result<State, State> {
        // Здесь же лежит версия, которую сменило прошлое обновление.
        let _ = fs::remove_dir_all(&self.dir);
        if verify(&self.app, self.name).is_err() {
            return Err(State::Local);
        }
        let current = version_of(&self.app).map_err(State::Failed)?;
        let web = agent(&self.site);
        let text = get(&web, &format!("{}/releases/latest/download/update.json", self.site))
            .and_then(|mut b| b.with_config().limit(1 << 16).read_to_string().map_err(|_| offline()))
            .map_err(State::Failed)?;
        let version = rune_json::parse_owned(&text)
            .ok()
            .and_then(|v| Version::parse(v.get("version")?.as_str()?))
            .ok_or_else(|| State::Failed(tr!("The list of versions makes no sense. Try again later.").into()))?;
        if version <= current {
            return Ok(State::Latest);
        }
        tell(State::Loading(version));
        let app = self.download(&web, version);
        if app.is_err() {
            let _ = fs::remove_dir_all(&self.dir);
        }
        app.map(|a| State::Ready(version, a)).map_err(State::Failed)
    }

    fn download(&self, web: &ureq::Agent, version: Version) -> Result<PathBuf, String> {
        let said = |e: io::Error| e.to_string();
        fs::create_dir_all(&self.dir).map_err(said)?;
        let zip = self.dir.join("app.zip");
        let body = get(web, &format!("{}/releases/download/v{version}/{}.zip", self.site, self.name))?;
        let mut from = body.into_with_config().limit(LARGEST).reader();
        let mut to = fs::File::create(&zip).map_err(said)?;
        io::copy(&mut from, &mut to).map_err(|_| offline())?;
        drop(to);
        let out = self.dir.join("new");
        run(Command::new("/usr/bin/ditto").args(["-x", "-k"]).arg(&zip).arg(&out))?;
        let _ = fs::remove_file(&zip);
        let app = out.join(format!("{}.app", self.name));
        // Ссылка вместо папки прошла бы проверку подписи, а потом могла бы указать на другое.
        if !fs::symlink_metadata(&app).is_ok_and(|m| m.is_dir()) || verify(&app, self.name).is_err() {
            return Err(tr!("The downloaded update isn’t signed by its developer, so it wasn’t installed.").into());
        }
        if version_of(&app)? != version {
            return Err(tr!("The downloaded update is a different version, so it wasn’t installed.").into());
        }
        Ok(app)
    }
}

fn offline() -> String {
    tr!("Can’t reach the server with updates. Check the connection and try again.").to_owned()
}

fn agent(site: &str) -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(site.starts_with("https:"))
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(Duration::from_secs(1800)))
        .max_redirects(5)
        .user_agent("shelf")
        .build()
        .new_agent()
}

fn get(web: &ureq::Agent, url: &str) -> Result<ureq::Body, String> {
    web.get(url).call().map(|r| r.into_body()).map_err(|_| offline())
}

fn bundle_id(name: &str) -> String {
    format!("app.{}.{name}", name.to_lowercase())
}

fn run(c: &mut Command) -> Result<String, String> {
    let out = c.stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

/// Подписано Developer ID нашей команды, под этим же именем и с тех пор не менялось.
fn verify(app: &Path, name: &str) -> Result<(), String> {
    let rule = format!(
        "=identifier \"{}\" and anchor apple generic \
         and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
         and certificate leaf[field.1.2.840.113635.100.6.1.13] exists \
         and certificate leaf[subject.OU] = \"{TEAM}\"",
        bundle_id(name)
    );
    run(Command::new("/usr/bin/codesign").args(["--verify", "--strict", "--deep", "-R", &rule]).arg(app)).map(drop)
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

/// Открывает приложение, когда закончится этот процесс: второй копии рядом с собой оно не допускает.
fn open_after_exit(s: &Source) {
    let mut open = Command::new("/bin/sh");
    open.args(["-c", "pid=$1; shift; while /bin/kill -0 \"$pid\" 2>/dev/null; do /bin/sleep 0.1; done; exec /usr/bin/open \"$@\"", "sh"])
        .arg(std::process::id().to_string());
    // Проверочная копия и после перезапуска не должна трогать настоящую полку.
    for var in [format!("{}_LIBRARY", s.name.to_uppercase()), "SHELF_GOOGLE_PORT".into(), "SHELF_ICLOUD".into(), "SHELF_UPDATE_PORT".into()] {
        if let Ok(value) = std::env::var(&var) {
            open.arg("--env").arg(format!("{var}={value}"));
        }
    }
    let _ = open.arg(&s.app).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

#[cfg(test)]
#[path = "updates_tests.rs"]
mod tests;
