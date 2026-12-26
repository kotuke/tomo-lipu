use crate::Text;
use crate::face::{Align, Face, face_at, paragraphs};
use crate::table::Table;
use rune::Block;

fn table(t: &Text) -> &Table {
    let anchors = t.anchors();
    assert_eq!(anchors.len(), 1);
    let table = t.tables.get(anchors[0].1).unwrap();
    assert!(table.is_sound());
    table
}

fn exported(t: &Text) -> Text {
    let bytes = crate::docx::write(t).unwrap();
    let import = crate::docx::read(bytes).unwrap().remove(0);
    assert!(import.notes.into_notes().is_empty());
    import.body
}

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
        );
        assert!(d.notes.into_notes().is_empty(), "{ext}");
        for body in [&d.body, &exported(&d.body)] {
            let html = body.edit.to_html();
            assert!(html.starts_with(want), "{ext}: {html}");
            assert!(html.ends_with("<p><span style=\"color:#cc0000\">Красный</span> конец</p>"), "{ext}: {html}");
            let t = table(body);
            assert!(t.lined, "{ext}");
            assert_eq!(t.rows.len(), 2);
            assert_eq!(t.columns(), 2);
            assert!((t.widths[0] - 48.1).abs() < 0.1, "{ext}: {:?}", t.widths);
            assert!((t.widths[1] - 40.55).abs() < 0.1, "{ext}: {:?}", t.widths);
            assert_eq!(t.to_plain(0..2, 0..2).replace('\u{a0}', " "), "Аренда\t90 000\nРеклама\t35 000");
            let base = body.styles.of(Block::Paragraph);
            assert_eq!((&*base.font, base.size), ("Liberation Serif", 24), "{ext}");
            let head = body.styles.of(Block::Heading(1));
            assert_eq!((&*head.font, head.size), ("Liberation Sans", 48), "{ext}");
        }
    }
}

#[test]
fn a_name_does_not_decide_the_format() {
    let text = |b: &[u8]| super::read(b.to_vec()).map(|mut d| d.remove(0).body.edit.text.clone());
    let word = crate::docx::write(&crate::Text::new(rune::TextEdit::new("новый"))).unwrap();
    assert_eq!(text(&word).unwrap(), "новый");
    let page =
        shelf::encoding::Encoding::Cyrillic.encode("<html><meta charset=\"windows-1251\"><body><p>страница</p></body></html>").unwrap();
    assert_eq!(text(&page).unwrap().trim(), "страница");
    assert!(text(b"just text").is_err());
    let html = b"<html><body><p>before</p><table><tr><td>sum</td><td>42</td></tr></table></body></html>";
    let body = super::read(html.to_vec()).unwrap().remove(0).body;
    assert_eq!(table(&body).rows[0][1].edit.text, "42");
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
    assert_eq!(text, "<h1>Привет</h1><p>Мир <span style=\"color:#0000ff\">blue</span> <code>code</code><br>—\u{a0}</p><hr>");
    assert_eq!(notes, ["1 footnote was left out."]);
    // Списки прежних версий и таблица, соседние строки которой это одна таблица.
    let rtf = format!(
        r"{head}\pard{{\pntext\'b7}}{{\*\pn\pnlvlblt}}one\par two\par\pard\trowd\intbl a\par b\cell c\cell\row\intbl d\cell\cell\row\pard end\par}}"
    );
    let d = crate::rtf::read(rtf.as_bytes()).unwrap().remove(0);
    let html = d.body.edit.to_html();
    assert!(html.starts_with("<ul><li>one</li><li>two</li></ul>"));
    assert!(html.ends_with("<p>end</p>"));
    let t = table(&d.body);
    assert_eq!(t.rows[0][0].edit.to_html(), "<p>a</p><p>b</p>");
    assert_eq!(t.rows[0][1].edit.text, "c");
    assert_eq!(t.rows[1][0].edit.text, "d");
    assert!(t.rows[1][1].edit.text.is_empty());
    assert!(d.notes.into_notes().is_empty());
}

