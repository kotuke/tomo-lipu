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

pub(super) fn at(s: &str) -> Pos {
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

pub(super) fn open(bytes: &[u8]) -> Book {
    read(bytes.to_vec()).unwrap().remove(0).body
}

/// Документ прежней версии: один лист книги `One`, без имени.
fn old(b: &Book) -> Book {
    let v = shelf::Body::save(b);
    let page = v.get("sheets").unwrap().as_array().unwrap()[0].clone();
    let mut old = <Book as shelf::Body>::load(&page).unwrap();
    // Ссылок на другие листы та версия не знала и держала вместо них числа.
    let far: Vec<(Pos, String)> = b.sheet.pages()[0].cells().filter(|(_, i, _)| i.contains('!')).map(|(p, ..)| (p, b.sheet.pages()[0].display(p))).collect();
    old.sheet.set_many(far);
    old.currencies = true;
    old.rows = ROWS;
    assert!(!old.whole && shelf::Body::is_outdated(&old));
    old
}

/// Тот же лист из новой книги, чтобы сравнить с прежним документом.
fn alone(b: Book) -> Book {
    shelf::Body::part(b, "One")
}

pub(super) fn part(bytes: &[u8], path: &str) -> String {
    Package::open(bytes.to_vec()).unwrap().text(path).unwrap().unwrap_or_default()
}

fn sheet(bytes: &[u8]) -> String {
    part(bytes, "xl/worksheets/sheet1.xml")
}

pub(super) fn edit(bytes: &[u8], f: impl FnOnce(&mut Book)) -> Result<Vec<u8>, String> {
    let mut b = open(bytes);
    f(&mut b);
    let out = patch(&b, bytes.to_vec(), "")?;
    let back = open(&out);
    for (x, y) in b.sheet.pages().iter().zip(back.sheet.pages()) {
        for p in positions(x, y) {
            assert_eq!(y.display(p), x.display(p), "{} {p}", x.name);
        }
    }
    let (x, y) = (Names::of(&b.sheet), Names::of(&back.sheet));
    for (p, q) in b.sheet.pages().iter().zip(back.sheet.pages()) {
        for at in positions(p, q) {
            let (a, c) = (content_of(p, &x, at), content_of(q, &y, at));
            let why = format!("{} {at}: {a:?} {:?} и {c:?} {:?}", p.name, p.value(at), q.value(at));
            assert!(same_content(&a, &c) || matches!((&a, &c), (Entry::Formula(_), Entry::Const(_)) | (Entry::Const(_), Entry::Formula(_))) && near(&p.value(at), &q.value(at)), "{why}");
            assert_eq!(look(p, at), look(q, at), "{why}");
        }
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
        .replace(r#"<c r="B2"><f t="shared" ref="B2:B4" si="0">A2*Other!$A$1+10</f><v>11</v>"#, r#"<c r="B2" s="0"><f t="shared" ref="B2:B4" si="0">A2*Other!$A$1+10</f><v>20</v>"#)
        .replace(r#"<c r="A5"><f>SUM(A2:A4)</f><v>6</v></c>"#, r#"<c r="A5" s="0"><f>SUM(A2:A4)</f><v>15</v></c>"#);
    let expected = expected
        .replace(r#"<c r="B5"><f>XLOOKUP(1,A2:A4,A2:A4)</f><v>1</v>"#, r#"<c r="B5" s="0" t="e"><f>XLOOKUP(1,A2:A4,A2:A4)</f><v>#N/A</v>"#);
    assert_eq!(now, expected, "XLOOKUP сохраняет исходную запись и получает новый результат");
    assert!(part(&out, "xl/workbook.xml").contains(r#"<calcPr calcId="191029" fullCalcOnLoad="1"/><extLst/>"#));
    assert!(part(&out, "xl/worksheets/sheet2.xml").contains("<f>One!A5</f><v>15</v>"), "и на других листах");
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
    let mut b = open(&empty);
    b.sheet.set(at("B2"), "hi");
    let out = patch(&b, empty, "").unwrap();
    assert!(is_same(&open(&out), &b));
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
        b.widths_mut()[1] = 140.0;
        b.widths_mut()[5] = 70.0;
    })
    .unwrap();
    let now = open(&out);
    assert_eq!((now.widths()[0], now.widths()[1], now.widths()[2], now.widths()[5]), (70.0, 140.0, 70.0, 70.0));
    let xml = sheet(&out);
    assert!(xml.contains(r#"min="1" max="1""#) && xml.contains(r#"min="3" max="3""#), "{xml}");
    assert!(!part(&out, "xl/workbook.xml").contains("fullCalc"), "от ширины значения не меняются");
}

#[test]
fn what_leko_cannot_change_safely_is_refused() {
    let set = |f: &[u8], p: &str| edit(f, |b| b.sheet.set(at(p), "1")).unwrap_err();
    // Нынешний ввод под объединением ничего не меняет, но в старом документе мог оказаться.
    let mut before = open(&file());
    before.grade = 1;
    before.sheet.lay(|l| l.merges.clear());
    before.sheet.set(at("D8"), "1");
    assert!(patch(&before, file(), "").unwrap_err().contains("merged"));
    edit(&file(), |b| b.sheet.set(at("C7"), "1")).unwrap();
    let array = file_with(r#"<sheetData><row r="1"><c r="A1"><f t="array" ref="A1:A2">B1:B2</f><v>1</v></c></row></sheetData>"#);
    assert!(set(&array, "A2").contains("array"));
    let shut = file_with(r#"<sheetData/><sheetProtection sheet="1"/>"#);
    assert!(set(&shut, "A1").contains("protected"));
    assert!(patch(&old(&open(&file())), file(), "Gone").unwrap_err().contains("no longer"));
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
        let mut bytes = write(&d).unwrap();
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
    b.widths_mut()[0] = 154.0;
    let out = patch(&b, bytes, "").unwrap();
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
    let short = || {
        let mut b = old(&open(&file_with(&xml(crate::formula::OLD_ROWS))));
        b.sheet.set(at("B1"), "=SUM(A$1:A$1000)");
        b.rows = crate::formula::OLD_ROWS;
        b
    };
    let mut old = short();
    assert!(is_same(&old, &alone(open(&long))));
    assert_eq!(sheet(&patch(&old, long.clone(), "One").unwrap()), sheet(&long), "без правок файл прежний");

    old.sheet.set(at("A2"), "5");
    old.sheet.set(at("A3"), "");
    let out = patch(&old, long, "One").unwrap();
    let back = open(&out);
    assert_eq!((back.sheet.display(at("A1500")), back.sheet.display(at("A3"))), ("1".into(), String::new()));
    assert_eq!(back.sheet.display(at("B1")), "1502", "сумма считает и строки, которых книга не видела");
    assert!(sheet(&out).contains("<f>SUM(A:A)</f>") && is_same(&old, &alone(back)));

    // Прежняя версия могла запомнить вместо такой формулы её значение.
    let mut old = short();
    old.sheet.set(at("B1"), "1499");
    old.sheet.set(at("A2"), "5");
    let out = patch(&old, file_with(&xml(1500)), "One").unwrap();
    assert!(sheet(&out).contains("<f>SUM(A:A)</f><v>1503</v>"));
}

/// Книга версии, у которой лист кончался столбцом Z, поверх файла шире.
#[test]
fn columns_an_older_version_never_saw_stay_in_the_file() {
    let xml = concat!(
        r#"<cols><col min="27" max="27" width="30" customWidth="1"/></cols><sheetData>"#,
        r#"<row r="1"><c r="A1"><v>1</v></c><c r="B1"><f>SUM(A1,AB1)</f><v>8</v></c><c r="AA1" s="1"><v>5</v></c><c r="AB1"><v>7</v></c></row></sheetData>"#,
    );
    let bytes = file_with(xml);
    let now = open(&bytes);
    assert_eq!((now.sheet.display(at("AB1")), now.widths()[26]), ("7".into(), 210.0));
    let older = |whole: bool| {
        let mut v = shelf::Body::save(&now).to_string();
        // Та версия дальних ячеек не видела, а формулу с ними держала числом.
        v = v.replace(&format!(r#""grade":{GRADE}"#), r#""grade":0"#).replace("=SUM(A1,AB1)", "8");
        let mut b = <Book as shelf::Body>::load(&rune::rune_json::parse_owned(&v).unwrap()).unwrap();
        for p in ["AA1", "AB1"] {
            b.sheet.set(at(p), "");
            b.sheet.restyle(Range::new(at(p), at(p)), |s| *s = Style::default());
        }
        b.widths_mut()[26] = 104.0;
        let v = shelf::Body::save(&b);
        let b = <Book as shelf::Body>::load(&v).unwrap();
        assert!(b.grade == 0 && shelf::Body::is_outdated(&b));
        if whole { b } else { alone(b) }
    };
    for whole in [true, false] {
        let mut b = older(whole);
        assert!(is_same(&b, &open(&bytes)));
        assert_eq!(sheet(&patch(&b, bytes.clone(), "One").unwrap()), sheet(&bytes), "без правок файл прежний");
        b.sheet.set(at("A1"), "2");
        let out = patch(&b, bytes.clone(), "One").unwrap();
        let back = open(&out);
        assert!(is_same(&b, &back));
        assert_eq!((back.sheet.display(at("B1")), back.sheet.display(at("AA1")), back.widths()[26]), ("9".into(), "5.00".into(), 210.0));
    }
    // Удалённый столбец подтягивает незнакомые ближе, и они тоже остаются.
    let mut b = older(true);
    b.sheet.delete(crate::lines::Axis::Cols, 2, 1);
    let out = patch(&b, bytes.clone(), "One").unwrap();
    let back = open(&out);
    assert!(is_same(&b, &back));
    assert_eq!((back.sheet.input(at("B1")), back.sheet.display(at("Z1")), back.widths()[25]), ("=SUM(A1,AA1)", "5.00".into(), 210.0));
    // А нынешняя версия их видит, поэтому стирает по-настоящему.
    let mut b = open(&bytes);
    b.sheet.set(at("AB1"), "");
    assert_eq!(open(&patch(&b, bytes, "One").unwrap()).sheet.display(at("B1")), "1");
}

/// Книга, которую сохранила версия, знавшая только доллары.
#[test]
fn signs_an_older_version_never_saw_stay_in_the_file() {
    let bytes = edit(&file_with(&ONE.replace("*Other!$A$1", "")), |b| {
        b.sheet.set(at("A2"), "1 ₽");
        b.sheet.set(at("A3"), "€2");
    })
    .unwrap();
    let new = open(&bytes);
    assert_eq!((new.sheet.display(at("A2")), new.sheet.display(at("A3"))), ("1.00\u{A0}₽".into(), "€2.00".into()));
    let mut old = old(&open(&bytes));
    old.currencies = false;
    old.sheet.restyle(Range::new(at("A2"), at("A3")), |s| s.format = Format::Number);
    assert_eq!(sheet(&patch(&old, bytes.clone(), "One").unwrap()), sheet(&bytes), "без правок файл прежний");
    old.sheet.set(at("A2"), "7");
    let out = patch(&old, bytes, "One").unwrap();
    assert!(is_same(&old, &alone(open(&out))));
    assert_eq!(open(&out).sheet.display(at("A2")), "7.00\u{A0}₽");
}

/// Книга из трёх листов, на которые всё ссылается: формулы, имена, график и скрытый лист.
fn linked() -> Vec<u8> {
    let part = |path, xml: String| Part { path, content_type: "x", xml };
    let page = |xml: &str| format!(r#"<worksheet xmlns="{NS}" xmlns:r="{RELS}"><sheetData>{xml}</sheetData></worksheet>"#);
    let parts = [
        part("xl/workbook.xml", format!(r##"<workbook xmlns="{NS}" xmlns:r="{RELS}"><bookViews><workbookView activeTab="3"/></bookViews><sheets><sheet name="One" sheetId="1" r:id="a"/><sheet name="Hidden" sheetId="7" state="hidden" r:id="h"/><sheet name="Data 2" sheetId="2" r:id="b"/><sheet name="Sum" sheetId="3" r:id="c"/></sheets><definedNames><definedName name="local" localSheetId="3">Sum!$A$1</definedName><definedName name="x">'Data 2'!$A$1:$A$2</definedName></definedNames></workbook>"##)),
        part("xl/worksheets/sheet1.xml", page(r#"<row r="1"><c r="A1"><v>1</v></c></row>"#)),
        part("xl/worksheets/sheet7.xml", page(r#"<row r="1"><c r="A1"><f>'Data 2'!A1</f><v>10</v></c></row>"#)),
        part("xl/worksheets/sheet2.xml", page(r#"<row r="1"><c r="A1"><v>10</v></c></row><row r="2"><c r="A2"><v>20</v></c></row>"#)),
        part("xl/worksheets/sheet3.xml", page(r#"<row r="1"><c r="A1"><f>SUM('Data 2'!A1:A2)+One!A1</f><v>31</v></c><c r="B1"><f>MEDIAN('Data 2'!A1:A2)</f><v>15</v></c></row>"#)),
        part("xl/styles.xml", format!(r#"<styleSheet xmlns="{NS}" xmlns:x14ac="x">{STYLES}</styleSheet>"#)),
        part("xl/charts/chart1.xml", r#"<c:chartSpace xmlns:c="c"><c:f>'Data 2'!$A$1:$A$2</c:f></c:chartSpace>"#.into()),
    ];
    let rel = |id: &str, n: u32| format!(r#"<Relationship Id="{id}" Type="{RELS}/worksheet" Target="worksheets/sheet{n}.xml"/>"#);
    let styles = format!(r#"<Relationship Id="s" Type="{RELS}/styles" Target="styles.xml"/>"#);
    ooxml::build(&parts, &[rel("a", 1), rel("h", 7), rel("b", 2), rel("c", 3), styles].concat()).unwrap()
}

fn list(bytes: &[u8]) -> Vec<String> {
    let book = parse(&part(bytes, "xl/workbook.xml")).unwrap();
    book.child("sheets").unwrap().all("sheet").map(|s| s.attr("name").unwrap().to_owned()).collect()
}

#[test]
fn sheets_are_read_together_and_edited_across() {
    let f = linked();
    let b = open(&f);
    let names: Vec<&str> = b.sheet.pages().iter().map(|p| p.name.as_str()).collect();
    assert_eq!((names, b.sheet.here()), (vec!["One", "Data 2", "Sum"], 2), "открыт тот же лист, что в Excel");
    assert_eq!(b.sheet.input(at("A1")), "=SUM('Data 2'!A1:A2)+One!A1");
    // Правка на одном листе меняет сумму на другом, и в файле она уже новая.
    let out = edit(&f, |b| b.sheet.on(1, |s| s.set(at("A1"), "100"))).unwrap();
    assert!(part(&out, "xl/worksheets/sheet3.xml").contains("<f>SUM('Data 2'!A1:A2)+One!A1</f><v>121</v>"));
    assert_eq!(part(&out, "xl/worksheets/sheet1.xml"), part(&f, "xl/worksheets/sheet1.xml"));
}

#[test]
fn a_renamed_sheet_is_renamed_everywhere() {
    let out = edit(&linked(), |b| b.sheet.rename_page(1, "It's & 2027").unwrap()).unwrap();
    assert_eq!(list(&out), ["One", "Hidden", "It's & 2027", "Sum"]);
    let quoted = "'It''s &amp; 2027'!";
    for (path, want) in [
        ("xl/worksheets/sheet3.xml", format!("<f>SUM({quoted}A1:A2)+One!A1</f>")),
        ("xl/worksheets/sheet3.xml", format!("<f>MEDIAN({quoted}A1:A2)</f>")),
        ("xl/worksheets/sheet7.xml", format!("<f>{quoted}A1</f>")),
        ("xl/charts/chart1.xml", format!("<c:f>{quoted}$A$1:$A$2</c:f>")),
        ("xl/workbook.xml", format!("{quoted}$A$1:$A$2</definedName>")),
    ] {
        assert!(part(&out, path).contains(&want), "{path}: {}", part(&out, path));
    }
}

#[test]
fn sheets_are_added_moved_and_removed() {
    let out = edit(&linked(), |b| {
        b.sheet.open(0);
        b.sheet.add_page("New".into());
        b.sheet.set(at("B2"), "=Sum!A1*2");
        b.sheet.restyle(Range::new(at("B2"), at("B2")), |s| s.bold = true);
        b.widths_mut()[0] = 210.0;
        b.sheet.move_page(3, 0);
    })
    .unwrap();
    assert_eq!(list(&out), ["Sum", "Hidden", "One", "New", "Data 2"], "скрытый лист на своём месте");
    let book = part(&out, "xl/workbook.xml");
    assert!(book.contains(r#"localSheetId="0""#) && book.contains(r#"activeTab="0""#), "{book}");
    let now = open(&out);
    assert_eq!(now.sheet.pages()[2].display(at("B2")), "62");
    assert_eq!(now.sheet.pages()[2].widths[0], 210.0);
    // Удалённый лист оставляет после себя ошибку, а не ссылку в никуда.
    let out = edit(&out, |b| b.sheet.remove_page(3)).unwrap();
    assert_eq!(list(&out), ["Sum", "Hidden", "One", "New"]);
    assert!(part(&out, "xl/worksheets/sheet3.xml").contains("<f>SUM(#REF!A1:A2)+One!A1</f><v>#REF!</v>"), "{}", part(&out, "xl/worksheets/sheet3.xml"));
    assert!(!part(&out, "[Content_Types].xml").contains("sheet2.xml") && part(&out, "xl/worksheets/sheet2.xml").is_empty());
    assert_eq!(open(&out).sheet.display(at("A1")), "#REF!");
}

#[test]
fn hidden_rows_empty_rows_and_heights_change_independently() {
    let source = file_with(concat!(
        r#"<sheetData><row r="2" ht="18.25" customHeight="1" outlineLevel="2" hidden="true"/>"#,
        r#"<row r="4" ht="15" customHeight="1" collapsed="1"><c r="A4"><v>3</v></c></row>"#,
        r#"<row r="10001" hidden="1"/></sheetData><autoFilter ref="A1:C4"/>"#,
    ));
    let out = edit(&source, |b| {
        b.sheet.lay(|l| {
            l.hidden.remove(&1);
            l.hidden.extend([0, 2, 3, 4]);
            l.resize(3, None);
            l.resize(4, Some(32.0));
            l.resize(6, Some(50.0));
        });
        b.sheet.set(at("C2"), "текст");
        b.sheet.set(at("B3"), "5");
        b.sheet.set(at("C4"), "4");
    }).unwrap();
    let xml = sheet(&out);
    let root = parse(&xml).unwrap();
    let rows = rows(&root);
    assert!(rows.iter().map(|r| r.number).eq([1, 2, 3, 4, 5, 7, 10001]), "{xml}");
    assert_eq!((rows[1].node.attr("ht"), rows[1].node.attr("outlineLevel")), (Some("18.25"), Some("2")));
    assert_eq!((rows[3].node.attr("customHeight"), rows[3].node.attr("collapsed")), (None, Some("1")));
    assert!(xml.contains(r#"<row r="10001" hidden="1"/></sheetData><autoFilter ref="A1:C4"/>"#));
    let out = edit(&out, |b| b.sheet.lay(|l| l.hidden.clear())).unwrap();
    assert_eq!(open(&out).sheet.layout().heights[&4], 32.0);
    assert!(sheet(&out).contains(r#"<row r="10001" hidden="1"/>"#));
}

#[test]
fn merging_and_unmerging_preserve_other_areas() {
    let f = file_with(concat!(
        r#"<sheetData/><mergeCells count="3"><mergeCell ref="A2:C3"/><mergeCell ref="$D$2:$E$3"/>"#,
        r#"<mergeCell ref="ZZ4:AAA4"/></mergeCells><drawing r:id="d"/>"#,
    ));
    let out = edit(&f, |b| {
        b.sheet.lay(|l| l.unmerge(Range::new(at("A2"), at("C3"))));
        b.sheet.set(at("B3"), "7");
        b.sheet.merge(Range::new(at("A5"), at("C5")));
    }).unwrap();
    assert!(sheet(&out).contains(concat!(
        r#"<mergeCells count="3"><mergeCell ref="$D$2:$E$3"/>"#,
        r#"<mergeCell ref="ZZ4:AAA4"/><mergeCell ref="A5:C5"/></mergeCells>"#,
    )));
    assert!(edit(&out, |b| { b.sheet.merge(Range::new(at("ZY4"), at("ZZ4"))); }).is_err());
    let plain = file_with(r#"<sheetData/><autoFilter ref="A1:C2"/><conditionalFormatting sqref="A1"/>"#);
    let added = edit(&plain, |b| { b.sheet.merge(Range::new(at("A3"), at("C3"))); }).unwrap();
    assert!(sheet(&added).contains(r#"<autoFilter ref="A1:C2"/><mergeCells count="1"><mergeCell ref="A3:C3"/></mergeCells><conditionalFormatting"#));
    let cleared = edit(&added, |b| b.sheet.lay(|l| l.merges.clear())).unwrap();
    assert_eq!(sheet(&cleared), sheet(&plain));
}

#[test]
fn changing_freeze_keeps_the_view_and_the_other_window() {
    let other = r#"<sheetView workbookViewId="1"><pane state="split" ySplit="500"/></sheetView>"#;
    let source = file_with(&format!(r#"<sheetViews><sheetView workbookViewId="0" zoomScale="85"><selection activeCell="B4" sqref="B4"/></sheetView>{other}</sheetViews><sheetData/>"#));
    let out = edit(&source, |b| b.sheet.lay(|l| l.frozen = (3, 1))).unwrap();
    assert!(sheet(&out).contains(other));
    let out = edit(&out, |b| b.sheet.lay(|l| l.frozen = (2, 0))).unwrap();
    assert!(sheet(&out).contains(r#"<pane ySplit="2" topLeftCell="A3" activePane="bottomLeft" state="frozen"/>"#));
    let out = edit(&out, |b| b.sheet.lay(|l| l.frozen = (0, 0))).unwrap();
    assert_eq!(sheet(&source), sheet(&out));
    let out = edit(&file_with("<sheetData/>"), |b| {
        b.widths_mut()[0] = 140.0;
        b.sheet.lay(|l| { l.frozen = (1, 0); l.hidden.insert(7); });
    }).unwrap();
    assert!(sheet(&out).contains("</sheetViews><cols>"));
    assert!(sheet(&out).contains(r#"<sheetData><row r="8" hidden="1"></row></sheetData>"#));
}

#[test]
fn older_books_keep_layout_multiline_text_and_styles() {
    let source = file_with(concat!(
        r#"<sheetViews><sheetView workbookViewId="0"><pane ySplit="1" state="frozen"/></sheetView></sheetViews>"#,
        r#"<sheetData><row r="1" ht="30" hidden="1"><c r="A1" s="1" t="inlineStr"><is><t>один&#10;два</t></is></c></row>"#,
        r#"<row r="2"><c r="A2" s="1"><v>2</v></c></row></sheetData><mergeCells count="1"><mergeCell ref="A1:B1"/></mergeCells>"#,
    ));
    let source = edit(&source, |b| b.sheet.restyle(Range::new(at("A2"), at("A3")), |s| {
        s.borders[RIGHT] = Some(Line { kind: LineKind::Thick, color: Some(0x123456) });
    })).unwrap();
    for (grade, whole) in [(0, false), (0, true), (1, true)] {
        let mut b = open(&source);
        b.sheet.lay(|l| *l = Layout::default());
        b.sheet.restyle(Range::new(at("A1"), at("A3")), |s| {
            s.borders = Borders::default();
            s.valign = None;
            s.wrap = false;
        });
        b.sheet.set(at("A1"), "один два");
        assert!(!is_same(&b, &open(&source)));
        b.grade = grade;
        b.whole = whole;
        assert!(is_same(&b, &open(&source)));
        assert_eq!(sheet(&patch(&b, source.clone(), "One").unwrap()), sheet(&source));
        b.sheet.set(at("A2"), "4");
        let out = patch(&b, source.clone(), "One").unwrap();
        let back = open(&out);
        assert!(is_same(&b, &back));
        assert_eq!(back.sheet.input(at("A1")), "один\nдва");
        assert_eq!(back.sheet.input(at("A2")), "4");
        assert_eq!(back.sheet.layout(), open(&source).sheet.layout());
        assert_eq!(part(&out, "xl/styles.xml"), part(&source, "xl/styles.xml"));
    }
}

#[test]
fn a_book_with_layout_but_without_lookup_learns_its_formula() {
    let original = file_with(
        r#"<sheetData><row r="1"><c r="A1"><v>1</v></c><c r="B1"><v>5</v></c><c r="C1"><f>VLOOKUP(1,A1:B1,2,FALSE)</f><v>5</v></c></row></sheetData>"#,
    );
    let mut b = open(&original);
    b.grade = 2;
    b.sheet.set(at("C1"), "5");
    b.sheet.set(at("B1"), "7");
    let out = patch(&b, original, "").unwrap();
    let b = open(&out);
    assert_eq!(b.sheet.input(at("C1")), "=VLOOKUP(1,A1:B1,2,FALSE)");
    assert_eq!(b.sheet.display(at("C1")), "7");
}
