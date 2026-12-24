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
    let names: Vec<_> = list(&base, &["txt"], &[], Some(pages)).unwrap().into_iter().filter(|f| !f.folder).map(|f| f.name).collect();
    assert!(names.contains(&"plan".to_owned()) && names.contains(&"One".to_owned()));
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
    d.lib.disconnect_icloud();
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

/// Просит Numbers и Pages перевести `$OFFICE/budget.numbers` и `$OFFICE/plan.pages`.
#[test]
#[ignore = "нужны Numbers и Pages"]
fn apple_formats_are_converted() {
    let dir = PathBuf::from(std::env::var("OFFICE").unwrap());
    for (file, ext, app, format, to) in [
        ("budget.numbers", "numbers", "Numbers", "Microsoft Excel", "xlsx"),
        ("plan.pages", "pages", "Pages", "Microsoft Word", "docx"),
    ] {
        let bundle = if app == "Numbers" { "com.apple.Numbers" } else { "com.apple.Pages" };
        let got = convert(&dir.join(file), Foreign { ext, app, bundle, format }, to).unwrap();
        fs::write(dir.join(format!("{app}.{to}")), &got).unwrap();
        assert!(got.starts_with(b"PK"));
    }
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
