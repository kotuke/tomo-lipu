//! Запросы к Google: адреса, ошибки и обновление ключа доступа.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use rune::rune_json::{self, Value};
use ureq::http::{Method, Request};

use super::auth::{Client, Keys};
use crate::tr;

/// Больше такого ответа таблица или документ не дают, а память бережём.
const LARGEST: u64 = 64 << 20;

/// Почему запрос не удался.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApiError {
    /// Нет сети или сервер не ответил: правки ждут, запрос повторится.
    Offline,
    /// Слишком часто спрашиваем или у Google сбой. Тоже повторится.
    Busy,
    /// Вход больше не действует.
    SignIn,
    /// Файл удалён, или этот аккаунт его не видит.
    Missing,
    /// Диск не подтвердил право на скачивание и копирование.
    CopyRestricted,
    /// Смотреть можно, менять нельзя.
    Denied(String),
    /// Google не принял сам запрос: повторять его без изменений бесполезно.
    Refused(String),
}

/// Адреса Google. Подменяются только для проверок и только на этот же компьютер.
#[derive(Clone, Debug)]
pub struct Hosts {
    pub sheets: String,
    pub docs: String,
    pub drive: String,
    pub consent: String,
    pub token: String,
    pub revoke: String,
}

impl Hosts {
    pub fn google() -> Self {
        Self {
            sheets: "https://sheets.googleapis.com".into(),
            docs: "https://docs.googleapis.com".into(),
            drive: "https://www.googleapis.com".into(),
            consent: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token: "https://oauth2.googleapis.com/token".into(),
            revoke: "https://oauth2.googleapis.com/revoke".into(),
        }
    }

    /// Поддельный Google на порту этого компьютера. Другой адрес увёл бы ключ доступа чужим.
    pub fn local(port: u16) -> Self {
        let root = format!("http://127.0.0.1:{port}");
        Self {
            sheets: root.clone(),
            docs: root.clone(),
            drive: root.clone(),
            consent: format!("{root}/consent"),
            token: format!("{root}/token"),
            revoke: format!("{root}/revoke"),
        }
    }
}

pub(super) fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(60)))
        .max_redirects(0)
        .user_agent("shelf")
        .build()
        .new_agent()
}

enum Access {
    Refresh,
    Valid { token: String, until: Instant },
    /// Даже если хранилище отказало в удалении, не используем ключ до нового входа.
    /// После invalid_grant здесь же ждёт отправки результат удаления.
    Ended(Option<Result<(), String>>),
}

/// Доступ к API от имени пользователя. Живёт в фоновом потоке.
pub struct Api {
    pub hosts: Hosts,
    agent: ureq::Agent,
    keys: Keys,
    pub(super) cleanup_root: Option<std::path::PathBuf>,
    login: String,
    client: Option<Client>,
    access: RefCell<Access>,
}

impl Api {
    pub(crate) fn new(hosts: Hosts, keys: Keys) -> Self {
        Self { hosts, agent: agent(), keys, cleanup_root: None, login: String::new(), client: None, access: RefCell::new(Access::Refresh) }
    }

    /// Доступ к поддельному Google на этом компьютере, для тестов.
    #[doc(hidden)]
    pub fn local(port: u16) -> Self {
        let keys = Keys::new(rune::credentials::Credentials::memory(), "Test");
        keys.write("refresh").expect("хранилище в памяти доступно");
        let mut api = Self::new(Hosts::local(port), keys);
        api.client(Client { id: "id".into(), secret: "secret".into() });
        api
    }

    pub(super) fn client(&mut self, client: Client) {
        self.client = Some(client);
    }

    /// После входа прежний ключ доступа мог принадлежать другому аккаунту.
    pub(super) fn select(&mut self, catalog: bool, account: &str) {
        let login = format!("{}:{account}", if catalog { "catalog" } else { "picker" });
        if self.login != login {
            self.forget_access();
            self.login = login;
        }
    }

    pub(super) fn accept(&mut self, catalog: bool, grant: &super::auth::Grant) -> Result<(), String> {
        let previous = self.login.clone();
        self.select(catalog, &grant.account);
        if let Err(e) = self.keys.save(&self.login, &grant.refresh) {
            self.login = previous;
            return Err(e);
        }
        *self.access.get_mut() = Access::Refresh;
        Ok(())
    }

    fn forget_access(&self) {
        if matches!(*self.access.borrow(), Access::Valid { .. }) {
            self.access.replace(Access::Refresh);
        }
    }

    pub(super) fn take_access_ended(&mut self) -> Option<Result<(), String>> {
        match self.access.get_mut() {
            Access::Ended(result) => result.take(),
            _ => None,
        }
    }

