//! Файлы на сервере с WebDAV: Nextcloud и любой другой, кто понимает этот протокол.
//!
//! Чужую правку ловит `ETag`: сервер отдаёт его вместе с файлом, а при записи сверяет с нынешним.
//! Идентификатор файла это путь на сервере без процентов, `/dav/Работа/Смета.xlsx`: с `/` начинаются
//! только они, поэтому с файлами iCloud их не спутать.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::time::Duration;

use rune::credentials::Credentials;
use rune::rune_json::{self, Value, json};
use ureq::http::{Request, Response};

use crate::browser::Account;
use crate::google::escape;
use crate::ooxml;
use crate::tr;

/// Пока файл лежит на месте, сервер считается подключённым. Пароля в нём нет.
pub(crate) const ADDRESS_FILE: &str = "server-address.state";

/// При чтении в память должны поместиться и файл, и его разобранное содержимое.
const LARGEST: u64 = 100 << 20;
/// Бюджет фонового обновления, а не предел размера дерева. Остальное читаем по раскрытию.
const PREFETCH: usize = 16;

/// Свойства, по которым узнаём папку и её содержимое.
const WANTED: &str = r#"<?xml version="1.0" encoding="utf-8"?><propfind xmlns="DAV:"><prop><resourcetype/><displayname/></prop></propfind>"#;

/// Почему сервер не сделал, что просили.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    Offline,
    SignIn,
    Denied,
    Missing,
    /// Файл успели изменить.
    Changed,
    Busy,
    Said(String),
}

impl Refusal {
    pub fn text(&self) -> String {
        match self {
            Self::Offline => tr!("Can’t reach the server. Check the address and the internet connection.").into(),
            Self::SignIn => tr!("Sign in again in Settings.").into(),
            Self::Denied => tr!("Access denied. Ask the owner for permission.").into(),
            Self::Missing => tr!("There is nothing at this address.").into(),
            Self::Changed => tr!("The file has changed on the server.").into(),
            Self::Busy => tr!("The server is busy. Try again in a minute.").into(),
            Self::Said(why) => why.clone(),
        }
    }
}

/// Версия файла на сервере.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Mark {
    /// Строгий `ETag`: только с ним сервер сам откажет в записи поверх чужой правки.
    tag: Option<String>,
    /// Всё, что сервер сказал о версии: сравниваем, если метки нет.
    text: String,
}

impl Mark {
    fn of<T>(r: &Response<T>) -> Self {
        let header = |name: &str| r.headers().get(name).and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
        let tag = header("etag");
        // Сжатие по дороге помечает ту же версию иначе.
        let bare = tag.trim_start_matches("W/").replace("-gzip\"", "\"");
        let text = if bare.is_empty() { format!("{} {}", header("last-modified"), header("content-length")) } else { bare };
        Self { tag: Some(tag).filter(|t| t.starts_with('"')), text }
    }

    pub fn number(&self) -> i64 {
        // FNV-1a: число хранится между запусками.
        self.text.bytes().fold(0xcbf2_9ce4_8422_2325, |h: u64, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)) as i64
    }

    /// Сервер ничего не говорит о версиях, и сверять нечего.
    pub fn is_blank(&self) -> bool {
        self.text.trim().is_empty()
    }
}

/// Ответы Depth: 1 по папкам. Отсутствие ответа не равнозначно пустой папке.
#[derive(Default)]
pub(crate) struct Branches {
    pub folders: HashMap<String, Vec<Entry>>,
    pub trouble: Option<Refusal>,
}

pub(crate) struct Entry {
    pub path: String,
    pub name: String,
    pub folder: bool,
}

#[derive(Clone)]
pub(crate) struct Server {
    agent: ureq::Agent,
    /// `https://cloud.example.com`.
    origin: String,
    /// Папка, с которой начинается дерево: `/dav/`.
    pub root: String,
    pub user: String,
    password: String,
    pub max_upload_mib: Option<u32>,
}

