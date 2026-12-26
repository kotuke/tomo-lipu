use super::*;
use rune::TextEdit;
use shelf::Body;

const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:w14="w14""#;

const PICTURE: &str = r#"<w:r><w:drawing><pic r:embed="img"/></w:drawing></w:r>"#;
const HEAD: &str = r#"<w:p w14:paraId="1A"><w:pPr><w:pStyle w:val="1"/><w:jc w:val="center"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii="Georgia"/><w:sz w:val="40"/></w:rPr><w:t>Title</w:t></w:r></w:p>"#;
const MIXED: &str = r#"<w:p w14:paraId="2B"><w:pPr><w:spacing w:after="99"/></w:pPr><w:bookmarkStart w:id="0" w:name="b"/><w:r><w:rPr><w:rFonts w:ascii="Georgia"/></w:rPr><w:t xml:space="preserve">Plain </w:t></w:r><w:r><w:rPr><w:b/><w:highlight w:val="yellow"/></w:rPr><w:t>bold</w:t></w:r><w:proofErr w:type="x"/><w:r><w:t xml:space="preserve"> and </w:t></w:r><w:hyperlink r:id="web" w:tooltip="Tip"><w:r><w:rPr><w:rStyle w:val="Hyperlink"/></w:rPr><w:t>site</w:t></w:r></w:hyperlink><w:bookmarkEnd w:id="0"/></w:p>"#;
const TABLE: &str = r#"<w:tbl><w:tr><w:tc><w:p><w:r><w:t>a</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>b</w:t></w:r></w:p></w:tc></w:tr><w:tr><w:tc><w:p><w:r><w:t>c</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#;
const LAST: &str = r#"<w:p><w:r><w:t>End</w:t></w:r></w:p>"#;

