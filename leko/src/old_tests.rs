use crate::formula::Pos;

/// Одна и та же книга, сохранённая LibreOffice в двух форматах.
const FILES: [(&str, &[u8]); 2] =
    [("xls", include_bytes!("../fixtures/old.xls")), ("ods", include_bytes!("../fixtures/old.ods"))];

#[test]
fn the_same_workbook_opens_from_every_format() {
    use crate::currency::Currency;
    use crate::format::Format;
    for (ext, bytes) in FILES {
        let d = <crate::Book as shelf::Body>::import_file(ext, bytes.to_vec()).unwrap().remove(0);
        let s = &d.body.sheet;
        let names: Vec<&str> = s.pages().iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Расходы", "Итог 2027"], "{ext}");
        let at = |page: usize, p: &str| (s.pages()[page].input(Pos::parse(p).unwrap()).to_owned(), s.pages()[page].display(Pos::parse(p).unwrap()));
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(at(0, "B4"), pair("=SUM(B2:B3)", "125,000.50\u{a0}₽"), "{ext}");
        assert_eq!(at(0, "C2"), pair("=B2/B$4", "72.00%"), "{ext}");
        assert_eq!(at(0, "A5").1, "Dec 31, 2026", "{ext}");
        assert_eq!(at(0, "B5").1, "TRUE", "{ext}");
        assert_eq!(at(0, "C5").1, "много", "{ext}");
        assert_eq!(at(1, "A1"), pair("=Расходы!B4*2", "250001"), "{ext}");
        assert_eq!(at(1, "B1").1, "90000", "{ext}");
        assert!(at(1, "B1").0.starts_with("=SUMIF(Расходы!A2:A3,"), "{ext}");
        assert_eq!(at(1, "C1").1, "5", "{ext}");
        assert_eq!(at(1, "D1"), pair("62500.25", "62500.25"), "{ext}: незнакомая функция остаётся значением");
        let head = s.pages()[0].style(Pos::new(0, 0));
        assert_eq!((head.bold, head.color, head.fill, head.align), (true, Some(0xFF0000), Some(0xFFFF99), Some(crate::sheet::HAlign::Center)), "{ext}");
        assert_eq!(s.pages()[0].style(Pos::new(1, 1)).format, Format::Currency(Currency::Rub), "{ext}");
        assert!((160.0..185.0).contains(&s.pages()[0].widths[0]), "{ext}: {}", s.pages()[0].widths[0]);
        assert!(s.pages()[0].widths[1] > 110.0, "{ext}: сумма помещается целиком");
        assert_eq!(d.notes.into_notes(), ["1 formula was replaced with its value."], "{ext}");
    }
}

/// Испорченный файл может прочитаться плохо или не прочитаться вовсе, но не должен уронить программу.
#[test]
fn damaged_files_do_no_harm() {
    let mut seed = 7_u32;
    let mut next = |n: usize| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (seed >> 8) as usize % n
    };
    for (_, bytes) in FILES {
        for cut in (0..bytes.len()).step_by(701) {
            let _ = super::super::read_old(bytes[..cut].to_vec());
        }
        for _ in 0..150 {
            let mut b = bytes.to_vec();
            for _ in 0..12 {
                let at = next(b.len());
                b[at] = next(256) as u8;
            }
            let _ = super::super::read_old(b);
        }
    }
}

/// Читает `$OFFICE/*.xls` и `*.ods` и сверяет с тем, что прочитал LibreOffice и записал в `$REF/*.xlsx`.
#[test]
#[ignore = "нужны файлы из других программ"]
fn real_workbooks() {
    use crate::formula::Value;
    let dir = std::path::PathBuf::from(std::env::var("OFFICE").unwrap());
    let refs = std::path::PathBuf::from(std::env::var("REF").unwrap());
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.is_file()).collect();
    files.sort();
    let (mut total, mut wrong, mut formulas) = (0, 0, 0);
    for path in files {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let bytes = std::fs::read(&path).unwrap();
        let started = std::time::Instant::now();
        let got = std::panic::catch_unwind(|| super::super::read_old(bytes));
        if started.elapsed().as_secs_f32() > 1.5 {
            println!("{name}: МЕДЛЕННО {:?}", started.elapsed());
        }
        let d = match got {
            Err(_) => {
                println!("{name}: ПАНИКА");
                continue;
            }
            Ok(Err(e)) => {
                println!("{name}: отказ: {e}");
                continue;
            }
            Ok(Ok(mut d)) => d.remove(0),
        };
        let ours = d.body.sheet;
        println!("{name}: листов {}, {:?}", ours.pages().len(), d.notes.into_notes());
        let other = refs.join(path.file_stem().unwrap()).with_extension("xlsx");
        // У имени с точками `with_extension` отрезал бы лишнее.
        let other = if other.exists() { other } else { refs.join(format!("{}.xlsx", path.file_stem().unwrap().to_string_lossy())) };
        let Ok(bytes) = std::fs::read(&other) else {
            println!("{name}: нет образца");
            continue;
        };
        let Ok(mut theirs) = super::super::read(bytes) else {
            println!("{name}: образец не читается");
            continue;
        };
        let theirs = theirs.remove(0).body.sheet;
        if ours.pages().len() != theirs.pages().len() {
            println!("{name}: ЛИСТОВ {} и {}", ours.pages().len(), theirs.pages().len());
        }
        let mut shown = 0;
        for (a, b) in ours.pages().iter().zip(theirs.pages()) {
            let mut places: std::collections::BTreeSet<Pos> = a.cells().map(|c| c.0).collect();
            places.extend(b.cells().map(|c| c.0));
            for p in places {
                total += 1;
                let near = |x: f64, y: f64| (x - y).abs() <= 1e-9 * y.abs().max(1.0);
                let same = match (a.value(p), b.value(p)) {
                    (Value::Num(x), Value::Num(y)) => near(x, y),
                    (Value::Text(x), Value::Text(y)) => x.split_whitespace().eq(y.split_whitespace()),
                    (Value::Empty, Value::Text(y)) | (Value::Text(y), Value::Empty) => y.trim().is_empty(),
                    (x, y) => x == y,
                };
                formulas += usize::from(a.input(p).starts_with('='));
                let lost = b.input(p).starts_with('=') && !a.input(p).starts_with('=');
                let plain = |s: crate::sheet::Style| crate::sheet::Style { fill: s.fill.filter(|c| *c != 0xFF_FFFF), ..s };
                let look = a.value(p) != Value::Empty && plain(a.style(p)) != plain(b.style(p));
                if !same || lost || look {
                    wrong += 1;
                    shown += 1;
                    if shown <= 4 {
                        println!("   {} {p}: {:?} {:?} | {:?} {:?}", a.name, a.input(p), a.display(p), b.input(p), b.display(p));
                        if look {
                            println!("      {:?}\n      {:?}", a.style(p), b.style(p));
                        }
                    }
                }
            }
        }
        if shown > 0 {
            println!("   всего {shown}");
        }
    }
    println!("ячеек {total}, формул {formulas}, расхождений {wrong}");
}
