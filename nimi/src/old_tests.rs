/// Один и тот же документ, сохранённый LibreOffice в трёх форматах.
const FILES: [(&str, &[u8]); 3] = [
    ("doc", include_bytes!("../fixtures/old.doc")),
    ("rtf", include_bytes!("../fixtures/old.rtf")),
    ("odt", include_bytes!("../fixtures/old.odt")),
];

#[test]
fn the_same_document_opens_from_every_format() {
    for (ext, bytes) in FILES {
        let d = <crate::Text as shelf::Body>::import_file(ext, bytes.to_vec()).unwrap().remove(0);
        let want = concat!(
            "<h1>Договор аренды</h1>",
            "<p>Обычный <strong>жирный</strong> и <em>курсив</em>, <a href=\"https://example.com/a\">ссылка</a>.</p>",
            "<ul><li>Первый</li><li>Второй</li></ul><ol><li>Раз</li><li>Два</li></ol>",
            "<p>Аренда | 90 000</p><p>Реклама | 35 000</p><p><span style=\"color:#cc0000\">Красный</span> конец</p>",
        );
        let html = d.body.edit.to_html();
        assert_eq!(html.replace('\u{a0}', " "), want, "{ext}");
        assert_eq!(d.notes.into_notes(), ["1 table became lines of text."], "{ext}");
    }
}

#[test]
fn a_name_does_not_decide_the_format() {
    let text = |b: &[u8]| super::read(b.to_vec()).map(|mut d| d.remove(0).body.edit.text.clone());
    let word = crate::docx::write(&crate::Text::new(rune::TextEdit::new("новый"))).unwrap();
    assert_eq!(text(&word).unwrap(), "новый");
    let page = shelf::encoding::Encoding::Cyrillic.encode("<html><meta charset=\"windows-1251\"><body><p>страница</p></body></html>").unwrap();
    assert_eq!(text(&page).unwrap().trim(), "страница");
    assert!(text(b"just text").is_err());
}

/// Испорченный файл может прочитаться плохо или не прочитаться вовсе, но не должен уронить программу.
#[test]
fn damaged_files_do_no_harm() {
    let mut seed = 3_u32;
    let mut next = |n: usize| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (seed >> 8) as usize % n
    };
    for (_, bytes) in FILES {
        for cut in (0..bytes.len()).step_by(701) {
            let _ = super::read(bytes[..cut].to_vec());
        }
        for _ in 0..150 {
            let mut b = bytes.to_vec();
            for _ in 0..12 {
                let at = next(b.len());
                b[at] = next(256) as u8;
            }
            let _ = super::read(b);
        }
    }
}

#[test]
fn rtf_reads_what_other_programs_write() {
    let html = |rtf: &str| {
        let d = crate::rtf::read(rtf.as_bytes()).unwrap().remove(0);
        (d.body.edit.to_html(), d.notes.into_notes())
    };
    let head = r"{\rtf1\ansi\ansicpg1251\deff0{\fonttbl{\f0\fcharset204 Times;}{\f1 Courier New;}}{\colortbl;\red0\green0\blue255;}{\stylesheet{\s1\outlinelevel0 heading 1;}}";
    let (text, notes) = html(&format!(
        r"{head}{{\*\generator X}}\pard\s1\b \'cf\'f0\'e8\'e2\'e5\'f2\par\pard\plain\u1052\'cc\u1080\'e8\u1088? {{\cf1 blue}} {{\f1 code}}\line \emdash\~{{\v hidden}}{{\footnote note}}\par\pard\brdrb\brdrs\par}}"
    ));
    assert_eq!(
        text,
        "<h1>Привет</h1><p>Мир <span style=\"color:#0000ff\">blue</span> <code>code</code><br>—\u{a0}</p><hr>"
    );
    assert_eq!(notes, ["1 footnote was left out."]);
    // Списки прежних версий и таблица, соседние строки которой это одна таблица.
    let (text, notes) = html(&format!(
        r"{head}\pard{{\pntext\'b7}}{{\*\pn\pnlvlblt}}one\par two\par\pard\trowd\intbl a\par b\cell c\cell\row\intbl d\cell\cell\row\pard end\par}}"
    ));
    assert_eq!(text, "<ul><li>one</li><li>two</li></ul><p>a b | c</p><p>d | </p><p>end</p>");
    assert_eq!(notes, ["1 table became lines of text."]);
}

