//! Вход в Google через браузер: код приходит на адрес этого компьютера (RFC 8252) и защищён PKCE.
//!
//! Просим доступ только к тем файлам, которые человек выбрал в окне Google или создал из приложения.
//! Остального Диска, даже названий файлов, приложение не видит. Окно выбора открывается той же
//! страницей входа: <https://developers.google.com/workspace/drive/picker/guides/desktop-mobile-picker>.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rune::credentials::Credentials;
use rune::rune_json::{self, Value};

use super::net::{ApiError, Hosts, agent, escape, finish, unescape};
use crate::tr;

/// Вместе с окном выбора Google не даёт просить ничего другого.
const SCOPE: &str = "https://www.googleapis.com/auth/drive.file";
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
        let v = rune_json::parse_owned(text).map_err(|_| tr!("This isn’t a Google client file.").to_owned())?;
        if v.get("web").is_some() {
            return Err(tr!("This client is for a website. Create one with the type “Desktop app”.").into());
        }
        let field = |key: &str| v.get("installed")?.get(key)?.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        match (field("client_id"), field("client_secret")) {
            (Some(id), Some(secret)) => Ok(Self { id, secret }),
            _ => Err(tr!("This isn’t a Google client file.").into()),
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
    /// Подключённый аккаунт, если он уже есть. Файлы из другого не подошли бы к документам на полке.
    pub account: String,
    pub pick: Option<Pick>,
}

/// Окно выбора файлов после входа.
pub(super) struct Pick {
    pub mime: &'static str,
    /// Показать только эти файлы. Пусто, если любые.
    pub files: Vec<String>,
}

/// Открывает страницу входа через `browse` и ждёт ответа. Отдаёт выбранные файлы.
/// `None`, если вход отменили из приложения.
pub(super) fn sign_in(ask: &Ask, stop: &Arc<AtomicBool>, browse: impl FnOnce(String)) -> Option<Result<Vec<String>, String>> {
    let (verifier, state) = match (secret(), secret()) {
        (Ok(v), Ok(s)) => (v, s),
        (Err(e), _) | (_, Err(e)) => return Some(Err(e)),
    };
    let listener = match TcpListener::bind(("127.0.0.1", 0)).and_then(|l| l.set_nonblocking(true).map(|()| l)) {
        Ok(l) => l,
        Err(e) => return Some(Err(tr!("Can’t wait for the browser: {}", e))),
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
            return Some(Err(tr!("The sign-in page wasn’t finished in time.").into()));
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
    Some(answer.and_then(|r| exchange(ask, &back, &verifier, &r.code).map(|()| r.files)))
}

fn secret() -> Result<String, String> {
    let mut bytes = [0_u8; 32];
    rune_rand::fill_os_random(&mut bytes).map_err(|e| e.to_string())?;
    Ok(rune_base64::URL_SAFE_NO_PAD.encode(bytes))
}

fn address(ask: &Ask, back: &str, verifier: &str, state: &str) -> String {
    let challenge = rune_base64::URL_SAFE_NO_PAD.encode(rune_sha::sha256(verifier.as_bytes()));
    let files = ask.pick.as_ref().map(|p| p.files.join(",")).unwrap_or_default();
    let mut query = vec![
        ("client_id", ask.client.id.as_str()),
        ("redirect_uri", back),
        ("response_type", "code"),
        ("scope", SCOPE),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("state", state),
        ("access_type", "offline"),
        ("prompt", "consent"),
    ];
    if !ask.account.is_empty() {
        query.push(("login_hint", &ask.account));
    }
    if let Some(p) = &ask.pick {
        query.extend([("trigger_onepick", "true"), ("allow_multiple", "true"), ("mimetypes", p.mime)]);
        if !files.is_empty() {
            query.push(("file_ids", &files));
        }
    }
    let query: Vec<String> = query.iter().map(|(k, v)| format!("{k}={}", escape(v))).collect();
    format!("{}?{}", ask.hosts.consent, query.join("&"))
}

/// Код для обмена на ключ и файлы, выбранные в окне Google.
#[derive(Debug, PartialEq, Eq)]
struct Returned {
    code: String,
    files: Vec<String>,
}

type Received = Result<Returned, String>;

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
        Some(Ok(_)) => ("200 OK", tr!("You’re connected"), tr!("You can close this page and return to {}.", app)),
        Some(Err(why)) => ("200 OK", tr!("Google wasn’t connected"), format!("{why} {}", tr!("Return to {} to try again.", app))),
        None => ("404 Not Found", tr!("Nothing here"), String::new()),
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
        let why = if e == "access_denied" { tr!("Access wasn’t allowed.").into() } else { tr!("Google answered “{}”.", e) };
        return Some(Err(why.chars().filter(|c| !"<>&".contains(*c)).collect()));
    }
    let files = get("picked_file_ids").unwrap_or_default();
    let files = files.split(',').filter(|f| !f.is_empty()).map(str::to_owned).collect();
    Some(Ok(Returned { code: get("code")?, files }))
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
        ApiError::Offline => tr!("Can’t reach Google.").to_owned(),
        _ => tr!("Google didn’t finish the sign-in.").to_owned(),
    })?;
    let text = |key: &str| answer.get(key).and_then(Value::as_str);
    // Человек мог снять галочку с доступом, а без него вход бесполезен.
    if text("scope").is_some_and(|s| !s.split(' ').any(|s| s == SCOPE)) {
        return Err(tr!("Access to files wasn’t allowed.").into());
    }
    if !ask.account.is_empty()
        && let Some(other) = text("access_token").and_then(|t| account(ask, t)).filter(|a| !a.eq_ignore_ascii_case(&ask.account))
    {
        return Err(tr!("You signed in as {}, but {} is connected to {}. To change the account, sign out of Google first.", other, ask.app, ask.account));
    }
    match text("refresh_token") {
        Some(refresh) => ask.keys.write(refresh).map_err(|e| tr!("Can’t save the sign-in to the Keychain: {}", e)),
        None => Err(text("error_description").unwrap_or(tr!("Google didn’t finish the sign-in.")).to_owned()),
    }
}

