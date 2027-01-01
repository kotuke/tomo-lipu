//! Поддельный Google: вход, Drive, Sheets и Docs в памяти на порту этого компьютера.
//!
//! Правила взяты из документации API: проверяет диапазоны и маски так же строго, а там, где
//! документация ничего не обещает (стиль слитых абзацев), нарочно отвечает по-разному.

pub mod docs;
pub mod drive;
pub mod sheets;

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use rune::rune_json::{Value, json, parse_owned};

const DOC: &str = "application/vnd.google-apps.document";
const SHEET: &str = "application/vnd.google-apps.spreadsheet";

/// Код ответа и пояснение Google.
pub type Refusal = (u16, String);

pub(crate) fn bad<T>(why: impl Into<String>) -> Result<T, Refusal> {
    Err((400, why.into()))
}

pub(crate) fn at<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(v, |v, key| v.get(key))
}

pub(crate) fn int(v: &Value, path: &str) -> usize {
    at(v, path).and_then(Value::as_f64).unwrap_or(0.0) as usize
}

pub(crate) fn text(v: &Value, path: &str) -> String {
    at(v, path).and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// Собирает вложенный объект из полей вида `textFormat.bold`.
pub(crate) fn nest(fields: &BTreeMap<String, Value>) -> Value {
    fn put(to: &mut Vec<(String, Value)>, path: &str, v: &Value) {
        match path.split_once('.') {
            None => to.push((path.to_owned(), v.clone())),
            Some((head, rest)) => {
                if !to.iter().any(|(k, _)| k == head) {
                    to.push((head.to_owned(), Value::Object(Vec::new())));
                }
                if let Some((_, Value::Object(inner))) = to.iter_mut().find(|(k, _)| k == head) {
                    put(inner, rest, v);
                }
            }
        }
    }
    let mut out = Vec::new();
    fields.iter().for_each(|(k, v)| put(&mut out, k, v));
    Value::Object(out)
}

/// Записывает поля из маски. Поле, которого нет в данных, сбрасывается.
pub(crate) fn apply(to: &mut BTreeMap<String, Value>, from: &Value, mask: &[&str], known: &[&str]) -> Result<(), Refusal> {
    for field in mask {
        if !known.contains(field) {
            return bad(format!("Invalid field: {field}"));
        }
        match at(from, field) {
            Some(v) => to.insert((*field).to_owned(), v.clone()),
            None => to.remove(*field),
        };
    }
    Ok(())
}

#[derive(Default)]
pub struct Google {
    pub sheets: BTreeMap<String, sheets::Book>,
    pub docs: BTreeMap<String, docs::File>,
    pub drive: drive::Drive,
    /// Ответ на все запросы вместо настоящего: сбой, запрет, перегрузка.
    pub fail: Option<Refusal>,
    /// Сколько запросов каждого вида пришло.
    pub calls: BTreeMap<String, usize>,
    /// Последняя маска ответа, полученная по HTTP для каждого метода чтения редакторов.
    pub read_fields: BTreeMap<&'static str, String>,
    /// Файлы, к которым у приложения есть доступ. `None`: ко всем, когда проверяют не это.
    pub picked: Option<BTreeSet<String>>,
    /// Что человек выберет в окне Google в следующий раз.
    pub picks: Vec<String>,
    /// На странице входа сняли галочку с доступа.
    pub withheld: bool,
    token: u32,
    revoked: bool,
    scope: String,
    /// Войти могут два приложения сразу.
    challenges: Vec<String>,
}

impl Google {
    pub fn fill_with_samples(&mut self) {
        self.sheets.insert("budget".into(), sheets::Book::sample());
        self.docs.insert("brief".into(), docs::File::sample());
    }

    /// Несколько файлов для боковой панели.
    pub fn fill_drive(&mut self) {
        self.fill_with_samples();
        self.drive.samples();
        for (id, name) in [
            ("night", "Library Night"),
            ("schedule", "Volunteer Schedule"),
            ("hours", "Opening Hours"),
            ("lisbon", "Lisbon in April"),
            ("club", "Reading Club"),
        ] {
            self.docs.insert(id.into(), docs::File::new(name));
        }
        for (id, name) in [("fund", "Event Fund"), ("costs", "Yearly Costs")] {
            self.sheets.insert(id.into(), sheets::Book::new(name));
        }
    }

    fn is_allowed(&self, id: &str) -> bool {
        self.picked.as_ref().is_none_or(|p| p.contains(id))
    }

    /// Файл, созданный приложением, открыт ему и без окна выбора.
    fn allow(&mut self, id: &str) {
        if let Some(p) = &mut self.picked {
            p.insert(id.to_owned());
        }
    }

    fn mime(&self, id: &str) -> &'static str {
        if self.docs.contains_key(id) { DOC } else { SHEET }
    }

    /// Страницы нарочно короткие: приложение должно дочитать список до конца.
    fn list(&mut self, query: &str) -> Result<Value, Refusal> {
        const PAGE: usize = 3;
        self.count("list");
        let q = parse_query(query);
        if q.contains_key("corpora") {
            return self.catalog(&q);
        }
        let get = |key: &str| q.get(key).map_or("", String::as_str);
        if get("fields") != "nextPageToken,files(id,name,mimeType)" {
            return bad("Invalid field selection");
        }
        let kinds = get("q").strip_prefix("trashed = false and (").and_then(|q| q.strip_suffix(')')).unwrap_or_default();
        let asked = |kind: &str| kinds.split(" or ").any(|k| k == format!("mimeType = '{kind}'"));
        if !asked(DOC) && !asked(SHEET) {
            return bad("Invalid Value");
        }
        let docs = self.docs.iter().filter(|_| asked(DOC)).map(|(id, d)| (id, &d.title));
        let sheets = self.sheets.iter().filter(|_| asked(SHEET)).map(|(id, b)| (id, &b.title));
        let all: Vec<_> = docs.chain(sheets).filter(|(id, _)| self.is_allowed(id)).collect();
        let from: usize = get("pageToken").parse().unwrap_or(0);
        let item = |(id, name): &(&String, &String)| json!({ "id": (*id).clone(), "name": (*name).clone(), "mimeType": self.mime(id) });
        let files = Value::Array(all.iter().skip(from).take(PAGE).map(item).collect());
        Ok(if from + PAGE < all.len() {
            json!({ "files": files, "nextPageToken": format!("{}", from + PAGE) })
        } else {
            json!({ "files": files })
        })
    }

    /// Прежний ключ доступа больше не подходит.
    pub fn expire_access(&mut self) {
        self.token += 1;
    }

    /// Владелец отозвал разрешения в браузере. Возобновить их можно только новым входом.
    pub fn revoke_grant(&mut self) {
        self.expire_access();
        self.revoked = true;
    }

    fn count(&mut self, what: &str) {
        *self.calls.entry(what.to_owned()).or_default() += 1;
    }

    fn sign_in(&mut self, query: &str) -> Result<String, Refusal> {
        let q = parse_query(query);
        let get = |key: &str| q.get(key).cloned().unwrap_or_default();
        if get("code_challenge_method") != "S256" || get("prompt") != "consent" {
            return bad("invalid_request");
        }
        let scope = get("scope");
        let catalog = scope != "https://www.googleapis.com/auth/drive.file";
        if catalog {
            let allowed = ["drive.metadata.readonly", "documents", "spreadsheets"];
            if q.contains_key("trigger_onepick") || scope.split_whitespace().count() != 3
                || !allowed.iter().all(|name| scope.split_whitespace().any(|s| s == format!("https://www.googleapis.com/auth/{name}"))) {
                return bad("invalid_scope");
            }
            if !self.withheld {
                self.picked = None;
            }
        }
        self.scope = if self.withheld { scope.split_once(' ').map_or("", |(_, rest)| rest).into() } else { scope };
        self.challenges.push(get("code_challenge"));
        let mut back = format!("{}/?state={}&code=the%2Fcode", get("redirect_uri"), get("state"));
        if get("trigger_onepick") == "true" {
            let only = get("file_ids");
            let fits = |id: &&String| {
                get("mimetypes").split(',').any(|m| m == self.mime(id)) && (only.is_empty() || only.split(',').any(|o| o == *id))
            };
            let files: Vec<String> = self.picks.iter().filter(fits).cloned().collect();
            files.iter().for_each(|id| self.allow(id));
            back += &format!("&picked_file_ids={}", files.join("%2C"));
        }
        Ok(back)
    }

    fn give_token(&mut self, body: &str) -> Result<Value, Refusal> {
        let q = parse_query(body);
        let get = |key: &str| q.get(key).map_or("", String::as_str);
        if get("client_id") != "id" || get("client_secret") != "secret" {
            return Err((401, "invalid_client".into()));
        }
        let access = format!("access-{}", self.token);
        match get("grant_type") {
            "authorization_code" => {
                let proof = rune_base64::URL_SAFE_NO_PAD.encode(rune_sha::sha256(get("code_verifier").as_bytes()));
                if !self.challenges.contains(&proof) || get("code") != "the/code" {
                    return bad("invalid_grant");
                }
                self.revoked = false;
                Ok(json!({
                    "access_token": access,
                    "refresh_token": "refresh",
                    "expires_in": 3599,
                    "scope": self.scope.clone(),
                }))
            }
            "refresh_token" if !self.revoked && get("refresh_token") == "refresh" => {
                Ok(json!({ "access_token": access, "expires_in": 3599 }))
            }
            _ => bad("invalid_grant"),
        }
    }

    fn api(&mut self, method: &str, path: &str, query: &str, body: &Value) -> Result<Value, Refusal> {
        if let Some(e) = &self.fail {
            return Err(e.clone());
        }
        let missing = || (404, "Requested entity was not found.".to_owned());
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        if method == "GET" && parts == ["drive", "v3", "files", "root"] && query == "fields=id" {
            return Ok(json!({ "id": drive::ROOT }));
        }
        // Файл, который приложению не открывали, для него всё равно что не существует.
        if let ["drive", "v3", "files", id] | ["v4", "spreadsheets", id] | ["v1", "documents", id] = parts[..]
            && !self.is_allowed(id.split(':').next().unwrap_or(id))
        {
            return Err(missing());
        }
        match (method, &parts[..]) {
            ("GET", ["drive", "v3", "about"]) => {
                if query != "fields=user%28emailAddress%29" {
                    return bad("Only user(emailAddress) is needed");
                }
                Ok(json!({ "user": { "emailAddress": "alex@example.com" } }))
            }
            ("GET", ["drive", "v3", "files"]) => self.list(query),
            ("GET", ["drive", "v3", "changes", "startPageToken"]) => self.start_page_token(query),
            ("GET", ["drive", "v3", "changes"]) => self.changes(query),
            ("GET", ["drive", "v3", "files", id]) if self.docs.contains_key(*id) || self.sheets.contains_key(*id) => {
                let fields = parse_query(query);
                if fields.get("fields").is_some_and(|s| s.contains("capabilities")) {
                    if !matches!(fields["fields"].as_str(), "name,ownedByMe,capabilities(canDownload,canCopy)" | "capabilities(canDownload,canCopy)") {
                        return bad("Unexpected permission fields");
                    }
                    self.count("permissions");
                    if fields.get("supportsAllDrives").map(String::as_str) != Some("true") {
                        return bad("Missing supportsAllDrives");
                    }
                    let name = self.docs.get(*id).map(|d| &d.title).unwrap_or_else(|| &self.sheets[*id].title);
                    let caps = if self.drive.unknown_permissions.contains(*id) { Value::Null } else {
                        json!({ "canDownload": !self.drive.no_download.contains(*id), "canCopy": !self.drive.no_copy.contains(*id) })
                    };
                    return Ok(json!({ "name": name.clone(), "ownedByMe": !self.drive.shared.contains(*id), "capabilities": caps }));
                }
                Ok(json!({ "mimeType": self.mime(id) }))
            }
            ("PATCH", ["drive", "v3", "files", id]) => {
                self.count("rename");
                let name = text(body, "name");
                match (self.sheets.get_mut(*id), self.docs.get_mut(*id)) {
                    (Some(b), _) => b.title = name,
                    (_, Some(d)) => d.title = name,
                    _ => return Err(missing()),
                }
                Ok(json!({ "id": *id }))
            }
            ("POST", ["v4", "spreadsheets"]) => {
                let id = format!("sheet-{}", self.sheets.len());
                self.sheets.insert(id.clone(), sheets::Book::new(&text(body, "properties.title")));
                self.allow(&id);
                Ok(json!({ "spreadsheetId": id }))
            }
            ("GET", ["v4", "spreadsheets", id]) => {
                self.read_fields.insert("spreadsheets.get", parse_query(query).remove("fields").unwrap_or_default());
                Ok(self.sheets.get(*id).ok_or_else(missing)?.outline())
            }
            ("POST", ["v4", "spreadsheets", call]) => {
                let (id, verb) = call.split_once(':').ok_or_else(missing)?;
                self.count(verb);
                let book = self.sheets.get_mut(id).ok_or_else(missing)?;
                match verb {
                    "getByDataFilter" => {
                        self.read_fields.insert("spreadsheets.getByDataFilter", parse_query(query).remove("fields").unwrap_or_default());
                        book.read(body)
                    }
                    "batchUpdate" => book.update(body),
                    _ => Err(missing()),
                }
            }
            ("POST", ["v1", "documents"]) => {
                let id = format!("doc-{}", self.docs.len());
                self.docs.insert(id.clone(), docs::File::new(&text(body, "title")));
                self.allow(&id);
                Ok(json!({ "documentId": id }))
            }
            ("GET", ["v1", "documents", id]) => {
                self.count("get");
                let q = parse_query(query);
                self.read_fields.insert("documents.get", q.get("fields").cloned().unwrap_or_default());
                if q.get("includeTabsContent").map(String::as_str) != Some("true")
                    || q.get("suggestionsViewMode").map(String::as_str) != Some("SUGGESTIONS_INLINE")
                {
                    return bad("индексы были бы неверны");
                }
                Ok(self.docs.get(*id).ok_or_else(missing)?.read())
            }
            ("POST", ["v1", "documents", call]) => {
                let id = call.strip_suffix(":batchUpdate").ok_or_else(missing)?;
                self.count("batchUpdate");
                self.docs.get_mut(id).ok_or_else(missing)?.update(body)
            }
            _ => Err(missing()),
        }
    }

    fn answer(&mut self, head: &str, auth: &str, body: &str) -> (u16, String, String) {
        let mut line = head.split(' ');
        let (method, url) = (line.next().unwrap_or_default(), line.next().unwrap_or_default());
        let (path, query) = url.split_once('?').unwrap_or((url, ""));
        let done = match path {
            "/consent" => match self.sign_in(query) {
                Ok(back) => return (302, back, String::new()),
                Err(e) => Err(e),
            },
            "/token" => self.give_token(body),
            "/revoke" => {
                self.count("revoke");
                if method == "POST" && query.is_empty() && parse_query(body).get("token").is_some_and(|t| t == "refresh") {
                    Ok(json!({}))
                } else {
                    bad("invalid_token")
                }
            }
            _ if auth != format!("Bearer access-{}", self.token) => Err((401, "Invalid Credentials".into())),
            _ => self.api(method, path, query, &parse_owned(body).unwrap_or(Value::Null)),
        };
        match done {
            Ok(v) => (200, String::new(), v.to_string()),
            // В OAuth код ошибки — строка в корне, а не сообщение Drive.
            Err((code, why)) if matches!(path, "/token" | "/revoke") => (code, String::new(), json!({ "error": why }).to_string()),
            Err((code, why)) => (code, String::new(), json!({ "error": { "code": code, "message": why } }).to_string()),
        }
    }
}

