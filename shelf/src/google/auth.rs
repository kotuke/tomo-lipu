//! Вход в Google через браузер: код приходит на адрес этого компьютера (RFC 8252) и защищён PKCE.
//!
//! Просим доступ к своему виду документов и к списку файлов на Диске, но не к содержимому остальных.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rune::credentials::Credentials;
use rune::rune_json::{self, Value};

use super::net::{ApiError, Hosts, agent, escape, finish, unescape};

/// Имена и папки файлов: без этого не построить дерево и не переименовать файл.
const LISTING: &str = "https://www.googleapis.com/auth/drive.metadata";
/// Столько ждём, пока человек разберётся со страницей входа.
const PATIENCE: Duration = Duration::from_secs(10 * 60);

/// Приложение, зарегистрированное пользователем в Google Cloud.
#[derive(Clone, PartialEq, Eq)]
pub struct Client {
    pub id: String,
    pub secret: String,
}

impl Client {
    /// Разбирает файл, который отдаёт Google Cloud. Ошибка это текст для пользователя.
    pub fn parse(text: &str) -> Result<Self, String> {
        let v = rune_json::parse_owned(text).map_err(|_| "This isn’t a Google client file.".to_owned())?;
        if v.get("web").is_some() {
            return Err("This client is for a website. Create one with the type “Desktop app”.".into());
        }
        let field = |key: &str| v.get("installed")?.get(key)?.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        match (field("client_id"), field("client_secret")) {
            (Some(id), Some(secret)) => Ok(Self { id, secret }),
            _ => Err("This isn’t a Google client file.".into()),
        }
    }
}

/// Долгий ключ пользователя в «Связке ключей».
#[derive(Clone)]
pub struct Keys {
    store: Credentials,
    service: String,
}

impl Keys {
    pub(crate) fn new(store: Credentials, app: &str) -> Self {
        Self { store, service: format!("{app} – Google") }
    }

    pub(super) fn read(&self) -> Option<String> {
        let found = self.store.read(&self.service).ok()??;
        String::from_utf8(found.secret().to_vec()).ok()
    }

    pub(super) fn write(&self, refresh: &str) -> Result<(), String> {
        self.store.write(&self.service, "google", refresh.as_bytes()).map_err(|e| e.to_string())
    }

    pub(super) fn delete(&self) {
        let _ = self.store.delete(&self.service);
    }
}

/// Что показать на странице входа.
pub(super) struct Ask {
    pub hosts: Hosts,
    pub client: Client,
    pub keys: Keys,
    pub app: &'static str,
    /// Доступ к документам приложения.
    pub scope: &'static str,
}

/// Открывает страницу входа через `browse` и ждёт ответа.
/// `None`, если вход отменили из приложения.
pub(super) fn sign_in(ask: &Ask, stop: &Arc<AtomicBool>, browse: impl FnOnce(String)) -> Option<Result<(), String>> {
    let (verifier, state) = match (secret(), secret()) {
        (Ok(v), Ok(s)) => (v, s),
        (Err(e), _) | (_, Err(e)) => return Some(Err(e)),
    };
    let listener = match TcpListener::bind(("127.0.0.1", 0)).and_then(|l| l.set_nonblocking(true).map(|()| l)) {
        Ok(l) => l,
        Err(e) => return Some(Err(format!("Can’t wait for the browser: {e}"))),
    };
    let port = listener.local_addr().map_or(0, |a| a.port());
    let back = format!("http://127.0.0.1:{port}");
    browse(address(ask, &back, &verifier, &state));
    let deadline = Instant::now() + PATIENCE;
    let answer = loop {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        if Instant::now() > deadline {
            return Some(Err("The sign-in page wasn’t finished in time.".into()));
        }
        match listener.accept() {
            Ok((stream, _)) => {
                if let Some(answer) = receive(stream, &state, ask.app) {
                    break answer;
                }
            }
            Err(_) => std::thread::sleep(Duration::from_millis(80)),
        }
    };
    Some(answer.and_then(|code| exchange(ask, &back, &verifier, &code)))
}

fn secret() -> Result<String, String> {
    let mut bytes = [0_u8; 32];
    rune_rand::fill_os_random(&mut bytes).map_err(|e| e.to_string())?;
    Ok(rune_base64::URL_SAFE_NO_PAD.encode(bytes))
}

fn address(ask: &Ask, back: &str, verifier: &str, state: &str) -> String {
    let challenge = rune_base64::URL_SAFE_NO_PAD.encode(rune_sha::sha256(verifier.as_bytes()));
    let scope = format!("{LISTING} {}", ask.scope);
    let query = [
        ("client_id", ask.client.id.as_str()),
        ("redirect_uri", back),
        ("response_type", "code"),
        ("scope", &scope),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("state", state),
        ("access_type", "offline"),
        ("prompt", "consent"),
    ];
    let query: Vec<String> = query.iter().map(|(k, v)| format!("{k}={}", escape(v))).collect();
    format!("{}?{}", ask.hosts.consent, query.join("&"))
}

/// Код для обмена на ключ.
type Received = Result<String, String>;