    pub(super) fn sign_out(&self) -> Option<String> {
        self.access.replace(Access::Ended(None));
        let refresh = self.keys.read();
        // Хранилище может разрешить удаление даже без чтения. И наоборот: при отказе
        // в удалении всё равно отзываем прочитанный ключ, не передавая его в URL.
        let removed = self.keys.delete();
        let revoked = refresh.is_some_and(|token| {
            self.agent.post(&self.hosts.revoke)
                .config().timeout_global(Some(Duration::from_secs(10))).build()
                .send_form([("token", token.as_str())])
                .is_ok_and(|answer| answer.status() == 200)
        });
        if removed.is_ok() && revoked {
            return None;
        }
        let local = removed.err().unwrap_or_else(|| tr!("This app no longer has a saved Google sign-in on this computer.").into());
        let remote = if revoked {
            tr!("Google confirmed that access was revoked.")
        } else {
            tr!("Google didn’t confirm that access was revoked. Open myaccount.google.com/connections, select this app and remove its access.")
        };
        Some(format!("{local} {remote}"))
    }

    fn access(&self) -> Result<String, ApiError> {
        match &*self.access.borrow() {
            Access::Ended(_) => return Err(ApiError::SignIn),
            Access::Valid { token, until } if *until > Instant::now() => return Ok(token.clone()),
            _ => {}
        }
        let client = self.client.as_ref().ok_or(ApiError::SignIn)?;
        let refresh = self.keys.for_login(Some(&self.login)).ok_or(ApiError::SignIn)?;
        let form = [
            ("client_id", client.id.as_str()),
            ("client_secret", client.secret.as_str()),
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh.as_str()),
        ];
        let (status, answer) = finish(self.agent.post(&self.hosts.token).send_form(form))?;
        let token = match (status, answer.get("access_token").and_then(Value::as_str)) {
            (200, Some(t)) => t.to_owned(),
            // Только код ошибки обновления, не текст пояснения и не отказ самого Drive.
            (400 | 401, _) if answer.get("error").and_then(Value::as_str) == Some("invalid_grant") => {
                // Не оставляем на диске действующее подключение без ключа и без причины
                // его исчезновения. Ответ окну может потеряться при аварии процесса.
                let marked = self.cleanup_root.as_deref().map(crate::privacy::mark_revoked).transpose();
                let result = match marked {
                    Ok(_) => self.keys.delete(),
                    Err(_) => Err(tr!("Couldn’t record the end of Google access. Check the library folder and retry cleanup.").into()),
                };
                self.access.replace(Access::Ended(Some(result)));
                return Err(ApiError::SignIn);
            }
            (400 | 401, _) => return Err(ApiError::SignIn),
            _ => return Err(ApiError::Busy),
        };
        let lasts = answer.get("expires_in").and_then(Value::as_u64).unwrap_or(3600);
        let until = Instant::now() + Duration::from_secs(lasts.saturating_sub(120));
        self.access.replace(Access::Valid { token: token.clone(), until });
        Ok(token)
    }

    /// Тип файла на Диске: по нему окно с документами разных видов узнаёт, чем файл открыть.
    pub fn mime(&self, file: &str) -> Result<String, ApiError> {
        let url = format!("{}/drive/v3/files/{}?fields=mimeType&supportsAllDrives=true", self.hosts.drive, escape(file));
        Ok(self.get(&url)?.get("mimeType").and_then(Value::as_str).unwrap_or_default().to_owned())
    }

    pub fn get(&self, url: &str) -> Result<Value, ApiError> {
        self.call(Method::GET, url, None)
    }

    pub fn post(&self, url: &str, body: &Value) -> Result<Value, ApiError> {
        self.call(Method::POST, url, Some(body))
    }

    pub fn patch(&self, url: &str, body: &Value) -> Result<Value, ApiError> {
        self.call(Method::PATCH, url, Some(body))
    }

    fn call(&self, method: Method, url: &str, body: Option<&Value>) -> Result<Value, ApiError> {
        let mut again = true;
        loop {
            let token = self.access()?;
            let request = Request::builder()
                .method(method.clone())
                .uri(url)
                .header("Authorization", format!("Bearer {token}"))
                .header("Content-Type", "application/json")
                .body(body.map(Value::to_string).unwrap_or_default())
                .map_err(|e| ApiError::Refused(e.to_string()))?;
            let answer = if body.is_some() {
                self.agent.run(request)
            } else {
                self.agent.run(request.map(|_| ()))
            };
            let (status, answer) = finish(answer)?;
            // Ключ мог закончиться раньше срока: один раз берём новый.
            if status == 401 && std::mem::take(&mut again) {
                self.forget_access();
                continue;
            }
            return check(status, answer);
        }
    }
}

