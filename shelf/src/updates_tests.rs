use std::io::{Read, Write};
use std::net::TcpListener;

use super::*;
use crate::library::tests::Temp;

/// Отдаёт одно и то же на любой запрос.
fn serve(body: Vec<u8>) -> String {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let site = format!("http://{}", server.local_addr().unwrap());
    thread::spawn(move || {
        for c in server.incoming() {
            let mut c = c.unwrap();
            let _ = c.read(&mut [0; 4096]);
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = c.write_all(head.as_bytes()).and_then(|()| c.write_all(&body));
        }
    });
    site
}

fn app(at: &Path, version: &str) {
    fs::create_dir_all(at.join("Contents")).unwrap();
    let plist = format!("<plist version=\"1.0\"><dict><key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>");
    fs::write(at.join("Contents/Info.plist"), plist).unwrap();
}

fn updates(dir: &Temp, site: String) -> Updates {
    let path = dir.0.join("Leko.app");
    app(&path, "0.1.4");
    Updates::with_source(Some(Source { name: "Leko", app: path, dir: dir.0.join("update"), site, feed: None }), dir.0.join("home"))
}

#[test]
fn versions_compare_as_numbers_and_nothing_else_passes_for_one() {
    let v = |t| Version::parse(t);
    assert!(v("0.1.10") > v("0.1.9"));
    assert!(v("1.0.0") > v("0.9.99"));
    assert_eq!(v("0.1.12\n").unwrap().to_string(), "0.1.12");
    for bad in ["", "0.1", "0.1.2.3", "0.1.x", "0..1", "+0.1.2", "0.1.2/../..", "0.1.99999999999"] {
        assert_eq!(v(bad), None, "{bad}");
    }
}

#[test]
fn an_unsigned_update_is_refused() {
    let dir = Temp::new("update-unsigned");
    app(&dir.0.join("made/Leko.app"), "0.1.5");
    let zip = dir.0.join("made.zip");
    run(Command::new("/usr/bin/ditto").args(["-c", "-k", "--keepParent"]).arg(dir.0.join("made/Leko.app")).arg(&zip)).unwrap();
    let u = updates(&dir, serve(fs::read(zip).unwrap()));
    let s = u.source.unwrap();
    let version = Version([0, 1, 5]);
    let why = s.download(&agent(&s.site), &Release { version, url: s.site.clone(), proof: None }, None).unwrap_err();
    assert!(why.contains("isn’t signed"), "{why}");
}

#[test]
fn a_copy_built_here_does_not_ask_the_network() {
    let dir = Temp::new("update-local");
    let u = updates(&dir, "http://127.0.0.1:1".into());
    assert_eq!(u.source.unwrap().fetch(None, &|_| panic!("ничего не скачивается")), Err(State::Local));
}

#[test]
fn a_ready_update_takes_the_place_of_the_app_on_quit() {
    let dir = Temp::new("update-swap");
    let mut u = updates(&dir, String::new());
    let new = dir.0.join("update/new/Leko.app");
    app(&new, "0.1.5");
    u.state = State::Ready(Version([0, 1, 5]), new, None);
    u.farewell();
    assert_eq!(u.state, State::Installed);
    assert_eq!(version_of(&dir.0.join("Leko.app")), Ok(Version([0, 1, 5])));
    assert_eq!(version_of(&dir.0.join("update/old.app")), Ok(Version([0, 1, 4])));
}

#[test]
fn the_old_version_stays_when_the_new_one_cannot_be_installed() {
    let dir = Temp::new("update-rollback");
    let mut u = updates(&dir, String::new());
    fs::create_dir_all(dir.0.join("update")).unwrap();
    u.state = State::Ready(Version([0, 1, 5]), dir.0.join("update/new/Leko.app"), None);
    assert!(!u.restart());
    assert!(matches!(&u.state, State::Failed(why) if why.starts_with("Can’t replace Leko")));
    assert_eq!(version_of(&dir.0.join("Leko.app")), Ok(Version([0, 1, 4])));
}

