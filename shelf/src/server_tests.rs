use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use super::*;

/// Поддельный сервер WebDAV в памяти. Пароль всегда `secret`.
#[derive(Clone)]
pub(crate) struct Fake {
    pub port: u16,
    pub files: Arc<Mutex<BTreeMap<String, (String, u32)>>>,
    /// Методы в том порядке, в котором их просили.
    pub log: Arc<Mutex<Vec<String>>>,
    /// Ответ вместо настоящего на все запросы этим методом. Ноль обрывает соединение.
    pub broken: Arc<Mutex<Option<(&'static str, u16)>>>,
    /// Отдавать ли `ETag`.
    pub tags: bool,
}

impl Fake {
    pub fn new(files: &[(&str, &str)], tags: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let fake = Self {
            port: listener.local_addr().unwrap().port(),
            files: Arc::new(Mutex::new(files.iter().map(|(p, t)| ((*p).to_owned(), ((*t).to_owned(), 1))).collect())),
            log: Arc::default(),
            broken: Arc::default(),
            tags,
        };
        let serving = fake.clone();
        thread::spawn(move || {
            for s in listener.incoming().flatten() {
                let fake = serving.clone();
                thread::spawn(move || while fake.answer(&s).is_some() {});
            }
        });
        fake
    }

    pub fn address(&self) -> String {
        format!("http://localhost:{}/dav/", self.port)
    }

    pub fn text(&self, path: &str) -> String {
        self.files.lock().unwrap()[path].0.clone()
    }

    pub fn put(&self, path: &str, text: &str) {
        let mut files = self.files.lock().unwrap();
        let f = files.entry(path.to_owned()).or_default();
        *f = (text.to_owned(), f.1 + 1);
    }

    fn answer(&self, stream: &TcpStream) -> Option<()> {
        let mut r = BufReader::new(stream);
        let mut line = || {
            let mut s = String::new();
            r.read_line(&mut s).ok().filter(|n| *n > 0)?;
            Some(s.trim_end().to_owned())
        };
        let first = line()?;
        let mut head = BTreeMap::new();
        while let Some(l) = line().filter(|l| !l.is_empty()) {
            let (k, v) = l.split_once(':')?;
            head.insert(k.to_lowercase(), v.trim().to_owned());
        }
        let mut body = vec![0; head.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0)];
        r.read_exact(&mut body).ok()?;
        let mut parts = first.split(' ');
        let (method, path) = (parts.next()?, parts.next()?);
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        let path = decode(path);
        self.log.lock().unwrap().push(method.to_owned());
        let (status, headers, body) = self.act(method, &path, query, &head, body);
        if status == 0 {
            return None;
        }
        let size = if method == "HEAD" { headers.contains("Content-Length").then_some(String::new()) } else { None };
        let size = size.unwrap_or_else(|| format!("Content-Length: {}\r\n", body.len()));
        let mut out = stream;
        write!(out, "HTTP/1.1 {status} X\r\n{headers}{size}\r\n{}", if method == "HEAD" { "" } else { &body }).ok()
    }

