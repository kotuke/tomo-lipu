//! Вход в Google через браузер. Как приходит ответ, описано в `browser`.
//!
//! Выбор файлов и каталог — два отдельных запроса. Совмещать их Google запрещает:
//! <https://developers.google.com/workspace/drive/picker/guides/desktop-mobile-picker>.

use rune::credentials::Credentials;
use rune::rune_json::{self, Value};

use super::net::{ApiError, Hosts, agent, escape, finish};
use crate::browser::{Loopback, Query, Stop};
use crate::tr;

/// Вместе с окном выбора Google не даёт просить ничего другого.
const SCOPE: &str = "https://www.googleapis.com/auth/drive.file";

const CATALOG: &str = concat!(
    "https://www.googleapis.com/auth/drive.metadata.readonly ",
    "https://www.googleapis.com/auth/documents ",
    "https://www.googleapis.com/auth/spreadsheets",
);

fn granted(scope: &str, catalog: bool) -> bool {
    let required = if catalog { CATALOG } else { SCOPE };
    required.split_whitespace().all(|need| scope.split_whitespace().any(|s| s == need))
}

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
    #[cfg(test)]
    pub(super) deny_delete: bool,
}

impl Keys {
    pub(crate) fn new(store: Credentials, app: &str) -> Self {
        Self {
            store,
            service: format!("{app} – Google"),
            #[cfg(test)]
            deny_delete: false,
        }
    }

    pub(super) fn read(&self) -> Option<String> {
        self.for_login(None)
    }

    // Список и системный ключ записываются не одной транзакцией. Если копия google.state
    // устарела, нельзя синхронизироваться с другим аккаунтом или подменять режим доступа.
    pub(super) fn for_login(&self, expected: Option<&str>) -> Option<String> {
        let found = self.store.read(&self.service).ok()??;
        if found.account() != "google" && expected.is_some_and(|label| !found.account().eq_ignore_ascii_case(label)) {
            return None;
        }
        String::from_utf8(found.secret().to_vec()).ok().filter(|s| !s.is_empty())
    }

    pub(super) fn save(&self, label: &str, refresh: &str) -> Result<(), String> {
        self.store.write(&self.service, label, refresh.as_bytes()).map_err(|e| tr!("Can’t save the sign-in to the Keychain: {}", e))
    }

    pub(super) fn write(&self, refresh: &str) -> Result<(), String> {
        self.save("google", refresh)
    }

    pub(super) fn absent(&self) -> bool {
        // Ошибка чтения не подтверждает отсутствие записи.
        matches!(self.store.read(&self.service), Ok(None))
    }

    /// Отсутствие записи тоже успех. В сообщении только имя службы, без ответа хранилища.
    pub(super) fn delete(&self) -> Result<(), String> {
        let failed = || tr!("Couldn’t remove the Google sign-in. Delete “{}” from your computer’s credential store.", self.service);
        #[cfg(test)]
        if self.deny_delete {
            return Err(failed());
        }
        self.store.delete(&self.service).map(|_| ()).map_err(|_| failed())
    }
}

/// Что показать на странице входа.
pub(super) struct Ask {
    pub hosts: Hosts,
    pub client: Client,
    pub catalog: bool,
    pub app: &'static str,
    /// Подключённый аккаунт, если он уже есть. Файлы из другого не подошли бы к документам на полке.
    pub account: String,
    pub pick: Option<Pick>,
}

/// Окно выбора файлов после входа.
pub(super) struct Pick {
    /// Типы файлов через запятую.
    pub mime: String,
    /// Показать только эти файлы. Пусто, если любые.
    pub files: Vec<String>,
}

/// Ключ меняет только окно, принявшее ответ. Отменённая попытка не перезапишет новый вход.
pub(crate) struct Grant {
    pub refresh: String,
    pub account: String,
    pub files: Vec<String>,
}

