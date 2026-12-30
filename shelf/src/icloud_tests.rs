use super::*;
use crate::library::tests::{Note, Temp};

struct Disk {
    dir: Temp,
    lib: Library<Note>,
}

impl Disk {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let dir = Temp::new(name);
        for (path, text) in files {
            let path = dir.0.join("Mobile").join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        fs::create_dir_all(dir.0.join("home")).unwrap();
        let lib = Self::open_library(&dir);
        let mut d = Self { dir, lib };
        d.lib.connect_icloud();
        d.settle(0.0);
        d
    }

    fn open_library(dir: &Temp) -> Library<Note> {
        let home = dir.0.join("home");
        Library::open(home, Vec::new).with_icloud(Some(dir.0.join("Mobile")))
    }

    fn at(&self, path: &str) -> PathBuf {
        self.dir.0.join("Mobile").join(path)
    }

    fn text(&self, path: &str) -> String {
        fs::read_to_string(self.at(path)).unwrap()
    }

    /// Ждёт, пока потоки закончат всё, что начато к минуте `t`.
    fn settle(&mut self, t: f64) {
        for _ in 0..2000 {
            self.lib.notice(t, 9);
            self.lib.follow(t);
            for a in std::mem::take(&mut self.lib.icloud.as_mut().unwrap().arrived) {
                self.lib.accept(a, t, 9);
            }
            if self.lib.icloud.as_ref().unwrap().running == 0 {
                self.lib.save_now(9);
                return;
            }
            thread::sleep(Duration::from_millis(1));
        }
        panic!("потоки не закончили работу");
    }

    fn open(&mut self, path: &str) {
        self.lib.fetch_file(path);
        self.settle(0.0);
    }

    fn status(&self) -> String {
        self.lib.status().map(|s| s.text).unwrap_or_default()
    }

    fn tree(&self) -> Vec<String> {
        fn walk(d: &Drive, folder: &str, out: &mut Vec<String>) {
            for f in d.kids(folder) {
                out.push(if f.folder { format!("{}/", f.name) } else { f.name.clone() });
                walk(d, &f.id, out);
            }
        }
        let mut out = Vec::new();
        walk(self.lib.icloud_tree().unwrap(), ROOT, &mut out);
        out
    }
}

const A: &str = "com~apple~CloudDocs/Work/a.txt";
const BOOK: &str = "com~apple~CloudDocs/book.txt";

#[test]
fn folders_show_only_our_files() {
    let d = Disk::new("cloud-list", &[
        (A, "1"),
        (BOOK, "x|y"),
        ("com~apple~CloudDocs/.hidden/b.txt", "1"),
        ("com~apple~CloudDocs/Photos/c.jpg", "1"),
        ("com~apple~CloudDocs/Tool.app/readme.txt", "1"),
        ("com~apple~CloudDocs/Work/Deep/D.TXT", "1"),
        ("com~apple~Other/Documents/e.txt", "1"),
    ]);
    assert_eq!(d.tree(), ["Work/", "Deep/", "D", "a", "book"]);
    let again = Disk::open_library(&d.dir);
    assert!(again.icloud_tree().is_some_and(|t| t.has(A)), "подключение и список переживают перезапуск");
    let pages = Foreign { ext: "pages", app: "Pages", bundle: "", format: "" };
    let base = d.at("");
    for p in ["com~apple~Pages/Documents/plan.pages/Index.zip", "com~apple~CloudDocs/One.pages"] {
        fs::create_dir_all(base.join(p).parent().unwrap()).unwrap();
        fs::write(base.join(p), "").unwrap();
    }
    let names: Vec<_> = list(&base, &|ext| ext == "txt", &[pages]).unwrap().into_iter().filter(|f| !f.folder).map(|f| f.name).collect();
    assert!(names.contains(&"plan".to_owned()) && names.contains(&"One".to_owned()));
}

/// Без предположений о пути iCloud: этот тест запускается и на Windows.
#[test]
fn replacing_a_file_flushes_before_the_move() {
    let dir = Temp::new("flush-replacement");
    fs::create_dir_all(dir.0.join("home")).unwrap();
    let file = dir.0.join("test.txt");
    fs::write(&file, "before").unwrap();
    replace(&file, &dir.0.join("home"), b"after").unwrap();
    assert_eq!(fs::read_to_string(file).unwrap(), "after");
    assert_eq!(fs::read_dir(dir.0.join("home")).unwrap().count(), 0);
}

#[test]
fn edits_go_into_the_file_after_a_pause() {
    let mut d = Disk::new("cloud-edit", &[(A, "one")]);
    d.open(A);
    assert_eq!((d.lib.doc().title.as_str(), d.lib.doc().0.as_str(), d.status().as_str()), ("a", "one", "Saved in iCloud"));
    d.lib.doc_mut().0.push_str(" two");
    d.settle(1.0);
    assert_eq!((d.text(A).as_str(), d.status().as_str()), ("one", "Saving to iCloud…"));
    assert!(d.lib.is_unsent());
    d.settle(1.0 + IDLE);
    assert_eq!((d.text(A).as_str(), d.status().as_str()), ("one two", "Saved in iCloud"));
    d.lib.doc_mut().0.push('!');
    d.settle(10.0);
    d.settle(10.0 + IDLE);
    assert_eq!(d.text(A), "one two!");
    let kept: Vec<_> = fs::read_dir(d.dir.0.join("home").join(ORIGINALS)).unwrap().map(|e| fs::read_to_string(e.unwrap().path()).unwrap()).collect();
    assert_eq!(kept, ["one"], "прежняя версия отложена один раз");
    assert!(fs::read_dir(d.at("com~apple~CloudDocs/Work")).unwrap().count() == 1, "временных файлов в iCloud нет");
}

#[test]
fn unsaved_edits_survive_a_restart() {
    let mut d = Disk::new("cloud-restart", &[(A, "one")]);
    d.open(A);
    d.lib.doc_mut().0.push_str(" two");
    d.lib.save_now(9);
    d.lib = Disk::open_library(&d.dir);
    assert_eq!(d.lib.doc().0, "one two");
    d.settle(0.0);
    assert_eq!(d.text(A), "one two");
}

#[test]
fn changes_from_elsewhere_arrive_or_ask() {
    let mut d = Disk::new("cloud-clash", &[(A, "one")]);
    d.open(A);
    fs::write(d.at(A), "theirs").unwrap();
    d.settle(LOOK);
    assert_eq!((d.lib.doc().0.as_str(), d.lib.refreshed), ("theirs", true));
    for (side, new, text) in [(Side::Google, "theirs 2", "theirs 2"), (Side::Mine, "theirs 33", "theirs 2 mine mine")] {
        fs::write(d.at(A), new).unwrap();
        d.lib.doc_mut().0.push_str(" mine mine");
        d.settle(100.0);
        d.settle(100.0 + IDLE);
        assert!(d.lib.has_file_clash() && d.text(A) == new, "чужую версию без спроса не трогаем");
        d.lib.resolve(side, 200.0, 9);
        d.settle(200.0);
        assert_eq!((d.lib.doc().0.as_str(), d.text(A).as_str(), d.lib.has_file_clash()), (text, text, false));
    }
}

#[test]
fn a_change_the_file_cannot_take_is_explained() {
    let mut d = Disk::new("cloud-refuse", &[(A, "one")]);
    d.open(A);
    d.lib.doc_mut().0.push('?');
    d.settle(1.0);
    d.settle(5.0);
    assert_eq!((d.text(A).as_str(), d.status().as_str()), ("one", "Change isn’t in iCloud"));
    assert!(!d.lib.is_unsent(), "закрытие приложения этого не ждёт");
    d.lib.status_press();
    assert_eq!(d.lib.notice.take().unwrap().lines[0], "No questions.");
    d.lib.doc_mut().0.pop();
    d.lib.doc_mut().0.push_str(", two");
    d.settle(6.0);
    d.settle(9.0);
    assert_eq!((d.text(A).as_str(), d.status().as_str()), ("one, two", "Saved in iCloud"));
}