impl Server {
    /// Адрес, как его ввёл человек. Без шифрования пароль ушёл бы открытым текстом, поэтому `http`
    /// годится только для этого же компьютера.
    pub fn new(address: &str, user: &str, password: &str) -> Result<Self, String> {
        let bad = || tr!("Enter the server address, for example https://cloud.example.com/dav/").to_owned();
        let typed = address.trim();
        let (scheme, rest) = typed.split_once("://").unwrap_or(("https", typed));
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        let name = host.split(':').next().unwrap_or_default();
        let near = matches!(name, "localhost" | "127.0.0.1");
        if name.is_empty() || host.contains(['@', ' ', '?', '#']) || !near && !name.contains('.') {
            return Err(bad());
        }
        match scheme.to_ascii_lowercase().as_str() {
            "https" => {}
            "http" if near => {}
            "http" => return Err(tr!("This address isn’t encrypted, so the password could be stolen. Use https://.").into()),
            _ => return Err(bad()),
        }
        let path = path.split(['?', '#']).next().unwrap_or_default().trim_matches('/');
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .allow_non_standard_methods(true)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_global(Some(Duration::from_secs(120)))
            // Переадресация унесла бы пароль на другой адрес.
            .max_redirects(0)
            .user_agent("Tomo Lipu")
            .build()
            .new_agent();
        Ok(Self {
            agent,
            origin: format!("{}://{}", scheme.to_ascii_lowercase(), host.to_ascii_lowercase()),
            root: if path.is_empty() { "/".into() } else { format!("/{}/", decode(path)) },
            user: user.trim().to_owned(),
            password: password.trim().to_owned(),
            max_upload_mib: None,
        })
    }

    /// Имя раздела в боковой панели.
    pub fn host(&self) -> &str {
        self.origin.split_once("://").map_or("", |(_, h)| h)
    }

    pub fn account(&self) -> Account {
        Account { address: self.address(), user: self.user.clone(), password: self.password.clone() }
    }

    pub fn address(&self) -> String {
        format!("{}{}", self.origin, encode(&self.root))
    }

