use super::*;
use crate::formula::Range;

const NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const STYLES: &str = concat!(
    r#"<numFmts count="1"><numFmt numFmtId="170" formatCode="[h]:mm"/></numFmts>"#,
    r#"<fonts count="2" x14ac:knownFonts="1"><font><sz val="11"/><color theme="1"/><name val="Calibri"/></font><font><b/><sz val="14"/><color rgb="FFFF0000"/><name val="Georgia"/></font></fonts>"#,
    r#"<fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills>"#,
    r#"<cellXfs count="3"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="4" fontId="1" fillId="0" borderId="7" xfId="0" applyAlignment="1"><alignment vertical="top" wrapText="1"/></xf><xf numFmtId="170" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs>"#,
);
const ONE: &str = concat!(
    r#"<dimension ref="A1:D6"/><cols><col min="1" max="3" width="10" style="0" customWidth="1"/></cols><sheetData>"#,
    r#"<row r="1" spans="1:4" ht="30" customHeight="1"><c r="A1" s="1" t="s"><v>0</v></c><c r="C1" s="1"><v>5</v></c></row>"#,
    r#"<row r="2"><c r="A2"><v>1</v></c><c r="B2"><f t="shared" ref="B2:B4" si="0">A2*Other!$A$1+10</f><v>11</v></c></row>"#,
    r#"<row r="3"><c r="A3"><v>2</v></c><c r="B3"><f t="shared" si="0"/><v>12</v></c></row>"#,
    r#"<row r="4"><c r="A4"><v>3</v></c><c r="B4"><f t="shared" si="0"/><v>13</v></c><c r="D4" s="2"><v>1.5</v></c></row>"#,
    r#"<row r="5"><c r="A5"><f>SUM(A2:A4)</f><v>6</v></c><c r="B5"><f>XLOOKUP(1,A2:A4,A2:A4)</f><v>1</v></c></row>"#,
    r#"<row r="7"/></sheetData><mergeCells count="1"><mergeCell ref="C7:D8"/></mergeCells><drawing r:id="d"/>"#,
);
const TWO: &str = r#"<sheetData><row r="1"><c r="A1"><v>1</v></c><c r="B1"><f>One!A5</f><v>6</v></c></row></sheetData>"#;

fn at(s: &str) -> Pos {
    Pos::parse(s).unwrap()
}