#[test]
fn sheets_of_one_file_are_saved_one_by_one() {
    let mut d = Disk::new("cloud-book", &[(BOOK, "x|y")]);
    d.open(BOOK);
    let titles: Vec<_> = d.lib.docs.iter().map(|d| d.title.clone()).collect();
    assert_eq!(titles[..2], ["book – X", "book – Y"]);
    d.lib.docs[0].body.0.push('1');
    d.lib.docs[1].body.0.push('2');
    d.settle(1.0);
    for t in [3.0, 4.0, 5.0] {
        d.settle(t);
    }
    assert_eq!(d.text(BOOK), "x1|y2");
    assert!(!d.lib.has_file_clash());
}

#[test]
fn names_follow_and_missing_files_are_noticed() {
    let mut d = Disk::new("cloud-names", &[(A, "one"), ("com~apple~CloudDocs/Work/b.txt", "two")]);
    d.open(A);
    for (title, now) in [("b", "a"), ("c/d", "c/d")] {
        d.lib.title.replace_text(title);
        d.lib.renaming = true;
        d.lib.rename(9);
        d.settle(1.0);
        assert_eq!(d.lib.doc().title, now, "занятое имя не затираем");
    }
    let moved = "com~apple~CloudDocs/Work/c-d.txt";
    assert_eq!(d.text(moved), "one");
    fs::remove_file(d.at(moved)).unwrap();
    d.settle(50.0);
    assert_eq!((d.status().as_str(), d.lib.doc().0.as_str()), ("Not found in iCloud", "one"));
    fs::write(d.at(moved), "one").unwrap();
    d.settle(100.0);
    assert_eq!(d.status(), "Saved in iCloud");
    d.lib.disconnect(Spot::Icloud);
    d.lib.save_now(9);
    assert!(d.lib.doc().file.is_none() && Disk::open_library(&d.dir).icloud_tree().is_none());
}

#[test]
fn a_mac_without_icloud_drive_is_explained() {
    let mut d = Disk::new("cloud-off", &[("com~apple~Pages/x.txt", "1")]);
    assert_eq!(d.lib.notice.take().unwrap().title, "Can’t open iCloud");
    d.settle(EVERY);
    assert!(d.lib.notice.is_none(), "напоминать об этом каждую минуту незачем");
}

/// Просит Pages перевести `$OFFICE/plan.pages`.
#[test]
#[ignore = "нужен Pages"]
fn apple_formats_are_converted() {
    let dir = PathBuf::from(std::env::var("OFFICE").unwrap());
    let pages = Foreign { ext: "pages", app: "Pages", bundle: "com.apple.Pages", format: "Microsoft Word" };
    let got = convert(&dir.join("plan.pages"), pages, "docx").unwrap();
    fs::write(dir.join("Pages.docx"), &got).unwrap();
    assert!(got.starts_with(b"PK"));
    let gone = Foreign { ext: "x", app: "Nothing", bundle: "com.example.nothing", format: "Microsoft Word" };
    let why = convert(&dir.join("plan.pages"), gone, "docx").unwrap_err();
    assert!(why.contains("Install Nothing"), "{why}");
}

#[test]
fn a_document_from_an_older_version_is_read_again() {
    let mut d = Disk::new("cloud-old", &[(A, "one")]);
    d.open(A);
    d.lib.save_now(9);
    let reopen = |d: &mut Disk, file: &str| {
        // Прежняя версия видела не весь файл, хотя сам он с тех пор не менялся.
        d.lib.save_now(9);
        let saved = d.dir.0.join("home").join(format!("{}.json", d.lib.doc().id));
        let text = fs::read_to_string(&saved).unwrap();
        fs::write(&saved, text.replace(&format!("\"{file}\""), "\"old\"")).unwrap();
        d.lib = Disk::open_library(&d.dir);
        assert_eq!(d.lib.doc().0, "old");
    };
    reopen(&mut d, "one");
    d.settle(0.0);
    assert_eq!((d.lib.doc().0.as_str(), d.lib.doc().modified), ("one", 9));

    // Правка, начатая до ответа, важнее: спора с тем же самым файлом нет.
    reopen(&mut d, "one");
    d.lib.follow(0.0);
    d.lib.doc_mut().0.push_str(" mine");
    d.settle(0.0);
    assert!(!d.lib.has_file_clash() && d.lib.doc().0 == "old mine");
    d.settle(IDLE);
    assert_eq!(d.text(A), "old mine");
    d.settle(100.0);
    assert_eq!((d.lib.doc().0.as_str(), d.lib.has_file_clash()), ("old mine", false));
}

#[test]
fn simple_formats_open_as_a_copy() {
    const LOG: &str = "com~apple~CloudDocs/Work/x.LOG";
    let mut d = Disk::new("cloud-copy", &[(LOG, "one")]);
    assert_eq!(d.tree(), ["Work/", "x"], "расширения в списке не нужны");
    d.open(LOG);
    let doc = d.lib.doc();
    assert_eq!((doc.title.as_str(), doc.0.as_str(), doc.file.is_none()), ("x", "log: one", true));
    let said = d.lib.notice.take().unwrap();
    assert!(said.title == "Opened as a copy" && said.lines == ["Edits stay in this copy on your Mac. The Log file in iCloud doesn’t change."]);
    d.lib.doc_mut().0.push('!');
    d.settle(1.0);
    d.settle(10.0);
    assert_eq!(d.text(LOG), "one");
}

// --- Сервер ---------------------------------------------------------------------------------------

use crate::server::tests::Fake;

const REMOTE: &str = "/dav/Work/a.txt";

struct Net {
    dir: Temp,
    fake: Fake,
    keys: Credentials,
    lib: Library<Note>,
}

impl Net {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let (dir, keys) = (Temp::new(name), Credentials::memory());
        fs::create_dir_all(dir.0.join("home")).unwrap();
        let lib = Self::open_library(&dir, &keys);
        let mut n = Self { dir, fake: Fake::new(files, true), keys, lib };
        n.join("secret");
        n
    }

    fn open_library(dir: &Temp, keys: &Credentials) -> Library<Note> {
        Library::open(dir.0.join("home"), Vec::new).with_server_keys("Test", keys.clone())
    }

    fn join(&mut self, password: &str) {
        self.lib.ask_server();
        self.lib.joining.address.replace_text(self.fake.address());
        self.lib.joining.user.replace_text("me");
        self.lib.joining.password.replace_text(password);
        self.lib.join_server();
        self.settle(0.0);
    }

    fn settle(&mut self, t: f64) {
        for _ in 0..5000 {
            self.lib.notice(t, 9);
            self.lib.follow(t);
            for a in self.lib.take_arrived() {
                self.lib.accept(a, t, 9);
            }
            if self.lib.server.as_ref().unwrap().running == 0 {
                self.lib.save_now(9);
                return;
            }
            thread::sleep(Duration::from_millis(1));
        }
        panic!("потоки не закончили работу");
    }

    fn open(&mut self) {
        self.lib.fetch_file(REMOTE);
        self.settle(0.0);
    }

    fn status(&self) -> String {
        self.lib.status().map(|s| s.text).unwrap_or_default()
    }
}

#[test]
fn server_file_is_edited_in_place() {
    let mut n = Net::new("server-edit", &[(REMOTE, "one"), ("/dav/photo.jpg", "x")]);
    assert!(!n.lib.joining.shown && n.lib.joining.password.text.is_empty());
    let d = n.lib.server_tree().unwrap();
    assert!(d.has(REMOTE) && !d.has("/dav/photo.jpg"));
    n.open();
    assert_eq!((n.lib.doc().title.as_str(), n.lib.doc().0.as_str(), n.status().as_str()), ("a", "one", "Saved on the server"));
    n.lib.doc_mut().0.push_str(" two");
    n.settle(1.0);
    assert!(n.lib.is_unsent() && n.fake.text(REMOTE) == "one");
    n.settle(1.0 + IDLE);
    assert_eq!((n.fake.text(REMOTE).as_str(), n.status().as_str()), ("one two", "Saved on the server"));
    // Чужая правка приходит сама, а пока её нет, файл целиком не качаем.
    n.fake.log.lock().unwrap().clear();
    n.settle(20.0);
    assert_eq!(*n.fake.log.lock().unwrap(), ["HEAD"]);
    n.fake.put(REMOTE, "theirs");
    n.settle(40.0);
    assert_eq!(n.lib.doc().0, "theirs");
    let name = n.lib.doc().id.clone();
    assert!(n.lib.place_of(&name).is_none(), "в Finder показывать нечего");
}