/// Читает возврат из браузера. `None`, если запрос не наш: значок страницы или чужая вкладка.
fn receive(mut stream: TcpStream, state: &str, app: &str) -> Option<Received> {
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
    let answer = parse_return(head.lines().next().unwrap_or_default(), state);
    let (status, title, text) = match &answer {
        Some(Ok(_)) => ("200 OK", "You’re connected", format!("You can close this page and return to {app}.")),
        Some(Err(why)) => ("200 OK", "Google wasn’t connected", format!("{why} Return to {app} to try again.")),
        None => ("404 Not Found", "Nothing here", String::new()),
    };
    let page = format!(
        "<!doctype html><meta charset=utf-8><title>{title}</title><body style=\"font:16px -apple-system,sans-serif;\
         display:grid;place-content:center;height:90vh;text-align:center\"><h1 style=\"font-size:22px\">{title}</h1><p>{text}"
    );
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    answer
}

fn parse_return(line: &str, state: &str) -> Option<Received> {
    let path = line.strip_prefix("GET ")?.split(' ').next()?;
    let (_, query) = path.split_once('?')?;
    let get = |key: &str| {
        query.split('&').filter_map(|p| p.split_once('=')).find(|(k, _)| *k == key).map(|(_, v)| unescape(v))
    };
    // Чужой ответ не должен ни войти под другим аккаунтом, ни прервать ожидание.
    if get("state")? != state {
        return None;
    }
    if let Some(e) = get("error") {
        let why = if e == "access_denied" { "Access wasn’t allowed.".into() } else { format!("Google answered “{e}”.") };
        return Some(Err(why.chars().filter(|c| !"<>&".contains(*c)).collect()));
    }
    Some(Ok(get("code")?))
}

fn exchange(ask: &Ask, back: &str, verifier: &str, code: &str) -> Result<(), String> {
    let form = [
        ("client_id", ask.client.id.as_str()),
        ("client_secret", ask.client.secret.as_str()),
        ("code", code),
        ("code_verifier", verifier),
        ("grant_type", "authorization_code"),
        ("redirect_uri", back),
    ];
    let (_, answer) = finish(agent().post(&ask.hosts.token).send_form(form)).map_err(|e| match e {
        ApiError::Offline => "Can’t reach Google.".to_owned(),
        _ => "Google didn’t finish the sign-in.".to_owned(),
    })?;
    let text = |key: &str| answer.get(key).and_then(Value::as_str);
    // Человек мог снять одну из галочек с доступом: без любой из них вход бесполезен.
    let given = |s: &str| [LISTING, ask.scope].iter().all(|want| s.split(' ').any(|s| s == *want));
    if text("scope").is_some_and(|s| !given(s)) {
        return Err("Access to files wasn’t allowed.".into());
    }
    match text("refresh_token") {
        Some(refresh) => ask.keys.write(refresh).map_err(|e| format!("Can’t save the sign-in to the Keychain: {e}")),
        None => Err(text("error_description").unwrap_or("Google didn’t finish the sign-in.").to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_desktop_client_is_accepted() {
        let good = r#"{"installed":{"client_id":"id","client_secret":"s"}}"#;
        assert!(Client::parse(good).is_ok_and(|c| c.id == "id" && c.secret == "s"));
        assert!(Client::parse(r#"{"web":{"client_id":"id"}}"#).is_err_and(|e| e.contains("Desktop app")));
        for bad in ["", "{}", r#"{"installed":{"client_id":"id"}}"#] {
            assert!(Client::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn signing_in_goes_through_the_browser() {
        let google = fake_google::start(0);
        google.lock(fake_google::Google::fill_with_samples);
        let keys = Keys::new(Credentials::memory(), "Test");
        let mut ask = Ask {
            hosts: Hosts::local(google.port),
            client: Client { id: "id".into(), secret: "secret".into() },
            keys: keys.clone(),
            app: "Test",
            scope: "https://www.googleapis.com/auth/documents",
        };
        // Вместо браузера: идём по адресу и по перенаправлению назад в приложение.
        let browse = |url: String| {
            std::thread::spawn(move || {
                let get = |url: &str| agent().get(url).call().unwrap();
                let back = get(&url).headers()["location"].to_str().unwrap().to_owned();
                let favicon = back.split('?').next().unwrap().to_owned() + "favicon.ico";
                assert_eq!(get(&favicon).status(), 404);
                assert!(get(&back).body_mut().read_to_string().unwrap().contains("return to Test"));
            });
        };
        let stop = Arc::new(AtomicBool::new(false));
        assert_eq!(sign_in(&ask, &stop, browse), Some(Ok(())));
        assert_eq!(keys.read().as_deref(), Some("refresh"));
        google.lock(|g| g.withheld = Some("drive.metadata"));
        assert_eq!(sign_in(&ask, &stop, browse), Some(Err("Access to files wasn’t allowed.".into())));
        ask.client.secret = "wrong".into();
        assert!(matches!(sign_in(&ask, &stop, browse), Some(Err(_))));
        stop.store(true, Ordering::Relaxed);
        assert_eq!(sign_in(&ask, &stop, |_| {}), None);
    }

    #[test]
    fn the_browser_answer_is_checked_before_use() {
        let read = |line: &str| parse_return(line, "abc");
        let ok = read("GET /?state=abc&code=4%2F0x&scope=a%20b HTTP/1.1");
        assert_eq!(ok, Some(Ok("4/0x".into())));
        assert_eq!(read("GET /?state=evil&code=1 HTTP/1.1"), None);
        assert_eq!(read("GET /favicon.ico HTTP/1.1"), None);
        assert!(read("GET /?state=abc&error=access_denied HTTP/1.1").unwrap().is_err());
        assert!(!read("GET /?state=abc&error=%3Cscript%3E HTTP/1.1").unwrap().unwrap_err().contains('<'));
    }
}
