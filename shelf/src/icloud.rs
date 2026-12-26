//! Документы прямо в файлах, в iCloud Drive или на сервере WebDAV: список, правка на месте и слежение
//! за чужими изменениями. Что делать с документом, от места не зависит; места отличает [`Place`], а
//! запросы к серверу живут в `server`.
//!
//! Открытого API у iCloud нет, но сами файлы лежат на диске, а синхронизирует их macOS. Чтение может
//! ждать загрузки из сети, поэтому с диском работают только фоновые потоки.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

use rune::rune_json::{Value, json};
use rune::credentials::Credentials;
use rune::{TextEdit, Tx, WakeKey};

use crate::browser::{Account, Service, Stop};
use crate::google::drive::{Drive, Item, Listing, ROOT};
use crate::google::{Side, Status, wake};
use crate::library::{Body, Doc, Foreign, Imported, Library, Notice};
use crate::ooxml::Losses;
use crate::server::{self, ADDRESS_FILE, Keys, Mark, Refusal, Server};
use crate::shell::file_name;
use crate::lang::t;
use crate::tr;

/// Как раздел называется в окне.
pub const NAME: &str = "iCloud";
/// Пока файл лежит на месте, iCloud считается подключённым.
pub(crate) const STATE_FILE: &str = "icloud.state";
const SERVER_FILE: &str = "server.state";
/// Прежние версии файлов: каждая сохраняется один раз, перед первой нашей записью.
const ORIGINALS: &str = "Originals";
/// Папка iCloud Drive среди папок программ. Остальные названы по программам: `com~apple~Pages`.
const DRIVE: &str = if cfg!(windows) { "iCloudDrive" } else { "com~apple~CloudDocs" };

const WATCH: WakeKey = WakeKey::new(0x4943_4C44);
/// Пауза в работе, после которой правки уходят в файл, и предел ожидания.
const IDLE: f64 = 1.5;
const LONGEST: f64 = 10.0;
/// Как часто смотрим, не изменился ли открытый файл, и перечитываем список папок.
const LOOK: f64 = 4.0;
const EVERY: f64 = 60.0;
/// Сервер отвечает по сети, а каждая папка это отдельный запрос.
const LOOK_AFAR: f64 = 10.0;
const EVERY_AFAR: f64 = 300.0;
/// Самая долгая пауза между попытками после сбоя.
const SLOWEST: f64 = 60.0;

/// Пределы обхода: в iCloud Drive может лежать что угодно.
const DEEPEST: usize = 20;
const MOST: usize = 100_000;
/// Папки, которые Finder показывает одним файлом.
const PACKAGES: [&str; 12] = [
    "app", "bundle", "framework", "key", "numbers", "pages", "rtfd", "photoslibrary", "band", "logicx", "xcodeproj", "playground",
];

/// По чему узнаём, что файл тот же. Время меняется и без правок, поэтому решает содержимое.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Stamp {
    modified: i64,
    len: u64,
    hash: u64,
}

impl Stamp {
    fn new(m: &fs::Metadata, bytes: &[u8]) -> Self {
        // FNV-1a: отпечаток хранится между запусками, а стандартный может смениться с версией Rust.
        Self { hash: Self::hash(bytes), ..Self::quick(m) }
    }

    fn hash(bytes: &[u8]) -> u64 {
        bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h: u64, b| (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3))
    }

    fn quick(m: &fs::Metadata) -> Self {
        // Наносекунды от начала эпохи: столько же давал `stat`, по которому сделаны прежние отметки.
        let modified = m.modified().map_or(0, |t| match t.duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_nanos() as i64,
            Err(e) => -(e.duration().as_nanos() as i64),
        });
        Self { modified, len: m.len(), hash: 0 }
    }

    fn is_quick(&self, m: &fs::Metadata) -> bool {
        Self { hash: 0, ..*self } == Self::quick(m)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Trouble {
    Missing,
    /// Лист переименовали или удалили.
    NoPlace,
    Disk(String),
}

impl Trouble {
    fn text(&self) -> String {
        match self {
            Self::Missing | Self::NoPlace => tr!("The file was moved, renamed or deleted.").into(),
            Self::Disk(why) => why.clone(),
        }
    }
}

/// Файл, который документ правит на месте.
pub struct FileLink {
    /// Путь от папки `Mobile Documents`. Он же идентификатор файла в дереве.
    pub path: String,
    /// Лист, если это книга.
    place: String,
    /// Название документа, соответствующее имени файла.
    name: String,
    /// В файле только этот документ: тогда вместе с документом переименовываем и файл.
    sole: bool,
    /// Прежняя версия уже отложена.
    kept: bool,
    stamp: Stamp,
    /// Прочитать файл заново, даже если он не менялся.
    pub(crate) reread: bool,
    /// Версия документа, которая лежит в файле.
    clean: Option<u64>,
    busy: bool,
    first_edit: Option<f64>,
    last_edit: f64,
    next: f64,
    fails: i32,
    /// Версия, которую нельзя внести в файл, и почему.
    refused: Option<(u64, String)>,
    trouble: Option<Trouble>,
    /// Чужая версия, пока пользователь выбирает.
    held: Option<Found>,
    asking: bool,
}

impl FileLink {
    fn new(path: String, place: String, name: String, sole: bool, stamp: Stamp) -> Self {
        Self {
            path,
            place,
            name,
            sole,
            kept: false,
            stamp,
            reread: false,
            clean: None,
            busy: false,
            first_edit: None,
            last_edit: f64::NEG_INFINITY,
            next: 0.0,
            fails: 0,
            refused: None,
            trouble: None,
            held: None,
            asking: false,
        }
    }

    pub(crate) fn save(&self, seen: u64) -> Value {
        json!({
            "path": self.path.clone(),
            "place": self.place.clone(),
            "name": self.name.clone(),
            "sole": self.sole,
            "kept": self.kept,
            "modified": self.stamp.modified,
            "len": self.stamp.len.to_string(),
            "hash": format!("{:x}", self.stamp.hash),
            "pending": self.clean != Some(seen),
        })
    }

    pub(crate) fn load(v: &Value, seen: u64) -> Option<Self> {
        let text = |key: &str| Some(v.get(key)?.as_str()?.to_owned());
        let on = |key: &str| v.get(key)?.as_bool();
        let stamp = Stamp {
            modified: v.get("modified")?.as_i64()?,
            len: text("len")?.parse().ok()?,
            hash: u64::from_str_radix(&text("hash")?, 16).ok()?,
        };
        let mut link = Self::new(text("path")?, text("place")?, text("name")?, on("sole")?, stamp);
        link.kept = on("kept")?;
        link.clean = (!on("pending")?).then_some(seen);
        Some(link)
    }

    pub(crate) fn spot(&self) -> Spot {
        Spot::of(&self.path)
    }

    /// Через сколько снова посмотреть, не изменился ли файл.
    fn look(&self) -> f64 {
        if self.spot() == Spot::Server { LOOK_AFAR } else { LOOK }
    }

    pub(crate) fn edited(&mut self, t: f64) {
        self.first_edit.get_or_insert(t);
        self.last_edit = t;
    }

    fn fail(&mut self, why: Trouble, t: f64) {
        self.fails = (self.fails + 1).min(10);
        self.next = t + (self.look() * f64::from(self.fails)).min(SLOWEST);
        self.trouble = Some(why);
    }
}

/// Документ из файла. Содержимое в том же виде, в котором лежит на полке: потоки не передают друг
/// другу сами документы.
struct Sheet {
    place: String,
    name: Option<String>,
    body: Value,
    notes: Losses,
}

pub(crate) struct Found {
    stamp: Stamp,
    docs: Vec<Sheet>,
}

enum Look {
    Same(Stamp),
    Changed(Found),
}

enum Fail {
    /// Пока правили здесь, файл изменился.
    Changed,
    Refused(String),
    Disk(Trouble),
}

enum Event {
    Listed(Result<Vec<Item>, NoList>),
    Opened { path: String, copy: bool, got: Result<Found, String> },
    Looked { doc: String, got: Result<Look, Trouble> },
    /// `shape` это строение документа, каким оно ушло в файл.
    Saved { doc: String, path: String, seen: u64, shape: Option<Value>, old: Stamp, done: Result<Stamp, Fail> },
    Renamed { doc: String, title: String, done: Result<String, String> },
    Joined(Result<Box<Server>, String>),
    /// Чем кончился вход в браузере. `None`, если его отменили.
    Signed(Option<Result<Box<Server>, String>>),
    Folders(Result<Vec<Folder>, String>),
    Put { doc: String, seen: u64, shape: Option<Value>, done: Result<Placed, String> },
}

/// Папка, в которую можно положить документ.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Folder {
    pub path: String,
    /// «Газпром / Договоры».
    pub label: String,
}