/// Пока документ правит помощник, на сервер не уходит недописанное.
#[test]
fn a_held_document_is_sent_when_it_is_let_go() {
    let mut n = Net::new("server-held", &[(REMOTE, "one")]);
    n.join("secret");
    n.open();
    let id = n.lib.doc().id.clone();
    n.lib.hold_back(Some(id));
    n.lib.doc_mut().0 = "one half".into();
    n.settle(100.0);
    n.lib.hurry();
    n.settle(200.0);
    assert_eq!(n.fake.text(REMOTE), "one");
    n.lib.doc_mut().0 = "one whole".into();
    n.lib.hold_back(None);
    n.settle(300.0);
    n.settle(300.0 + IDLE);
    assert_eq!(n.fake.text(REMOTE), "one whole");
}

#[test]
fn server_clash_asks_which_version_stays() {
    for (side, want) in [(Side::Mine, "one mine"), (Side::Google, "other")] {
        let mut n = Net::new("server-clash", &[(REMOTE, "one")]);
        n.open();
        n.lib.doc_mut().0.push_str(" mine");
        n.settle(1.0);
        // Начинается с той же буквы: по ней `Note` узнаёт своё место в файле.
        n.fake.put(REMOTE, "other");
        n.settle(1.0 + IDLE);
        n.settle(2.0 + IDLE);
        assert!(n.lib.has_file_clash() && n.fake.text(REMOTE) == "other");
        n.lib.resolve_file(side, 30.0, 9);
        n.settle(30.0 + IDLE);
        assert_eq!((n.lib.doc().0.as_str(), n.fake.text(REMOTE).as_str()), (want, want));
    }
}

/// Дожидаемся настоящего условного PUT, но не даём полке узнать его результат.
fn lose_reply(name: &str) -> Net {
    let mut n = Net::new(name, &[(REMOTE, "one")]);
    n.open();
    n.lib.doc_mut().0.push_str(" LostAck");
    n.settle(1.0);
    let mut c = n.lib.server.take().unwrap();
    n.lib.tend(&mut c, 0, 1.0 + IDLE);
    let ready = c.events.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(ready, Event::Saved { done: Ok(Saved::Ready { .. }), .. }));
    assert_eq!(n.fake.text(REMOTE), "one");
    n.lib.on_file_event(&mut c, ready, 1.0 + IDLE);
    let reply = c.events.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(reply, Event::Saved { done: Ok(Saved::Done(_)), .. }));
    assert_eq!(n.fake.text(REMOTE), "one LostAck");
    n
}

#[test]
fn lost_reply_confirms_only_the_exact_update_after_restart() {
    let mut n = lose_reply("server-ack");
    n.lib = Net::open_library(&n.dir, &n.keys);
    n.settle(10.0);
    assert!(!n.lib.has_file_clash());
    assert_eq!(n.status(), "Saved on the server");
    assert_eq!(n.lib.doc().0, "one LostAck");
    assert_eq!(n.fake.log.lock().unwrap().iter().filter(|s| *s == "PUT").count(), 1);
    n.lib = Net::open_library(&n.dir, &n.keys);
    assert!(!n.lib.is_unsent());
    n.lib.doc_mut().0.push_str(" more");
    n.settle(20.0);
    n.settle(20.0 + IDLE);
    assert_eq!(n.fake.text(REMOTE), "one LostAck more");
}

#[test]
fn lost_reply_does_not_confirm_a_different_revision_here_or_on_the_server() {
    for local in [false, true] {
        let mut n = lose_reply("server-ack-other");
        if local {
            n.lib.doc_mut().0.push_str(" again");
            n.lib.notice(4.0, 10);
            n.lib.save_now(10);
        } else {
            n.fake.put(REMOTE, "one LostAcK");
        }
        n.lib = Net::open_library(&n.dir, &n.keys);
        n.settle(10.0);
        assert!(n.lib.has_file_clash());
        assert_eq!(n.lib.doc().0, if local { "one LostAck again" } else { "one LostAck" });
        assert_eq!(n.fake.log.lock().unwrap().iter().filter(|s| *s == "PUT").count(), 1);
    }
}

#[test]
fn a_prepared_update_waits_if_the_editor_has_taken_over() {
    let mut n = Net::new("server-ack-held", &[(REMOTE, "one")]);
    n.open();
    n.lib.doc_mut().0.push_str(" two");
    n.settle(1.0);
    n.lib.follow(1.0 + IDLE);
    // GET уже начался, но результат подготовки PUT ещё не разбирали.
    n.lib.hold_back(Some(n.lib.doc().id.clone()));
    n.settle(10.0);
    assert!(!n.fake.log.lock().unwrap().iter().any(|s| s == "PUT"));
    n.lib.doc_mut().0.push_str(" three");
    n.lib.hold_back(None);
    n.settle(20.0);
    n.settle(20.0 + IDLE);
    assert_eq!(n.fake.text(REMOTE), "one two three");
}

#[test]
fn an_update_needs_a_durable_local_copy_before_put() {
    let mut n = Net::new("server-ack-disk", &[(REMOTE, "one")]);
    n.open();
    n.lib.doc_mut().0.push_str(" two");
    n.settle(1.0);
    let temp = n.dir.0.join("home").join(format!(".{}.tmp", n.lib.doc().id));
    fs::create_dir(&temp).unwrap();
    n.settle(1.0 + IDLE);
    assert!(!n.fake.log.lock().unwrap().iter().any(|s| s == "PUT"));
    assert_eq!(n.fake.text(REMOTE), "one");
    fs::remove_dir(&temp).unwrap();
    n.settle(100.0);
    assert_eq!(n.fake.text(REMOTE), "one two");
}

#[test]
fn server_edit_waits_for_the_network_and_a_restart() {
    let mut n = Net::new("server-offline", &[(REMOTE, "one")]);
    n.open();
    *n.fake.broken.lock().unwrap() = Some(("GET", 503));
    n.lib.doc_mut().0.push_str(" two");
    n.settle(1.0);
    n.settle(1.0 + IDLE);
    assert_eq!(n.fake.text(REMOTE), "one");
    n.lib.save_now(9);
    n.lib = Net::open_library(&n.dir, &n.keys);
    *n.fake.broken.lock().unwrap() = None;
    assert!(n.lib.server_tree().is_some_and(|d| d.has(REMOTE)), "дерево видно до ответа сервера");
    n.settle(100.0);
    n.settle(100.0 + IDLE);
    assert_eq!((n.lib.doc().0.as_str(), n.fake.text(REMOTE).as_str()), ("one two", "one two"));
    let kept = fs::read_to_string(n.dir.0.join("home").join(ADDRESS_FILE)).unwrap();
    assert!(!kept.contains("secret"));
}

#[test]
fn a_temporary_server_error_retries_the_same_edit() {
    let mut n = Net::new("server-retry-put", &[(REMOTE, "one")]);
    n.open();
    *n.fake.broken.lock().unwrap() = Some(("PUT", 500));
    n.lib.doc_mut().0.push_str(" two");
    n.settle(1.0);
    n.settle(1.0 + IDLE);
    assert_eq!(n.fake.text(REMOTE), "one");
    assert!(n.fake.log.lock().unwrap().iter().any(|verb| verb == "PUT"));
    *n.fake.broken.lock().unwrap() = None;
    n.settle(100.0);
    assert_eq!(n.fake.text(REMOTE), "one two");
    assert_eq!(n.status(), "Saved on the server");
}