type Answer = Result<ureq::http::Response<ureq::Body>, ureq::Error>;

pub(super) fn finish(answer: Answer) -> Result<(u16, Value), ApiError> {
    let mut answer = answer.map_err(|_| ApiError::Offline)?;
    let status = answer.status().as_u16();
    let text = answer.body_mut().with_config().limit(LARGEST).read_to_string().map_err(|_| ApiError::Offline)?;
    Ok((status, rune_json::parse_owned(&text).unwrap_or(Value::Null)))
}

fn check(status: u16, answer: Value) -> Result<Value, ApiError> {
    if (200..300).contains(&status) {
        return Ok(answer);
    }
    let error = answer.get("error");
    let text = |key: &str| error.and_then(|e| e.get(key)?.as_str()).unwrap_or_default().to_owned();
    let said = text("message");
    Err(match status {
        401 => ApiError::SignIn,
        404 => ApiError::Missing,
        429 | 500..=599 => ApiError::Busy,
        // Квоту Drive сообщает через 403, а не 429.
        403 if said.to_lowercase().contains("rate limit") || said.to_lowercase().contains("quota") => ApiError::Busy,
        403 => ApiError::Denied(said),
        _ if said.is_empty() => ApiError::Refused(tr!("Error {}", status)),
        _ => ApiError::Refused(said),
    })
}

/// Кусок адреса или параметр запроса.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            out += &format!("%{b:02X}");
        }
    }
    out
}