fn styled_table(body: &Text) {
    let t = table(body);
    assert_eq!(t.widths, [72.0, 36.0, 36.0]);
    assert_eq!(t.rows.len(), 2);
    assert_eq!(t.rows[0][0].span, (2, 1));
    assert_eq!(t.rows[0][0].fill, Some(0x12_3456));
    assert_eq!(t.rows[0][1].span, (1, 2));
    assert_eq!(t.rows[1][1].edit.text, "x");
    assert_eq!(t.rows[1][2].edit.text, "x");
    let content = &t.rows[0][0].edit;
    assert_eq!(content.text, "top\nnext");
    assert_eq!(face_at(content, 0), Face { font: Some("Georgia".into()), size: Some(25), align: Align::Center, color: None });
    assert_eq!(paragraphs(content)[1].align, Align::End);
    assert_eq!(paragraphs(&body.edit)[0].align, Align::Justify);
}

#[test]
fn doc_uses_the_row_shading_and_paragraph_alignment() {
    // У образца LibreOffice есть SHD с автоматической заливкой и оба варианта
    // выравнивания. Меняем именно эти свойства, не трогая расположение данных.
    let mut doc = FILES[0].1.to_vec();
    let shd = [0x12, 0xD6, 20, 0, 0, 0, 255, 0, 0, 0, 255];
    let align = [0x03, 0x24, 0, 0x61, 0x24, 0];
    let mut changed = 0;
    for i in 0..doc.len() - shd.len() {
        if doc[i..].starts_with(&shd) {
            doc[i + 7..i + 11].copy_from_slice(&[0x12, 0x34, 0x56, 0]);
            changed += 1;
        }
        if doc[i..].starts_with(&align) {
            doc[i + 5] = 2;
        }
    }
    assert_eq!(changed, 2);
    let body = crate::doc::read(&doc).unwrap().remove(0).body;
    for body in [&body, &exported(&body)] {
        for row in &table(body).rows {
            assert_eq!(row[0].fill, Some(0x12_3456));
            assert_eq!(row[1].fill, None);
            assert_eq!(paragraphs(&row[0].edit)[0].align, Align::End);
        }
    }
}

#[test]
fn rtf_restores_the_font_after_a_group() {
    let bytes = br"{\rtf1\deff0{\fonttbl{\f0 Arial;}{\f1 Georgia;}}\pard a{\f1\fs29 b}c\par}";
    let body = crate::rtf::read(bytes).unwrap().remove(0).body;
    for body in [&body, &exported(&body)] {
        assert_eq!(face_at(&body.edit, 0), Face::default());
        assert_eq!(face_at(&body.edit, 1), Face { font: Some("Georgia".into()), size: Some(29), ..Face::default() });
        assert_eq!(face_at(&body.edit, 2), Face::default());
    }
}

#[test]
fn rtf_preserves_merged_cells_and_formatting() {
    let bytes = br"{\rtf1\deff0{\fonttbl{\f0 Arial;}{\f1 Georgia;}}{\colortbl;\red18\green52\blue86;}
{\stylesheet{\s0\f0\fs22 Normal;}{\s1\sbasedon0\qc\f1\fs25 Header;}}
\pard\qj before\par
\trowd\trleft-100\clvmgf\clcbpat1\cellx1340\clmgf\cellx2060\clmrg\cellx2780
\pard\intbl\s1 top\par\pard\intbl\qr next\cell\pard\intbl wide\cell\cell\row
\trowd\clvmrg\cellx1440\cellx2160\cellx2880\pard\intbl\cell x\cell x\cell\row\pard after}";
    let body = crate::rtf::read(bytes).unwrap().remove(0).body;
    styled_table(&body);
    styled_table(&exported(&body));
}