#[test]
fn server_tree_can_reach_the_last_folder_and_keep_its_neighbors() {
    let mut n = Net::new("server-wide", &[(REMOTE, "one")]);
    for i in 0..350 {
        n.fake.put(&format!("/dav/F{i:03}/nested/a.txt"), "a");
    }
    n.fake.log.lock().unwrap().clear();
    n.lib.refresh_server();
    n.settle(1.0);
    assert!(n.lib.partial_server_tree());
    assert!(n.lib.server_tree().unwrap().has("/dav/F349"));
    assert!(!n.lib.server_tree().unwrap().has("/dav/F349/nested"));
    assert!(n.fake.log.lock().unwrap().len() < 100, "не обходим все 350 папок");
    n.fake.log.lock().unwrap().clear();
    n.lib.toggle_files("/dav/F349");
    n.settle(2.0);
    assert!(n.lib.server_tree().unwrap().has("/dav/F349/nested"));
    n.lib.toggle_files("/dav/F349/nested");
    n.settle(3.0);
    let d = n.lib.server_tree().unwrap();
    assert!(d.has("/dav/F349/nested/a.txt") && d.has(REMOTE));
    assert_eq!(*n.fake.log.lock().unwrap(), ["PROPFIND", "PROPFIND"]);

    // При следующем обходе раскрытая ветвь в приоритете. Пропавшую целиком удаляем из кэша.
    n.fake.put("/dav/F349/nested/b.txt", "b");
    n.fake.files.lock().unwrap().remove(REMOTE);
    n.lib.refresh_server();
    n.settle(4.0);
    let d = n.lib.server_tree().unwrap();
    assert!(d.has("/dav/F349/nested/b.txt") && !d.has(REMOTE));
}

#[test]
fn deferred_branch_survives_a_busy_server_and_retries_on_open() {
    let path = format!("/dav/{}a.txt", "sub/".repeat(23));
    let mut n = Net::new("server-deep", &[(&path, "one")]);
    assert!(n.lib.partial_server_tree());
    let branch = n.lib.server.as_ref().unwrap().deferred.iter().next().unwrap().clone();
    *n.fake.broken.lock().unwrap() = Some(("PROPFIND", 429));
    n.lib.toggle_files(&branch);
    n.settle(1.0);
    assert!(n.lib.files_trouble(Spot::Server).unwrap().contains("busy"));
    assert!(n.lib.server_tree().unwrap().has(&branch));
    *n.fake.broken.lock().unwrap() = None;
    n.lib.reload_folder(&branch);
    n.settle(2.0);
    assert!(!n.lib.deferred_folder(&branch));
    let mut folder = String::from("/dav");
    for i in 1..=23 {
        folder.push_str("/sub");
        assert!(n.lib.server_tree().unwrap().has(&folder));
        if !n.lib.server_tree().unwrap().is_open(&folder) {
            n.lib.toggle_files(&folder);
        }
        n.settle(f64::from(i + 1));
    }
    assert!(!n.lib.partial_server_tree() && n.lib.files_trouble(Spot::Server).is_none());
    assert!(n.lib.server_tree().unwrap().has(&path));
}

#[test]
fn a_google_copy_cannot_be_queued_or_resume_an_older_server_upload() {
    let mut n = Net::new("server-origin", &[(REMOTE, "one")]);
    n.lib.insert("Restricted title".into(), Note("private".into()), 9);
    let id = n.lib.doc().id.clone();
    n.lib.doc_mut().from_google = true;
    n.lib.put(&id, "/dav/Work");
    assert!(n.lib.doc().upload.is_some(), "очередь предыдущей версии");
    n.lib = Net::open_library(&n.dir, &n.keys).with_google_controls();
    assert!(n.lib.doc().google_origin() && n.lib.doc().upload.is_none());
    assert!(!n.lib.can_put(&id));
    n.lib.ask_folder(id.clone());
    assert!(n.lib.putting.doc.is_none());
    n.lib.put(&id, "/dav/Work");
    n.settle(2.0);
    assert!(!n.fake.log.lock().unwrap().iter().any(|m| m == "PUT"));
    assert!(n.lib.doc().upload.is_none());
}

#[test]
fn folder_picker_browses_even_before_the_tree_knows_the_branch() {
    let mut n = Net::new("server-browse", &[(REMOTE, "one")]);
    n.lib.server.as_mut().unwrap().service = Some(service());
    n.fake.put("/dav/New/sub/a.txt", "new");
    n.lib.insert("Plan".into(), Note("sent".into()), 9);
    let id = n.lib.doc().id.clone();
    n.lib.ask_folder(id.clone());
    n.settle(1.0);
    let folder = |n: &Net, label: &str| {
        n.lib.putting.folders.as_ref().unwrap().as_ref().unwrap().iter().find(|f| f.label == label).unwrap().clone()
    };
    let root = folder(&n, "New");
    n.lib.browse_folder(Some(root.clone()));
    n.lib.browse_folder(None);
    n.settle(2.0);
    assert_eq!(folder(&n, "New"), root, "ответ на старый запрос не заменяет новый список");
    n.lib.browse_folder(Some(root));
    n.settle(3.0);
    let child = folder(&n, "sub");
    assert!(!n.fake.log.lock().unwrap().iter().any(|m| m == "PUT"));
    n.lib.put(&id, &child.path);
    n.settle(4.0);
    assert_eq!(n.fake.text("/dav/New/sub/Plan.txt"), "sent");
}

#[test]
fn restored_server_checks_new_file_size_before_upload() {
    let mut n = Net::new("server-large-create", &[(REMOTE, "one")]);
    n.lib = Net::open_library(&n.dir, &n.keys).use_service(service());
    let text = "x".repeat((1 << 20) + 1);
    n.lib.insert("Plan".into(), Note(text.clone()), 17);
    let id = n.lib.doc().id.clone();
    n.lib.put(&id, "/dav/Work");
    n.settle(1.0);
    assert!(n.lib.notice.take().unwrap().lines.iter().any(|l| l.contains("1 MiB")));
    assert_eq!(n.lib.doc().0, text);
    assert!(n.lib.can_put(&id) && !n.lib.is_unsent());
    assert!(!n.fake.log.lock().unwrap().iter().any(|m| m == "PUT"));
}

#[test]
fn large_server_file_warns_before_editing_and_can_shrink() {
    let large = "a".repeat((1 << 20) + 1);
    let mut n = Net::new("server-large", &[(REMOTE, &large)]);
    n.lib.server.as_mut().unwrap().service = Some(service());
    n.join("secret");
    n.open();
    assert!(n.lib.notice.take().unwrap().lines[0].contains("1 MiB"));
    assert_eq!(n.status(), "The file is too large for the server.");
    assert_eq!(n.lib.doc().0, large);
    n.lib.doc_mut().0 = "abc".into();
    n.settle(1.0);
    n.settle(1.0 + IDLE);
    assert_eq!(n.fake.text(REMOTE), "abc");
    assert_eq!(n.status(), "Saved in Test");

    n.lib.doc_mut().0 = large;
    n.settle(10.0);
    n.settle(10.0 + IDLE);
    assert_eq!(n.fake.text(REMOTE), "abc");
    n.lib.file_status_press();
    assert!(n.lib.notice.take().unwrap().lines[0].contains("1 MiB"));
    assert_eq!(n.fake.log.lock().unwrap().iter().filter(|s| *s == "PUT").count(), 1);
}

#[test]
fn server_refusal_keeps_the_edit_here() {
    let mut n = Net::new("server-refusal", &[(REMOTE, "one")]);
    n.open();
    *n.fake.broken.lock().unwrap() = Some(("PUT", 403));
    n.lib.doc_mut().0.push_str(" two");
    n.settle(1.0);
    n.settle(1.0 + IDLE);
    assert_eq!((n.fake.text(REMOTE).as_str(), n.lib.doc().0.as_str()), ("one", "one two"));
    assert_eq!(n.status(), "No permission to edit");
    assert!(!n.lib.is_unsent());
    n.settle(50.0);
    assert_eq!(n.fake.log.lock().unwrap().iter().filter(|s| *s == "PUT").count(), 1);
    *n.fake.broken.lock().unwrap() = None;
    crate::lang::in_russian(|| {
        assert_eq!(n.status(), "Нет прав на запись");
        n.lib.status_press();
        let why = n.lib.notice.take().unwrap().lines.join(" ");
        assert!(why.contains("владельца") && why.contains("экспортируйте копию"));
    });
    n.settle(51.0);
    assert_eq!(n.fake.text(REMOTE), "one two");
}