/// Открывает страницу входа через `browse` и ждёт ответа. Отдаёт выбранные файлы.
/// `None`, если вход отменили из приложения.
pub(super) fn sign_in(ask: &Ask, stop: &Stop, browse: impl FnOnce(String)) -> Option<Result<Grant, String>> {
    let door = match Loopback::open() {
        Ok(d) => d,
        Err(e) => return Some(Err(e)),
    };
    let back = format!("http://127.0.0.1:{}", door.port);
    browse(address(ask, &back, &door));
    let answer = door.wait(stop, ask.app, "Google")?;
    Some(answer.and_then(|q| {
        let mut grant = exchange(ask, &back, &door.verifier, &q.get("code").unwrap_or_default())?;
        if ask.pick.is_some() && !ask.catalog {
            grant.files = picked(&q);
        }
        Ok(grant)
    }))
}

/// Файлы, выбранные в окне Google.
fn picked(q: &Query) -> Vec<String> {
    q.get("picked_file_ids").unwrap_or_default().split(',').filter(|f| !f.is_empty()).map(str::to_owned).collect()
}

fn address(ask: &Ask, back: &str, door: &Loopback) -> String {
    let challenge = door.challenge();
    let files = ask.pick.as_ref().map(|p| p.files.join(",")).unwrap_or_default();
    let mut query = vec![
        ("client_id", ask.client.id.as_str()),
        ("redirect_uri", back),
        ("response_type", "code"),
        ("scope", if ask.catalog { CATALOG } else { SCOPE }),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("state", &door.state),
        ("access_type", "offline"),
        ("prompt", "consent"),
    ];
    if !ask.account.is_empty() {
        query.push(("login_hint", &ask.account));
    }
    if let Some(p) = ask.pick.as_ref().filter(|_| !ask.catalog) {
        query.extend([("trigger_onepick", "true"), ("allow_multiple", "true"), ("mimetypes", &p.mime)]);
        if !files.is_empty() {
            query.push(("file_ids", &files));
        }
    }
    let query: Vec<String> = query.iter().map(|(k, v)| format!("{k}={}", escape(v))).collect();
    format!("{}?{}", ask.hosts.consent, query.join("&"))
}

fn exchange(ask: &Ask, back: &str, verifier: &str, code: &str) -> Result<Grant, String> {
    let form = [
        ("client_id", ask.client.id.as_str()),
        ("client_secret", ask.client.secret.as_str()),
        ("code", code),
        ("code_verifier", verifier),
        ("grant_type", "authorization_code"),
        ("redirect_uri", back),
    ];
    let (status, answer) = finish(agent().post(&ask.hosts.token).send_form(form)).map_err(|e| match e {
        ApiError::Offline => tr!("Can’t reach Google.").to_owned(),
        _ => tr!("Google didn’t finish the sign-in.").to_owned(),
    })?;
    let text = |key: &str| answer.get(key).and_then(Value::as_str);
    let failed = || tr!("Google didn’t finish the sign-in.").to_owned();
    if status != 200 {
        return Err(failed());
    }
    if !granted(text("scope").unwrap_or_default(), ask.catalog) {
        return Err(if ask.catalog {
            tr!("Allow all three permissions to connect the catalog, or choose individual files instead.").into()
        } else {
            tr!("Access to files wasn’t allowed.").into()
        });
    }
    let other = text("access_token").and_then(|t| account(ask, t)).filter(|a| !a.is_empty()).ok_or_else(failed)?;
    if !ask.account.is_empty() && !other.eq_ignore_ascii_case(&ask.account) {
        return Err(tr!("You signed in as {}, but {} is connected to {}. To change the account, sign out of Google first.", other, ask.app, ask.account));
    }
    let refresh = text("refresh_token").filter(|s| !s.is_empty()).ok_or_else(failed)?;
    Ok(Grant { refresh: refresh.into(), account: other, files: Vec::new() })
}