#[test]
fn turned_off_updates_stay_off_after_a_restart() {
    let dir = Temp::new("update-off");
    let mut u = updates(&dir, String::new());
    assert!(u.automatic);
    u.set_automatic(false).unwrap();
    let mut u = updates(&dir, String::new());
    assert!(!u.automatic);
    assert!(!u.step(1e9, None));
    assert_eq!(u.state, State::Idle);
    u.set_automatic(true).unwrap();
    assert!(updates(&dir, String::new()).automatic);
}

#[test]
fn a_failed_check_is_repeated_later() {
    let dir = Temp::new("update-retry");
    let mut u = updates(&dir, String::new());
    assert!(!u.step(FIRST - 1.0, None), "первые секунды заняты запуском");
    u.due = f64::INFINITY;
    u.events.0.send(State::Failed("no".into())).unwrap();
    assert!(u.step(100.0, None));
    assert_eq!(u.due, 100.0 + RETRY);
}

/// Выпуск на своём сервере: описание с подписью и ключ к ней.
fn feed(manifest: &str) -> (Feed, Value) {
    use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
    let pair = Ed25519KeyPair::generate().unwrap();
    let b64 = |b: &[u8]| rune_base64::STANDARD.encode(b);
    let key = b64(pair.public_key().as_ref()).leak();
    let feed = Feed {
        site: "https://example.com/a/release",
        key,
        bundle: "com.example.app",
        version: "0.1.4",
        uninstaller: "",
        page: "https://example.com",
    };
    (feed, rune_json::json!({ "manifest": manifest, "signature": b64(pair.sign(manifest.as_bytes()).as_ref()) }))
}

fn manifest(app: &str, file: &str, body: &[u8]) -> String {
    let sum: String = digest::digest(&digest::SHA256, body).as_ref().iter().map(|b| format!("{b:02x}")).collect();
    let part = rune_json::json!({ "file": file, "size": body.len() as i64, "sha256": sum });
    rune_json::json!({ "app": app, "version": "0.1.5", "macos": part.clone(), "windows": part }).to_string()
}

#[test]
fn only_a_signed_list_of_versions_is_believed() {
    let (f, answer) = feed(&manifest("com.example.app", "App-0.1.5.zip", b"abc"));
    let r = f.read(&answer, "http://127.0.0.1:1/a").unwrap().unwrap();
    assert_eq!((r.version, r.url.as_str()), (Version([0, 1, 5]), "http://127.0.0.1:1/a/App-0.1.5.zip"));
    assert_eq!(r.proof.unwrap().0, 3);

    let refused = |f: &Feed, v: &Value| f.read(v, "").err().unwrap();
    let text = |key: &str| answer.get(key).unwrap().as_str().unwrap().to_owned();
    let altered = rune_json::json!({ "manifest": text("manifest").replace("0.1.5", "0.1.6"), "signature": text("signature") });
    assert!(refused(&f, &altered).contains("isn’t signed"));
    assert!(refused(&f, &rune_json::json!({ "manifest": text("manifest") })).contains("isn’t signed"));
    let (other, _) = feed("{}");
    assert!(refused(&other, &answer).contains("isn’t signed"), "подпись другим ключом");
    for (app, file) in [("com.example.other", "a.zip"), ("com.example.app", "../a.zip"), ("com.example.app", "")] {
        let (f, answer) = feed(&manifest(app, file, b"abc"));
        assert!(refused(&f, &answer).contains("makes no sense"), "{app} {file}");
    }
    // Для этой системы ничего не выпустили: это не ошибка.
    let (f, answer) = feed(r#"{"app":"com.example.app","version":"0.1.5"}"#);
    assert!(f.read(&answer, "").unwrap().is_none());
    assert_eq!((path_of(f.site), path_of("https://example.com")), ("/a/release", ""));
}

#[test]
fn a_file_that_differs_from_the_list_is_refused() {
    let dir = Temp::new("update-damaged");
    let s = updates(&dir, serve(b"abd".to_vec())).source.unwrap();
    for (size, body) in [(3, b"abc"), (2, b"abd"), (4, b"abd")] {
        let proof = Some((size, digest::digest(&digest::SHA256, body).as_ref().to_vec()));
        let why = s.download(&agent(&s.site), &Release { version: Version([0, 1, 5]), url: s.site.clone(), proof }, None).unwrap_err();
        assert!(why.contains("damaged"), "{why}");
    }
}

#[test]
fn an_installer_that_failed_is_told_about_once() {
    let dir = Temp::new("update-tried");
    fs::create_dir_all(&dir.0).unwrap();
    let (f, _) = feed("{}");
    let start = |version| Updates::from_feed("App", dir.0.clone(), Feed { version, ..f });
    fs::write(dir.0.join(TRIED_FILE), "0.1.5").unwrap();
    assert!(!start("0.1.5").shown, "установилась");
    fs::write(dir.0.join(TRIED_FILE), "0.1.5").unwrap();
    let u = start("0.1.4");
    assert!(u.shown && matches!(&u.state, State::Failed(why) if why.contains("0.1.5") && why.contains("example.com")));
    assert!(!start("0.1.4").shown);
}

#[test]
fn installer_changed_while_waiting_for_exit() {
    let dir = Temp::new("update-cache");
    fs::create_dir_all(&dir.0).unwrap();
    let file = dir.0.join("setup.exe");
    fs::write(&file, b"good").unwrap();
    let proof = (4, digest::digest(&digest::SHA256, b"good").as_ref().to_vec());
    check_installer(&file, Some(&proof)).unwrap();
    fs::write(&file, b"fake").unwrap();
    assert!(check_installer(&file, Some(&proof)).is_err());
    assert!(check_installer(&file, None).is_err());
}

/// Отвечает `head` и запоминает запросы.
fn listen(head: String) -> (String, Receiver<String>) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let site = format!("http://{}", server.local_addr().unwrap());
    let (to, asked) = channel();
    thread::spawn(move || {
        for c in server.incoming() {
            let mut c = c.unwrap();
            let mut got = [0; 4096];
            let n = c.read(&mut got).unwrap();
            let _ = to.send(String::from_utf8_lossy(&got[..n]).to_lowercase());
            let _ = c.write_all(head.as_bytes());
        }
    });
    (site, asked)
}