#[test]
fn a_revoked_server_login_waits_for_sign_in_even_if_the_tree_still_loads() {
    for method in ["GET", "PUT"] {
        let mut n = Net::new("server-sign-in", &[(REMOTE, "one")]);
        n.open();
        *n.fake.broken.lock().unwrap() = Some((method, 401));
        n.lib.doc_mut().0.push_str(" two");
        n.settle(1.0);
        n.settle(1.0 + IDLE);
        assert!(!n.lib.is_unsent());
        crate::lang::in_russian(|| {
            assert_eq!(n.status(), "Войдите на сервер заново");
            n.lib.status_press();
            assert!(n.lib.notice.take().unwrap().lines[0].contains("Изменить…"));
        });
        n.lib.server.as_mut().unwrap().service = Some(service());
        *n.fake.broken.lock().unwrap() = None;
        n.lib.refresh_server();
        n.settle(100.0);
        assert!(n.lib.is_locked(Spot::Server));
        assert_eq!(n.status(), "Sign in to Test again");
        n.lib.status_press();
        assert!(n.lib.notice.take().unwrap().lines[0].contains("Sign In next to Test"));
        n.settle(200.0);
        assert_eq!(n.fake.text(REMOTE), "one");
        n.join("secret");
        n.settle(210.0);
        assert!(!n.lib.is_locked(Spot::Server));
        assert_eq!(n.fake.text(REMOTE), "one two");
    }
}

#[test]
fn a_read_error_does_not_claim_to_have_attempted_a_write() {
    let mut n = Net::new("server-read-denied", &[(REMOTE, "one")]);
    n.open();
    *n.fake.broken.lock().unwrap() = Some(("HEAD", 403));
    n.settle(20.0);
    assert_eq!(n.status(), "No access to the file");
    n.lib.status_press();
    assert!(n.lib.notice.take().unwrap().lines[0].contains("Ask the owner"));
    *n.fake.broken.lock().unwrap() = None;
    n.settle(21.0);
    assert_eq!(n.status(), "Saved on the server");
    assert!(!n.fake.log.lock().unwrap().iter().any(|s| s == "PUT"));
}

#[test]
fn a_dropped_connection_explains_the_automatic_retry() {
    let mut n = Net::new("server-dropped", &[(REMOTE, "one")]);
    n.open();
    *n.fake.broken.lock().unwrap() = Some(("PUT", 0));
    n.lib.doc_mut().0.push_str(" two");
    n.settle(1.0);
    n.settle(1.0 + IDLE);
    assert_eq!(n.status(), "Can’t reach the server");
    crate::lang::in_russian(|| {
        assert_eq!(n.status(), "Нет связи с сервером");
        n.lib.status_press();
        assert!(n.lib.notice.take().unwrap().lines[0].contains("повторит отправку автоматически"));
    });
    n.settle(4.0);
    assert_eq!(n.fake.text(REMOTE), "one");
    *n.fake.broken.lock().unwrap() = None;
    n.settle(100.0);
    assert_eq!(n.fake.text(REMOTE), "one two");
    assert_eq!(n.status(), "Saved on the server");
}

#[test]
fn server_file_is_renamed_with_its_document() {
    let mut n = Net::new("server-rename", &[(REMOTE, "one"), ("/dav/Work/taken.txt", "2")]);
    n.open();
    let rename = |n: &mut Net, title: &str, t: f64| {
        n.lib.title.replace_text(title);
        n.lib.renaming = true;
        n.lib.rename(9);
        n.settle(t);
        n.settle(t + IDLE);
    };
    rename(&mut n, "план", 20.0);
    assert_eq!(n.fake.text("/dav/Work/план.txt"), "one");
    rename(&mut n, "taken", 40.0);
    assert_eq!((n.fake.text("/dav/Work/план.txt").as_str(), n.fake.text("/dav/Work/taken.txt").as_str()), ("one", "2"));
    assert!(n.lib.notice.is_some());
}

#[test]
fn wrong_password_keeps_the_dialog_and_disconnect_forgets_it() {
    let mut n = Net::new("server-password", &[(REMOTE, "one")]);
    n.open();
    n.join("wrong");
    assert!(n.lib.joining.shown && n.lib.joining.error.is_some());
    n.lib.leave_server();
    assert!(n.lib.server_tree().is_some(), "прежнее подключение на месте");
    n.lib.disconnect(Spot::Server);
    n.lib.save_now(9);
    assert!(n.lib.doc().file.is_none() && n.lib.doc().0 == "one");
    assert!(n.keys.read("Test – WebDAV").unwrap().is_none());
    assert!(Net::open_library(&n.dir, &n.keys).server_tree().is_none());
    assert_eq!(n.fake.text(REMOTE), "one");
}

// --- Сервер, который приложение знает само ----------------------------------------------------------

/// Вход, который подтвердили сразу. Адрес поддельного сервера у каждого теста свой, а вход это
/// обычная функция, поэтому адрес она берёт отсюда.
static ADDRESS: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

fn service() -> Service {
    Service {
        name: "Test",
        save: "Save to the Server…",
        mark: &crate::icons::CLOUD,
        all_folders: "?all",
        max_upload_mib: Some(1),
        start: || {
            let address = ADDRESS.lock().unwrap().clone();
            Ok(crate::browser::SignIn {
                url: "https://example.com/".into(),
                wait: Box::new(move |stop| {
                    let account = Account { address, user: "me".into(), password: "secret".into() };
                    (!stop.load(Ordering::Relaxed)).then_some(Ok(account))
                }),
            })
        },
    }
}

#[test]
fn a_known_server_is_joined_through_the_browser_and_takes_new_files() {
    let mut n = Net::new("server-service", &[(REMOTE, "one"), ("/dav/Work/Untitled.txt", "taken")]);
    n.lib.disconnect(Spot::Server);
    n.lib.server.as_mut().unwrap().service = Some(service());
    *ADDRESS.lock().unwrap() = n.fake.address();
    assert_eq!(n.lib.sign_in_service().unwrap(), "https://example.com/");
    assert!(n.lib.is_signing());
    n.settle(0.0);
    assert!(!n.lib.is_signing() && n.lib.notice.is_none() && n.lib.server_tree().unwrap().has(REMOTE));

    n.lib.add(0, 9);
    n.lib.doc_mut().0.push_str("new");
    let id = n.lib.doc().id.clone();
    assert!(n.lib.can_put(&id));
    n.lib.ask_folder(id.clone());
    n.settle(1.0);
    let folders = n.lib.putting.folders.clone().unwrap().unwrap();
    let labels: Vec<_> = folders.iter().map(|f| f.label.as_str()).collect();
    assert_eq!(labels, ["Work", "Пусто"], "папка без файлов тоже предлагается");
    n.lib.put(&id, &folders[0].path);
    n.settle(2.0);
    n.settle(3.0);
    assert_eq!(n.fake.text("/dav/Work/Untitled.txt"), "taken", "занятое имя не трогаем");
    assert_eq!((n.fake.text("/dav/Work/Untitled 2.txt").as_str(), n.lib.doc().title.as_str()), ("new", "Untitled 2"));
    assert_eq!(n.status(), "Saved in Test");
    assert!(!n.lib.can_put(&id) && n.lib.server_tree().unwrap().has("/dav/Work/Untitled 2.txt"));
    n.lib.doc_mut().0.push('!');
    n.settle(20.0);
    n.settle(20.0 + IDLE);
    assert_eq!(n.fake.text("/dav/Work/Untitled 2.txt"), "new!", "дальше файл правится на месте");

    // Пароль отозвали: дерево на месте, а окно предлагает войти снова.
    *n.fake.broken.lock().unwrap() = Some(("PROPFIND", 401));
    n.lib.refresh_server();
    n.settle(40.0);
    assert!(n.lib.is_locked(Spot::Server) && n.lib.notice.is_none());
    assert!(n.lib.server_tree().unwrap().has(REMOTE));
}

const PLAN: &str = "/dav/Work/Plan.txt";

