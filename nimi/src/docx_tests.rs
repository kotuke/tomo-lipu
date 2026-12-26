use rune::TextEdit;
use shelf::Body;

use super::*;

/// Документ из готового XML: так проверяется то, чего сами мы не пишем.
fn open(body: &str, styles: &str, numbering: &str) -> (Text, Vec<String>) {
    let wrap = |root: &str, xml: &str| format!(r#"<w:{root} xmlns:w="w" xmlns:r="r" xmlns:m="m" xmlns:v="v">{xml}</w:{root}>"#);
    let parts = [
        Part { path: "word/document.xml", content_type: "d", xml: wrap("document", &format!("<w:body>{body}</w:body>")) },
        Part { path: "word/styles.xml", content_type: "s", xml: wrap("styles", styles) },
        Part { path: "word/numbering.xml", content_type: "n", xml: wrap("numbering", numbering) },
        Part { path: "word/header1.xml", content_type: "h", xml: wrap("hdr", "<w:p><w:r><w:t>Top</w:t></w:r></w:p>") },
    ];
    let rels = format!(
        r#"<Relationship Id="a" Type="{RELS}/styles" Target="styles.xml"/><Relationship Id="b" Type="{RELS}/numbering" Target="numbering.xml"/><Relationship Id="ok" Type="{RELS}/hyperlink" Target="https://a.example/?a=1&amp;b=2" TargetMode="External"/><Relationship Id="bad" Type="{RELS}/hyperlink" Target="file:///etc/hosts" TargetMode="External"/>"#
    );
    let mut docs = read(ooxml::build(&parts, &rels).unwrap()).unwrap();
    let d = docs.remove(0);
    (d.body, d.notes.into_notes())
}

fn p(style: &str, text: &str) -> String {
    format!(r#"<w:p><w:pPr><w:pStyle w:val="{style}"/></w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>"#)
}

fn item(num: u8, level: u8, text: &str) -> String {
    format!(r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="{num}"/></w:numPr></w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>"#)
}

fn marked(t: &Text) -> Vec<(&str, Mark)> {
    t.edit
        .marks()
        .iter()
        .filter(|m| Face::of_mark(&m.mark).is_none_or(|f| f.color.is_some()))
        .map(|m| (&t.edit.text[m.start..m.end], m.mark.clone()))
        .collect()
}

fn assert_round_trip(t: &Text) {
    let mut docs = read(write(t).unwrap()).unwrap();
    let back = docs.remove(0);
    assert!(back.notes.clone().into_notes().is_empty());
    assert_eq!(back.body.edit.text, t.edit.text);
    assert_eq!(back.body.edit.paragraphs(), t.edit.paragraphs());
    assert_eq!(back.body.edit.marks(), t.edit.marks());
    assert_eq!(back.body.revision(), t.revision());
}

#[test]
fn every_sample_and_every_kind_of_formatting_comes_back() {
    for d in crate::samples::all(0) {
        assert_round_trip(&d);
    }
    assert_round_trip(&Text::default());
    assert_round_trip(&Text::new(TextEdit::from_html_with_color(concat!(
        "<h1>Заголовок</h1><h5>Мелкий</h5><p>Обычный <b>жир<i>ный</i></b> <u>u</u> <del>s</del> <code>c &lt;d&gt;</code> ",
        "<a href=\"https://a.example/?q=1&amp;r=2\">ссы<b>лка</b> 🫐</a> <span style=\"color:#c9342b\">цвет</span><br><b>перенос</b></p>",
        "<p></p><ul><li>раз<ul><li>два</li></ul></li></ul><ol><li>три<ol><li>a</li></ol></li><li>b<ol><li>c</li></ol></li></ol>",
        "<p>между</p><ol><li>снова</li></ol><blockquote>цитата</blockquote><hr><pre><code>let x = 1;\n\ty</code></pre><p>конец</p>",
    ))));
}

#[test]
fn styles_are_known_by_their_names_in_any_language() {
    let styles = concat!(
        r#"<w:style w:default="1" w:styleId="a"><w:name w:val="Normal"/><w:rPr><w:b/></w:rPr></w:style>"#,
        r#"<w:style w:styleId="1"><w:name w:val="heading 1"/><w:basedOn w:val="a"/><w:rPr><w:b/><w:color w:val="2F5496"/></w:rPr></w:style>"#,
        r#"<w:style w:styleId="mine"><w:name w:val="Мой"/><w:basedOn w:val="1"/></w:style>"#,
        r#"<w:style w:styleId="lvl"><w:name w:val="Part"/><w:pPr><w:outlineLvl w:val="2"/></w:pPr></w:style>"#,
        r#"<w:style w:styleId="q"><w:name w:val="Intense Quote"/><w:rPr><w:i/></w:rPr></w:style>"#,
        r#"<w:style w:styleId="warn"><w:name w:val="Warning"/><w:rPr><w:b/><w:color w:val="C00000"/></w:rPr></w:style>"#,
        r#"<w:style w:styleId="x"><w:name w:val="X"/><w:basedOn w:val="y"/></w:style><w:style w:styleId="y"><w:name w:val="Y"/><w:basedOn w:val="x"/></w:style>"#,
    );
    let body =
        [("1", "A"), ("mine", "B"), ("lvl", "C"), ("q", "D"), ("warn", "E"), ("x", "F"), ("Heading2", "G"), ("Title", "H"), ("a", "I")]
            .map(|(s, t)| p(s, t))
            .concat();
    let (t, notes) = open(&body, styles, "");
    use Block::*;
    assert_eq!(t.edit.blocks(), [Heading(1), Heading(1), Heading(3), Quote, Paragraph, Paragraph, Heading(2), Heading(1), Paragraph]);
    assert_eq!(marked(&t), [("E", Mark::Bold), ("E", Mark::Color("#c00000".into()))]);
    assert!(notes.is_empty());
}

#[test]
fn lists_keep_levels_and_changed_numbers_are_reported() {
    let numbering = concat!(
        r#"<w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:numFmt w:val="decimal"/></w:lvl><w:lvl w:ilvl="1"><w:numFmt w:val="lowerLetter"/></w:lvl></w:abstractNum>"#,
        r#"<w:abstractNum w:abstractNumId="1"><w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/></w:lvl><w:lvl w:ilvl="6"><w:numFmt w:val="bullet"/></w:lvl></w:abstractNum>"#,
        r#"<w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num><w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num>"#,
        r#"<w:num w:numId="3"><w:abstractNumId w:val="0"/><w:lvlOverride w:ilvl="0"><w:startOverride w:val="1"/></w:lvlOverride></w:num>"#,
    );
    let styles = concat!(
        r#"<w:style w:styleId="LB2"><w:name w:val="List Bullet 2"/><w:pPr><w:numPr><w:numId w:val="2"/></w:numPr></w:pPr></w:style>"#,
        r#"<w:style w:styleId="LB3"><w:name w:val="List Bullet 3"/></w:style>"#,
    );
    let body = [
        item(1, 0, "1"),
        item(1, 1, "a"),
        item(1, 0, "2"),
        p("none", "text"),
        item(1, 0, "3"),
        p("none", "text"),
        item(3, 0, "1"),
        item(2, 6, "deep"),
        p("LB2", "second"),
        p("LB3", "third"),
        item(0, 0, "off"),
        item(9, 0, "missing"),
    ]
    .concat();
    let (t, notes) = open(&body, styles, numbering);
    use Block::*;
    assert_eq!(
        t.edit.blocks(),
        [
            Numbered(0),
            Numbered(1),
            Numbered(0),
            Paragraph,
            Numbered(0),
            Paragraph,
            Numbered(0),
            Bullet(3),
            Bullet(1),
            Bullet(2),
            Paragraph,
            Paragraph,
        ]
    );
    assert_eq!(notes, ["1 list number changed."]);
}

#[test]
fn runs_links_and_fields_are_read() {
    let body = concat!(
        r#"<w:p><w:r><w:t xml:space="preserve">a </w:t></w:r><w:r><w:rPr><w:b/><w:i w:val="0"/><w:u w:val="none"/><w:color w:val="FFFFFF"/></w:rPr><w:t> bold </w:t></w:r>"#,
        r#"<w:r><w:tab/><w:t>x</w:t><w:br/><w:t>y</w:t><w:br w:type="page"/><w:noBreakHyphen/></w:r><w:r><w:rPr><w:vanish/></w:rPr><w:t>hidden</w:t></w:r></w:p>"#,
        r#"<w:p><w:hyperlink r:id="ok" w:anchor="top"><w:r><w:rPr><w:color w:val="0563C1"/><w:u w:val="single"/></w:rPr><w:t>link</w:t></w:r></w:hyperlink>"#,
        r#"<w:hyperlink r:id="bad"><w:r><w:t>file</w:t></w:r></w:hyperlink><w:hyperlink w:anchor="toc"><w:r><w:t>toc</w:t></w:r></w:hyperlink></w:p>"#,
        r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText>HYPERLINK "https://b.example"</w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r>"#,
        r#"<w:r><w:rPr><w:rFonts w:ascii="Menlo"/></w:rPr><w:t>field</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r><w:r><w:t>after</w:t></w:r></w:p>"#,
    );
    let (t, notes) = open(body, "", "");
    assert_eq!(t.edit.text, "a bold\tx\ny\u{2011}\nlinkfiletoc\nfieldafter");
    assert_eq!(t.edit.soft_breaks(), [1]);
    assert_eq!(
        marked(&t),
        [
            ("bold", Mark::Bold),
            ("link", Mark::Link("https://a.example/?a=1&b=2#top".into())),
            ("field", Mark::Code),
            ("field", Mark::Link("https://b.example".into())),
        ]
    );
    assert_eq!(face::face_at(&t.edit, t.edit.text.find("field").unwrap()).font.as_deref(), Some("Menlo"));
    assert_eq!(notes, ["1 link became plain text."]);
}

#[test]
fn text_of_unsupported_things_stays_and_the_rest_is_reported() {
    let r = |t: &str| format!("<w:r><w:t>{t}</w:t></w:r>");
    let cell = |t: &str| format!("<w:tc><w:p>{}</w:p><w:p>{}</w:p></w:tc>", r(t), r("+"));
    let body = format!(
        concat!(
            "<w:tbl><w:tr>{}{}</w:tr><w:tr><w:tc><w:p/></w:tc>{}</w:tr></w:tbl>",
            "<w:sdt><w:sdtContent><w:p>{}<w:ins>{}</w:ins><w:del><w:r><w:delText>gone</w:delText></w:r></w:del></w:p></w:sdtContent></w:sdt>",
            "<w:p><w:r><w:drawing/></w:r><w:r><w:footnoteReference w:id=\"1\"/></w:r><m:oMath><m:r><m:t>E=m</m:t></m:r></m:oMath></w:p>",
            "<w:p><w:r><w:pict><v:rect o:hr=\"t\" xmlns:o=\"o\"/></w:pict></w:r></w:p>",
            "<w:p><w:pPr><w:pBdr><w:bottom w:val=\"single\"/></w:pBdr></w:pPr></w:p>",
        ),
        cell("a"),
        cell("b"),
        cell("c"),
        r("in"),
        r("new"),
    );
    let (t, notes) = open(&body, "", "");
    assert_eq!(t.plain(), "a\n+\nb\n+\n\nc\n+\ninnew\nE=m\n\n");
    assert_eq!(t.edit.blocks()[3..], [Block::Rule, Block::Rule]);
    assert_eq!(
        notes,
        [
            "2 tracked changes were accepted.",
            "1 image or object was left out.",
            "1 footnote was left out.",
            "1 equation became plain text.",
        ]
    );
}

#[test]
fn broken_documents_are_refused() {
    let part = |xml: &str| Part { path: "word/document.xml", content_type: "d", xml: xml.into() };
    assert!(read(ooxml::build(&[part("<workbook/>")], "").unwrap()).err().unwrap().contains("Word"));
    assert!(read(ooxml::build(&[part("<document/>")], "").unwrap()).is_err());
    let good = write(&crate::samples::all(0)[0]).unwrap();
    for cut in (0..good.len()).step_by(97) {
        let _ = read(good[..cut].to_vec());
    }
}

#[test]
fn theme_and_style_chain_determine_the_font_and_alignment() {
    let parts = [
        Part {path:"word/document.xml",content_type:"d",xml:format!(r#"<w:document xmlns:w="w"><w:body>{}</w:body></w:document>"#,p("sub","Hello"))},
        Part {path:"word/styles.xml",content_type:"s",xml: r#"<w:styles xmlns:w="w"><w:style w:styleId="base" w:default="1" w:type="paragraph"><w:name w:val="Normal"/><w:rPr><w:rFonts w:ascii="Old" w:asciiTheme="minorHAnsi"/><w:sz w:val="23"/></w:rPr></w:style><w:style w:styleId="sub"><w:name w:val="Example"/><w:basedOn w:val="base"/><w:pPr><w:jc w:val="both"/></w:pPr><w:rPr><w:rFonts w:asciiTheme="majorAscii"/></w:rPr></w:style></w:styles>"#.into()},
        Part {path:"word/theme/theme1.xml",content_type:"t",xml:r#"<a:theme xmlns:a="a"><a:themeElements><a:fontScheme><a:majorFont><a:latin typeface="Custom Heading"/></a:majorFont><a:minorFont><a:latin typeface="Custom Body"/></a:minorFont></a:fontScheme></a:themeElements></a:theme>"#.into()},
    ];
    let rels = format!(
        r#"<Relationship Id="s" Type="{RELS}/styles" Target="styles.xml"/><Relationship Id="t" Type="{RELS}/theme" Target="theme/theme1.xml"/>"#
    );
    let text = read(ooxml::build(&parts, &rels).unwrap()).unwrap().remove(0).body;
    let base = text.styles.of(Block::Paragraph);
    assert_eq!(base.font, "Custom Body");
    assert_eq!(base.size, 23);
    assert_eq!(face::face_at(&text.edit, 0).font.as_deref(), Some("Custom Heading"));
    assert_eq!(face::paragraphs(&text.edit)[0].align, Align::Justify);
}