fn file(body: &str) -> Vec<u8> {
    let part = |path, xml: String| Part { path, content_type: "x", xml };
    let parts = [
        part("word/document.xml", format!(r#"<w:document {W}><w:body>{body}<w:sectPr><w:pgSz w:w="1"/></w:sectPr></w:body></w:document>"#)),
        part(
            "word/styles.xml",
            format!(
                r#"<w:styles {W}><w:style w:type="paragraph" w:default="1" w:styleId="a"><w:name w:val="Normal"/></w:style><w:style w:type="paragraph" w:styleId="1"><w:name w:val="heading 1"/></w:style></w:styles>"#
            ),
        ),
        part("word/media/image1.png", "not really".into()),
    ];
    let rels = format!(
        r#"<Relationship Id="s" Type="{RELS}/styles" Target="styles.xml"/><Relationship Id="img" Type="{RELS}/image" Target="media/image1.png"/><Relationship Id="web" Type="{RELS}/hyperlink" Target="https://a.example/" TargetMode="External"/>"#
    );
    ooxml::build(&parts, &rels).unwrap()
}

fn open(bytes: &[u8]) -> Text {
    read(bytes.to_vec()).unwrap().remove(0).body
}

fn body(bytes: &[u8]) -> String {
    let xml = Package::open(bytes.to_vec()).unwrap().text("word/document.xml").unwrap().unwrap();
    let (_, b) = xml.split_once("<w:body>").unwrap();
    b.split_once(r#"<w:sectPr><w:pgSz w:w="1"/>"#).unwrap().0.to_owned()
}

/// Правит документ и проверяет, что файл читается так же, как выглядит документ.
fn edit(bytes: &[u8], f: impl FnOnce(&mut TextEdit)) -> Result<Vec<u8>, String> {
    let mut t = open(bytes);
    f(&mut t.edit);
    let out = patch(&t, bytes.to_vec())?;
    let back = open(&out);
    assert_eq!(paragraphs(&back), paragraphs(&t), "{}", body(&out));
    Ok(out)
}

fn replace(e: &mut TextEdit, what: &str, with: &str) {
    let at = e.text.find(what).unwrap_or_else(|| panic!("{what}"));
    e.set_selection(at, at + what.len());
    e.insert(with);
}

fn select(e: &mut TextEdit, what: &str) {
    let at = e.text.find(what).unwrap();
    e.set_selection(at, at + what.len());
}

#[test]
fn an_untouched_document_is_not_changed_at_all() {
    let whole = [HEAD, MIXED, PICTURE.replace("<w:r>", "<w:p><w:r>").replace("</w:r>", "</w:r></w:p>").as_str(), TABLE, LAST].concat();
    let f = file(&whole);
    assert_eq!(body(&edit(&f, |_| {}).unwrap()), whole);
}

#[test]
fn typing_changes_only_the_words_typed() {
    let whole = [HEAD, MIXED, TABLE, LAST].concat();
    let f = file(&whole);
    let out = edit(&f, |e| replace(e, "lain", "ale")).unwrap();
    let old = r#"<w:t xml:space="preserve">Plain </w:t>"#;
    assert_eq!(body(&out), whole.replace(old, r#"<w:t xml:space="preserve">Pale </w:t>"#));
    let out = edit(&f, |e| replace(e, "Title", "New title")).unwrap();
    let now = body(&out);
    assert!(now.contains(r#"w14:paraId="1A"><w:pPr><w:pStyle w:val="1"/><w:jc w:val="center"/></w:pPr>"#), "{now}");
    assert!(now.contains(r#"<w:sz w:val="40"/>"#) && now.ends_with(&[MIXED, TABLE, LAST].concat()), "{now}");
    let mut p = Package::open(out).unwrap();
    assert_eq!(
        p.text("word/media/image1.png").unwrap().unwrap(),
        Package::open(f).unwrap().text("word/media/image1.png").unwrap().unwrap()
    );
}

#[test]
fn marks_keep_the_font_underneath() {
    let f = file(&[HEAD, MIXED, LAST].concat());
    let out = edit(&f, |e| {
        select(e, "Plain");
        e.toggle_mark(Mark::Bold);
    })
    .unwrap();
    assert!(body(&out).contains(r#"<w:rPr><w:rFonts w:ascii="Georgia"/><w:b/></w:rPr><w:t xml:space="preserve">Plain</w:t>"#));
    let out = edit(&f, |e| {
        select(e, "bold");
        e.toggle_mark(Mark::Bold);
    })
    .unwrap();
    assert!(body(&out).contains(r#"<w:rPr><w:b w:val="0"/><w:highlight w:val="yellow"/></w:rPr>"#), "{}", body(&out));
    for (word, mark) in [
        ("Plain", Mark::Italic),
        ("Plain", Mark::Underline),
        ("bold", Mark::Strike),
        ("bold and", Mark::Code),
        ("End", Mark::Color("#c9342b".into())),
        ("and", Mark::Link("https://b.example/?a=1&b=2".into())),
        ("End", Mark::Link("https://a.example/".into())),
    ] {
        edit(&f, |e| {
            select(e, word);
            e.toggle_mark(mark);
        })
        .unwrap();
    }
}

#[test]
fn links_stay_links() {
    let f = file(&[HEAD, MIXED, LAST].concat());
    let out = edit(&f, |e| replace(e, "and", "or")).unwrap();
    assert!(body(&out).contains(r#"<w:hyperlink r:id="web" w:tooltip="Tip">"#), "{}", body(&out));
    let out = edit(&f, |e| replace(e, "ite", "ites")).unwrap();
    assert!(body(&out).contains(r#"r:id="web""#), "{}", body(&out));
}

#[test]
fn paragraphs_come_go_and_change_their_kind() {
    let f = file(&[HEAD, MIXED, TABLE, LAST].concat());
    let out = edit(&f, |e| replace(e, "Title", "Title\nNext")).unwrap();
    assert!(body(&out).starts_with(HEAD), "{}", body(&out));
    let out = edit(&f, |e| replace(e, "Title", "Before\nTitle")).unwrap();
    assert!(
        body(&out).contains(r#"<w:t xml:space="preserve">Before</w:t></w:r></w:p><w:p w14:paraId="1A">"#),
        "старый абзац остаётся собой"
    );
    edit(&f, |e| replace(e, "End", "End\nmore\nand more")).unwrap();
    edit(&f, |e| replace(e, "Title\n", "")).unwrap();
    for block in [Block::Heading(1), Block::Heading(3), Block::Quote, Block::Code, Block::Bullet(0), Block::Bullet(2), Block::Numbered(1)] {
        let out = edit(&f, |e| {
            select(e, "End");
            e.set_block(block);
        })
        .unwrap_or_else(|e| panic!("{block:?}: {e}"));
        // Второе сохранение видит уже добавленные стили и списки.
        let again = edit(&out, |e| {
            replace(e, "End", "End\nmore");
            select(e, "Plain");
            e.set_block(block);
        });
        let again = again.unwrap_or_else(|e| panic!("{block:?}: {e}"));
        edit(&again, |e| {
            select(e, "End");
            e.set_block(Block::Paragraph);
        })
        .unwrap();
    }
}

#[test]
fn what_nimi_does_not_show_cannot_be_lost() {
    let pictured = format!("<w:p>{PICTURE}<w:r><w:t>Caption</w:t></w:r></w:p>");
    let f = file(&[HEAD, &pictured, TABLE, LAST].concat());
    let out = edit(&f, |e| replace(e, "Caption", "Label")).unwrap();
    assert!(body(&out).contains(PICTURE), "картинка рядом с правкой остаётся");
    assert_eq!(edit(&f, |e| replace(e, "Caption\n", "")).unwrap_err(), hidden());
    let mut t = open(&file(&TABLE.replacen("<w:p>", &format!("<w:p>{PICTURE}"), 1)));
    t.remove_table(t.anchors()[0].1);
    assert_eq!(patch(&t, file(&TABLE.replacen("<w:p>", &format!("<w:p>{PICTURE}"), 1))).unwrap_err(), hidden());
    edit(&f, |e| replace(e, "Caption", "Caption\nbetween")).unwrap();
    edit(&f, |e| replace(e, "\nEnd", "\nabove\nEnd")).unwrap();
    let field = r#"<w:p><w:r><w:t xml:space="preserve">Page </w:t></w:r><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText>PAGE</w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>7</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#;
    let out = edit(&file(field), |e| replace(e, "Page", "Sheet")).unwrap();
    assert!(body(&out).contains("instrText"));
}

#[test]
fn every_sample_can_be_edited_everywhere() {
    for d in crate::samples::all(0) {
        let bytes = d.export("").unwrap();
        let starts: Vec<usize> = d.edit.paragraphs().iter().map(|p| p.range.start).collect();
        for at in starts {
            edit(&bytes, |e| {
                e.set_caret(at);
                e.insert("Ы ");
            })
            .unwrap_or_else(|e| panic!("{} {at}: {e}", d.title));
        }
    }
}

/// Правит настоящий документ `$OFFICE/plan.docx`, чтобы его проверили другие программы.
#[test]
#[ignore = "нужен файл из другой программы"]
fn a_real_document() {
    let dir = std::path::PathBuf::from(std::env::var("OFFICE").unwrap());
    let out = edit(&std::fs::read(dir.join("plan.docx")).unwrap(), |e| {
        replace(e, "opening", "first");
        replace(e, "Second", "Second\nThird");
        replace(e, "Closing words.", "Closing words.\nTwo\nThree");
        select(e, "Three");
        e.set_block(Block::Numbered(0));
        select(e, "Two");
        e.set_block(Block::Quote);
        select(e, "Closing");
        e.toggle_mark(Mark::Link("https://example.com/".into()));
    });
    std::fs::write(dir.join("plan-edited.docx"), out.unwrap()).unwrap();
}

#[test]
fn cell_edits_preserve_the_rest_of_the_file() {
    let whole = [HEAD, TABLE, LAST].concat();
    let f = file(&whole);
    let mut t = open(&f);
    let id = t.anchors()[0].1;
    let cell = &mut t.tables.get_mut(id).unwrap().rows[0][1];
    cell.edit.set_selection(0, 1);
    cell.edit.insert("new\nline");
    cell.edit.set_selection(0, 3);
    face::set_align(&mut cell.edit, Align::End);
    face::change(&mut cell.edit, |f| {
        f.font = Some("Cambria".into());
        f.size = Some(25);
    });
    let out = patch(&t, f).unwrap();
    let xml = body(&out);
    let (a, b) = whole.split_once("<w:p><w:r><w:t>b</w:t></w:r></w:p>").unwrap();
    assert!(xml.starts_with(a) && xml.ends_with(b) && xml.contains("Cambria"), "{xml}");
    assert!(t.is_same(&open(&out)), "{xml}");
    let next = write(&t).unwrap();
    assert!(t.is_same(&open(&next)));
}

#[test]
fn tables_grow_and_shrink() {
    let mut f = file(&[HEAD, LAST].concat());
    for i in 0..6 {
        let mut t = open(&f);
        if i == 0 {
            t.edit.set_caret(2);
            t.insert_table(table::of_plain(&[vec!["one".into(), "two".into()], vec!["3".into(), "4".into()]]));
        } else {
            let id = t.anchors()[0].1;
            let a = t.tables.get_mut(id).unwrap();
            match i {
                1 => a.insert_row(1, 0),
                2 => a.insert_column(1, 0),
                3 => assert!(a.remove_columns(0..1)),
                4 => assert!(a.remove_rows(1..2)),
                _ => t.remove_table(id),
            }
        }
        f = patch(&t, f).unwrap();
        assert!(t.is_same(&open(&f)), "{i} {}", body(&f));
        assert!(body(&f).starts_with(HEAD) && body(&f).ends_with(LAST), "{i} {}", body(&f));
    }
}

#[test]
fn old_copies_do_not_overwrite_tables() {
    let tbl = TABLE.replace("<w:t>c</w:t></w:r></w:p></w:tc>", "<w:t>c</w:t></w:r></w:p></w:tc><w:tc><w:p/></w:tc>");
    let f = file(&[HEAD, &tbl, LAST].concat());
    let mut t = Text::new(TextEdit::new("Title\na | b\nc | \nNew"));
    t.edit.set_caret(1);
    t.edit.set_block(Block::Heading(1));
    t.old = true;
    let out = patch(&t, f.clone()).unwrap();
    assert!(body(&out).starts_with(&[HEAD, &tbl].concat()));
    assert!(t.is_same(&open(&out)));
    replace(&mut t.edit, "a | b", "a | x");
    assert!(patch(&t, f).is_err());
}

/// Набор документов Word, не созданных Ними. В папку проверок кладём только выбранные примеры.
#[test]
#[ignore = "нужны внешние docx в OFFICE и пустая папка OUT"]
fn real_word_tables() {
    let dir = std::path::PathBuf::from(std::env::var("OFFICE").unwrap());
    let out = std::path::PathBuf::from(std::env::var("OUT").unwrap());
    let mut checked = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if !path.extension().is_some_and(|e| e == "docx") {
            continue;
        }
        let raw = std::fs::read(&path).unwrap();
        let mut t = open(&raw);
        let xml = |bytes: Vec<u8>| {
            let mut p = Package::open(bytes).unwrap();
            let main = p.main().unwrap();
            p.text(&main).unwrap().unwrap()
        };
        let same = patch(&t, raw.clone()).unwrap();
        assert_eq!(xml(raw.clone()), xml(same), "{}", path.display());
        let Some((_, id)) = t.anchors().first().cloned() else { continue };
        let c = &mut t.tables.get_mut(id).unwrap().rows[0][0];
        c.edit.set_caret(c.edit.text.len());
        c.edit.insert(" Test");
        let n = c.edit.text.len();
        c.edit.set_selection(n - 4, n);
        face::change(&mut c.edit, |f| {
            f.size = Some(28);
            f.font = Some("Georgia".into());
        });
        face::set_align(&mut c.edit, Align::End);
        let saved = patch(&t, raw).unwrap_or_else(|e| panic!("{} {e}", path.display()));
        assert!(t.is_same(&open(&saved)), "{}", path.display());
        std::fs::write(out.join(path.file_name().unwrap()), saved).unwrap();
        checked += 1;
    }
    assert!(checked > 0);
}

#[test]
fn a_merged_cell_keeps_its_shading_widths_and_continuation() {
    let continuation = r#"<w:tr><w:tc><w:tcPr><w:gridSpan w:val="2"/><w:vMerge/></w:tcPr><w:p/></w:tc></w:tr>"#;
    let xml = format!(
        r#"<w:tbl><w:tblGrid><w:gridCol w:w="1800"/><w:gridCol w:w="3600"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:gridSpan w:val="2"/><w:vMerge w:val="restart"/><w:shd w:fill="EEFABB"/></w:tcPr>{LAST}</w:tc></w:tr>{continuation}</w:tbl>{LAST}"#
    );
    let f = file(&xml);
    let mut t = open(&f);
    let id = t.anchors()[0].1;
    let table = t.tables.get_mut(id).unwrap();
    assert_eq!(table.widths, [90., 180.]);
    assert_eq!(table.owner((1, 1)), (0, 0));
    assert_eq!(table.rows[0][0].span, (2, 2));
    assert_eq!(table.rows[0][0].fill, Some(0xeefabb));
    replace(&mut table.rows[0][0].edit, "End", "Changed");
    let out = patch(&t, f.clone()).unwrap();
    let (before, after) = xml.split_once(LAST).unwrap();
    assert!(body(&out).starts_with(before) && body(&out).ends_with(after));
    assert!(t.is_same(&open(&out)));
    assert!(t.is_same(&open(&write(&t).unwrap())));
    t.tables.get_mut(id).unwrap().insert_row(2, 0);
    assert!(patch(&t, f).is_err());
}