/// Новый файл на сервере.
struct Placed {
    path: String,
    place: String,
    /// Имя могло оказаться занято, и файл получил другое.
    title: String,
    stamp: Stamp,
}

/// Окошко «куда сохранить».
#[derive(Default)]
pub(crate) struct Putting {
    /// Документ, который сохраняют. `None`, пока окошко закрыто.
    pub doc: Option<String>,
    pub search: TextEdit,
    /// `None`, пока список не пришёл.
    pub folders: Option<Result<Vec<Folder>, String>>,
}

/// Почему список не пришёл.
struct NoList {
    why: String,
    /// Сервер не принял пароль: пора войти снова.
    locked: bool,
}

impl From<String> for NoList {
    fn from(why: String) -> Self {
        Self { why, locked: false }
    }
}

impl From<Refusal> for NoList {
    fn from(r: Refusal) -> Self {
        Self { why: r.text(), locked: r == Refusal::SignIn }
    }
}

/// То, что ждёт, пока окно закончит начатую правку.
pub(crate) enum Arrival {
    Opened { path: String, copy: bool, found: Found },
    Changed { doc: String, found: Found },
}

/// Окошко с адресом сервера.
#[derive(Default)]
pub(crate) struct Joining {
    pub shown: bool,
    pub address: TextEdit,
    pub user: TextEdit,
    pub password: TextEdit,
    pub busy: bool,
    pub error: Option<String>,
}

/// Где лежит файл. Видно по пути: у файла на сервере он начинается с `/`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Spot {
    Icloud,
    Server,
}

impl Spot {
    pub(crate) const ALL: [Self; 2] = [Self::Icloud, Self::Server];

    pub(crate) fn of(path: &str) -> Self {
        if path.starts_with('/') { Self::Server } else { Self::Icloud }
    }
}

/// Как называть место в сообщениях. У безымянного сервера вместо имени слова «на сервере».
#[derive(Clone, Copy)]
pub(crate) struct PlaceName(Option<&'static str>);

impl PlaceName {
    /// Обе строки берутся из словаря, в `named` имя встаёт на место `{}`.
    pub(crate) fn words(self, named: &'static str, plain: &'static str) -> String {
        match self.0 {
            Some(name) => crate::lang::fill(t(named), &[&name]),
            None => t(plain).into(),
        }
    }
}

/// Откуда читать и куда писать.
#[derive(Clone)]
enum Place {
    /// `~/Library/Mobile Documents`.
    Disk(PathBuf),
    /// `None`, пока сервер не подключили.
    Server(Option<Server>),
}

pub(crate) struct Icloud {
    place: Place,
    /// Пароль от сервера.
    keys: Option<Keys>,
    /// Папка полки: там временные файлы и прежние версии.
    home: PathBuf,
    /// `None`, пока iCloud не подключили.
    tree: Option<Drive>,
    trouble: Option<String>,
    pub(crate) locked: bool,
    /// Сервер, который приложение знает само.
    pub(crate) service: Option<Service>,
    signing: Option<Stop>,
    dirty: bool,
    pub(crate) opening: Vec<String>,
    /// Файл, который нажали последним, и документ, открытый в ту минуту.
    wanted: Option<(String, String)>,
    pub(crate) arrived: Vec<Arrival>,
    send: Sender<Event>,
    events: Receiver<Event>,
    /// Сколько работ идёт в фоне.
    running: usize,
}

impl Icloud {
    fn new(base: PathBuf, home: PathBuf) -> Self {
        Self::at(Place::Disk(base), None, home)
    }

    fn server(keys: Keys, home: PathBuf) -> Self {
        let known = fs::read_to_string(home.join(ADDRESS_FILE)).ok().and_then(|t| server::restore(&t, &keys));
        let found = known.is_some();
        let mut c = Self::at(Place::Server(known), Some(keys), home);
        if !found {
            c.tree = None;
        } else if c.tree.is_none() {
            c.tree = Some(Drive::default());
        }
        c
    }

    fn at(place: Place, keys: Option<Keys>, home: PathBuf) -> Self {
        let (send, events) = channel();
        let tree = fs::read_to_string(home.join(place.state_file())).ok().and_then(|t| Drive::from_text(&t));
        Self {
            place,
            keys,
            home,
            tree,
            trouble: None,
            locked: false,
            service: None,
            signing: None,
            dirty: false,
            opening: Vec::new(),
            wanted: None,
            arrived: Vec::new(),
            send,
            events,
            running: 0,
        }
    }

    fn work(&mut self, job: impl FnOnce() -> Event + Send + 'static) {
        self.running += 1;
        let send = self.send.clone();
        thread::spawn(move || {
            if send.send(job()).is_ok() {
                wake();
            }
        });
    }

    /// Имя раздела в боковой панели.
    pub(crate) fn name(&self) -> &str {
        match &self.place {
            Place::Server(_) if self.service.is_some() => self.service.map_or("", |s| t(s.name)),
            Place::Server(Some(s)) => s.host(),
            Place::Server(None) => "",
            Place::Disk(_) => NAME,
        }
    }

    /// Под каким именем вошли на сервер.
    pub(crate) fn user(&self) -> String {
        match &self.place {
            Place::Server(Some(s)) => s.user.clone(),
            _ => String::new(),
        }
    }

    fn every(&self) -> f64 {
        if matches!(self.place, Place::Disk(_)) { EVERY } else { EVERY_AFAR }
    }

    pub(crate) fn keep(&mut self) {
        if std::mem::take(&mut self.dirty) {
            let path = self.home.join(self.place.state_file());
            // Неудача не страшна: список собирается заново.
            let _ = match &self.tree {
                Some(d) => fs::write(path, d.to_text()),
                None => fs::remove_file(path),
            };
        }
    }
}

// --- Работа с диском ------------------------------------------------------------------------------

fn said(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::PermissionDenied => {
            tr!("macOS doesn’t let this app read iCloud Drive. Allow it in System Settings, Privacy & Security, Files & Folders.").into()
        }
        io::ErrorKind::TimedOut => tr!("The file didn’t download from iCloud. Check the internet connection.").into(),
        io::ErrorKind::StorageFull => tr!("The disk is full.").into(),
        _ => e.to_string(),
    }
}

fn trouble(e: &io::Error) -> Trouble {
    if e.kind() == io::ErrorKind::NotFound { Trouble::Missing } else { Trouble::Disk(said(e)) }
}