fn first_upload(name: &str) -> Net {
    let mut n = Net::new(name, &[(REMOTE, "one")]);
    n.lib.insert("Plan".into(), Note("new".into()), 15);
    let id = n.lib.doc().id.clone();
    n.lib.put(&id, "/dav/Work/");
    assert!(n.lib.is_unsent());
    assert!(!n.lib.can_put(&id));
    n
}

#[test]
fn first_upload_restarts_before_the_first_request() {
    let mut n = first_upload("put-restart");
    // Не даём приложению ни одного такта, даже для автосохранения.
    assert!(!n.fake.log.lock().unwrap().iter().any(|s| s == "PUT"));
    let file = n.dir.0.join("home").join(format!("{}.json", n.lib.doc().id));
    assert!(!fs::read_to_string(file).unwrap().contains("secret"));
    n.lib = Net::open_library(&n.dir, &n.keys);
    assert_eq!(n.lib.doc().0, "new");
    assert!(n.lib.is_unsent());
    n.settle(1.0);
    assert_eq!(n.fake.text(PLAN), "new");
    n.lib = Net::open_library(&n.dir, &n.keys);
    n.settle(10.0);
    assert_eq!(n.lib.doc().file.as_ref().unwrap().path, PLAN);
    assert!(!n.lib.is_unsent());
    assert_eq!(n.fake.log.lock().unwrap().iter().filter(|s| *s == "PUT").count(), 1);
}

#[test]
fn first_upload_does_not_claim_or_duplicate_an_unconfirmed_file() {
    for remote in ["new", "not mine"] {
        let mut n = first_upload("put-unknown");
        // Не знаем, успел ли сервер принять PUT до обрыва. Даже одинаковое
        // содержимое не даёт права потом менять этот файл без разрешения.
        n.fake.put(PLAN, remote);
        n.lib = Net::open_library(&n.dir, &n.keys);
        n.settle(1.0);
        assert!(n.lib.notice.as_ref().unwrap().lines[0].contains(PLAN));
        assert!(n.lib.doc().file.is_none() && n.lib.doc().upload.is_none());
        n.lib.doc_mut().0.push_str(" later");
        n.settle(2.0);
        n.settle(10.0);
        assert_eq!(n.fake.text(PLAN), remote);
        assert_eq!(n.fake.files.lock().unwrap().len(), 2);
        assert_eq!(n.lib.doc().0, "new later");
    }
}

#[test]
fn first_upload_retries_a_temporary_error_and_includes_later_edits() {
    let mut n = first_upload("put-retry");
    *n.fake.broken.lock().unwrap() = Some(("PUT", 503));
    n.settle(1.0);
    assert_eq!(n.status(), "Server busy. Will retry");
    assert!(!n.lib.is_unsent(), "не задерживаем выход, если нет сети");
    *n.fake.broken.lock().unwrap() = None;
    n.lib.doc_mut().0.push_str(" offline");
    n.settle(2.0);
    n.lib.follow(20.0);
    assert!(n.lib.is_unsent(), "ждём ответ на повторный запрос");
    n.lib.doc_mut().0.push_str(" later");
    n.settle(21.0);
    n.settle(21.0 + IDLE);
    assert_eq!(n.fake.text(PLAN), "new offline later");
    assert_eq!(n.status(), "Saved on the server");
}

#[test]
fn first_upload_stops_on_permanent_refusal_or_account_change() {
    let mut n = first_upload("put-invalid");
    n.lib.closing = Some(4.0);
    *n.fake.broken.lock().unwrap() = Some(("PUT", 403));
    n.settle(1.0);
    assert!(!n.lib.is_closing(), "не прячем отказ сервера при выходе");
    assert!(n.lib.doc().upload.is_none());
    assert!(n.lib.notice.take().unwrap().lines[0].contains("permission to save files"));
    *n.fake.broken.lock().unwrap() = None;
    n.lib = Net::open_library(&n.dir, &n.keys);
    n.settle(60.0);
    assert!(!n.fake.files.lock().unwrap().contains_key(PLAN));

    let mut n = first_upload("put-other");
    let other = Server::new(&n.fake.address(), "other", "").unwrap();
    fs::write(n.dir.0.join("home").join(ADDRESS_FILE), other.to_text()).unwrap();
    n.lib = Net::open_library(&n.dir, &n.keys);
    n.settle(1.0);
    assert!(n.lib.notice.is_some() && n.lib.doc().upload.is_none());
    assert!(!n.fake.log.lock().unwrap().iter().any(|s| s == "PUT"));
}

#[test]
fn first_upload_waits_for_the_editor() {
    let mut n = first_upload("put-held");
    n.lib.hold_back(Some(n.lib.doc().id.clone()));
    n.lib.doc_mut().0.push_str(" partial");
    n.settle(10.0);
    assert!(!n.fake.files.lock().unwrap().contains_key(PLAN));
    n.lib.doc_mut().0 = "done".into();
    n.lib.hold_back(None);
    n.settle(20.0);
    assert_eq!(n.fake.text(PLAN), "done");
}

#[test]
fn first_upload_remembers_the_numbered_path_if_the_reply_is_lost() {
    let mut n = first_upload("put-numbered");
    n.fake.put(PLAN, "old");
    let mut c = n.lib.server.take().unwrap();
    let receive = |c: &Icloud| c.events.recv_timeout(Duration::from_secs(5)).unwrap();
    n.lib.send_upload(&mut c, 0, 1.0);
    let collision = receive(&c);
    n.lib.on_file_event(&mut c, collision, 1.0);
    n.lib.send_upload(&mut c, 0, 2.0);
    // Сервер уже создал файл, но приложение не успело разобрать ответ.
    assert!(matches!(receive(&c), Event::Put { done: Ok(_), .. }));
    n.lib = Net::open_library(&n.dir, &n.keys);
    n.settle(3.0);
    let second = "/dav/Work/Plan 2.txt";
    assert_eq!(n.fake.text(PLAN), "old");
    assert_eq!(n.fake.text(second), "new");
    assert_eq!(n.fake.files.lock().unwrap().len(), 3);
    assert!(n.lib.notice.as_ref().unwrap().lines[0].contains(second));
    assert!(n.lib.doc().file.is_none());
}

#[test]
fn first_upload_needs_a_local_save_and_a_free_document() {
    let mut n = Net::new("put-disk", &[(REMOTE, "one")]);
    n.lib.insert("Plan".into(), Note("new".into()), 15);
    let id = n.lib.doc().id.clone();
    n.lib.hold_back(Some(id.clone()));
    n.lib.put(&id, "/dav/Work");
    assert!(n.lib.doc().upload.is_none());
    n.lib.hold_back(None);
    n.lib.creating.push(id.clone());
    assert!(!n.lib.can_put(&id));
    n.lib.creating.clear();
    // На месте временного файла — каталог: записать намерение нельзя.
    fs::create_dir(n.dir.0.join("home").join(format!(".{id}.tmp"))).unwrap();
    n.lib.put(&id, "/dav/Work");
    n.settle(1.0);
    assert!(n.lib.notice.is_some() && n.lib.doc().upload.is_none());
    assert!(!n.fake.log.lock().unwrap().iter().any(|s| s == "PUT"));
}

#[test]
fn first_upload_can_resume_after_signing_in_again() {
    let mut n = first_upload("put-sign-in");
    *n.fake.broken.lock().unwrap() = Some(("PUT", 401));
    n.settle(1.0);
    assert!(!n.lib.is_unsent());
    assert!(n.lib.server.as_ref().unwrap().locked);
    assert_eq!(n.status(), "Sign in to the server again");
    n.lib.status_press();
    assert!(n.lib.notice.take().unwrap().lines[0].contains("Change…"));
    *n.fake.broken.lock().unwrap() = None;
    n.settle(20.0);
    assert!(!n.fake.files.lock().unwrap().contains_key(PLAN));
    n.join("secret");
    assert_eq!(n.fake.text(PLAN), "new");
}

