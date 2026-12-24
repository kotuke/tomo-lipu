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
    Updates::with_source(Some(Source { name: "Leko", app: path, dir: dir.0.join("update"), site }), dir.0.join("home"))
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
    let why = s.download(&agent(&s.site), Version([0, 1, 5])).unwrap_err();
    assert!(why.contains("isn’t signed"), "{why}");
}

#[test]
fn a_copy_built_here_does_not_ask_the_network() {
    let dir = Temp::new("update-local");
    let u = updates(&dir, "http://127.0.0.1:1".into());
    assert_eq!(u.source.unwrap().fetch(&|_| panic!("ничего не скачивается")), Err(State::Local));
}

#[test]
fn a_ready_update_takes_the_place_of_the_app_on_quit() {
    let dir = Temp::new("update-swap");
    let mut u = updates(&dir, String::new());
    let new = dir.0.join("update/new/Leko.app");
    app(&new, "0.1.5");
    u.state = State::Ready(Version([0, 1, 5]), new);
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
    u.state = State::Ready(Version([0, 1, 5]), dir.0.join("update/new/Leko.app"));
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
    assert!(!u.step(1e9));
    assert_eq!(u.state, State::Idle);
    u.set_automatic(true).unwrap();
    assert!(updates(&dir, String::new()).automatic);
}

#[test]
fn a_failed_check_is_repeated_later() {
    let dir = Temp::new("update-retry");
    let mut u = updates(&dir, String::new());
    assert!(!u.step(FIRST - 1.0), "первые секунды заняты запуском");
    u.due = f64::INFINITY;
    u.events.0.send(State::Failed("no".into())).unwrap();
    assert!(u.step(100.0));
    assert_eq!(u.due, 100.0 + RETRY);
}