pub(crate) fn unescape(s: &str) -> String {
    let mut out = Vec::with_capacity(s.len());
    let mut bytes = s.bytes();
    while let Some(b) = bytes.next() {
        let hex = |b: Option<u8>| char::from(b?).to_digit(16);
        match b {
            b'+' => out.push(b' '),
            b'%' => match (hex(bytes.next()), hex(bytes.next())) {
                (Some(a), Some(b)) => out.push((a * 16 + b) as u8),
                _ => out.push(b'%'),
            },
            b => out.push(b),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::google::auth::Grant;
    use rune::rune_json::json;

    #[test]
    fn an_expired_key_is_renewed_once() {
        let google = fake_google::start(0);
        google.lock(fake_google::Google::fill_with_samples);
        let api = Api::local(google.port);
        let url = format!("{}/v4/spreadsheets/budget", api.hosts.sheets);
        assert!(api.get(&url).is_ok());
        google.lock(fake_google::Google::expire_access);
        assert!(api.get(&url).is_ok());
        google.lock(|g| g.fail = Some((503, "later".into())));
        assert_eq!(api.get(&url), Err(ApiError::Busy));
        assert_eq!(api.sign_out(), None);
        assert_eq!(api.get(&url), Err(ApiError::SignIn));
        assert_eq!(google.lock(|g| g.calls["revoke"]), 1);
        assert_eq!(Api::local(1).get("http://127.0.0.1:1/x"), Err(ApiError::Offline));
    }

    #[test]
    fn sign_out_removes_even_an_unreadable_key() {
        let google = fake_google::start(0);
        let store = rune::credentials::Credentials::memory();
        let keys = Keys::new(store.clone(), "Test");
        store.write("Test – Google", "google", &[0xff]).unwrap();
        let api = Api::new(Hosts::local(google.port), keys);
        let warning = api.sign_out().unwrap();
        assert!(store.read("Test – Google").unwrap().is_none());
        assert!(warning.contains("This app no longer") && warning.contains("myaccount.google.com/connections"));
        assert_eq!(api.sign_out(), Some(warning), "ключа уже нет, но отзыв всё ещё не подтверждён");
        assert!(!google.lock(|g| g.calls.contains_key("revoke")));
    }

    #[test]
    fn local_removal_and_revocation_can_fail_independently() {
        let google = fake_google::start(0);
        for removed in [true, false] {
            for revoked in [true, false] {
                let mut api = Api::local(google.port);
                api.keys.deny_delete = !removed;
                if !revoked {
                    api.keys.write("not-valid").unwrap();
                }
                let warning = api.sign_out();
                assert_eq!(api.keys.read().is_none(), removed);
                assert_eq!(api.access(), Err(ApiError::SignIn));
                assert_eq!(api.take_access_ended(), None, "у выхода своё событие");
                assert_eq!(warning.is_none(), removed && revoked);
                if let Some(warning) = warning {
                    assert_eq!(warning.contains("Test – Google"), !removed);
                    assert_eq!(warning.contains("Google confirmed"), revoked);
                    assert_eq!(warning.contains("myaccount.google.com/connections"), !revoked);
                    assert!(!warning.contains("not-valid") && !warning.contains("refresh") && !warning.contains("invalid_token"));
                }
            }
        }
        assert_eq!(google.lock(|g| g.calls["revoke"]), 4);
        let api = Api::local(1);
        assert!(api.sign_out().unwrap().contains("myaccount.google.com/connections"));
        assert!(api.keys.read().is_none());
    }

    #[test]
    fn recording_revocation_precedes_credential_removal_even_if_the_disk_fails() {
        let google = fake_google::start(0);
        google.lock(fake_google::Google::revoke_grant);
        let dir = crate::library::tests::Temp::new("mark-before-delete");
        let marker = dir.0.join(".google-revoked");
        std::fs::create_dir_all(&marker).unwrap();
        for (blocked, deny_delete) in [(true, false), (false, true), (false, false)] {
            let mut api = Api::local(google.port);
            api.cleanup_root = Some(dir.0.clone());
            api.keys.deny_delete = deny_delete;
            assert_eq!(api.access(), Err(ApiError::SignIn));
            assert_eq!(api.take_access_ended().unwrap().is_err(), blocked || deny_delete);
            assert_eq!(api.keys.read().is_some(), blocked || deny_delete);
            if blocked {
                std::fs::remove_dir(&marker).unwrap();
            } else {
                assert!(std::fs::read(&marker).unwrap().is_empty());
            }
        }
    }

    #[test]
    fn only_invalid_grant_during_refresh_ends_access() {
        let google = fake_google::start(0);
        let mut api = Api::local(google.port);
        api.client(Client { id: "wrong".into(), secret: "wrong".into() });
        assert_eq!(api.access(), Err(ApiError::SignIn));
        assert!(api.keys.read().is_some() && api.take_access_ended().is_none());
        api.client(Client { id: "id".into(), secret: "secret".into() });
        google.lock(|g| g.fail = Some((400, "invalid_grant".into())));
        assert_eq!(api.mime("test"), Err(ApiError::Refused("invalid_grant".into())));
        assert!(api.keys.read().is_some() && api.take_access_ended().is_none());
        let mut offline = Api::local(1);
        assert_eq!(offline.access(), Err(ApiError::Offline));
        assert!(offline.keys.read().is_some() && offline.take_access_ended().is_none());

        // Ключ доступа истёк в процессе работы. Ключ обновления Google тоже отклонил.
        api.keys.write("not-valid").unwrap();
        google.lock(fake_google::Google::expire_access);
        assert_eq!(api.mime("test"), Err(ApiError::SignIn));
        assert!(api.keys.read().is_none());
        assert_eq!(api.take_access_ended(), Some(Ok(())));
        assert_eq!(api.take_access_ended(), None);
        assert!(!google.lock(|g| g.calls.contains_key("revoke")));
    }

    #[test]
    fn a_key_that_cannot_be_deleted_stays_disabled_until_a_new_sign_in() {
        let google = fake_google::start(0);
        let mut api = Api::local(google.port);
        api.keys.deny_delete = true;
        api.keys.write("not-valid").unwrap();
        assert_eq!(api.access(), Err(ApiError::SignIn));
        let warning = api.take_access_ended().unwrap().unwrap_err();
        assert!(warning.contains("Test – Google") && !warning.contains("not-valid"));
        assert!(api.keys.read().is_some());
        api.select(true, "alex@example.com");
        assert_eq!(api.access(), Err(ApiError::SignIn));
        assert_eq!(api.take_access_ended(), None);
        let grant = Grant { account: "alex@example.com".into(), refresh: "refresh".into(), files: vec![] };
        api.accept(true, &grant).unwrap();
        assert!(api.access().is_ok());
    }

    #[test]
    fn errors_say_what_to_do_next() {
        let said = |m: &str| json!({ "error": { "message": m } });
        assert_eq!(check(200, json!({ "a": 1 })).unwrap().get("a").and_then(Value::as_i64), Some(1));
        assert_eq!(check(404, Value::Null), Err(ApiError::Missing));
        assert_eq!(check(503, Value::Null), Err(ApiError::Busy));
        assert_eq!(check(403, said("User Rate Limit Exceeded")), Err(ApiError::Busy));
        assert_eq!(check(403, said("No permission")), Err(ApiError::Denied("No permission".into())));
        assert_eq!(check(400, said("Bad range")), Err(ApiError::Refused("Bad range".into())));
    }

    #[test]
    fn addresses_survive_escaping() {
        let s = "http://127.0.0.1:80/?q=один+два&x=%";
        assert_eq!(unescape(&escape(s)), s);
        assert_eq!(unescape("a+b%2Cc%zz"), "a b,c%");
    }
}