#[test]
fn first_upload_without_etag_is_confirmed_by_the_put_alone() {
    let mut n = Net::new("put-head", &[(REMOTE, "one")]);
    n.lib.disconnect(Spot::Server);
    n.fake = Fake::new(&[(REMOTE, "one")], false);
    n.join("secret");
    *n.fake.broken.lock().unwrap() = Some(("HEAD", 412));
    n.lib.insert("Plan".into(), Note("new".into()), 15);
    n.lib.put(&n.lib.doc().id.clone(), "/dav/Work");
    n.settle(1.0);
    assert_eq!(n.lib.doc().file.as_ref().unwrap().path, PLAN);
    assert_eq!(n.fake.files.lock().unwrap().len(), 2);
    assert_eq!(n.fake.text(PLAN), "new");
    assert_eq!(n.status(), "Saved on the server");
    *n.fake.broken.lock().unwrap() = None;
    n.fake.put(PLAN, "someone else");
    n.settle(1.0 + LOOK_AFAR);
    assert_eq!(n.lib.doc().0, "someone else");
}

fn numbers(dir: &Temp, name: &str, data: &str) -> PathBuf {
    let root = dir.0.join(name);
    for (path, value) in [
        ("Index/Document.iwa", "doc"),
        ("Index/Metadata.iwa", "index"),
        ("Metadata/Properties.plist", "properties"),
        ("Index/Tables/Tile.iwa", data),
        ("Data/Ä.png", "image"),
        (".extra", "unknown"),
    ] {
        fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
        fs::write(root.join(path), value).unwrap();
    }
    root
}

#[test]
fn numbers_is_one_item_and_watches_inside_tables() {
    let dir = Temp::new("numbers-watch");
    let name = format!("{DRIVE}/Many.NUMBERS");
    let file = numbers(&dir, &name, "first");
    let items = list(&dir.0, &|ext| ext == "numbers", &[]).unwrap();
    assert_eq!(items.len(), 1);
    assert!(!items[0].folder);
    let place = Place::Disk(dir.0.clone());
    let (stamp, data, _) = place.read(&name).unwrap();
    assert_eq!(read_disk(&file).unwrap(), (stamp, data));
    assert!(matches!(look::<Note>(&place, &name, stamp), Ok(Look::Same(_))));
    fs::write(file.join("Index/Tables/Tile.iwa"), "other").unwrap();
    assert!(!place.is_same(&name, stamp).unwrap());
    assert_ne!(place.read(&name).unwrap().0.hash, stamp.hash);
    let job = Save {
        at: place, path: name, home: Home::plain(dir.0.join("home")), place: String::new(), body: Value::Null, old: stamp, kept: false, sole: true, sent: None,
    };
    assert!(matches!(save::<Note>(&job), Err(Fail::Changed)));
    assert!(job.at.read("../Many.numbers").is_err());
    assert!(job.at.read(file.to_str().unwrap()).is_err());
}

#[test]
fn numbers_needs_a_complete_bounded_package() {
    let dir = Temp::new("numbers-limits");
    let path = numbers(&dir, "Partial.numbers", "ok");
    fs::write(path.join("Index/.Table.iwa.icloud"), "placeholder").unwrap();
    assert!(read_disk(&path).is_err());
    let path = numbers(&dir, "Large.numbers", "ok");
    fs::File::create(path.join("Data/asset")).unwrap().set_len(100 << 20).unwrap();
    assert!(read_disk(&path).is_err(), "предел общий, а не на каждый файл");
    let path = numbers(&dir, "Deep.numbers", "ok");
    fs::create_dir_all(path.join("a/b/c/d/e/f/g/h/i")).unwrap();
    assert!(read_disk(&path).is_err());
    let path = numbers(&dir, "Empty.numbers", "");
    assert!(read_disk(&path).is_err());
    let path = numbers(&dir, "Not a package.xlsx", "ok");
    assert!(read_disk(&path).is_err());
}

#[cfg(unix)]
#[test]
fn numbers_rejects_links_at_every_level() {
    use std::os::unix::fs::symlink;
    let dir = Temp::new("numbers-links");
    let root = numbers(&dir, "folder/Book.numbers", "ours");
    let outside = dir.0.join("other");
    fs::write(&outside, "theirs").unwrap();
    symlink(&root, dir.0.join("Link.numbers")).unwrap();
    symlink(dir.0.join("folder"), dir.0.join("alias")).unwrap();
    assert!(read_disk(&dir.0.join("Link.numbers")).is_err());
    assert!(read_disk(&dir.0.join("alias/Book.numbers")).is_err());
    symlink(&outside, root.join("Data/link")).unwrap();
    assert!(read_disk(&root).is_err());
    fs::remove_file(root.join("Data/link")).unwrap();
    fs::hard_link(&outside, root.join("Data/link")).unwrap();
    assert!(read_disk(&root).is_err());
    assert_eq!(fs::read_to_string(outside).unwrap(), "theirs");
}

#[cfg(target_os = "macos")]
#[test]
fn numbers_exchanges_only_a_verified_package() {
    let dir = Temp::new("numbers-write");
    let home = Home::plain(dir.0.join("home"));
    let original = numbers(&dir, "Book.numbers", "old");
    let read = |file: &Path| read_disk(file).unwrap().1;
    let old = read(&original);
    let new = read(&numbers(&dir, "Modified.numbers", "edited"));
    let unknown = numbers(&dir, "Moved.numbers", "edited");
    fs::rename(unknown.join("Data/Ä.png"), unknown.join("Data/other")).unwrap();
    assert!(matches!(package::replace(&original, &home, &old, &read(&unknown), false), Err(Fail::Refused(_))));
    assert!(matches!(package::replace(&original, &home, &new, &old, false), Err(Fail::Changed)));
    assert_eq!(read(&original), old);
    let Ok(stamp) = package::replace(&original, &home, &old, &new, false) else { panic!() };
    assert_eq!(read_disk(&original).unwrap(), (stamp, new.clone()));
    let third = read(&numbers(&dir, "Third.numbers", "again"));
    assert!(package::replace(&original, &home, &new, &third, true).is_ok());
    assert_eq!(read(&original), third);
    let backups: Vec<_> = fs::read_dir(home.join(ORIGINALS)).unwrap().map(|e| read(&e.unwrap().path())).collect();
    assert_eq!(backups, [old]);
}

#[test]
fn interrupted_turn_survives_two_restarts_and_respects_a_new_server_version() {
    let mut n = Net::new("server-interrupted", &[(REMOTE, "one")]);
    n.open();
    assert!(n.lib.hold_back(Some(n.lib.doc().id.clone())));
    n.lib.doc_mut().0.push_str(" partial");
    n.settle(1.0);
    for t in [10.0, 100.0] {
        n.lib = Net::open_library(&n.dir, &n.keys);
        n.lib.hurry();
        n.settle(t);
        assert_eq!(n.lib.doc().0, "one partial");
        assert!(n.lib.doc().reviewing());
        assert!(!n.lib.is_unsent());
        n.lib.doc_mut().show_review(false);
        assert!(!n.lib.has_dialog());
        n.lib.hold_back(None);
        n.settle(t + 30.0);
        assert_eq!(n.fake.text(REMOTE), "one");
    }
    n.fake.put(REMOTE, "other author");
    n.lib.status_press();
    n.lib.decide(true);
    n.settle(200.0);
    assert!(n.lib.has_file_clash());
    assert_eq!(n.fake.text(REMOTE), "other author");
    assert!(!n.fake.log.lock().unwrap().iter().any(|s| s == "PUT"));
}

#[test]
fn restoring_a_turn_preserves_local_input_and_does_not_send_a_clean_original() {
    for prior in ["one", "one edited"] {
        let mut d = Disk::new("cloud-interrupted", &[(A, "one")]);
        d.open(A);
        d.lib.doc_mut().0 = prior.into();
        d.lib.hold_back(Some(d.lib.doc().id.clone()));
        d.lib.doc_mut().0 = "one partial".into();
        d.lib.save_now(8);
        d.lib = Disk::open_library(&d.dir);
        d.settle(50.0);
        assert_eq!(d.text(A), "one");
        assert!(!d.lib.hold_back(Some(d.lib.doc().id.clone())));
        d.lib.decide(false);
        d.lib = Disk::open_library(&d.dir);
        assert_eq!(d.lib.doc().0, prior);
        assert!(!d.lib.doc().held());
        assert_eq!(d.lib.is_unsent(), prior != "one");
        d.settle(100.0);
        assert_eq!(d.text(A), prior);
    }
}