    fn act(&self, method: &str, path: &str, query: &str, head: &BTreeMap<String, String>, body: Vec<u8>) -> (u16, String, String) {
        let plain = |status| (status, String::new(), String::new());
        if head.get("authorization") != Some(&format!("Basic {}", rune_base64::STANDARD.encode("me:secret"))) {
            return plain(401);
        }
        if let Some((_, status)) = self.broken.lock().unwrap().filter(|(m, _)| *m == method) {
            return (status, String::new(), r#"{"error":"Так нельзя"}"#.into());
        }
        let mut files = self.files.lock().unwrap();
        let tag = |f: &(String, u32)| {
            if self.tags { format!("ETag: \"{}\"\r\n", f.1) } else { format!("Last-Modified: {}\r\n", f.1) }
        };
        match method {
            "PROPFIND" => {
                let folder = format!("{}/", path.trim_end_matches('/'));
                if path == "/" || !files.keys().any(|f| f.starts_with(&folder)) {
                    return plain(404);
                }
                let mut seen: BTreeMap<String, bool> = BTreeMap::from([(folder.clone(), true)]);
                for f in files.keys().filter_map(|f| f.strip_prefix(&folder)) {
                    let (name, more) = f.split_once('/').map_or((f, false), |(n, _)| (n, true));
                    seen.insert(format!("{folder}{name}{}", if more { "/" } else { "" }), more);
                }
                if query == "all" {
                    seen.insert(format!("{folder}Пусто/"), true);
                }
                let item = |(p, folder): (&String, &bool)| {
                    let kind = if *folder { "<d:collection/>" } else { "" };
                    let kind = format!("<d:resourcetype>{kind}</d:resourcetype>");
                    format!("<d:response><d:href>{}</d:href><d:propstat><d:prop>{kind}</d:prop></d:propstat></d:response>", encode(p))
                };
                let list: String = seen.iter().map(item).collect();
                (207, String::new(), format!(r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:">{list}</d:multistatus>"#))
            }
            "GET" | "HEAD" => files.get(path).map_or(plain(404), |f| {
                let size = if method == "HEAD" { format!("Content-Length: {}\r\n", f.0.len()) } else { String::new() };
                (200, tag(f) + &size, f.0.clone())
            }),
            "PUT" => {
                if head.get("if-none-match").is_some_and(|t| t == "*") {
                    if files.contains_key(path) {
                        return plain(412);
                    }
                    let f = (String::from_utf8(body).unwrap(), 1);
                    let tag = tag(&f);
                    files.insert(path.to_owned(), f);
                    return (201, tag, String::new());
                }
                let Some(f) = files.get_mut(path) else { return plain(404) };
                if head.get("if-match").is_some_and(|t| *t != format!("\"{}\"", f.1)) {
                    return plain(412);
                }
                *f = (String::from_utf8(body).unwrap(), f.1 + 1);
                (204, tag(f), String::new())
            }
            "MOVE" => {
                let to = decode(head["destination"].split_once("/dav/").unwrap().1);
                let to = format!("/dav/{to}");
                if files.contains_key(&to) {
                    return plain(412);
                }
                let f = files.remove(path).unwrap();
                files.insert(to, f);
                plain(201)
            }
            _ => plain(405),
        }
    }
}

const FILE: &str = "/dav/Наши дела/100% + план #1.txt";

fn server(f: &Fake) -> Server {
    Server::new(&f.address(), "me", "secret").unwrap()
}

#[test]
fn address_is_read_the_way_people_type_it() {
    let at = |a: &str| Server::new(a, "", "").map(|s| s.address());
    assert_eq!(at(" Cloud.Example.com/remote.php/dav ").unwrap(), "https://cloud.example.com/remote.php/dav/");
    assert_eq!(at("https://a.ru").unwrap(), "https://a.ru/");
    assert_eq!(at("https://a.ru/%D0%9C%D0%BE%D0%B8/").unwrap(), "https://a.ru/%D0%9C%D0%BE%D0%B8/");
    assert_eq!(at("http://localhost:8080/dav").unwrap(), "http://localhost:8080/dav/");
    for bad in ["", "cloud", "ftp://a.ru", "http://a.ru/dav/", "http://localhost.evil.ru/", "https://me@a.ru/", "https:///dav"] {
        assert!(at(bad).is_err(), "{bad}");
    }
}

#[test]
fn site_alone_is_enough_to_join() {
    let f = Fake::new(&[(FILE, "1")], true);
    let site = format!("http://localhost:{}", f.port);
    let join = |user: &str, password: &str| Server::new(&site, user, password).unwrap().join().map(|s| s.address());
    assert_eq!(join("me", " secret ").unwrap(), f.address());
    assert_eq!(join("me", "wrong").unwrap_err(), "The server didn’t accept the name or password.");
}

#[test]
fn list_goes_into_folders() {
    let f = Fake::new(&[(FILE, "1"), ("/dav/a.txt", "1"), ("/dav/.hidden.txt", "1"), ("/dav/Наши дела/2/b.txt", "1")], true);
    let branches = server(&f).list("", &HashSet::new()).unwrap();
    let list: Vec<_> = branches.folders.into_iter()
        .flat_map(|(parent, files)| files.into_iter().map(move |e| (e.path, e.folder, parent.clone()))).collect();
    let has = |path: &str, folder: bool, parent: &str| list.contains(&(path.into(), folder, parent.into()));
    assert!(has("/dav/a.txt", false, "") && has("/dav/Наши дела", true, "") && has(FILE, false, "/dav/Наши дела"));
    assert!(has("/dav/Наши дела/2/b.txt", false, "/dav/Наши дела/2") && list.len() == 5, "{list:?}");
}

#[test]
fn download_limit_is_not_a_network_error() {
    let large = read_file(&b""[..], Some(LARGEST + 1), LARGEST).unwrap_err();
    assert!(matches!(large, Refusal::Said(ref s) if s.contains("100 MiB")));
    let limit = 1 << 20;
    let body = vec![b'a'; limit + 1];
    assert!(matches!(read_file(&body[..], None, limit as u64), Err(Refusal::Said(_))));
    assert_eq!(read_file(&body[..limit], None, limit as u64).unwrap().len(), limit);
    assert_eq!(read_file(&b"short"[..], Some(6), LARGEST), Err(Refusal::Offline));
}

#[test]
fn upload_limit_applies_before_any_request() {
    let f = Fake::new(&[(FILE, "one")], true);
    let mut s = server(&f);
    s.max_upload_mib = Some(1);
    let bytes = vec![b'a'; (1 << 20) + 1];
    assert!(matches!(s.create("/dav/new.txt", &bytes), Err(Refusal::Said(e)) if e.contains("1 MiB")));
    assert!(matches!(s.write(FILE, &Mark::default(), &bytes), Err(Refusal::Said(_))));
    assert!(f.log.lock().unwrap().is_empty());
    assert!(s.create("/dav/new.txt", &bytes[..1 << 20]).is_ok());
    assert!(server(&f).create("/dav/larger.txt", &bytes).is_ok());
}

#[test]
fn write_stops_at_a_foreign_change() {
    for tags in [true, false] {
        let f = Fake::new(&[(FILE, "one")], tags);
        let s = server(&f);
        let (old, bytes) = s.read(FILE).unwrap();
        assert_eq!(bytes, b"one");
        assert_eq!(s.mark(FILE).unwrap(), old);
        let new = s.write(FILE, &old, b"two").unwrap();
        assert!(new != old && new == s.mark(FILE).unwrap());
        assert_eq!(s.write(FILE, &old, b"three"), Err(Refusal::Changed));
        assert_eq!(f.text(FILE), "two");
    }
}

#[test]
fn refusals_say_what_happened() {
    let f = Fake::new(&[(FILE, "one")], true);
    let s = server(&f);
    assert_eq!(s.read("/dav/none.txt").unwrap_err(), Refusal::Missing);
    for (status, want) in [(403, Refusal::Denied), (409, Refusal::Said("Так нельзя".into())), (503, Refusal::Busy), (401, Refusal::SignIn)] {
        *f.broken.lock().unwrap() = Some(("GET", status));
        assert_eq!(s.read(FILE).unwrap_err(), want);
    }
    let nobody = Server::new("http://127.0.0.1:1/dav/", "", "").unwrap();
    assert_eq!(nobody.read(FILE).unwrap_err(), Refusal::Offline);
}