fn parse_query(q: &str) -> BTreeMap<String, String> {
    q.split('&').filter_map(|p| p.split_once('=')).map(|(k, v)| (k.to_owned(), decode(v))).collect()
}

fn decode(s: &str) -> String {
    let mut out = Vec::new();
    let mut bytes = s.bytes();
    while let Some(b) = bytes.next() {
        let mut hex = || char::from(bytes.next().unwrap_or(b'0')).to_digit(16).unwrap_or(0) as u8;
        out.push(match b {
            b'%' => hex() * 16 + hex(),
            b'+' => b' ',
            b => b,
        });
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Запущенный сервер. Живёт, пока жив процесс.
#[derive(Clone)]
pub struct Server {
    pub port: u16,
    state: Arc<Mutex<Google>>,
}

impl Server {
    pub fn lock<T>(&self, f: impl FnOnce(&mut Google) -> T) -> T {
        f(&mut self.state.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

/// Порт 0 выбирает любой свободный.
pub fn start(port: u16) -> Server {
    let listener = TcpListener::bind(("127.0.0.1", port)).expect("порт свободен");
    let port = listener.local_addr().expect("адрес известен").port();
    let server = Server { port, state: Arc::default() };
    let shared = server.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let shared = shared.clone();
            std::thread::spawn(move || {
                let mut input = BufReader::new(&stream);
                while serve(&mut input, &stream, &shared).is_some() {}
            });
        }
    });
    server
}

/// Браузер человека: открывает страницу входа и по перенаправлению возвращается в приложение.
pub fn visit(url: &str) {
    let mut next = Some(url.to_owned());
    while let Some(url) = next.take() {
        let (host, path) = url.trim_start_matches("http://").split_once('/').expect("адрес этого компьютера");
        let mut stream = TcpStream::connect(host).expect("там слушают");
        write!(stream, "GET /{path} HTTP/1.1\r\nHost: {host}\r\n\r\n").expect("запрос ушёл");
        for line in BufReader::new(&stream).lines().map_while(Result::ok).take_while(|l| !l.is_empty()) {
            next = line.strip_prefix("Location: ").map(str::to_owned).or(next);
        }
    }
}

/// Отвечает на один запрос. `None`, когда соединение закрыли.
fn serve(input: &mut BufReader<&TcpStream>, stream: &TcpStream, server: &Server) -> Option<()> {
    let mut head = String::new();
    input.read_line(&mut head).ok().filter(|n| *n > 0)?;
    let (mut size, mut auth) = (0, String::new());
    loop {
        let mut line = String::new();
        input.read_line(&mut line).ok()?;
        let Some((name, value)) = line.trim().split_once(": ") else { break };
        match name.to_ascii_lowercase().as_str() {
            "content-length" => size = value.parse().ok()?,
            "authorization" => auth = value.to_owned(),
            _ => {}
        }
    }
    let mut body = vec![0; size];
    input.read_exact(&mut body).ok()?;
    let (code, place, body) = server.lock(|g| g.answer(&head, &auth, &String::from_utf8_lossy(&body)));
    let place = if place.is_empty() { place } else { format!("Location: {place}\r\n") };
    // Одним куском: иначе ответ ждал бы подтверждения предыдущего пакета.
    let answer = format!(
        "HTTP/1.1 {code} X\r\n{place}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    (&mut &*stream).write_all(answer.as_bytes()).ok()
}