    fn ask(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Result<Response<ureq::Body>, Refusal> {
        self.ask_at(method, path, "", headers, body)
    }

    fn ask_at(&self, method: &str, path: &str, query: &str, headers: &[(&str, &str)], body: &[u8]) -> Result<Response<ureq::Body>, Refusal> {
        let mut r = Request::builder().method(method).uri(format!("{}{}{query}", self.origin, encode(path)));
        r = r.header("Authorization", self.account().authorization());
        for (name, value) in headers {
            r = r.header(*name, *value);
        }
        let odd = |_| Refusal::Said(tr!("The server address looks wrong.").into());
        let answer = if body.is_empty() && method != "PUT" {
            self.agent.run(r.body(()).map_err(odd)?)
        } else {
            self.agent.run(r.body(body).map_err(odd)?)
        };
        let mut answer = answer.map_err(|_| Refusal::Offline)?;
        let status = answer.status().as_u16();
        if (200..300).contains(&status) {
            return Ok(answer);
        }
        Err(match status {
            401 => Refusal::SignIn,
            403 => Refusal::Denied,
            404 | 410 => Refusal::Missing,
            412 => Refusal::Changed,
            429 | 500 | 502..=504 => Refusal::Busy,
            _ => {
                let said = answer.body_mut().with_config().limit(1 << 16).read_to_string().unwrap_or_default();
                let said = rune_json::parse_owned(&said).ok().and_then(|v| Some(v.get("error")?.as_str()?.to_owned()));
                Refusal::Said(said.unwrap_or_else(|| match status {
                    409 => tr!("The folder is no longer on the server.").into(),
                    413 => tr!("The file is too large for the server.").into(),
                    423 => tr!("The file is locked by another app.").into(),
                    507 => tr!("There is no space left on the server.").into(),
                    300..400 => tr!("The server sends you to another address. Enter that address instead.").into(),
                    _ => tr!("The server answered with error {}.", status),
                }))
            }
        })
    }

    /// Проверяет адрес и пароль. Если назван один сайт, пробует и обычное место WebDAV на нём.
    pub fn join(mut self) -> Result<Self, String> {
        let first = self.entries(&self.root);
        if first.is_ok() {
            return Ok(self);
        }
        if self.root == "/" {
            self.root = "/dav/".into();
            if self.entries(&self.root).is_ok() {
                return Ok(self);
            }
        }
        Err(match first {
            Err(Refusal::SignIn) => tr!("The server didn’t accept the name or password.").into(),
            Err(Refusal::Said(_)) => tr!("This address isn’t a WebDAV server.").into(),
            Err(e) => e.text(),
            Ok(_) => String::new(),
        })
    }

    /// Содержимое одной папки.
    fn entries(&self, folder: &str) -> Result<Vec<Entry>, Refusal> {
        self.entries_at(folder, "")
    }

    fn entries_at(&self, folder: &str, query: &str) -> Result<Vec<Entry>, Refusal> {
        let headers = [("Depth", "1"), ("Content-Type", "application/xml; charset=utf-8")];
        let mut answer = self.ask_at("PROPFIND", folder, query, &headers, WANTED.as_bytes())?;
        let odd = || Refusal::Said(tr!("This address isn’t a WebDAV server.").into());
        if answer.status().as_u16() != 207 {
            return Err(odd());
        }
        let text = answer.body_mut().with_config().limit(LARGEST).read_to_string().map_err(|_| Refusal::Offline)?;
        let root = ooxml::parse(&text).map_err(|_| odd())?;
        if root.name != "multistatus" {
            return Err(odd());
        }
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for r in root.all("response") {
            let Some(href) = r.child("href").map(|h| h.text().trim().to_owned()) else { continue };
            // Адрес бывает и полным.
            let path = href.split_once("://").map_or(href.as_str(), |(_, rest)| rest.find('/').map_or("/", |i| &rest[i..]));
            let path = decode(path);
            let props: Vec<_> = r.all("propstat").filter_map(|s| s.child("prop")).collect();
            let folder_kind = props.iter().any(|p| p.find(&["resourcetype", "collection"]).is_some());
            let bare = path.trim_end_matches('/');
            // Только прямые дети запрошенной папки: повтор самого узла или предка не образует ветвь.
            let Some(child) = bare.strip_prefix(folder) else { continue };
            if matches!(child, "" | "." | "..") || child.contains('/') || !seen.insert(bare.to_owned()) {
                continue;
            }
            let last = bare.rsplit('/').next().unwrap_or_default().to_owned();
            let shown = props.iter().find_map(|p| p.child("displayname")).map(|n| n.text()).filter(|n| !n.trim().is_empty());
            // Имя файла берём из пути: по нему узнаём расширение и его же меняем при переименовании.
            let name = if folder_kind { shown.unwrap_or(last) } else { last };
            out.push(Entry { path: bare.to_owned(), name, folder: folder_kind });
        }
        Ok(out)
    }

    /// За один проход обновляем небольшое дерево целиком. Раскрытые папки важнее остальных.
    /// При раскрытии отложенной папки нужен ровно один запрос, без повторного обхода от корня.
    pub fn list(&self, start: &str, open: &HashSet<String>) -> Result<Branches, Refusal> {
        let mut out = Branches::default();
        let mut queue = VecDeque::from([start.to_owned()]);
        while let Some(id) = queue.pop_front() {
            let folder = if id.is_empty() { self.root.clone() } else { format!("{id}/") };
            let found = match self.entries(&folder) {
                Ok(f) => f,
                Err(e) if out.folders.is_empty() => return Err(e),
                Err(e) => {
                    // Сохраняем уже полученное. При перегрузке не продолжаем слать запросы.
                    out.trouble = Some(e);
                    break;
                }
            };
            let found: Vec<_> = found.into_iter().filter(|e| !e.name.starts_with('.')).collect();
            if start.is_empty() {
                for f in found.iter().filter(|e| e.folder) {
                    if open.contains(&f.path) {
                        queue.push_front(f.path.clone());
                    } else {
                        queue.push_back(f.path.clone());
                    }
                }
            }
            out.folders.insert(id, found);
            if out.folders.len() >= PREFETCH {
                break;
            }
        }
        Ok(out)
    }

    pub fn read(&self, path: &str) -> Result<(Mark, Vec<u8>), Refusal> {
        let mut answer = self.ask("GET", path, &[], &[])?;
        let mark = Mark::of(&answer);
        // У сжатого ответа Content-Length не равен размеру файла после распаковки.
        let size = answer.headers().get("content-length").filter(|_| !answer.headers().contains_key("content-encoding"))
            .and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
        let bytes = read_file(answer.body_mut().as_reader(), size, LARGEST)?;
        Ok((mark, bytes))
    }

    pub fn mark(&self, path: &str) -> Result<Mark, Refusal> {
        Ok(Mark::of(&self.ask("HEAD", path, &[], &[])?))
    }

    /// Проверяем размер готового файла, не размер документа в памяти.
    pub fn check_upload(&self, size: usize) -> Result<(), Refusal> {
        if let Some(limit) = self.max_upload_mib.filter(|&mib| size as u64 > u64::from(mib) << 20) {
            return Err(Refusal::Said(tr!("This server accepts files up to {} MiB. Reduce the file size or export a copy.", limit)));
        }
        Ok(())
    }

    /// Пишет поверх версии `was`. Другая версия на сервере это [`Refusal::Changed`].
    pub fn write(&self, path: &str, was: &Mark, bytes: &[u8]) -> Result<Mark, Refusal> {
        self.check_upload(bytes.len())?;
        let headers = match &was.tag {
            Some(tag) => vec![("If-Match", tag.as_str())],
            None => {
                if self.mark(path)? != *was {
                    return Err(Refusal::Changed);
                }
                Vec::new()
            }
        };
        let answer = self.ask("PUT", path, &headers, bytes)?;
        let mark = Mark::of(&answer);
        // Метку новой версии отдаёт не каждый сервер.
        if mark.tag.is_some() { Ok(mark) } else { self.mark(path) }
    }

    /// Создаёт файл. Если имя занято, это [`Refusal::Changed`]: чужой файл не трогаем.
    pub fn create(&self, path: &str, bytes: &[u8]) -> Result<Mark, Refusal> {
        self.check_upload(bytes.len())?;
        let answer = self.ask("PUT", path, &[("If-None-Match", "*")], bytes)?;
        let mark = Mark::of(&answer);
        // Только 412 самого PUT означает занятое имя. После успешного PUT не запрашиваем
        // HEAD: его 412 привёл бы к дублю, а метка могла бы относиться уже к чужой правке.
        // Без ETag при следующей сверке проверим содержимое, а не заголовки ответа на PUT.
        Ok(if mark.tag.is_some() { mark } else { Mark::default() })
    }

    /// Папки для выбора места сохранения. В корне `query` просит назвать и пустые.
    pub fn folders(&self, parent: &str, query: &str) -> Result<Vec<Entry>, Refusal> {
        let found = if parent.is_empty() { self.entries_at(&self.root, query)? } else { self.entries(&format!("{parent}/"))? };
        Ok(found.into_iter().filter(|e| e.folder && !e.name.starts_with('.')).collect())
    }

    pub fn rename(&self, from: &str, to: &str) -> Result<(), Refusal> {
        let target = format!("{}{}", self.origin, encode(to));
        self.ask("MOVE", from, &[("Destination", target.as_str()), ("Overwrite", "F")], &[]).map(|_| ())
    }

    /// Адрес и имя без пароля.
    pub fn to_text(&self) -> String {
        json!({ "address": self.address(), "user": self.user.clone() }).to_string()
    }
}

fn read_file(reader: impl Read, size: Option<u64>, limit: u64) -> Result<Vec<u8>, Refusal> {
    let too_large = || Refusal::Said(tr!("This app can open files up to {} MiB from the server.", limit >> 20));
    if size.is_some_and(|n| n > limit) {
        return Err(too_large());
    }
    // Проверяем и поток без Content-Length. Лишний байт отличает превышение от точного попадания в предел.
    let mut bytes = Vec::new();
    reader.take(limit + 1).read_to_end(&mut bytes).map_err(|_| Refusal::Offline)?;
    if bytes.len() as u64 > limit {
        return Err(too_large());
    }
    if size.is_some_and(|n| n != bytes.len() as u64) {
        return Err(Refusal::Offline);
    }
    Ok(bytes)
}

/// Прежнее подключение: адрес лежит на полке, пароль в «Связке ключей».
pub(crate) fn restore(text: &str) -> Option<Server> {
    let v: Value = rune_json::parse_owned(text).ok()?;
    let part = |key: &str| Some(v.get(key)?.as_str()?.to_owned());
    Server::new(&part("address")?, &part("user")?, "").ok()
}

/// Пароль от сервера в «Связке ключей».
#[derive(Clone)]
pub(crate) struct Keys {
    store: Credentials,
    service: String,
}

impl Keys {
    pub fn new(store: Credentials, app: &str) -> Self {
        Self { store, service: format!("{app} – WebDAV") }
    }

    /// Не обращаемся за паролем до подключения WebDAV. Без него окно предложит войти снова.
    pub fn unlock(&self, server: &mut Server) {
        server.password = self.read().unwrap_or_default().trim().to_owned();
    }

    fn read(&self) -> Option<String> {
        String::from_utf8(self.store.read(&self.service).ok()??.secret().to_vec()).ok()
    }

    pub fn write(&self, s: &Server) -> Result<(), String> {
        let account = if s.user.is_empty() { "webdav" } else { &s.user };
        self.store.write(&self.service, account, s.password.as_bytes()).map_err(|e| e.to_string())
    }

    pub fn delete(&self) {
        let _ = self.store.delete(&self.service);
    }
}

fn encode(path: &str) -> String {
    path.split('/').map(escape).collect::<Vec<_>>().join("/")
}

/// Плюс в пути это плюс, а не пробел.
fn decode(path: &str) -> String {
    let mut out = Vec::with_capacity(path.len());
    let b = path.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let code = path.get(i + 1..i + 3).filter(|_| b[i] == b'%').and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(code.unwrap_or(b[i]));
        i += if code.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
#[path = "server_tests.rs"]
pub(crate) mod tests;
