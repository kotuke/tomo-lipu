use super::*;
use crate::{state::Book, xlsx};
use shelf::{Body, ooxml::Package};

fn sample() -> Book {
    let mut b = Book::default();
    b.sheet.rename_page(0, "Тест 1").unwrap();
    for (i, row) in [["Год", "Продажи"], ["Март", "12"], ["Май", "30"]].iter().enumerate() {
        for (j, t) in row.iter().enumerate() {
            b.sheet.set(Pos::new(i, j), *t);
        }
    }
    b
}

fn make(b: &Book, what: What) -> Chart {
    let p = &b.sheet.pages()[0];
    let spec = from_range(p, Range::new(Pos::default(), Pos::new(2, 1)), what).unwrap();
    Chart::new(key_of(b.sheet.chart_id()), spec.xml().unwrap(), ACCENTS, Place::new([40., 115., 410., 210.], Cells::page(p))).unwrap()
}

fn open(bytes: &[u8]) -> Book {
    xlsx::read(bytes.to_vec()).unwrap().remove(0).body
}

#[test]
fn round_trip_and_change_the_source() {
    for what in What::ALL {
        let mut b = sample();
        b.sheet.set_charts(vec![make(&b, what)]);
        let json = b.save();
        let saved = Book::load(&json).unwrap();
        assert_eq!(saved.sheet.charts(), b.sheet.charts());
        let mut b = open(&xlsx::write(&saved).unwrap());
        assert!(saved.is_same(&b));
        let data = |b: &Book| Data::of(&b.sheet.charts()[0], &b.sheet);
        assert_eq!(data(&b).title.as_deref(), Some("Продажи"));
        assert_eq!(data(&b).plots[0][0].vals.nums, [Some(12.), Some(30.)]);
        b.sheet.set(Pos::new(2, 1), "61");
        assert_eq!(data(&b).plots[0][0].vals.nums[1], Some(61.));
    }
}

#[test]
fn patch_anchors_and_delete_without_replacing_parts() {
    let mut b = sample();
    let bytes = xlsx::write(&b).unwrap();
    let mut cs = vec![];
    for (i, stick) in [Stick::Both, Stick::Move, Stick::Free].into_iter().enumerate() {
        let mut c = make(&b, What::Line);
        c.key = key_of(i as u32 + 1);
        if stick != Stick::Both {
            c.place.stick = stick;
            c.place.extent = Extent::Size([401., 250.]);
            if stick == Stick::Free { c.place.from.at = Pos::default(); }
        }
        cs.push(c);
    }
    b.sheet.set_charts(cs.clone());
    let inserted = xlsx::patch(&b, bytes, "").unwrap();
    assert!(b.is_same(&open(&inserted)));
    for c in &mut cs {
        c.place = c.place.at([166., 36., 321., 147.], Cells::page(&b.sheet.pages()[0]));
    }
    b.sheet.set_charts(cs);
    let moved = xlsx::patch(&b, inserted.clone(), "").unwrap();
    assert!(b.is_same(&open(&moved)));
    let mut before = Package::open(inserted).unwrap();
    let mut after = Package::open(moved.clone()).unwrap();
    for p in before.paths().iter().filter(|p| *p != "xl/drawings/drawing1.xml") {
        assert_eq!(before.text(p), after.text(p), "{p}");
    }
    b.sheet.set_charts(vec![]);
    let deleted = xlsx::patch(&b, moved, "").unwrap();
    let mut pkg = Package::open(deleted.clone()).unwrap();
    assert!(!pkg.has(&key_of(1)));
    assert!(pkg.rels("xl/drawings/drawing1.xml").unwrap().is_empty());
    assert!(!pkg.text("[Content_Types].xml").unwrap().unwrap().contains("/charts/"));
    assert!(b.sheet.undo());
    assert!(b.is_same(&open(&xlsx::patch(&b, deleted, "").unwrap())));
}

#[test]
fn other_sheet_rename_and_structural_edits() {
    let mut b = sample();
    let c = make(&b, What::Column);
    b.sheet.add_page("Dashboard".into());
    b.sheet.set_charts(vec![c]);
    let bytes = xlsx::write(&b).unwrap();
    b.sheet.insert(Lay::Rows, 0, 2, None).unwrap();
    b.sheet.open(0);
    b.sheet.rename_page(0,"Июль" ).unwrap();
    b.sheet.insert(Lay::Cols, 0, 1, None).unwrap();
    let data = |b: &Book| Data::of(&b.sheet.pages()[1].charts[0], &b.sheet).plots[0][0].vals.nums.clone();
    assert_eq!(data(&b), [Some(12.), Some(30.)]);
    let after = open(&xlsx::patch(&b, bytes, "").unwrap());
    assert!(b.is_same(&after));
    assert_eq!(data(&after), data(&b));
    b.sheet.delete(Lay::Rows, 1, 1);
    assert_eq!(data(&b), [Some(30.)]);
    assert!(b.sheet.undo());
    assert_eq!(data(&b), data(&after));
}

#[test]
#[ignore = "CHARTS: каталог с демонстрационными книгами"]
fn real_charts() {
    let dir = std::path::PathBuf::from(std::env::var_os("CHARTS").unwrap());
    let mut count = 0;
    for path in std::fs::read_dir(&dir).unwrap().flatten().map(|p| p.path()).filter(|p| matches!(p.extension().and_then(|x| x.to_str()),Some("xlsx" | "numbers"))) {
        let name = path.file_stem().unwrap().to_str().unwrap();
        let b = Book::import(std::fs::read(&path).unwrap()).unwrap().remove(0).body;
        let mut n = 0;
        for p in b.sheet.pages() {
            for c in &p.charts {
                let data = Data::of(c, &b.sheet);
                let [_, _, w, h] = c.place.rect(Cells::page(p));
                let s = scene::build(c.spec(), &data, &c.accents, w,h);
                eprintln!("{name}: {} {:?} {}", c.kind(),data.title,s.marks.len()+s.slices.len());
                if matches!(name, "demo" | "open") { assert!(!s.marks.is_empty() || !s.slices.is_empty()); }
                n += 1;
            }
        }
        if name == "demo" {assert_eq!(n,10);}
        if name == "open" {assert_eq!(n,8);}
        count += n;
        let doc = json!({"version": 1, "modified": 1, "title": name, "body": b.save()});
        std::fs::create_dir_all(dir.join(name)).unwrap();
        std::fs::write(dir.join(name).join("demo.json"),doc.to_string()).unwrap();
    }
    assert!(count > 0);
}