/// Подсказка login_hint не гарантирует выбор прежнего аккаунта.
fn account(ask: &Ask, token: &str) -> Option<String> {
    let url = super::drive::about_url(&ask.hosts.drive);
    let (status, answer) = finish(agent().get(url).header("Authorization", format!("Bearer {token}")).call()).ok()?;
    (status == 200).then(|| answer.get("user")?.get("emailAddress")?.as_str().map(str::to_owned))?
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    #[test]
    fn a_stale_cache_cannot_select_another_mode_or_account() {
        let keys = Keys::new(Credentials::memory(), "Test");
        keys.write("legacy").unwrap();
        assert!(keys.for_login(Some("picker:alex@example.com")).is_some());
        keys.save("catalog:alex@example.com", "new").unwrap();
        assert!(keys.for_login(Some("picker:alex@example.com")).is_none());
        assert!(keys.for_login(Some("catalog:sam@example.com")).is_none());
        assert!(keys.for_login(Some("catalog:Alex@example.com")).is_some());
    }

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
            catalog: false,
            app: "Test",
            account: String::new(),
            pick: Some(Pick { mime: "application/vnd.google-apps.document".into(), files: Vec::new() }),
        };
        google.lock(|g| g.picks = vec!["brief".into(), "budget".into()]);
        // Вместо браузера: идём по адресу и по перенаправлению назад в приложение.
        let stop = Arc::new(AtomicBool::new(false));
        let sign_in = |ask: &Ask| {
            let mut page = None;
            let answer = super::sign_in(ask, &stop, |url| {
                page = Some(std::thread::spawn(move || {
                    let get = |url: &str| agent().get(url).call().unwrap();
                    let back = get(&url).headers()["location"].to_str().unwrap().to_owned();
                    let favicon = back.split('?').next().unwrap().to_owned() + "favicon.ico";
                    assert_eq!(get(&favicon).status(), 404);
                    get(&back).body_mut().read_to_string().unwrap()
                }));
            });
            // При неполном согласии или смене аккаунта код тоже приходит. Страница
            // браузера не должна объявлять подключение успешным ни в одном случае.
            let html = page.unwrap().join().unwrap();
            assert!(html.contains("Response received") && html.contains("Return to Test to check the connection."));
            assert!(!html.contains("You’re connected"));
            answer.map(|result| result.and_then(|grant| {
                keys.write(&grant.refresh)?;
                Ok(grant.files)
            }))
        };
        assert_eq!(sign_in(&ask), Some(Ok(vec!["brief".into()])), "таблиц в окне документов нет");
        assert_eq!(keys.read().as_deref(), Some("refresh"));
        ask.pick.as_mut().unwrap().files = vec!["other".into()];
        assert_eq!(sign_in(&ask), Some(Ok(Vec::new())));
        ask.pick = None;
        assert_eq!(sign_in(&ask), Some(Ok(Vec::new())), "вход без выбора файлов");
        keys.delete().unwrap();
        ask.account = "sam@example.com".into();
        let other = sign_in(&ask).unwrap().unwrap_err();
        assert!(other.contains("alex@example.com") && keys.read().is_none(), "чужой ключ не сохраняем: {other}");
        ask.account = "Alex@example.com".into();
        assert!(sign_in(&ask).unwrap().is_ok());
        google.lock(|g| g.withheld = true);
        assert_eq!(sign_in(&ask), Some(Err(tr!("Access to files wasn’t allowed.").into())));
        ask.catalog = true;
        keys.write("previous").unwrap();
        assert!(sign_in(&ask).unwrap().is_err());
        assert_eq!(keys.read().as_deref(), Some("previous"));
        google.lock(|g| g.withheld = false);
        assert_eq!(sign_in(&ask), Some(Ok(Vec::new())));
        assert_eq!(keys.read().as_deref(), Some("refresh"));
        for permission in CATALOG.split_whitespace() {
            assert!(!granted(&CATALOG.replace(permission, ""), true));
        }
        assert!(!granted("", true));
        assert!(!granted(SCOPE, true));
        assert!(!granted(CATALOG, false));
        ask.client.secret = "wrong".into();
        assert!(matches!(sign_in(&ask), Some(Err(_))));
        stop.store(true, Ordering::Relaxed);
        assert!(super::sign_in(&ask, &stop, |_| {}).is_none());
    }
}