#[test]
fn a_first_upload_waits_even_if_the_recovery_decision_cannot_be_saved() {
    let mut n = first_upload("upload-interrupted");
    n.lib.hold_back(Some(n.lib.doc().id.clone()));
    n.lib.doc_mut().0.push_str(" partial");
    n.lib.save_now(9);
    n.lib = Net::open_library(&n.dir, &n.keys);
    n.settle(40.0);
    assert!(!n.fake.files.lock().unwrap().contains_key(PLAN));
    let block = n.dir.0.join("home").join(format!(".{}.tmp", n.lib.doc().id));
    fs::create_dir(&block).unwrap();
    n.lib.decide(true);
    n.settle(70.0);
    assert!(n.lib.problem.is_some());
    assert!(!n.fake.files.lock().unwrap().contains_key(PLAN));
    fs::remove_dir(block).unwrap();
    n.lib = Net::open_library(&n.dir, &n.keys);
    assert!(n.lib.doc().reviewing());
    n.lib.decide(true);
    n.settle(90.0);
    assert_eq!(n.fake.text(PLAN), "new partial");
}

use crate::storage::tests::Backend;
use std::sync::Arc;

#[test]
fn storage_keeps_icloud_copies_out_of_the_library_and_retries_the_tree() {
    let dir = Temp::new("storage-cloud");
    let backend = Arc::new(Backend::default());
    let home = dir.0.join("home");
    let base = dir.0.join("Mobile");
    let file = base.join(A);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, b"one").unwrap();
    let open = || Library::open_with_storage(home.clone(), Vec::new, backend.clone()).unwrap().with_icloud(Some(base.clone()));
    let mut d = Disk { dir, lib: open() };
    d.lib.connect_icloud();
    backend.fail_write.store(true, Ordering::Relaxed);
    d.settle(0.0);
    assert!(d.lib.problem.is_some() && !home.join(STATE_FILE).exists());
    backend.fail_write.store(false, Ordering::Relaxed);
    d.lib.save_now(9);
    assert!(open().icloud_tree().unwrap().has(A));
    d.open(A);
    d.lib.doc_mut().0.push_str(" two");
    backend.fail_backup.store(true, Ordering::Relaxed);
    d.settle(1.0);
    d.settle(1.0 + IDLE);
    assert_eq!(d.text(A), "one");
    backend.fail_backup.store(false, Ordering::Relaxed);
    d.settle(100.0);
    assert_eq!(d.text(A), "one two");
    assert_eq!(*backend.backups.lock().unwrap(), [("a.txt".into(), b"one".to_vec())]);
    assert!(!home.join(ORIGINALS).exists());
    assert_eq!(fs::read_dir(file.parent().unwrap()).unwrap().count(), 1);
    let stage = Staging::beside(&file, d.lib.folder.as_ref().unwrap()).unwrap().unwrap();
    assert_eq!(stage.0.parent(), file.parent());
    let other = stage.0.join("other");
    fs::write(&other, "not ours").unwrap();
    drop(stage);
    assert_eq!(fs::read_to_string(other).unwrap(), "not ours");
}

#[test]
fn storage_records_webdav_intent_and_proof_before_sending() {
    let dir = Temp::new("storage-server");
    let backend = Arc::new(Backend::default());
    let home = dir.0.join("home");
    let keys = Credentials::memory();
    let open = || Library::open_with_storage(home.clone(), Vec::new, backend.clone()).unwrap().with_server_keys("Test", keys.clone());
    let mut n = Net { dir, fake: Fake::new(&[(REMOTE, "one")], true), keys: keys.clone(), lib: open() };
    n.join("secret");
    n.lib = open();
    assert!(n.lib.server_tree().unwrap().has(REMOTE));
    n.open();
    n.lib.doc_mut().0.push_str(" two");
    n.settle(1.0);
    backend.fail_write.store(true, Ordering::Relaxed);
    n.settle(1.0 + IDLE);
    assert_eq!(n.fake.text(REMOTE), "one");
    assert!(!n.fake.log.lock().unwrap().iter().any(|s| s == "PUT"));
    backend.fail_write.store(false, Ordering::Relaxed);
    n.settle(100.0);
    assert_eq!(n.fake.text(REMOTE), "one two");
    assert!(backend.backups.lock().unwrap().contains(&("a.txt".into(), b"one".to_vec())));
    assert!(!home.join(ORIGINALS).exists());
    n.lib.insert("Plan".into(), Note("new".into()), 15);
    n.lib.put(&n.lib.doc().id.clone(), "/dav/Work/");
    n.lib = open();
    assert!(n.lib.doc().upload.is_some());
    n.settle(101.0);
    assert_eq!(n.fake.text(PLAN), "new");
    for entry in fs::read_dir(home).unwrap() {
        assert_eq!(fs::read(entry.unwrap().path()).unwrap(), b"stored");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn storage_backs_up_the_numbers_zip_before_swapping_and_preserves_concurrent_edits() {
    let dir = Temp::new("storage-package");
    let backend = Arc::new(Backend::default());
    let home = Home { path: dir.0.join("home"), storage: Some(backend.clone()) };
    fs::create_dir_all(&home.path).unwrap();
    let original = numbers(&dir, "Mobile/Book.numbers", "old");
    let old = crate::read_numbers_package(&original).unwrap();
    let new = crate::read_numbers_package(&numbers(&dir, "New.numbers", "edited")).unwrap();
    backend.fail_backup.store(true, Ordering::Relaxed);
    assert!(matches!(package::replace(&original, &home, &old, &new, false), Err(Fail::Disk(_))));
    assert_eq!(crate::read_numbers_package(&original).unwrap(), old);
    backend.fail_backup.store(false, Ordering::Relaxed);
    assert!(package::replace(&original, &home, &old, &new, false).is_ok());
    assert_eq!(*backend.backups.lock().unwrap(), [("Book.numbers".into(), old.clone())]);
    assert_eq!(crate::read_numbers_package(&original).unwrap(), new);
    let tile = original.join("Index/Tables/Tile.iwa");
    let edit = tile.clone();
    *backend.during_backup.lock().unwrap() = Some(Box::new(move || fs::write(edit, b"theirs").unwrap()));
    assert!(matches!(package::replace(&original, &home, &new, &old, false), Err(Fail::Changed)));
    assert_eq!(fs::read(tile).unwrap(), b"theirs");
    assert_eq!(fs::read_dir(original.parent().unwrap()).unwrap().count(), 1);
    assert_eq!(fs::read_dir(&home.path).unwrap().count(), 0);

    // Даже если кто-то подменил сам временный каталог, уборка не должна удалить его.
    let parent = original.parent().unwrap().to_owned();
    let foreign = numbers(&dir, "Their.numbers", "unrelated");
    *backend.during_backup.lock().unwrap() = Some(Box::new(move || {
        let staging = fs::read_dir(parent).unwrap().flatten().find(|e| e.file_name().to_string_lossy().starts_with(".tomo-lipu-")).unwrap();
        let copy = fs::read_dir(staging.path()).unwrap().next().unwrap().unwrap().path();
        fs::rename(&copy, staging.path().join("moved")).unwrap();
        fs::rename(foreign, copy).unwrap();
    }));
    let latest = crate::read_numbers_package(&original).unwrap();
    assert!(matches!(package::replace(&original, &home, &latest, &old, false), Err(Fail::Changed)));
    assert_eq!(crate::read_numbers_package(&original).unwrap(), latest);
    let staging = fs::read_dir(original.parent().unwrap()).unwrap().flatten().find(|e| e.path() != original).unwrap();
    let kept = fs::read_dir(staging.path()).unwrap().flatten().find(|e| e.file_name() != "moved").unwrap();
    assert_eq!(fs::read(kept.path().join("Index/Tables/Tile.iwa")).unwrap(), b"unrelated");
}