pub(crate) fn extension(name: &str) -> String {
    Path::new(name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// Расширения и программы iWork, чьи документы бывают папками.
const IWORK: [(&str, &str); 2] = [("numbers", "Numbers"), ("pages", "Pages")];

/// Обходит папки. `takes` узнаёт файлы, которые приложение открывает само, `foreign` — форматы iWork.
fn list(base: &Path, takes: &dyn Fn(&str) -> bool, foreign: &[Foreign]) -> Result<Vec<Item>, String> {
    let mut out = Vec::new();
    let mut queue = vec![(DRIVE.to_owned(), ROOT.to_owned(), 0)];
    for (ext, app) in IWORK {
        // Документы Pages и Numbers по умолчанию лежат в папках этих программ, а не в iCloud Drive.
        let own = format!("com~apple~{app}/Documents");
        if (takes(ext) || foreign.iter().any(|f| f.ext == ext)) && base.join(&own).is_dir() {
            out.push(Item::new(own.clone(), app.to_owned(), ROOT.to_owned(), true));
            queue.push((own.clone(), own, 0));
        }
    }
    while let Some((folder, id, depth)) = queue.pop() {
        let entries = match fs::read_dir(base.join(&folder)) {
            Ok(e) => e,
            // Без корня показывать нечего, а недоступная папка внутри остальным не мешает.
            Err(e) if folder == DRIVE => {
                return Err(match e.kind() {
                    io::ErrorKind::NotFound => tr!("iCloud Drive is turned off on this Mac. Turn it on in System Settings, Apple Account, iCloud.").into(),
                    _ => said(&e),
                });
            }
            Err(_) => continue,
        };
        for e in entries.flatten() {
            let Ok(name) = e.file_name().into_string() else { continue };
            let Ok(kind) = e.file_type() else { continue };
            if name.starts_with('.') || kind.is_symlink() || out.len() >= MOST {
                continue;
            }
            let path = format!("{folder}/{name}");
            let ext = extension(&name);
            // Документ iWork бывает и папкой.
            let iwork = IWORK.iter().any(|(e, _)| *e == ext);
            let ours = foreign.iter().any(|f| f.ext == ext) || (kind.is_file() || iwork) && takes(&ext);
            if kind.is_dir() && !PACKAGES.contains(&ext.as_str()) {
                if depth < DEEPEST {
                    out.push(Item::new(path.clone(), name, id.clone(), true));
                    queue.push((path.clone(), path, depth + 1));
                }
            } else if ours {
                let stem = name[..name.len() - ext.len() - 1].to_owned();
                out.push(Item::new(path, stem, id.clone(), false));
            }
        }
    }
    Ok(out)
}

fn read_disk(path: &Path) -> io::Result<(Stamp, Vec<u8>)> {
    // Сведения берём до чтения: если файл сменится посередине, следующий взгляд это заметит.
    let m = fs::metadata(path)?;
    if m.is_dir() {
        return Err(io::Error::other(tr!(
            "This document is saved as a folder. In Numbers, choose File, Advanced, Change File Type, Single File, and open it again."
        )));
    }
    let bytes = fs::read(path)?;
    Ok((Stamp::new(&m, &bytes), bytes))
}

fn sheets<B: Body>(ext: &str, bytes: Vec<u8>) -> Result<Vec<Sheet>, String> {
    Ok(pack(B::import_file(ext, bytes)?))
}

fn pack<B: Body>(docs: Vec<Imported<B>>) -> Vec<Sheet> {
    docs.into_iter().map(|d| Sheet { place: d.place, name: d.name, body: d.body.save(), notes: d.notes }).collect()
}

impl From<Refusal> for Trouble {
    fn from(r: Refusal) -> Self {
        if r == Refusal::Missing { Self::Missing } else { Self::Disk(r.text()) }
    }
}

/// Отметка о файле на сервере: вместо времени правки число из `ETag`.
fn afar(mark: &Mark, bytes: &[u8]) -> Stamp {
    Stamp { modified: mark.number(), len: bytes.len() as u64, hash: Stamp::hash(bytes) }
}

impl Place {
    fn state_file(&self) -> &'static str {
        if matches!(self, Self::Disk(_)) { STATE_FILE } else { SERVER_FILE }
    }

    fn list<B: Body>(&self) -> Result<Vec<Item>, NoList> {
        let takes = |ext: &str| B::kind_of(ext).is_some();
        match self {
            Self::Disk(base) => {
                let foreign: Vec<_> = B::KINDS.iter().filter_map(|k| B::foreign(k.foreign?.ext)).map(|(f, _)| f).collect();
                Ok(list(base, &takes, &foreign)?)
            }
            Self::Server(None) => Ok(Vec::new()),
            Self::Server(Some(s)) => {
                let ours = |name: &str| {
                    let ext = extension(name);
                    takes(&ext) || B::foreign(&ext).is_some()
                };
                let found = s.list()?;
                let item = |(e, parent): (server::Entry, String)| {
                    let name = if e.folder { e.name } else { stem(&e.name) };
                    Item::new(e.path, name, if parent.is_empty() { ROOT.to_owned() } else { parent }, e.folder)
                };
                Ok(found.into_iter().filter(|(e, _)| e.folder || ours(&e.name)).map(item).collect())
            }
        }
    }

    /// Файл и метка его версии: с ней потом пишут обратно.
    fn read(&self, path: &str) -> Result<(Stamp, Vec<u8>, Mark), Trouble> {
        match self {
            Self::Disk(base) => read_disk(&base.join(path)).map(|(s, b)| (s, b, Mark::default())).map_err(|e| trouble(&e)),
            Self::Server(Some(s)) => {
                let (mark, bytes) = s.read(path)?;
                Ok((afar(&mark, &bytes), bytes, mark))
            }
            Self::Server(None) => Err(Refusal::SignIn.into()),
        }
    }

    /// Тот ли это файл, без чтения содержимого. `false`, если проверить можно только чтением.
    fn is_same(&self, path: &str, old: Stamp) -> Result<bool, Trouble> {
        match self {
            Self::Disk(base) => Ok(old.is_quick(&fs::metadata(base.join(path)).map_err(|e| trouble(&e))?)),
            Self::Server(Some(s)) => {
                let mark = s.mark(path)?;
                Ok(!mark.is_blank() && mark.number() == old.modified && old.hash != 0)
            }
            Self::Server(None) => Err(Refusal::SignIn.into()),
        }
    }

    /// Пишет поверх версии `was`, которую только что прочитали.
    fn write(&self, home: &Path, path: &str, was: Stamp, mark: &Mark, bytes: &[u8]) -> Result<Stamp, Fail> {
        match self {
            Self::Disk(base) => {
                let file = base.join(path);
                let disk = |e: io::Error| Fail::Disk(trouble(&e));
                if !was.is_quick(&fs::metadata(&file).map_err(disk)?) {
                    return Err(Fail::Changed);
                }
                replace(&file, home, bytes).map_err(disk)?;
                Ok(Stamp::new(&fs::metadata(&file).map_err(disk)?, bytes))
            }
            Self::Server(Some(s)) => match s.write(path, mark, bytes) {
                Ok(new) => Ok(afar(&new, bytes)),
                Err(Refusal::Changed) => Err(Fail::Changed),
                // Отказ сам по себе не пройдёт: повторять ту же запись незачем.
                Err(Refusal::Said(why)) => Err(Fail::Refused(why)),
                Err(e) => Err(Fail::Disk(e.into())),
            },
            Self::Server(None) => Err(Fail::Disk(Refusal::SignIn.into())),
        }
    }

    /// Отдаёт новое имя файла.
    fn rename(&self, path: &str, title: &str) -> Result<String, String> {
        match self {
            Self::Disk(base) => rename(&base.join(path), title),
            Self::Server(Some(s)) => {
                let folder = path.rsplit_once('/').map_or("", |(f, _)| f);
                let name = format!("{}.{}", file_name(title), extension(path));
                s.rename(path, &format!("{folder}/{name}")).map_err(|e| match e {
                    Refusal::Changed => tr!("There is already a file named “{}” in this folder.", name),
                    e => e.text(),
                })?;
                Ok(name)
            }
            Self::Server(None) => Err(Refusal::SignIn.text()),
        }
    }

    /// Файл для программы, которая умеет читать только с диска.
    fn on_disk<T>(&self, path: &str, f: impl FnOnce(&Path) -> Result<T, String>) -> Result<T, String> {
        let Self::Disk(base) = self else {
            static COUNT: AtomicUsize = AtomicUsize::new(0);
            let (_, bytes, _) = self.read(path).map_err(|e| e.text())?;
            let n = COUNT.fetch_add(1, Ordering::Relaxed);
            let folder = std::env::temp_dir().join(format!("tomo-lipu-server-{}-{n}", std::process::id()));
            let file = folder.join(format!("file.{}", extension(path)));
            let done = fs::create_dir_all(&folder).and_then(|()| fs::write(&file, bytes)).map_err(|e| said(&e)).and_then(|()| f(&file));
            let _ = fs::remove_dir_all(&folder);
            return done;
        };
        f(&base.join(path))
    }
}

/// Сохраняет документ новым файлом. Занятое имя получает номер.
fn create<B: Body>(s: &Server, folder: &str, title: &str, ext: &str, body: &Value) -> Result<Placed, String> {
    const TRIES: usize = 50;
    let body = B::load(body).ok_or_else(|| tr!("The document can’t be read back.").to_owned())?;
    let bytes = body.export(title)?;
    let place = B::import_file(ext, bytes.clone())?.into_iter().next().map(|d| d.place).unwrap_or_default();
    for n in 1..=TRIES {
        let title = if n == 1 { title.to_owned() } else { format!("{title} {n}") };
        let path = format!("{folder}/{}.{ext}", file_name(&title));
        match s.create(&path, &bytes) {
            Ok(mark) => return Ok(Placed { stamp: afar(&mark, &bytes), path, place, title }),
            Err(Refusal::Changed) => {}
            Err(e) => return Err(e.text()),
        }
    }
    Err(tr!("There is already a file named “{}” in this folder.", title))
}

/// Папки из полного списка вместе с путём до них.
fn labels(all: Vec<(server::Entry, String)>) -> Vec<Folder> {
    let mut out: Vec<Folder> = Vec::new();
    for (e, parent) in all.into_iter().filter(|(e, _)| e.folder) {
        // Родитель в списке всегда раньше.
        let above = out.iter().find(|f| f.path == parent).map(|f| format!("{} / ", f.label));
        out.push(Folder { label: above.unwrap_or_default() + &e.name, path: e.path });
    }
    out
}

fn open<B: Body>(place: &Place, path: &str) -> Result<Found, String> {
    let (stamp, bytes, _) = place.read(path).map_err(|e| e.text())?;
    Ok(Found { stamp, docs: sheets::<B>(&extension(path), bytes)? })
}

fn look<B: Body>(place: &Place, path: &str, old: Stamp) -> Result<Look, Trouble> {
    if place.is_same(path, old)? {
        return Ok(Look::Same(old));
    }
    let (stamp, bytes, _) = place.read(path)?;
    if stamp.hash == old.hash {
        return Ok(Look::Same(stamp));
    }
    Ok(Look::Changed(Found { stamp, docs: sheets::<B>(&extension(path), bytes).map_err(Trouble::Disk)? }))
}

struct Save {
    at: Place,
    path: String,
    home: PathBuf,
    place: String,
    body: Value,
    old: Stamp,
    kept: bool,
}

fn save<B: Body>(s: &Save) -> Result<Stamp, Fail> {
    let disk = |e: io::Error| Fail::Disk(trouble(&e));
    let (stamp, bytes, mark) = s.at.read(&s.path).map_err(Fail::Disk)?;
    if stamp.hash != s.old.hash {
        return Err(Fail::Changed);
    }
    let body = B::load(&s.body).ok_or_else(|| Fail::Refused(tr!("The document can’t be read back.").into()))?;
    let new = body.update(bytes.clone(), &s.place).map_err(Fail::Refused)?;
    if new == bytes {
        return Ok(stamp);
    }
    // Перечитываем то, что получилось: в файл попадает только то, что видно в окне.
    let mut back = B::import_file(&extension(&s.path), new.clone()).map_err(Fail::Refused)?;
    let at = back.iter().position(|d| d.place == s.place);
    let back = match at {
        Some(i) => Some(back.swap_remove(i).body),
        None if back.len() == 1 => back.pop().map(|d| d.body.part(&s.place)),
        None => None,
    };
    if !body.is_same(&back.unwrap_or_default()) {
        return Err(Fail::Refused(tr!("This change can’t be saved in this file without damaging it.").into()));
    }
    if !s.kept {
        let name = s.path.rsplit('/').next().unwrap_or_default();
        let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
        let folder = s.home.join(ORIGINALS);
        fs::create_dir_all(&folder).map_err(disk)?;
        let copy = folder.join(format!("{stem} {:08x}.{ext}", stamp.hash as u32));
        if !copy.exists() {
            fs::write(copy, &bytes).map_err(disk)?;
        }
    }
    s.at.write(&s.home, &s.path, stamp, &mark, &new)
}

/// Подменяет файл целиком: сбой посреди записи оставит прежний. Готовим подмену из копии самого
/// файла, поэтому метки Finder и права остаются.
fn replace(file: &Path, home: &Path, bytes: &[u8]) -> io::Result<()> {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let temp = home.join(format!(".icloud-{}-{}.tmp", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
    let done = fs::copy(file, &temp)
        .and_then(|_| fs::write(&temp, bytes))
        .and_then(|()| fs::File::open(&temp)?.sync_all())
        .and_then(|()| fs::rename(&temp, file));
    if done.is_err() {
        let _ = fs::remove_file(&temp);
    }
    done
}

fn rename(from: &Path, title: &str) -> Result<String, String> {
    let ext = from.extension().unwrap_or_default().to_string_lossy();
    let name = format!("{}.{ext}", file_name(title));
    let to = from.with_file_name(&name);
    let old = from.file_name().unwrap_or_default().to_string_lossy();
    // Для macOS `a.md` и `A.md` это один файл, и такое переименование законно.
    if to.exists() && old.to_lowercase() != name.to_lowercase() {
        return Err(tr!("There is already a file named “{}” in this folder.", name));
    }
    fs::rename(from, &to).map_err(|e| said(&e))?;
    Ok(name)
}

/// Просит Pages перевести копию файла в формат Office. Сам файл не открывается.
fn convert(file: &Path, f: Foreign, ext: &str) -> Result<Vec<u8>, String> {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let stem = format!("copy-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
    let folder = std::env::temp_dir().join(format!("tomo-lipu-{stem}"));
    let (source, target) = (folder.join(format!("{stem}.{}", f.ext)), folder.join(format!("result.{ext}")));
    let run = |c: &mut Command| {
        let out = c.output().map_err(|e| e.to_string())?;
        let why = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        if out.status.success() { Ok(()) } else { Err(why) }
    };
    let made = fs::create_dir_all(&folder)
        .map_err(|e| said(&e))
        // Такой документ бывает и папкой, и одним файлом: `ditto` копирует оба вида.
        .and_then(|()| run(Command::new("/usr/bin/ditto").arg(file).arg(&source)))
        .and_then(|()| run(Command::new("/usr/bin/osascript").arg("-e").arg(script(f)).args([&source, &target]).arg(&stem)))
        .and_then(|()| fs::read(&target).map_err(|e| said(&e)));
    let _ = fs::remove_dir_all(&folder);
    made.map_err(|why| {
        if why.contains("-1743") {
            tr!("Allow this app to control {} in System Settings, Privacy & Security, Automation. Then open the file again.", f.app)
        } else if why.contains("Unable to find application") || why.contains("-1728") && why.contains("application id") {
            tr!("Only {0} can read this file. Install {0} from the App Store and open the file again.", f.app)
        } else if why.contains("-1712") {
            tr!("{0} didn’t answer. If macOS asks whether this app may control {0}, allow it. Then open the file again.", f.app)
        } else {
            // `osascript` начинает с места в тексте команды, пользователю оно ни о чём не говорит.
            why.split_once("execution error: ").map_or(why.as_str(), |(_, e)| e).to_owned()
        }
    })
}

/// `open` вместо команды самой программы: та при холодном запуске отдаёт пустой документ и выходит вперёд.
/// Первая же команда программе вызывает вопрос macOS о разрешении. Ответа ждём дольше и до того, как
/// открыть файл: иначе он остался бы открытым.
fn script(f: Foreign) -> String {
    let (id, format) = (f.bundle, f.format);
    let failed = tr!("{} didn’t open the file.", f.app);
    format!(
        r#"on run argv
	set {{source, target, stem}} to argv
	set wasRunning to application id "{id}" is running
	do shell script "/usr/bin/open -g -j -b {id}"
	with timeout of 600 seconds
		tell application id "{id}" to count documents
	end timeout
	do shell script "/usr/bin/open -g -j -b {id} " & quoted form of source
	with timeout of 90 seconds
		tell application id "{id}"
			set found to missing value
			repeat 240 times
				repeat with d in (get documents)
					if name of d starts with stem then set found to contents of d
				end repeat
				if found is not missing value then exit repeat
				delay 0.25
			end repeat
			if found is missing value then error "{failed}"
			try
				export found to (POSIX file target) as {format}
			on error why number n
				close found saving no
				error why number n
			end try
			close found saving no
			if not wasRunning and (count documents) is 0 then quit
		end tell
	end timeout
end run"#
    )
}

// --- Полка ----------------------------------------------------------------------------------------

fn notice(title: &str, line: impl Into<String>) -> Option<Notice> {
    Some(Notice { title: title.into(), lines: vec![line.into()] })
}

fn full_name(sole: bool, stem: &str, sheet: &str) -> String {
    if sole { stem.to_owned() } else { format!("{stem} – {sheet}") }
}

fn stem(path: &str) -> String {
    Path::new(path).file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

impl<B: Body> Library<B> {
    /// Разрешает работать с iCloud Drive. Папку `Mobile Documents` можно подменить: `SHELF_ICLOUD`
    /// в окружении или `base` в тестах.
    pub fn with_icloud(mut self, base: Option<PathBuf>) -> Self {
        let usual = || {
            if cfg!(windows) {
                // Папку создаёт iCloud для Windows. Без него предлагать нечего.
                let home = PathBuf::from(std::env::var_os("USERPROFILE")?);
                return home.join(DRIVE).is_dir().then_some(home);
            }
            Some(PathBuf::from(std::env::var_os("HOME")?).join("Library/Mobile Documents"))
        };
        let base = base.or_else(|| std::env::var_os("SHELF_ICLOUD").map(Into::into)).or_else(usual);
        self.icloud = self.folder.clone().zip(base).map(|(home, base)| Icloud::new(base, home));
        self
    }

    /// Разрешает работать с сервером WebDAV. Пароль лежит в «Связке ключей», а с `SHELF_KEYS=memory`
    /// только в памяти: проверкам нечего делать в связке пользователя.
    pub fn with_server(self, app: &str) -> Self {
        let memory = std::env::var_os("SHELF_KEYS").is_some_and(|v| v == "memory");
        self.with_server_keys(app, if memory { Credentials::memory() } else { Credentials::system() })
    }

    fn with_server_keys(mut self, app: &str, store: Credentials) -> Self {
        self.server = self.folder.clone().map(|home| Icloud::server(Keys::new(store, app), home));
        self
    }

    /// То же для сервера, который приложение знает само: входят в него через браузер.
    pub fn with_service(self, app: &str, service: Service) -> Self {
        let mut lib = self.with_server(app);
        if let Some(c) = &mut lib.server {
            c.service = Some(service);
        }
        lib
    }

    fn files(&self, spot: Spot) -> Option<&Icloud> {
        if spot == Spot::Icloud { self.icloud.as_ref() } else { self.server.as_ref() }
    }

    fn files_mut(&mut self, spot: Spot) -> &mut Option<Icloud> {
        if spot == Spot::Icloud { &mut self.icloud } else { &mut self.server }
    }

    pub(crate) fn watch(&mut self, t: f64, tx: &mut Tx) -> bool {
        let (changed, next) = self.follow(t);
        if next.is_finite() {
            tx.wake_after_key(WATCH, Duration::from_secs_f64((next - t).max(0.0) + 0.001));
        }
        changed
    }

    /// Разбирает ответы потоков и раздаёт им работу. Отдаёт, пора ли перерисовать окно и когда
    /// заглянуть снова.
    fn follow(&mut self, t: f64) -> (bool, f64) {
        let both = Spot::ALL.map(|spot| self.follow_one(spot, t));
        (both.iter().any(|(changed, _)| *changed), both[0].1.min(both[1].1))
    }

    fn follow_one(&mut self, spot: Spot, t: f64) -> (bool, f64) {
        // На время работы вынимаем: обработчикам нужны и папка, и документы.
        let Some(mut c) = self.files_mut(spot).take() else { return (false, f64::INFINITY) };
        let mut changed = false;
        while let Ok(e) = c.events.try_recv() {
            c.running -= 1;
            changed |= self.on_file_event(&mut c, e, t);
        }
        let mut next = f64::INFINITY;
        if let Some(d) = c.tree.as_mut().filter(|d| !d.busy) {
            if t >= d.next {
                d.busy = true;
                let place = c.place.clone();
                c.work(move || {
                    Event::Listed(place.list::<B>())
                });
            } else {
                next = d.next;
            }
        }
        for i in 0..self.docs.len() {
            if self.docs[i].file.as_ref().is_some_and(|l| l.spot() == spot) {
                next = next.min(self.tend(&mut c, i, t));
            }
        }
        if c.running > 0 {
            // Окно, закрытое другими, может проспать сигнал потока.
            next = next.min(t + 1.0);
        }
        *self.files_mut(spot) = Some(c);
        (changed, next)
    }

    /// Очередное действие для документа. Отдаёт время, когда к нему вернуться.
    fn tend(&mut self, c: &mut Icloud, i: usize, t: f64) -> f64 {
        const NEVER: f64 = f64::INFINITY;
        let Some(l) = &self.docs[i].file else { return NEVER };
        if l.busy || l.held.is_some() || self.held.as_ref() == Some(&self.docs[i].id) {
            return NEVER;
        }
        let shared = self.docs.iter().any(|d| d.file.as_ref().is_some_and(|o| o.busy && o.path == l.path));
        let current = i == self.current;
        let d = &mut self.docs[i];
        let Some(l) = &mut d.file else { return NEVER };
        let id = d.id.clone();
        let (at, path) = (c.place.clone(), l.path.clone());
        let ours = l.clean != Some(d.seen) && l.refused.as_ref().is_none_or(|(seen, _)| *seen != d.seen);
        if ours {
            let quiet = (l.last_edit + IDLE).min(l.first_edit.unwrap_or(l.last_edit) + LONGEST);
            let due = if l.fails > 0 { l.next } else { quiet };
            if t < due {
                return due;
            }
            if shared {
                // Листы одной книги пишутся по очереди.
                return t + 0.2;
            }
            l.busy = true;
            l.first_edit = None;
            let (seen, old, shape) = (d.seen, l.stamp, d.body.shape());
            let job = Save { at, path: path.clone(), home: c.home.clone(), place: l.place.clone(), body: d.body.save(), old, kept: l.kept };
            c.work(move || Event::Saved { doc: id, path, seen, shape, old, done: save::<B>(&job) });
            return NEVER;
        }
        if l.sole && d.title != l.name && l.trouble.is_none() {
            l.busy = true;
            let title = d.title.clone();
            c.work(move || Event::Renamed { doc: id, done: at.rename(&path, &title), title });
            return NEVER;
        }
        if !current {
            return NEVER;
        }
        if t < l.next {
            return l.next;
        }
        l.busy = true;
        let old = if l.reread { Stamp::default() } else { l.stamp };
        c.work(move || Event::Looked { doc: id, got: look::<B>(&at, &path, old) });
        NEVER
    }

    fn on_file_event(&mut self, c: &mut Icloud, e: Event, t: f64) -> bool {
        match e {
            Event::Joined(got) => self.joined(c, got, t),
            Event::Signed(got) => self.signed(c, got, t),
            Event::Folders(got) => {
                self.putting.folders = self.putting.doc.is_some().then_some(got);
                true
            }
            Event::Put { doc, seen, shape, done } => {
                if let Some((d, shape)) = self.docs.iter_mut().find(|d| d.id == doc).zip(shape).filter(|_| done.is_ok()) {
                    d.body.synced(&shape);
                }
                self.was_put(c, &doc, seen, done, t)
            }
            Event::Listed(got) => {
                let every = c.every();
                let afar = matches!(c.place, Place::Server(_));
                let Some(d) = &mut c.tree else { return false };
                d.busy = false;
                d.next = t + every;
                let before = d.to_text();
                let was = c.trouble.take();
                c.locked = false;
                match got {
                    Ok(items) => d.fill(Listing::new(String::new(), items)),
                    Err(NoList { why, locked }) => {
                        c.locked = locked;
                        // О неудаче говорим один раз, а не при каждом обновлении.
                        // Без сети список с прошлого раза на месте, а о входе скажет строка в дереве.
                        if was.is_none() && c.service.is_none() {
                            let title = if afar { tr!("Can’t open the server") } else { tr!("Can’t open iCloud") };
                            self.notice = notice(title, why.clone());
                        }
                        c.trouble = Some(why);
                    }
                }
                let changed = d.to_text() != before;
                if changed {
                    c.dirty = true;
                    self.due.get_or_insert(t);
                }
                changed || was != c.trouble
            }
            Event::Opened { path, copy, got } => {
                c.opening.retain(|p| *p != path);
                match got {
                    Ok(found) => c.arrived.push(Arrival::Opened { path, copy, found }),
                    Err(why) => self.notice = notice(tr!("Can’t open the file"), why),
                }
                true
            }
            Event::Looked { doc, got } => {
                let Some(d) = self.docs.iter_mut().find(|d| d.id == doc) else { return false };
                let Some(l) = &mut d.file else { return false };
                l.busy = false;
                let was = l.trouble.take();
                match got {
                    Ok(seen) => {
                        l.fails = 0;
                        l.next = t + l.look();
                        match seen {
                            Look::Same(stamp) => l.stamp = stamp,
                            Look::Changed(found) => c.arrived.push(Arrival::Changed { doc, found }),
                        }
                    }
                    Err(why) => l.fail(why, t),
                }
                l.trouble != was || !c.arrived.is_empty()
            }
            Event::Saved { doc, path, seen, shape, old, done } => {
                let mut fresh = None;
                if let Some((d, shape)) = self.docs.iter_mut().find(|d| d.id == doc).zip(shape).filter(|_| done.is_ok()) {
                    d.body.synced(&shape);
                }
                if let Some(i) = self.position(&doc)
                    && let Some(l) = &mut self.docs[i].file
                {
                    l.busy = false;
                    match done {
                        Ok(stamp) => {
                            l.fails = 0;
                            l.next = t + l.look();
                            l.trouble = None;
                            l.refused = None;
                            l.kept |= stamp != old;
                            l.clean = Some(seen);
                            fresh = Some(stamp);
                        }
                        Err(Fail::Changed) => {
                            // Сначала узнаем, что там теперь, а решать будет пользователь.
                            l.busy = true;
                            let (at, path, old) = (c.place.clone(), l.path.clone(), l.stamp);
                            c.work(move || Event::Looked { doc, got: look::<B>(&at, &path, old) });
                        }
                        Err(Fail::Refused(why)) => l.refused = Some((seen, why)),
                        Err(Fail::Disk(why)) => l.fail(why, t),
                    }
                    self.docs[i].dirty = true;
                    self.due.get_or_insert(t + 0.3);
                }
                // Соседние листы той же книги видели файл до этой записи.
                let Some(stamp) = fresh else { return true };
                for d in &mut self.docs {
                    if let Some(l) = d.file.as_mut().filter(|l| l.path == path && l.stamp.hash == old.hash) {
                        l.stamp = stamp;
                        l.kept = true;
                        d.dirty = true;
                    }
                }
                true
            }
            Event::Renamed { doc, title, done } => {
                let Some(d) = self.docs.iter_mut().find(|d| d.id == doc) else { return false };
                let Some(l) = &mut d.file else { return false };
                l.busy = false;
                match done {
                    Ok(name) => {
                        let folder = l.path.rsplit_once('/').map_or("", |(f, _)| f);
                        l.path = format!("{folder}/{name}");
                        l.name = title;
                        if let Some(tree) = &mut c.tree {
                            tree.next = t;
                        }
                    }
                    Err(why) => {
                        d.title.clone_from(&l.name);
                        self.notice = notice(tr!("Can’t rename the file"), why);
                    }
                }
                d.dirty = true;
                self.due.get_or_insert(t);
                true
            }
        }
    }

    /// Кладёт на полку то, что пришло из iCloud. Вызывающий уже закончил начатую правку.
    pub(crate) fn accept(&mut self, a: Arrival, t: f64, now: i64) {
        match a {
            Arrival::Opened { path, copy, found } => self.shelve(path, copy, found, now),
            Arrival::Changed { doc, found } => {
                let Some(i) = self.position(&doc) else { return };
                self.notice(t, now);
                let seen = self.docs[i].seen;
                let Some(l) = &mut self.docs[i].file else { return };
                if l.clean == Some(seen) {
                    self.reload(i, found, t, now);
                } else if found.stamp.hash != l.stamp.hash {
                    // Тот же файл перечитывали, а его успели поправить здесь: спорить не о чем.
                    l.held = Some(found);
                    l.asking = true;
                }
            }
        }
    }

    fn shelve(&mut self, path: String, copy: bool, found: Found, now: i64) {
        let sole = found.docs.len() == 1;
        let title = stem(&path);
        let mut notes = Losses::default();
        for s in found.docs.into_iter().rev() {
            let Some(body) = B::load(&s.body) else { continue };
            let sheet = s.name.unwrap_or_else(|| s.place.clone());
            notes.join(s.notes);
            let name = full_name(sole, &title, &sheet);
            self.insert(name.clone(), body, now);
            if !copy {
                let d = &mut self.docs[0];
                let mut link = FileLink::new(path.clone(), s.place, name, sole, found.stamp);
                link.clean = Some(d.seen);
                d.file = Some(link);
            }
        }
        if let Some(d) = self.files_mut(Spot::of(&path)).as_mut().and_then(|c| c.tree.as_mut()).filter(|_| !sole && !copy) {
            d.unfold(&path);
        }
        let mut lines = notes.into_notes();
        let app = B::copy_format(&extension(&path)).or(B::foreign(&extension(&path)).map(|(f, _)| f.app)).unwrap_or_default();
        if copy {
            if !lines.is_empty() {
                lines.insert(0, tr!("What’s different in the copy:").into());
            }
            let place = if Spot::of(&path) == Spot::Icloud { NAME } else { tr!("the cloud") };
            lines.insert(0, tr!("Edits stay in this copy on your Mac. The {} file in {} doesn’t change.", app, place));
            self.notice = Some(Notice { title: tr!("Opened as a copy").into(), lines });
        } else if !lines.is_empty() {
            lines.insert(0, tr!("They stay in the file when you save.").into());
            self.notice = Some(Notice { title: tr!("Some things aren’t shown here").into(), lines });
        }
    }

    /// Заменяет документ тем, что теперь лежит в файле.
    fn reload(&mut self, i: usize, found: Found, t: f64, now: i64) {
        let current = i == self.current;
        let d = &mut self.docs[i];
        let Some(l) = &mut d.file else { return };
        // Файл, чьи листы прежние версии открывали отдельными документами, теперь один документ.
        let joined = found.docs.len() == 1 && !l.sole;
        let one = found.docs.len() == 1;
        let Some(s) = found.docs.into_iter().find(|s| one || s.place == l.place) else {
            l.fail(Trouble::NoPlace, t);
            return;
        };
        let Some(body) = B::load(&s.body) else { return };
        let same = l.stamp.hash == found.stamp.hash;
        l.place = s.place;
        l.stamp = found.stamp;
        l.reread = false;
        l.trouble = None;
        l.refused = None;
        l.kept &= same;
        d.body = body;
        d.seen = d.body.revision();
        l.clean = Some(d.seen);
        if !same {
            d.modified = now;
        }
        d.dirty = true;
        if joined {
            l.sole = true;
            l.name = stem(&l.path);
            d.title.clone_from(&l.name);
            let (id, path) = (d.id.clone(), l.path.clone());
            // Соседние листы того же файла уже внутри. Те, где есть неотправленные правки, сначала
            // отправят их и придут сюда сами.
            let twin = |d: &Doc<B>| {
                d.id != id && d.file.as_ref().is_some_and(|l| l.path == path && l.clean == Some(d.seen))
            };
            let gone: Vec<String> = self.docs.iter().filter(|d| twin(d)).map(|d| d.id.clone()).collect();
            for id in gone {
                self.discard(&id, now);
            }
        }
        self.refreshed |= current;
        self.due.get_or_insert(t);
    }

    // --- Действия пользователя ----------------------------------------------------------------------

    pub fn has_icloud(&self) -> bool {
        self.icloud.is_some()
    }

    pub(crate) fn icloud_tree(&self) -> Option<&Drive> {
        self.icloud.as_ref()?.tree.as_ref()
    }

    /// Подключённый сервер. `None`, пока человек не вошёл.
    pub fn account(&self) -> Option<Account> {
        let c = self.server.as_ref().filter(|c| c.tree.is_some())?;
        let Place::Server(Some(s)) = &c.place else { return None };
        Some(s.account())
    }

    pub(crate) fn server_tree(&self) -> Option<&Drive> {
        self.server.as_ref()?.tree.as_ref()
    }

    pub(crate) fn files_trouble(&self, spot: Spot) -> Option<&str> {
        self.files(spot)?.trouble.as_deref()
    }

    /// Открывает окошко с адресом сервера. Прежний адрес уже вписан, пароль нужно ввести заново.
    pub(crate) fn ask_server(&mut self) {
        let known = match self.server.as_ref().map(|c| &c.place) {
            Some(Place::Server(Some(s))) => (s.address(), s.user.clone()),
            _ => Default::default(),
        };
        let f = &mut self.joining;
        f.address.replace_text(known.0);
        f.user.replace_text(known.1);
        f.password.replace_text("");
        (f.shown, f.busy, f.error) = (true, false, None);
    }

    /// Проверяет введённое. Окошко закроется, только когда сервер ответит.
    pub(crate) fn join_server(&mut self) {
        let f = &mut self.joining;
        if f.busy {
            return;
        }
        let made = Server::new(&f.address.text, &f.user.text, &f.password.text);
        let Some(c) = &mut self.server else { return };
        match made {
            Ok(s) => {
                (f.busy, f.error) = (true, None);
                c.work(move || Event::Joined(s.join().map(Box::new)));
            }
            Err(why) => f.error = Some(why),
        }
    }

    fn joined(&mut self, c: &mut Icloud, got: Result<Box<Server>, String>, t: f64) -> bool {
        // Окошко успели закрыть: человек передумал.
        if !std::mem::take(&mut self.joining.busy) || !self.joining.shown {
            return true;
        }
        match got.and_then(|s| self.settle_in(c, *s, t)) {
            Ok(()) => self.joining = Joining::default(),
            Err(why) => self.joining.error = Some(why),
        }
        true
    }

    /// Запоминает сервер, который уже принял пароль.
    fn settle_in(&mut self, c: &mut Icloud, s: Server, t: f64) -> Result<(), String> {
            if let Some(k) = &c.keys {
                k.write(&s).map_err(|e| tr!("Can’t save the password to the Keychain: {}", e))?;
            }
            fs::create_dir_all(&c.home).and_then(|()| fs::write(c.home.join(ADDRESS_FILE), s.to_text())).map_err(|e| said(&e))?;
                let other = !matches!(&c.place, Place::Server(Some(old)) if old.address() == s.address());
                c.place = Place::Server(Some(s));
                (c.trouble, c.locked) = (None, false);
                c.dirty = true;
                if other || c.tree.is_none() {
                    c.tree = Some(Drive::default());
                }
                if let Some(d) = &mut c.tree {
                    d.whole = c.service.is_some();
                    d.next = 0.0;
                }
                // Документы, которые не пускал прежний пароль, можно сверить сразу.
                for l in self.docs.iter_mut().filter_map(|d| d.file.as_mut()).filter(|l| l.spot() == Spot::Server) {
                    (l.next, l.fails) = (0.0, 0);
                }
                self.sidebar = true;
                self.due.get_or_insert(t);
        Ok(())
    }

    // --- Вход через браузер ---------------------------------------------------------------------

    pub(crate) fn service(&self) -> Option<Service> {
        self.server.as_ref()?.service
    }

    pub(crate) fn is_locked(&self, spot: Spot) -> bool {
        self.files(spot).is_some_and(|c| c.locked && c.service.is_some())
    }

    pub(crate) fn is_signing(&self) -> bool {
        self.server.as_ref().is_some_and(|c| c.signing.is_some())
    }

    /// Начинает вход и отдаёт адрес страницы. Прежняя незаконченная попытка отменяется.
    pub(crate) fn sign_in_service(&mut self) -> Result<String, String> {
        let Some(c) = &mut self.server else { return Err(String::new()) };
        let Some(service) = c.service else { return Err(String::new()) };
        let sign = (service.start)()?;
        let stop = Stop::default();
        if let Some(old) = c.signing.replace(stop.clone()) {
            old.store(true, Ordering::Relaxed);
        }
        let wait = sign.wait;
        c.work(move || {
            let enter = |a: Account| Server::new(&a.address, &a.user, &a.password)?.join().map(Box::new);
            Event::Signed(wait(&stop).map(|got| got.and_then(enter)))
        });
        Ok(sign.url)
    }

    fn signed(&mut self, c: &mut Icloud, got: Option<Result<Box<Server>, String>>, t: f64) -> bool {
        // Отменённая попытка ничего не меняет: вместо неё уже ждут другую.
        let Some(got) = got else { return false };
        c.signing = None;
        if let Err(why) = got.and_then(|s| self.settle_in(c, *s, t)) {
            let name = c.name().to_owned();
            self.notice = notice(&tr!("{} wasn’t connected", name), why);
        }
        true
    }

    // --- Новые файлы на сервере -------------------------------------------------------------------

    /// Есть ли сервер, на который можно сохранить документ `id`.
    pub(crate) fn can_put(&self, id: &str) -> bool {
        let local = |d: &Doc<B>| d.link.is_none() && d.file.is_none();
        self.server_tree().is_some() && self.position(id).is_some_and(|i| local(&self.docs[i]))
    }

    /// Открывает окошко с папками сервера.
    pub(crate) fn ask_folder(&mut self, id: String) {
        self.putting = Putting { doc: Some(id), ..Putting::default() };
        let Some(c) = &mut self.server else { return };
        let Place::Server(Some(s)) = c.place.clone() else { return };
        let label = |d: &Drive, f: &Item| Some(d.path(&f.id)).filter(|p| !p.is_empty()).map_or(f.name.clone(), |p| format!("{p} / {}", f.name));
        let folders = |d: &Drive| d.folders().map(|f| Folder { path: f.id.clone(), label: label(d, f) }).collect();
        let known: Vec<Folder> = c.tree.as_ref().map(folders).unwrap_or_default();
        let query = c.service.map(|s| s.all_folders);
        c.work(move || {
            let sorted = |mut f: Vec<Folder>| {
                f.sort_by_cached_key(|f| f.label.to_lowercase());
                f
            };
            // Папки, которыми уже пользуются, нужны чаще пустых, поэтому стоят выше.
            let got = match query {
                Some(q) => s.top_folders(q).map(|top| {
                    let new = top.into_iter().map(|e| Folder { path: e.path, label: e.name });
                    let new = new.filter(|f| known.iter().all(|k| k.path != f.path)).collect();
                    [sorted(known), sorted(new)].concat()
                }),
                None => s.list().map(|all| sorted(labels(all))),
            };
            Event::Folders(got.map_err(|e| e.text()))
        });
    }

    /// Кладёт документ новым файлом в папку сервера.
    pub(crate) fn put(&mut self, id: &str, folder: &str) {
        self.putting = Putting::default();
        let Some(i) = self.position(id) else { return };
        let d = &self.docs[i];
        let shape = d.body.shape();
        let (doc, title, body, seen) = (d.id.clone(), d.title.clone(), d.body.save(), d.body.revision());
        let (folder, ext) = (folder.trim_end_matches('/').to_owned(), d.body.format().0);
        let Some(c) = &mut self.server else { return };
        let Place::Server(Some(s)) = c.place.clone() else { return };
        if self.sending.contains(&doc) {
            return;
        }
        self.sending.push(doc.clone());
        c.work(move || Event::Put { doc, seen, shape, done: create::<B>(&s, &folder, &title, ext, &body) });
    }

    fn was_put(&mut self, c: &mut Icloud, doc: &str, seen: u64, done: Result<Placed, String>, t: f64) -> bool {
        self.sending.retain(|d| d != doc);
        match done {
            Ok(p) => {
                if let Some(d) = self.docs.iter_mut().find(|d| d.id == doc) {
                    let mut link = FileLink::new(p.path.clone(), p.place, p.title.clone(), true, p.stamp);
                    // Файл создали мы сами: откладывать прежнюю версию незачем.
                    link.kept = true;
                    link.clean = Some(seen);
                    link.next = t + LOOK_AFAR;
                    d.file = Some(link);
                    d.title = p.title;
                    d.dirty = true;
                }
                if let Some(tree) = &mut c.tree {
                    tree.next = t;
                    let folder = p.path.rsplit_once('/').map_or("", |(f, _)| f);
                    tree.unfold(folder);
                    tree.reveal(folder);
                }
                c.dirty = true;
                self.due.get_or_insert(t);
            }
            Err(why) => self.notice = notice(tr!("Can’t save the file"), format!("{why} {}", tr!("Your version is safe on this Mac."))),
        }
        true
    }

    pub(crate) fn leave_server(&mut self) {
        // Пароль не должен пережить окошко.
        self.joining = Joining::default();
    }

    /// То, что прочитали с диска и с сервера и ещё не показали.
    pub(crate) fn take_arrived(&mut self) -> Vec<Arrival> {
        [&mut self.icloud, &mut self.server].into_iter().flatten().flat_map(|c| std::mem::take(&mut c.arrived)).collect()
    }

    pub(crate) fn refresh_server(&mut self) {
        if let Some(d) = self.server.as_mut().and_then(|c| c.tree.as_mut()) {
            d.next = 0.0;
        }
    }

    pub(crate) fn connect_icloud(&mut self) {
        if let Some(c) = &mut self.icloud {
            c.tree.get_or_insert_with(Drive::default).next = 0.0;
            c.trouble = None;
            c.dirty = true;
            self.due = Some(0.0);
        }
    }

    /// Файлы остаются на месте, а открытые документы становятся обычными документами этого Mac.
    pub(crate) fn disconnect(&mut self, spot: Spot) {
        let Some(c) = self.files_mut(spot) else { return };
        c.tree = None;
        c.trouble = None;
        c.dirty = true;
        c.locked = false;
        if let Some(stop) = c.signing.take() {
            stop.store(true, Ordering::Relaxed);
        }
        if let Place::Server(s) = &mut c.place {
            *s = None;
            let _ = fs::remove_file(c.home.join(ADDRESS_FILE));
            if let Some(k) = &c.keys {
                k.delete();
            }
        }
        for d in self.docs.iter_mut().filter(|d| d.file.as_ref().is_some_and(|l| l.spot() == spot)) {
            d.file = None;
            d.dirty = true;
        }
        self.due = Some(0.0);
    }

    pub(crate) fn toggle_files(&mut self, folder: &str) {
        if let Some(c) = self.files_mut(Spot::of(folder))
            && let Some(d) = &mut c.tree
        {
            d.toggle(folder);
            c.dirty = true;
            self.due = Some(0.0);
        }
    }

    /// Читает файл из дерева. Покажет его, только если пользователь дождётся на том же документе.
    pub(crate) fn fetch_file(&mut self, path: &str) {
        let doc = self.doc().id.clone();
        let Some(c) = self.files_mut(Spot::of(path)) else { return };
        c.wanted = Some((path.to_owned(), doc));
        if let Some(d) = &mut c.tree {
            d.reveal(path);
            c.dirty = true;
        }
        if c.opening.iter().any(|p| p == path) {
            return;
        }
        c.opening.push(path.to_owned());
        let (at, path) = (c.place.clone(), path.to_owned());
        let ext = extension(&path);
        let foreign = B::foreign(&ext);
        let simple = B::copy_format(&ext).is_some();
        c.work(move || {
            let got = match foreign {
                Some((f, to)) => at.on_disk(&path, |file| convert(file, f, to)).and_then(|b| Ok(Found { stamp: Stamp::default(), docs: sheets::<B>(to, b)? })),
                None if simple => at
                    .read(&path)
                    .map_err(|e| e.text())
                    .and_then(|(_, b, _)| Ok(Found { stamp: Stamp::default(), docs: sheets::<B>(&ext, b)? })),
                None => open::<B>(&at, &path),
            };
            Event::Opened { path, copy: foreign.is_some() || simple, got }
        });
    }

    pub(crate) fn is_wanted_file(&self, a: &Arrival) -> bool {
        match a {
            Arrival::Opened { path, .. } => {
                let wanted = self.files(Spot::of(path)).and_then(|c| c.wanted.as_ref());
                wanted.is_some_and(|(p, doc)| p == path && *doc == self.doc().id)
            }
            Arrival::Changed { doc, .. } => *doc == self.doc().id,
        }
    }

    /// Файл документа на диске: его показывает Finder.
    pub(crate) fn place_of(&self, id: &str) -> Option<PathBuf> {
        let l = self.docs.iter().find(|d| d.id == id)?.file.as_ref()?;
        let Place::Disk(base) = &self.files(l.spot())?.place else { return None };
        Some(base.join(&l.path))
    }

    pub(crate) fn has_file_clash(&self) -> bool {
        self.doc().file.as_ref().is_some_and(|l| l.asking && l.held.is_some())
    }

    pub(crate) fn resolve_file(&mut self, side: Side, t: f64, now: i64) {
        let i = self.current;
        let Some(l) = &mut self.docs[i].file else { return };
        l.asking = false;
        let Some(found) = l.held.take() else { return };
        if side == Side::Mine {
            // Запись пойдёт поверх новой версии: из неё останется всё, чего здесь не видно.
            l.stamp = found.stamp;
            l.kept = false;
            l.fails = 0;
            l.last_edit = f64::NEG_INFINITY;
        } else {
            self.reload(i, found, t, now);
        }
    }

    pub(crate) fn postpone_file(&mut self) {
        let i = self.current;
        if let Some(l) = &mut self.docs[i].file {
            l.asking = false;
        }
    }

    pub(crate) fn is_file_unsent(&self) -> bool {
        self.docs.iter().any(|d| {
                d.file.as_ref().is_some_and(|l| {
                    self.files(l.spot()).is_some()
                        && l.clean != Some(d.seen)
                        && l.fails == 0
                        && l.held.is_none()
                        && l.refused.as_ref().is_none_or(|(seen, _)| *seen != d.seen)
                })
            })
    }

    pub(crate) fn hurry_files(&mut self) {
        for l in self.docs.iter_mut().filter_map(|d| d.file.as_mut()) {
            l.last_edit = f64::NEG_INFINITY;
            l.first_edit = None;
        }
    }

    pub(crate) fn place_name(&self, spot: Spot) -> PlaceName {
        PlaceName(match spot {
            Spot::Icloud => Some(NAME),
            Spot::Server => self.service().map(|s| t(s.name)),
        })
    }

    pub(crate) fn file_status(&self) -> Option<Status> {
        let d = self.doc();
        let l = d.file.as_ref()?;
        let place = self.place_name(l.spot());
        let calm = |text: String| Some(Status { text, bad: false, more: false });
        let act = |text: String| Some(Status { text, bad: true, more: true });
        let ahead = l.clean != Some(d.seen);
        match &l.trouble {
            _ if l.held.is_some() => act(tr!("Choose which changes to keep").into()),
            _ if l.refused.as_ref().is_some_and(|(seen, _)| *seen == d.seen) => act(place.words("Change isn’t in {}", "Change isn’t on the server")),
            Some(Trouble::Missing | Trouble::NoPlace) => act(place.words("Not found in {}", "Not found on the server")),
            Some(Trouble::Disk(_)) => act(tr!("Can’t reach the file").into()),
            None if ahead => calm(place.words("Saving to {}…", "Saving to the server…")),
            None => calm(place.words("Saved in {}", "Saved on the server")),
        }
    }

    pub(crate) fn file_status_press(&mut self) {
        let i = self.current;
        let seen = self.docs[i].seen;
        let place = self.docs[i].file.as_ref().map_or(PlaceName(None), |l| self.place_name(l.spot()));
        let Some(l) = &mut self.docs[i].file else { return };
        if l.held.is_some() {
            l.asking = true;
            return;
        }
        let kept = tr!("Your version is safe on this Mac.");
        if let Some((_, why)) = l.refused.as_ref().filter(|(r, _)| *r == seen) {
            let title = place.words("This change can’t be saved to {}", "This change can’t be saved to the server");
            let lines = vec![why.clone(), format!("{kept} {}", tr!("Undo the change, or export the document as a new file."))];
            self.notice = Some(Notice { title, lines });
            return;
        }
        let (title, line) = match &l.trouble {
            Some(Trouble::Missing) => {
                (place.words("Not found in {}", "Not found on the server"), tr!("The file “{}” was moved, renamed or deleted.", stem(&l.path)))
            }
            Some(Trouble::NoPlace) => (place.words("Not found in {}", "Not found on the server"), tr!("The sheet “{}” is no longer in the file.", l.place)),
            Some(Trouble::Disk(why)) => (tr!("Can’t reach the file").into(), why.clone()),
            None => return,
        };
        l.next = 0.0;
        self.notice = notice(&title, format!("{line} {kept}"));
    }
}

#[cfg(test)]
#[path = "icloud_tests.rs"]
mod tests;