fn odt(xml: &str) -> Result<Vec<shelf::Imported<Text>>, String> {
    let part = shelf::ooxml::Part { path: "content.xml", content_type: "text/xml", xml: xml.to_owned() };
    super::read(shelf::ooxml::build(&[part], "").unwrap())
}

#[test]
fn odt_preserves_merged_cells_and_formatting() {
    let xml = r##"<document><automatic-styles>
        <style name="A" family="table-column"><table-column-properties column-width="1in"/></style>
        <style name="B" family="table-column"><table-column-properties column-width="1.27cm"/></style>
        <style name="C" family="table-cell"><table-cell-properties background-color="#123456"/></style>
        <style name="J" family="paragraph"><paragraph-properties text-align="justify"/></style>
        <style name="TitleRow" family="paragraph"><paragraph-properties text-align="center"/><text-properties font-size="10pt"/></style>
        <style name="Right" family="paragraph"><paragraph-properties text-align="end"/></style>
        <style name="Label" family="text"><text-properties font-family="'Georgia', Arial" font-size="125%"/></style>
        </automatic-styles><body><text><p style-name="J">before</p>
        <table><table-column style-name="A"/><table-column style-name="B" number-columns-repeated="2"/>
        <table-header-rows><table-row><table-cell number-rows-spanned="2" style-name="C">
        <p style-name="TitleRow"><span style-name="Label">top</span></p><p style-name="Right">next</p></table-cell>
        <table-cell number-columns-spanned="2"><p>wide</p></table-cell><covered-table-cell/></table-row></table-header-rows>
        <table-row><covered-table-cell/><table-cell number-columns-repeated="2"><p>x</p></table-cell></table-row>
        </table><p>after</p></text></body></document>"##;
    let body = odt(xml).unwrap().remove(0).body;
    styled_table(&body);
    styled_table(&exported(&body));
    assert!(odt(&xml.replace("number-columns-repeated=\"2\"", "number-columns-repeated=\"999999999\"")).is_err());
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
                std::fs::write(dir.join("out").join(format!("{name}.txt")), d.body.plain()).unwrap();
                let mut html = String::new();
                let mut from = 0;
                for (r, id) in d.body.anchors() {
                    let t = d.body.tables.get(id).unwrap();
                    html += &crate::face::html_range(e, from..r.start);
                    html += &t.to_html(0..t.rows.len(), 0..t.columns());
                    from = r.end;
                }
                html += &crate::face::html_range(e, from..e.text.len());
                std::fs::write(dir.join("out").join(format!("{name}.html")), html).unwrap();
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
        let anchors = t.anchors();
        let tables = anchors.iter().filter_map(|(_, id)| t.tables.get(*id));
        let cells = tables.flat_map(|t| t.cells().map(|(_, c)| &c.edit));
        let plain = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>();
        std::iter::once(&t.edit)
            .chain(cells)
            .flat_map(|e| e.paragraphs().into_iter().map(move |p| (e, p)))
            .map(|(e, p)| {
                let bold = |m: &rune::Mark| {
                    e.marks()
                        .iter()
                        .filter(|x| x.mark == *m && x.start < p.range.end && x.end > p.range.start)
                        .map(|x| plain(&e.text[x.start.max(p.range.start)..x.end.min(p.range.end)]))
                        .collect::<String>()
                };
                (
                    plain(&e.text[p.range.clone()]),
                    crate::text::block_name(p.block),
                    format!("Ж[{}] К[{}]", bold(&rune::Mark::Bold), bold(&rune::Mark::Italic)),
                )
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
                println!(
                    "   {}: {} {} | {} {}",
                    l.0.chars().take(40).collect::<String>(),
                    l.1,
                    l.2.chars().take(60).collect::<String>(),
                    other[0].1,
                    other[0].2.chars().take(60).collect::<String>()
                );
            }
        }
    }
    println!("{name}: СТРОЕНИЕ абзацев {} и {}, узнано {known}, иначе {wrong}", a.len(), b.len());
}