#[test]
fn only_the_server_with_updates_sees_the_account() {
    let dir = Temp::new("update-account");
    let (store, at_store) = listen("HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabd".into());
    let (site, at_site) = listen(format!("HTTP/1.1 302 Found\r\nLocation: {store}/file\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"));
    let s = updates(&dir, site.clone()).source.unwrap();
    let account = |address: &str| Account { address: format!("{address}/dav/"), user: "me".into(), password: "secret".into() };
    let ask = |account: Option<&Account>| {
        let proof = Some((3, digest::digest(&digest::SHA256, b"abc").as_ref().to_vec()));
        let release = Release { version: Version([0, 1, 5]), url: format!("{site}/App.zip"), proof };
        assert!(s.download(&agent(&s.site), &release, account).unwrap_err().contains("damaged"));
        (at_site.recv().unwrap().contains("authorization: basic"), at_store.recv().unwrap().contains("authorization"))
    };
    assert_eq!(ask(Some(&account(&site))), (true, false), "хранилищу учётная запись не нужна");
    assert_eq!(ask(Some(&account(&store))), (false, false), "учётная запись другого сервера");
    assert_eq!(ask(None), (false, false));

    let yes = |address: &str, url: &str| pass(url, Some(&account(address))).is_some();
    assert!(yes("https://Example.com", "https://example.com/a/b"));
    for other in ["http://example.com", "https://example.com:8443", "https://example.com.evil.org", "https://a.example.com"] {
        assert!(!yes(other, "https://example.com/a/b"), "{other}");
    }
}

#[test]
fn a_refused_download_asks_to_sign_in() {
    let dir = Temp::new("update-refused");
    let (f, _) = feed("{}");
    for (status, told) in [("401 Unauthorized", true), ("403 Forbidden", true), ("503 Service Unavailable", false)] {
        let (site, _asked) = listen(format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"));
        let mut s = updates(&dir, site.clone()).source.unwrap();
        s.feed = Some(f);
        let release = Release { version: Version([0, 1, 5]), url: format!("{site}/App.zip"), proof: None };
        let why = s.download(&agent(&site), &release, None).unwrap_err();
        assert_eq!(why.contains("0.1.5") && why.contains("Sign in") && why.contains(f.page), told, "{status}: {why}");
    }
}
