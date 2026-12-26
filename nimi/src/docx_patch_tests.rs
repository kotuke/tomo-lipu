use rune::TextEdit;
use super::*;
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
            format!(r#"<w:styles {W}><w:style w:type="paragraph" w:default="1" w:styleId="a"><w:name w:val="Normal"/></w:style><w:style w:type="paragraph" w:styleId="1"><w:name w:val="heading 1"/></w:style></w:styles>"#),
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
    assert_eq!(p.text("word/media/image1.png").unwrap().unwrap(), Package::open(f).unwrap().text("word/media/image1.png").unwrap().unwrap());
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
    assert!(body(&out).contains(r#"<w:t xml:space="preserve">Before</w:t></w:r></w:p><w:p w14:paraId="1A">"#), "старый абзац остаётся собой");
    edit(&f, |e| replace(e, "End", "End\nmore\nand more")).unwrap();
    edit(&f, |e| replace(e, "Title\n", "")).unwrap();
    for block in [
        Block::Heading(1),
        Block::Heading(3),
        Block::Quote,
        Block::Code,
        Block::Bullet(0),
        Block::Bullet(2),
        Block::Numbered(1),
    ] {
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
    assert_eq!(edit(&f, |e| replace(e, "a | b", "a | x")).unwrap_err(), locked());
    assert_eq!(edit(&f, |e| replace(e, "a | b\n", "")).unwrap_err(), locked());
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