fn file_with(one: &str) -> Vec<u8> {
    let part = |path, content_type, xml: String| Part { path, content_type, xml };
    let sheet = |xml: &str| format!(r#"<worksheet xmlns="{NS}" xmlns:r="{RELS}">{xml}</worksheet>"#);
    let parts = [
        part("xl/workbook.xml", "w", format!(r#"<workbook xmlns="{NS}" xmlns:r="{RELS}"><sheets><sheet name="One" sheetId="1" r:id="a"/><sheet name="Other" sheetId="2" r:id="b"/></sheets><definedNames><definedName name="x">One!$A$1</definedName></definedNames><calcPr calcId="191029"/><extLst/></workbook>"#)),
        part("xl/worksheets/sheet1.xml", "s", sheet(one)),
        part("xl/worksheets/sheet2.xml", "s", sheet(TWO)),
        part("xl/styles.xml", "st", format!(r#"<styleSheet xmlns="{NS}" xmlns:x14ac="x">{STYLES}</styleSheet>"#)),
        part("xl/sharedStrings.xml", "ss", format!(r#"<sst xmlns="{NS}"><si><t>Name</t></si></sst>"#)),
        part("xl/calcChain.xml", "cc", format!(r#"<calcChain xmlns="{NS}"><c r="B2" i="1"/></calcChain>"#)),
    ];
    let rel = |id: &str, kind: &str, to: &str| format!(r#"<Relationship Id="{id}" Type="{RELS}/{kind}" Target="{to}"/>"#);
    let rels = [
        rel("a", "worksheet", "worksheets/sheet1.xml"),
        rel("b", "worksheet", "worksheets/sheet2.xml"),
        rel("c", "styles", "styles.xml"),
        rel("d", "sharedStrings", "sharedStrings.xml"),
        rel("e", "calcChain", "calcChain.xml"),
    ];
    ooxml::build(&parts, &rels.concat()).unwrap()
}

fn file() -> Vec<u8> {
    file_with(ONE)
}

fn open(bytes: &[u8]) -> Book {
    read(bytes.to_vec()).unwrap().into_iter().find(|d| d.place == "One").unwrap().body
}

fn part(bytes: &[u8], path: &str) -> String {
    Package::open(bytes.to_vec()).unwrap().text(path).unwrap().unwrap_or_default()
}

fn sheet(bytes: &[u8]) -> String {
    part(bytes, "xl/worksheets/sheet1.xml")
}

fn edit(bytes: &[u8], f: impl FnOnce(&mut Book)) -> Result<Vec<u8>, String> {
    let mut b = open(bytes);
    f(&mut b);
    let out = patch(&b, bytes.to_vec(), "One")?;
    let back = open(&out);
    for p in positions(&b, &back) {
        assert_eq!(back.sheet.display(p), b.sheet.display(p), "{p}");
    }
    assert!(is_same(&back, &b));
    Ok(out)
}

#[test]
fn an_untouched_sheet_is_not_changed_at_all() {
    let f = file();
    let out = edit(&f, |_| {}).unwrap();
    for p in ["xl/workbook.xml", "xl/worksheets/sheet1.xml", "xl/styles.xml", "xl/calcChain.xml"] {
        assert_eq!(part(&out, p), part(&f, p));
    }
}

#[test]
fn a_new_value_keeps_the_look_and_refreshes_what_depends_on_it() {
    let f = file();
    let out = edit(&f, |b| b.sheet.set(at("A2"), "10")).unwrap();
    let now = sheet(&out);
    let old = sheet(&f);
    let expected = old
        .replace(r#"<c r="A2"><v>1</v></c>"#, r#"<c r="A2" s="0"><v>10</v></c>"#)
        .replace(r#"<c r="A5"><f>SUM(A2:A4)</f><v>6</v></c>"#, r#"<c r="A5" s="0"><f>SUM(A2:A4)</f><v>15</v></c>"#);
    assert_eq!(now, expected, "формулы, которых Leko не знает, остаются формулами");
    assert!(part(&out, "xl/workbook.xml").contains(r#"<calcPr calcId="191029" fullCalcOnLoad="1"/><extLst/>"#));
    assert_eq!(part(&out, "xl/worksheets/sheet2.xml"), part(&f, "xl/worksheets/sheet2.xml"));
    assert!(!part(&out, "xl/calcChain.xml").is_empty(), "набор формул прежний");
    let out = edit(&f, |b| b.sheet.set(at("A1"), "Имя & <co>")).unwrap();
    assert!(sheet(&out).contains(r#"<c r="A1" s="1" t="inlineStr"><is><t>Имя &amp; &lt;co&gt;</t></is></c><c r="C1" s="1">"#));
}

#[test]
fn the_first_cell_of_a_shared_formula_lets_the_others_go() {
    let out = edit(&file(), |b| b.sheet.set(at("B2"), "7")).unwrap();
    let now = sheet(&out);
    assert!(now.contains("<f>A3*Other!$A$1+10</f><v>12</v>") && now.contains("<f>A4*Other!$A$1+10</f>"), "{now}");
    assert!(!now.contains("shared"));
    assert!(part(&out, "xl/calcChain.xml").is_empty());
    assert!(!part(&out, "xl/_rels/workbook.xml.rels").contains("calcChain"));
    assert!(!part(&out, "[Content_Types].xml").contains("calcChain"));
    edit(&file(), |b| b.sheet.set(at("B3"), "=a3+1")).unwrap();
}

#[test]
fn styles_change_only_where_asked() {
    let one = |p: &str| Range::new(at(p), at(p));
    let f = file();
    let out = edit(&f, |b| b.sheet.restyle(one("C1"), |s| s.italic = true)).unwrap();
    let styles = part(&out, "xl/styles.xml");
    assert!(styles.contains(r#"<font><i/><b/><sz val="14"/><color rgb="FFFF0000"/><name val="Georgia"/></font></fonts>"#), "{styles}");
    assert!(styles.contains(r#"<cellXfs count="4">"#) && styles.contains(r#"borderId="7""#));
    assert!(styles.contains(r#"<fonts x14ac:knownFonts="1" count="3">"#));
    assert!(sheet(&out).contains(r#"<c r="C1" s="3"><v>5</v></c>"#), "{}", sheet(&out));
    edit(&out, |b| b.sheet.restyle(one("C1"), |s| s.italic = false)).unwrap();
    let changes: [fn(&mut Style); 8] = [
        |s| s.bold = false,
        |s| s.color = None,
        |s| s.color = Some(0x123456),
        |s| s.fill = Some(0xABCDEF),
        |s| s.align = Some(HAlign::Center),
        |s| s.format = Format::Currency(Currency::Rub),
        |s| s.format = Format::Percent(1),
        |s| s.format = Format::Date,
    ];
    for (i, f) in changes.into_iter().enumerate() {
        for p in ["C1", "A2", "B3", "A5", "F9", "C2"] {
            // Незнакомую формулу Leko показывает числом, а даты в нём считаются иначе: такое сохранение
            // остановит сверка перед записью.
            if (i, p) == (7, "B3") {
                continue;
            }
            edit(&file(), |b| b.sheet.restyle(one(p), f)).unwrap_or_else(|e| panic!("{p}: {e}"));
        }
    }
}

#[test]
fn new_cells_and_rows_stand_in_order() {
    let out = edit(&file(), |b| {
        for (p, v) in [("B1", "x"), ("D1", "=C1*2"), ("Z6", "1"), ("A7", "3"), ("A9", "Jan 5, 2026"), ("B9", "TRUE")] {
            b.sheet.set(at(p), v);
        }
    })
    .unwrap();
    let xml = sheet(&out);
    let root = parse(&xml).unwrap();
    let all: Vec<Pos> = rows(&root).iter().flat_map(|r| r.cells.iter().map(|(p, _)| *p)).collect();
    assert!(all.is_sorted() && rows(&root).iter().map(|r| r.number).eq([1, 2, 3, 4, 5, 6, 7, 9]), "{xml}");
    assert!(xml.contains(r#"<row r="1" ht="30" customHeight="1">"#) && !xml.contains("dimension"));
    let empty = file_with("<sheetData/>");
    let mut b = Book::default();
    b.sheet.set(at("B2"), "hi");
    let out = patch(&b, empty, "One").unwrap();
    assert!(sheet(&out).contains(r#"<sheetData><row r="2"><c r="B2" s="0" t="inlineStr">"#));
}

#[test]
fn clocks_become_plain_numbers_when_retyped() {
    edit(&file(), |b| b.sheet.set(at("D4"), "12")).unwrap();
    edit(&file(), |b| b.sheet.set(at("D4"), "")).unwrap();
    edit(&file(), |b| b.sheet.set(at("D4"), "11:00")).unwrap();
}

#[test]
fn widths_split_a_group_of_columns() {
    let out = edit(&file(), |b| {
        b.widths[1] = 140.0;
        b.widths[5] = 70.0;
    })
    .unwrap();
    let now = open(&out);
    assert_eq!((now.widths[0], now.widths[1], now.widths[2], now.widths[5]), (70.0, 140.0, 70.0, 70.0));
    let xml = sheet(&out);
    assert!(xml.contains(r#"min="1" max="1""#) && xml.contains(r#"min="3" max="3""#), "{xml}");
    assert!(!part(&out, "xl/workbook.xml").contains("fullCalc"), "от ширины значения не меняются");
}

#[test]
fn what_leko_cannot_change_safely_is_refused() {
    let set = |f: &[u8], p: &str| edit(f, |b| b.sheet.set(at(p), "1")).unwrap_err();
    assert!(set(&file(), "D8").contains("merged"));
    edit(&file(), |b| b.sheet.set(at("C7"), "1")).unwrap();
    let array = file_with(r#"<sheetData><row r="1"><c r="A1"><f t="array" ref="A1:A2">B1:B2</f><v>1</v></c></row></sheetData>"#);
    assert!(set(&array, "A2").contains("array"));
    let shut = file_with(r#"<sheetData/><sheetProtection sheet="1"/>"#);
    let mut b = Book::default();
    b.sheet.set(at("A1"), "1");
    assert!(patch(&b, shut, "One").unwrap_err().contains("protected"));
    assert!(patch(&b, file(), "Gone").unwrap_err().contains("no longer"));
}

#[test]
fn references_slide_like_in_excel() {
    for (src, want) in [
        ("A1+$A1+A$1+$A$1", Some("B3+$A3+B$1+$A$1")),
        ("SUM(Z9:AZ10)", Some("SUM(AA11:BA12)")),
        ("LOG10(A1)&\"A1\"", Some("LOG10(B3)&\"A1\"")),
        ("'A1 x'!B2+Q1!B2", Some("'A1 x'!C4+Q1!C4")),
        ("SUM(B:C)+SUM(1:$2)", Some("SUM(C:D)+SUM(3:$2)")),
        ("Table1[[#All],[A1]]*rate2026", Some("Table1[[#All],[A1]]*rate2026")),
        ("XFD1", None),
        ("A1048576", None),
    ] {
        assert_eq!(slide(src, 2, 1).as_deref(), want, "{src}");
    }
}

#[test]
fn samples_can_be_edited_and_saved_again() {
    for d in crate::samples::all(0) {
        let mut bytes = write(&d, "One").unwrap();
        for (p, v) in [("B3", "5"), ("H40", "=B3+1"), ("B3", ""), ("C4", "text")] {
            bytes = edit(&bytes, |b| b.sheet.set(at(p), v)).unwrap_or_else(|e| panic!("{} {p}: {e}", d.title));
        }
    }
}

/// Правит настоящую книгу `$OFFICE/budget.xlsx`, чтобы её проверили другие программы.
#[test]
#[ignore = "нужен файл из другой программы"]
fn a_real_workbook() {
    let dir = std::path::PathBuf::from(std::env::var("OFFICE").unwrap());
    let bytes = std::fs::read(dir.join("budget.xlsx")).unwrap();
    let mut b = read(bytes.clone()).unwrap().remove(0).body;
    b.sheet.set(at("B2"), "1200");
    b.sheet.set(at("A5"), "Total");
    b.sheet.restyle(Range::new(at("A5"), at("B5")), |s| s.bold = true);
    b.widths[0] = 154.0;
    let out = patch(&b, bytes, "Budget").unwrap();
    assert!(is_same(&read(out.clone()).unwrap().remove(0).body, &b));
    std::fs::write(dir.join("budget-edited.xlsx"), out).unwrap();
}

/// Книга, которую сохранила версия с листом в тысячу строк, поверх файла длиннее.
#[test]
fn rows_an_older_version_never_saw_stay_in_the_file() {
    let rows = |to: usize| (2..=to).map(|r| format!(r#"<row r="{r}"><c r="A{r}"><v>1</v></c></row>"#)).collect::<String>();
    let xml = |to: usize| {
        let total = to - 1;
        format!(r#"<sheetData><row r="1"><c r="A1"><v>0</v></c><c r="B1"><f>SUM(A:A)</f><v>{total}</v></c></row>{}</sheetData>"#, rows(to))
    };
    let long = file_with(&xml(1500));
    let mut old = open(&file_with(&xml(crate::formula::OLD_ROWS)));
    old.sheet.set(at("B1"), "=SUM(A$1:A$1000)");
    let json = rune::rune_json::parse_owned(&shelf::Body::save(&old).to_string().replace(r#""rows":10000,"#, "")).unwrap();
    let mut old = <Book as shelf::Body>::load(&json).unwrap();
    assert!(shelf::Body::is_outdated(&old) && is_same(&old, &open(&long)));
    assert_eq!(sheet(&patch(&old, long.clone(), "One").unwrap()), sheet(&long), "без правок файл прежний");

    old.sheet.set(at("A2"), "5");
    old.sheet.set(at("A3"), "");
    let out = patch(&old, long, "One").unwrap();
    let back = open(&out);
    assert_eq!((back.sheet.display(at("A1500")), back.sheet.display(at("A3"))), ("1".into(), String::new()));
    assert_eq!(back.sheet.display(at("B1")), "1502", "сумма считает и строки, которых книга не видела");
    assert!(sheet(&out).contains("<f>SUM(A:A)</f>") && is_same(&old, &back));

    // Прежняя версия могла запомнить вместо такой формулы её значение.
    let mut old = <Book as shelf::Body>::load(&json).unwrap();
    old.sheet.set(at("B1"), "1499");
    old.sheet.set(at("A2"), "5");
    let out = patch(&old, file_with(&xml(1500)), "One").unwrap();
    assert!(sheet(&out).contains("<f>SUM(A:A)</f><v>1503</v>"));
}

/// Книга, которую сохранила версия, знавшая только доллары.
#[test]
fn signs_an_older_version_never_saw_stay_in_the_file() {
    let bytes = edit(&file(), |b| {
        b.sheet.set(at("A2"), "1 ₽");
        b.sheet.set(at("A3"), "€2");
    })
    .unwrap();
    let new = open(&bytes);
    assert_eq!((new.sheet.display(at("A2")), new.sheet.display(at("A3"))), ("1.00\u{A0}₽".into(), "€2.00".into()));
    let mut old = open(&bytes);
    old.currencies = false;
    old.sheet.restyle(Range::new(at("A2"), at("A3")), |s| s.format = Format::Number);
    assert_eq!(sheet(&patch(&old, bytes.clone(), "One").unwrap()), sheet(&bytes), "без правок файл прежний");
    old.sheet.set(at("A2"), "7");
    let out = patch(&old, bytes, "One").unwrap();
    assert!(is_same(&old, &open(&out)));
    assert_eq!(open(&out).sheet.display(at("A2")), "7.00\u{A0}₽");
}
