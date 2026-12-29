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
            if stick == Stick::Free {
                c.place.from.at = Pos::default();
            }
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
    b.sheet.rename_page(0, "Июль").unwrap();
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
    for path in std::fs::read_dir(&dir)
        .unwrap()
        .map(|p| p.unwrap().path())
        .filter(|p| matches!(p.extension().and_then(|x| x.to_str()), Some("xlsx" | "numbers")))
    {
        let name = path.file_stem().unwrap().to_str().unwrap();
        let b = Book::import(std::fs::read(&path).unwrap()).unwrap().remove(0).body;
        let mut n = 0;
        for p in b.sheet.pages() {
            for c in &p.charts {
                let data = Data::of(c, &b.sheet);
                let [_, _, w, h] = c.place.rect(Cells::page(p));
                let s = scene::build(c.spec(), &data, &c.accents, w, h);
                eprintln!("{name}: {} {:?} {}", c.kind(), data.title, s.marks.len() + s.slices.len());
                if matches!(name, "demo" | "open") {
                    assert!(!s.marks.is_empty() || !s.slices.is_empty());
                }
                n += 1;
            }
        }
        assert!(n > 0, "{name}: не прочитано ни одной диаграммы");
        if name == "demo" {
            assert_eq!(n, 10);
        }
        if name == "open" {
            assert_eq!(n, 8);
        }
        count += n;
        let Some(out) = std::env::var_os("CHART_OUTPUT") else { continue };
        let dir = std::path::PathBuf::from(out);
        std::fs::create_dir_all(dir.join("export")).unwrap();
        std::fs::write(dir.join("export").join(format!("{name}.xlsx")), xlsx::write(&b).unwrap()).unwrap();
        let doc = json!({"version": 1, "modified": 1, "title": name, "body": b.save()});
        std::fs::create_dir_all(dir.join(name)).unwrap();
        std::fs::write(dir.join(name).join("demo.json"), doc.to_string()).unwrap();
    }
    assert!(count > 0);
}

#[test]
fn unknown_charts_and_cached_references() {
    let b = sample();
    let place = Place::new([20., 115., 330., 208.], Cells::page(&b.sheet.pages()[0]));
    let chart = |xml: &str| Chart::new(key_of(1), xml.into(), ACCENTS, place).unwrap();
    let other = chart(
        r#"<cx:chartSpace><cx:chartData/><cx:chart><cx:plotArea><cx:plotAreaRegion><cx:series layoutId="waterfall"/></cx:plotAreaRegion></cx:plotArea></cx:chart></cx:chartSpace>"#,
    );
    assert_eq!(other.kind(), "Waterfall chart");
    let old = chart(
        r#"<chartSpace><chart><plotArea><mc:AlternateContent><mc:Choice><newChart/></mc:Choice><mc:Fallback><lineChart><ser><val><numRef><f>Hidden!$A$1:$A$3</f><numCache><ptCount val="3"/><pt idx="1"><v>42</v></pt></numCache></numRef></val></ser></lineChart></mc:Fallback></mc:AlternateContent></plotArea></chart></chartSpace>"#,
    );
    assert_eq!(Data::of(&old, &b.sheet).plots[0][0].vals.nums, [None, Some(42.), None]);
}

#[test]
fn reading_an_old_document_is_not_a_request_to_erase_charts() {
    let mut b = sample();
    let mut v = b.save();
    v.as_object_mut().unwrap().retain(|(k, _)| k != "charted" && k != "accents");
    let mut old = Book::load(&v).unwrap();
    assert!(old.is_outdated());
    old.sheet.set(Pos::new(1, 1), "77");
    b.sheet.set_charts(vec![make(&b, What::Pie)]);
    let bytes = xlsx::patch(&old, xlsx::write(&b).unwrap(), "").unwrap();
    let back = open(&bytes);
    assert!(old.is_same(&back));
    assert_eq!(Data::of(&back.sheet.charts()[0], &back.sheet).plots[0][0].vals.nums[0], Some(77.));
}

#[test]
fn anchors_use_row_heights_and_skip_hidden_rows() {
    let mut b = sample();
    b.sheet.lay(|l| {
        l.resize(0, Some(52.));
        l.hidden.insert(1);
    });
    b.sheet.set(Pos::new(1, 0), "2026-04-10");
    let mut c = make(&b, What::Column);
    let p = &b.sheet.pages()[0];
    let geo = Geo::new(1, &p.widths, &p.layout, &Default::default());
    let grid = Cells::screen(p, &geo);
    c.place = Place::new([5., 62., 500., 250.], grid);
    assert_eq!(c.place.from.at.row, 2);
    assert_eq!(c.place.from.dy, 10.);
    assert_eq!(Data::of(&c, &b.sheet).plots[0][0].cats.nums[0], Some(46122.));
    b.sheet.set_charts(vec![c]);
    let after = open(&xlsx::write(&b).unwrap());
    assert!(b.is_same(&after));
    assert_eq!(after.sheet.charts()[0].place.rect(Cells::page(&after.sheet.pages()[0]))[1].round(), 62.);
}

#[test]
fn edit_refreshes_a_formula_cache_on_another_sheet_without_moving_the_chart() {
    let mut b = sample();
    b.sheet.set(Pos::new(1, 2), "6");
    b.sheet.set(Pos::new(1, 1), "=C2*100");
    let c = make(&b, What::Column);
    b.sheet.add_page("Dashboard".into());
    b.sheet.set_charts(vec![c]);
    let bytes = xlsx::write(&b).unwrap();
    b.sheet.open(0);
    b.sheet.set(Pos::new(1, 2), "2");
    let after = xlsx::patch(&b, bytes.clone(), "").unwrap();
    let chart = |bytes| Package::open(bytes).unwrap().text(&key_of(1)).unwrap().unwrap();
    let xml = chart(bytes);
    assert!(xml.contains(">600</c:v>"));
    assert_eq!(chart(after), xml.replace(">600</c:v>", ">200</c:v>"));
}

#[test]
fn cached_labels_and_sparse_points_keep_their_format_and_extensions() {
    let mut b = sample();
    let old = sample();
    b.sheet.set(Pos::new(1, 0), "A&B");
    b.sheet.set(Pos::new(1, 1), "");
    b.sheet.set(Pos::new(2, 1), "37");
    let xml = r#"<chart><strRef><f>'Тест 1'!A2:A3</f><strCache/></strRef>
<numRef><f>'Тест 1'!B2:B3</f><numCache><formatCode>0.0</formatCode><ptCount val="2"/>
<pt idx="1" formatCode="0.00"><v>30</v></pt><pt idx="0"><v>12</v></pt><extLst/></numCache></numRef></chart>"#;
    let next = refreshed(xml, &b.sheet, &old.sheet).unwrap();
    assert!(next.contains("<v>A&amp;B</v>"));
    assert!(next.contains(r#"<pt idx="1" formatCode="0.00"><v>37</v></pt><extLst/>"#));
    assert!(!next.contains("<v>12</v>"));
    assert_eq!(next.matches("<v>37</v>").count(), 1);
}