/// Чей это вход. `None`, если узнать не вышло: из-за этого вход не отменяем.
fn account(ask: &Ask, token: &str) -> Option<String> {
    let url = format!("{}/drive/v3/about?fields=user", ask.hosts.drive);
    let (status, answer) = finish(agent().get(url).header("Authorization", format!("Bearer {token}")).call()).ok()?;
    (status == 200).then(|| answer.get("user")?.get("emailAddress")?.as_str().map(str::to_owned))?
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
            account: String::new(),
            pick: Some(Pick { mime: "application/vnd.google-apps.document", files: Vec::new() }),
        };
        google.lock(|g| g.picks = vec!["brief".into(), "budget".into()]);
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
        assert_eq!(sign_in(&ask, &stop, browse), Some(Ok(vec!["brief".into()])), "таблиц в окне документов нет");
        assert_eq!(keys.read().as_deref(), Some("refresh"));
        ask.pick.as_mut().unwrap().files = vec!["other".into()];
        assert_eq!(sign_in(&ask, &stop, browse), Some(Ok(Vec::new())));
        ask.pick = None;
        assert_eq!(sign_in(&ask, &stop, browse), Some(Ok(Vec::new())), "вход без выбора файлов");
        keys.delete();
        ask.account = "sam@example.com".into();
        let other = sign_in(&ask, &stop, browse).unwrap().unwrap_err();
        assert!(other.contains("alex@example.com") && keys.read().is_none(), "чужой ключ не сохраняем: {other}");
        ask.account = "Alex@example.com".into();
        assert!(sign_in(&ask, &stop, browse).unwrap().is_ok());
        google.lock(|g| g.withheld = true);
        assert_eq!(sign_in(&ask, &stop, browse), Some(Err(tr!("Access to files wasn’t allowed.").into())));
        ask.client.secret = "wrong".into();
        assert!(matches!(sign_in(&ask, &stop, browse), Some(Err(_))));
        stop.store(true, Ordering::Relaxed);
        assert_eq!(sign_in(&ask, &stop, |_| {}), None);
    }

    #[test]
    fn the_browser_answer_is_checked_before_use() {
        let read = |line: &str| parse_return(line, "abc");
        let ok = read("GET /?state=abc&code=4%2F0x&scope=a%20b HTTP/1.1");
        assert_eq!(ok, Some(Ok(Returned { code: "4/0x".into(), files: Vec::new() })));
        let some = read("GET /?picked_file_ids=1a%2C2_b,&state=abc&code=1 HTTP/1.1").unwrap().unwrap();
        assert_eq!(some.files, ["1a", "2_b"]);
        assert_eq!(read("GET /?state=evil&code=1 HTTP/1.1"), None);
        assert_eq!(read("GET /favicon.ico HTTP/1.1"), None);
        assert!(read("GET /?state=abc&error=access_denied HTTP/1.1").unwrap().is_err());
        assert!(!read("GET /?state=abc&error=%3Cscript%3E HTTP/1.1").unwrap().unwrap_err().contains('<'));
    }
}