/// Читает все файлы из `$OFFICE` и кладёт рядом, в `out`, текст с пометками: его сверяют с другими
/// программами. Заодно видно, что чужой файл не роняет разбор.
#[test]
#[ignore = "нужны файлы из других программ"]
fn real_documents() {
    let dir = std::path::PathBuf::from(std::env::var("OFFICE").unwrap());
    std::fs::create_dir_all(dir.join("out")).unwrap();
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.is_file()).collect();
    files.sort();
    for path in files {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let bytes = std::fs::read(&path).unwrap();
        let started = std::time::Instant::now();
        let got = std::panic::catch_unwind(|| crate::old::read(bytes));
        let slow = if started.elapsed().as_secs_f32() > 1.0 { format!(" МЕДЛЕННО {:?}", started.elapsed()) } else { String::new() };
        match got {
            Err(_) => println!("{name}: ПАНИКА"),
            Ok(Err(e)) => println!("{name}: отказ: {e}{slow}"),
            Ok(Ok(mut d)) => {
                let d = d.remove(0);
                let e = &d.body.edit;
                std::fs::write(dir.join("out").join(format!("{name}.txt")), &e.text).unwrap();
                std::fs::write(dir.join("out").join(format!("{name}.html")), e.to_html()).unwrap();
                compare(&name, &d.body, &path);
                println!("{name}: знаков {}, пометок {}, {:?}{slow}", e.text.chars().count(), e.marks().len(), d.notes.into_notes());
            }
        }
    }
}

/// Сверяет строение с тем, что LibreOffice записал в `$REF/*.docx`: вид каждого абзаца и начертания.
fn compare(name: &str, ours: &crate::Text, path: &std::path::Path) {
    let Ok(dir) = std::env::var("REF") else { return };
    let file = std::path::Path::new(&dir).join(format!("{}.docx", path.file_stem().unwrap().to_string_lossy()));
    let Some(mut theirs) = std::fs::read(file).ok().and_then(|b| crate::docx::read(b).ok()) else {
        return println!("{name}: нет образца");
    };
    let lines = |t: &crate::Text| -> Vec<(String, String, String)> {
        let e = &t.edit;
        let plain = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>();
        e.paragraphs()
            .into_iter()
            .map(|p| {
                let bold = |m: &rune::Mark| e.marks().iter().filter(|x| x.mark == *m && x.start < p.range.end && x.end > p.range.start).map(|x| plain(&e.text[x.start.max(p.range.start)..x.end.min(p.range.end)])).collect::<String>();
                (plain(&e.text[p.range.clone()]), crate::text::block_name(p.block), format!("Ж[{}] К[{}]", bold(&rune::Mark::Bold), bold(&rune::Mark::Italic)))
            })
            .filter(|l| !l.0.is_empty())
            .collect()
    };
    let (a, b) = (lines(ours), lines(&theirs.remove(0).body));
    let mut kinds: std::collections::HashMap<&str, Vec<&(String, String, String)>> = Default::default();
    b.iter().for_each(|l| kinds.entry(&l.0).or_default().push(l));
    let (mut known, mut wrong) = (0, 0);
    for l in &a {
        let Some(other) = kinds.get(l.0.as_str()) else { continue };
        known += 1;
        if !other.iter().any(|o| o.1 == l.1 && o.2 == l.2) {
            wrong += 1;
            if wrong <= 5 {
                println!("   {}: {} {} | {} {}", l.0.chars().take(40).collect::<String>(), l.1, l.2.chars().take(60).collect::<String>(), other[0].1, other[0].2.chars().take(60).collect::<String>());
            }
        }
    }
    println!("{name}: СТРОЕНИЕ абзацев {} и {}, узнано {known}, иначе {wrong}", a.len(), b.len());
}
