//! Вход через браузер: код приходит на адрес этого компьютера (RFC 8252) и защищён PKCE.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rune::Icon;

use crate::google::unescape;
use crate::tr;

/// Столько ждём, пока человек разберётся со страницей входа.
const PATIENCE: Duration = Duration::from_secs(10 * 60);

/// Флаг, которым приложение отменяет ожидание.
pub type Stop = Arc<AtomicBool>;

/// Сервер, который приложение знает само. Вместо адреса и пароля человек входит в браузере.
#[derive(Clone, Copy)]
pub struct Service {
    pub name: &'static str,
    /// Пункт меню «Save to …».
    pub save: &'static str,
    pub mark: &'static Icon,
    /// Начинает вход. Ошибка это текст для пользователя.
    pub start: fn() -> Result<SignIn, String>,
    /// Добавка к адресу корня, с которой сервер перечисляет и пустые папки: `?all`.
    pub all_folders: &'static str,
    /// Предел одного PUT в МиБ, если сервис его объявляет. Читать можно и более крупные файлы.
    pub max_upload_mib: Option<u32>,
}

/// Ожидание ответа: занимает поток, пока человек не закончит в браузере.
pub type Wait = Box<dyn FnOnce(&Stop) -> Option<Result<Account, String>> + Send>;

pub struct SignIn {
    /// Страница, которую нужно открыть.
    pub url: String,
    /// Ждёт ответа в фоновом потоке. `None`, если вход отменили из приложения.
    pub wait: Wait,
}

pub struct Account {
    pub address: String,
    pub user: String,
    pub password: String,
}

impl Account {
    /// Заголовок `Authorization`, с которым этот сервер узнаёт человека.
    pub fn authorization(&self) -> String {
        format!("Basic {}", rune_base64::STANDARD.encode(format!("{}:{}", self.user, self.password)))
    }
}

/// Ожидание ответа из браузера.
pub struct Loopback {
    listener: TcpListener,
    pub port: u16,
    /// Возвращается вместе с ответом: чужая страница не подсунет свой.
    pub state: String,
    /// Знает только это приложение. Страница входа получает от него лишь отпечаток.
    pub verifier: String,
}

impl Loopback {
    pub fn open() -> Result<Self, String> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .and_then(|l| l.set_nonblocking(true).map(|()| l))
            .map_err(|e| tr!("Can’t wait for the browser: {}", e))?;
        let port = listener.local_addr().map_or(0, |a| a.port());
        Ok(Self { listener, port, state: secret()?, verifier: secret()? })
    }

    pub fn challenge(&self) -> String {
        rune_base64::URL_SAFE_NO_PAD.encode(rune_sha::sha256(self.verifier.as_bytes()))
    }

    /// Ждёт возврата из браузера. `app` и `who` называет страница, которую увидит человек.
    pub fn wait(&self, stop: &Stop, app: &str, who: &str) -> Option<Result<Query, String>> {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if stop.load(Ordering::Relaxed) {
                return None;
            }
            if Instant::now() > deadline {
                return Some(Err(tr!("The sign-in page wasn’t finished in time.").into()));
            }
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(answer) = receive(stream, &self.state, app, who) {
                        return Some(answer);
                    }
                }
                Err(_) => std::thread::sleep(Duration::from_millis(80)),
            }
        }
    }
}

/// Параметры, с которыми браузер вернулся.
#[derive(Debug, PartialEq, Eq)]
pub struct Query(String);

impl Query {
    pub fn get(&self, key: &str) -> Option<String> {
        self.0.split('&').filter_map(|p| p.split_once('=')).find(|(k, _)| *k == key).map(|(_, v)| unescape(v))
    }
}

fn secret() -> Result<String, String> {
    let mut bytes = [0_u8; 32];
    rune_rand::fill_os_random(&mut bytes).map_err(|e| e.to_string())?;
    Ok(rune_base64::URL_SAFE_NO_PAD.encode(bytes))
}

/// Читает возврат из браузера. `None`, если запрос не наш: значок страницы или чужая вкладка.
fn receive(mut stream: TcpStream, state: &str, app: &str, who: &str) -> Option<Result<Query, String>> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut head = Vec::new();
    let mut chunk = [0; 2048];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < 32 << 10 {
        match stream.read(&mut chunk) {
            Ok(n) if n > 0 => head.extend_from_slice(&chunk[..n]),
            _ => break,
        }
    }
    let head = String::from_utf8_lossy(&head);
    let answer = parse(head.lines().next().unwrap_or_default(), state, who);
    let (status, title, text) = match &answer {
        // Ещё не проверены разрешения и аккаунт. Только приложение знает итог входа.
        Some(Ok(_)) => ("200 OK", tr!("Response received").to_owned(), tr!("Return to {} to check the connection.", app)),
        Some(Err(why)) => ("200 OK", tr!("{} wasn’t connected", who), format!("{why} {}", tr!("Return to {} to try again.", app))),
        None => ("404 Not Found", tr!("Nothing here").to_owned(), String::new()),
    };
    let page = format!(
        "<!doctype html><meta charset=utf-8><title>{title}</title><body style=\"font:16px -apple-system,'Segoe UI',sans-serif;\
         display:grid;place-content:center;height:90vh;text-align:center\"><h1 style=\"font-size:22px\">{title}</h1><p>{text}"
    );
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    answer
}

fn parse(line: &str, state: &str, who: &str) -> Option<Result<Query, String>> {
    let path = line.strip_prefix("GET ")?.split(' ').next()?;
    let query = Query(path.split_once('?')?.1.to_owned());
    // Чужой ответ не должен ни войти под другим аккаунтом, ни прервать ожидание.
    if query.get("state")? != state {
        return None;
    }
    if let Some(e) = query.get("error") {
        let why = if e == "access_denied" { tr!("Access wasn’t allowed.").into() } else { tr!("{} answered “{}”.", who, e) };
        return Some(Err(why.chars().filter(|c| !"<>&".contains(*c)).collect()));
    }
    query.get("code")?;
    Some(Ok(query))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_browser_answer_is_checked_before_use() {
        let read = |line: &str| parse(line, "abc", "Google");
        let ok = read("GET /?state=abc&code=4%2F0x&scope=a%20b HTTP/1.1").unwrap().unwrap();
        assert_eq!((ok.get("code").as_deref(), ok.get("scope").as_deref(), ok.get("x")), (Some("4/0x"), Some("a b"), None));
        assert_eq!(read("GET /?state=evil&code=1 HTTP/1.1"), None);
        assert_eq!(read("GET /?state=abc HTTP/1.1"), None);
        assert_eq!(read("GET /favicon.ico HTTP/1.1"), None);
        assert!(read("GET /?state=abc&error=access_denied HTTP/1.1").unwrap().is_err());
        assert!(!read("GET /?state=abc&error=%3Cscript%3E HTTP/1.1").unwrap().unwrap_err().contains('<'));
    }
}
