use super::*;

const NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

fn at(s: &str) -> Pos {
    Pos::parse(s).unwrap()
}

/// Книга из готовых кусков XML: так проверяется то, чего сами мы не пишем.
struct File {
    workbook: &'static str,
    styles: &'static str,
    strings: &'static str,
    sheets: Vec<&'static str>,
}

impl File {
    fn sheet(xml: &'static str) -> Self {
        Self { workbook: "", styles: "", strings: "", sheets: vec![xml] }
    }

    fn bytes(&self) -> Vec<u8> {
        const PATHS: [&str; 3] = ["xl/worksheets/s1.xml", "xl/worksheets/s2.xml", "xl/worksheets/s3.xml"];
        let mut list = String::new();
        let mut rels = String::new();
        let mut parts = Vec::new();
        for (i, xml) in self.sheets.iter().enumerate() {
            list += &format!(r#"<sheet name="S{i}" sheetId="{0}" r:id="w{i}"/>"#, i + 1);
            rels += &format!(r#"<Relationship Id="w{i}" Type="{RELS}/worksheet" Target="/{}"/>"#, PATHS[i]);
            parts.push(Part { path: PATHS[i], content_type: "s", xml: format!(r#"<worksheet xmlns="{NS}">{xml}</worksheet>"#) });
        }
        for (path, name, root, xml) in
            [("xl/st.xml", "styles", "styleSheet", self.styles), ("xl/ss.xml", "sharedStrings", "sst", self.strings)]
        {
            rels += &format!(r#"<Relationship Id="{name}" Type="{RELS}/{name}" Target="{}"/>"#, &path[3..]);
            parts.push(Part { path, content_type: "s", xml: format!("<{root}>{xml}</{root}>") });
        }
        let xml = format!(r#"<workbook xmlns:r="r">{}<sheets>{list}</sheets></workbook>"#, self.workbook);
        parts.insert(0, Part { path: "xl/workbook.xml", content_type: "w", xml });
        ooxml::build(&parts, &rels).unwrap()
    }

    fn open(&self) -> Vec<Imported<Book>> {
        read(self.bytes()).unwrap()
    }

    fn one(&self) -> (Sheet, Vec<String>) {
        let mut docs = self.open();
        assert_eq!(docs.len(), 1);
        let d = docs.remove(0);
        (d.body.sheet, d.notes.into_notes())
    }
}

fn round_trip(book: &Book) -> Book {
    let mut docs = read(write(book).unwrap()).unwrap();
    assert!(docs[0].notes.clone().into_notes().is_empty());
    docs.remove(0).body
}

#[test]
fn every_sample_comes_back_the_same() {
    for d in crate::samples::all(0) {
        let back = round_trip(&d);
        let list = |b: &Book| b.sheet.cells().map(|(p, i, s)| (p, i.to_owned(), s)).collect::<Vec<_>>();
        let (was, now) = (list(&d), list(&back));
        for (p, _, st) in &was {
            assert_eq!(back.sheet.display(*p), d.sheet.display(*p), "{} {p}", d.title);
            assert_eq!(back.sheet.style(*p), *st, "{} {p}", d.title);
        }
        assert_eq!(was.len(), now.len());
        let formulas = |l: &[(Pos, String, Style)]| l.iter().filter(|c| c.1.starts_with('=')).cloned().collect::<Vec<_>>();
        assert_eq!(formulas(&was), formulas(&now));
        assert_eq!(back.widths(), d.widths());
    }
}

#[test]
fn unusual_cells_come_back_the_same() {
    let mut s = Sheet::default();
    let cells = [
        ("A1", "'007"),
        ("A2", "'=not a formula"),
        ("A3", "a <b> & \"c\" _x0041_ 🫐"),
        ("A4", "TRUE"),
        ("A5", "0.1234567890123456"),
        ("A6", "Dec 31, 2027"),
        ("A7", "6.25%"),
        ("A8", "=1/0"),
        ("A9", "=\"a;b\"&\"\"\"q\""),
        ("A10", "123456789012345"),
        ("A11", "=foo(1)"),
        ("A12", "=1+"),
        ("A13", "Jan 15, 1900"),
        ("A14", "Dec 31, 1899"),
    ];
    s.set_many(cells.iter().map(|(p, v)| (at(p), (*v).to_owned())));
    s.set(at("B1"), "=round(1.5;0)+Round(2.5)+sum(a7; a7)");
    let back = read(write(&Book::new(s)).unwrap()).unwrap().remove(0).body.sheet;
    for (p, input) in &cells[..11] {
        assert_eq!(back.input(at(p)), if *p == "A11" { "=FOO(1)" } else { *input }, "{p}");
    }
    assert_eq!(back.input(at("A12")), "'=1+", "сломанная формула уходит текстом");
    assert_eq!(back.input(at("A13")), "Jan 15, 1900");
    assert_eq!(back.display(at("A14")), "Dec 31, 1899");
    assert_eq!(back.value(at("A14")), Value::Text("Dec 31, 1899".into()));
    assert_eq!(back.input(at("B1")), "=ROUND(1.5,0)+ROUND(2.5,0)+SUM(A7, A7)");
}

#[test]
fn number_formats_are_recognised_by_their_code() {
    let cell = Kind::Cell;
    for (code, kind) in [
        ("General", cell(Format::General)),
        ("0", cell(Format::General)),
        ("#,##0", cell(Format::Number)),
        ("0.00", cell(Format::Number)),
        (r##""$"#,##0.00_);[Red]\("$"#,##0.00\)"##, cell(Format::Currency(Currency::Usd))),
        (r##"_-[$$-409]* #,##0.00_ ;_-[$$-409]* \-#,##0.00\ "##, cell(Format::Currency(Currency::Usd))),
        (r##"[$US$-409]#,##0"##, cell(Format::Currency(Currency::Usd))),
        (r##"_-* #,##0.00\ "₽"_-;\-* #,##0.00\ "₽"_-"##, cell(Format::Currency(Currency::Rub))),
        (r##"#,##0.00\ [$€-407]"##, cell(Format::Currency(Currency::Eur))),
        (r##"[$R$-416]\ #,##0.00"##, cell(Format::Currency(Currency::Brl))),
        (r##"[$HK$-C04]#,##0.00"##, Kind::OtherCurrency),
        (r##"#,##0" руб.""##, cell(Format::Currency(Currency::Rub))),
        ("#,##0.00 ₽", cell(Format::Currency(Currency::Rub))),
        (r###"#,##0" pcs""###, cell(Format::Number)),
        ("0.0%", cell(Format::Percent(1))),
        ("dd.mm.yyyy", cell(Format::Date)),
        ("[$-409]mmmm d, yyyy;@", cell(Format::Date)),
        ("mmm", cell(Format::Date)),
        ("h:mm AM/PM", Kind::Time { date: false, elapsed: false }),
        ("[h]:mm:ss", Kind::Time { date: false, elapsed: true }),
        ("yyyy-mm-dd hh:mm", Kind::Time { date: true, elapsed: false }),
        ("@", cell(Format::General)),
        ("", cell(Format::General)),
        ("\"open", cell(Format::General)),
    ] {
        assert_eq!(classify(code), kind, "{code}");
    }
}

#[test]
fn values_and_styles_are_read() {
    let file = File {
        workbook: "",
        strings: "<si><t>plain</t></si><si><r><t>ri</t></r><r><rPr><b/></rPr><t xml:space=\"preserve\">ch </t></r><rPh><t>x</t></rPh></si>",
        styles: concat!(
            r#"<numFmts><numFmt numFmtId="164" formatCode="[h]:mm"/><numFmt numFmtId="165" formatCode="0 &quot;₦&quot;"/></numFmts>"#,
            r#"<fonts><font/><font><b/><i val="0"/><color indexed="10"/></font></fonts>"#,
            r#"<fills><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="solid"><fgColor rgb="FF00FF00"/></patternFill></fill></fills>"#,
            r#"<cellXfs><xf/><xf numFmtId="14" fontId="1" fillId="1"><alignment horizontal="center"/></xf><xf numFmtId="164"/><xf numFmtId="22"/><xf numFmtId="165"/></cellXfs>"#,
        ),
        sheets: vec![concat!(
            r#"<cols><col min="2" max="3" width="20" customWidth="1"/><col min="4" max="16384" hidden="1"/></cols><sheetData>"#,
            r#"<row><c t="s"><v>0</v></c><c t="s"><v>1</v></c><c t="s"><v>99</v></c></row>"#,
            r#"<row r="3"><c r="B3" s="1"><v>46387</v></c><c r="C3" s="2"><v>1.5</v></c><c r="D3" s="3"><v>46387.75</v></c><c r="E3" s="4"><v>10</v></c></row>"#,
            r#"<row r="4"><c r="A4" t="b"><v>1</v></c><c r="B4" t="e"><v>#N/A</v></c><c r="C4" t="inlineStr"><is><t>two&#10;lines</t></is></c></row>"#,
            r#"<row r="5"><c r="AAA5"><v>1</v></c><c r="A5"/></row><row r="10001"><c r="A10001"><v>1</v></c><c r="B10001"/></row>"#,
            r#"</sheetData><mergeCells><mergeCell ref="A1:B1"/></mergeCells>"#,
        )],
    };
    let docs = file.open();
    assert_eq!(docs[0].name, None);
    let (s, notes) = file.one();
    let shown = |p: &str| s.display(at(p));
    assert_eq!([shown("A1"), shown("B1"), shown("C1")], ["plain", "rich ", ""]);
    assert_eq!([shown("B3"), shown("C3"), shown("D3"), shown("E3")], ["Dec 31, 2026", "36:00", "Dec 31, 2026 18:00", "10.00"]);
    assert_eq!([shown("A4"), shown("B4"), shown("C4")], ["TRUE", "#N/A", "two\nlines"]);
    let st = s.style(at("B3"));
    assert_eq!((st.bold, st.italic, st.color, st.fill), (true, false, Some(0xFF0000), Some(0x00FF00)));
    assert_eq!((st.align, st.format), (Some(HAlign::Center), Format::Date));
    assert_eq!(docs[0].body.widths()[1..4], [140.0, 140.0, 104.0]);
    assert_eq!(
        notes,
        [
            "2 cells beyond column ZZ or row 10,000 were left out.",
            "1 hidden row or column is now visible.",
            "1 amount lost its currency symbol.",
            "1 time became text.",
        ]
    );
}

fn zero_style_book(styles: &'static str) -> File {
    File {
        styles,
        ..File::sheet(r#"<sheetData><row r="2"><c r="B2" s="0"><v>7</v></c></row></sheetData>"#)
    }
}

#[test]
fn inserted_blanks_keep_the_workbooks_zero_style_after_restart() {
    use crate::lines::Axis;
    use shelf::Body;

    let file = zero_style_book(r#"<cellXfs><xf><alignment vertical="bottom"/></xf></cellXfs>"#);
    for (axis, index, blank, value) in [(Axis::Rows, 2, "B3", "B2"), (Axis::Cols, 1, "B2", "C2")] {
        let mut book = file.open().remove(0).body;
        book.sheet.insert(axis, index, 1, Some(Sheet::like(index))).unwrap();
        // Локальная правка могла остаться неотправленной после отказа прежней версии.
        let pending = Book::load(&book.save()).unwrap();
        let edited = patch(&pending, file.bytes(), "").unwrap();
        let back = read(edited).unwrap().remove(0).body;
        assert_eq!(back.sheet.input(at(value)), "7");
        assert_eq!(back.sheet.input(at(blank)), "");
        assert_eq!(back.sheet.style(at(blank)).valign, Some(VAlign::Bottom));
        assert!(is_same(&pending, &back));
    }
}

#[test]
fn an_unstyled_zero_does_not_fill_inserted_rows_with_empty_cells() {
    let file = zero_style_book("<cellXfs><xf/></cellXfs>");
    let mut book = file.open().remove(0).body;
    book.sheet.insert(crate::lines::Axis::Rows, 2, 2, Some(1)).unwrap();
    let edited = patch(&book, file.bytes(), "").unwrap();
    let xml = Package::open(edited).unwrap().text("xl/worksheets/s1.xml").unwrap().unwrap();
    assert_eq!(xml.matches("<c ").count(), 1, "{xml}");
}

#[test]
fn formatting_an_empty_cell_can_reuse_style_zero() {
    let file = zero_style_book(r#"<cellXfs><xf><alignment vertical="top"/></xf></cellXfs>"#);
    let mut book = file.open().remove(0).body;
    book.sheet.restyle(Range::new(at("C4"), at("C4")), |s| s.valign = Some(VAlign::Top));
    let edited = patch(&book, file.bytes(), "").unwrap();
    let back = read(edited).unwrap().remove(0).body;
    assert_eq!(back.sheet.style(at("C4")).valign, Some(VAlign::Top));
    assert!(is_same(&book, &back));
}

fn indexed_book() -> File {
    File {
        styles: concat!(
            r#"<fonts><font/><font><color indexed="13"/></font></fonts>"#,
            r#"<fills><fill/><fill><patternFill patternType="solid"><fgColor indexed="12"/></patternFill></fill></fills>"#,
            r#"<borders><border/><border><left style="thin"><color indexed="10"/></left>"#,
            r#"<bottom style="medium"><color indexed="11"/></bottom></border></borders>"#,
            r#"<cellXfs><xf/><xf fontId="1" fillId="1" borderId="1"/></cellXfs>"#,
            r#"<colors><indexedColors><rgbColor rgb="00000000"/><rgbColor rgb="00FFFFFF"/><rgbColor rgb="00FF0000"/>"#,
            r#"<rgbColor rgb="0000FF00"/><rgbColor rgb="000000FF"/><rgbColor rgb="00FFFF00"/><rgbColor rgb="00FF00FF"/>"#,
            r#"<rgbColor rgb="0000FFFF"/><rgbColor rgb="00000000"/><rgbColor rgb="00FFFFFF"/><rgbColor rgb="FF999999"/>"#,
            r#"<rgbColor rgb="FFBBBBBB"/><rgbColor rgb="00DBDBDB"/><rgbColor rgb="FF234567"/></indexedColors></colors>"#,
        ),
        ..File::sheet(concat!(
            r#"<sheetData><row r="2"><c r="B2"><v>400</v></c></row>"#,
            r#"<row r="3"><c r="A3" s="1"><v>1</v></c><c r="B3"><v>20</v></c></row></sheetData>"#,
        ))
    }
}

#[test]
fn indexed_colors_survive_edits_and_export() {
    use crate::charts::{self, Chart, Place, What};

    let file = indexed_book();
    let mut book = file.open().remove(0).body;
    let style = book.sheet.style(at("A3"));
    assert_eq!(style.fill, Some(0xDBDBDB));
    assert_eq!(style.color, Some(0x234567));
    assert_eq!(style.borders[LEFT].unwrap().color, Some(0x999999));
    assert_eq!(style.borders[BOTTOM].unwrap().color, Some(0xBBBBBB));

    let page = &book.sheet.pages()[0];
    let spec = charts::from_range(page, Range::new(at("B2"), at("B3")), What::Column).unwrap();
    let place = Place::new([40., 115., 410., 210.], charts::Cells::page(page));
    let chart = Chart::new(charts::key_of(1), spec.xml().unwrap(), book.accents, place).unwrap();
    book.sheet.set_charts(vec![chart]);
    let charted = patch(&book, file.bytes(), "").unwrap();
    let original = Package::open(file.bytes()).unwrap().text("xl/st.xml").unwrap().unwrap();
    for (bytes, count) in [(file.bytes(), 0), (charted, 1)] {
        let mut book = read(bytes.clone()).unwrap().remove(0).body;
        assert_eq!(book.sheet.charts().len(), count);
        assert_eq!(book.sheet.style(at("A3")), style);
        book.sheet.set(at("B2"), "415");
        let edited = patch(&book, bytes, "").unwrap();
        let xml = Package::open(edited.clone()).unwrap().text("xl/st.xml").unwrap().unwrap();
        assert_eq!(xml, original);
        let back = read(edited).unwrap().remove(0).body;
        assert_eq!(back.sheet.input(at("B2")), "415");
        assert_eq!(back.sheet.style(at("A3")), style);
        assert!(is_same(&book, &back));
        assert_eq!(round_trip(&back).sheet.style(at("A3")), style);
    }
}

#[test]
fn indexed_colors_are_not_overwritten_by_a_pending_edit_from_an_older_version() {
    let mut file = indexed_book();
    let original = file.bytes();
    file.styles = file.styles.split_once("<colors>").unwrap().0;
    let mut old = file.open().remove(0).body;
    old.grade = 3;
    assert!(shelf::Body::is_outdated(&old));
    assert_eq!(old.sheet.style(at("A3")).fill, Some(0x0000FF));
    old.sheet.set(at("B2"), "415");
    let edited = patch(&old, original.clone(), "").unwrap();
    let styles = |bytes| Package::open(bytes).unwrap().text("xl/st.xml").unwrap().unwrap();
    assert_eq!(styles(edited.clone()), styles(original.clone()));
    let back = read(edited).unwrap().remove(0).body;
    assert!(is_same(&old, &back));
    assert_eq!(back.sheet.input(at("B2")), "415");
    assert_eq!(back.sheet.style(at("A3")).fill, Some(0xDBDBDB));

    old.sheet.restyle(Range::new(at("A3"), at("A3")), |s| s.color = Some(0xAABBCC));
    let back = read(patch(&old, original, "").unwrap()).unwrap().remove(0).body;
    assert!(is_same(&old, &back));
    let style = back.sheet.style(at("A3"));
    assert_eq!(style.color, Some(0xAABBCC));
    assert_eq!(style.fill, Some(0xDBDBDB));
    assert_eq!(style.borders[LEFT].unwrap().color, Some(0x999999));
}

#[test]
fn indexed_colors_follow_the_rows_in_a_pending_edit() {
    let mut file = indexed_book();
    let original = file.bytes();
    file.styles = file.styles.split_once("<colors>").unwrap().0;
    let mut old = file.open().remove(0).body;
    old.grade = 3;
    old.sheet.insert(crate::lines::Axis::Rows, 2, 1, Some(2)).unwrap();
    old.sheet.set(at("A3"), "17");
    let edited = patch(&old, original.clone(), "").unwrap();
    let back = read(edited).unwrap().remove(0).body;
    assert_eq!(back.sheet.input(at("A3")), "17");
    assert_eq!(back.sheet.input(at("A4")), "1");
    assert_eq!(back.sheet.style(at("A3")).fill, Some(0xDBDBDB));
    assert_eq!(back.sheet.style(at("A4")).fill, Some(0xDBDBDB));
    assert!(is_same(&old, &back));

    old.sheet.insert(crate::lines::Axis::Cols, 0, 1, None).unwrap();
    assert!(patch(&old, original, "").is_err());
}

#[test]
fn indexed_colors_fall_back_per_slot_without_shifting_or_overriding_system_colors() {
    let root = ooxml::parse(concat!(
        r#"<styleSheet><dxfs><dxf><font><color indexed="0"/></font></dxf>"#,
        r#"<dxf><font><color indexed="1"/></font></dxf><dxf><font><color indexed="2" tint="-0.5"/></font></dxf>"#,
        r#"<dxf><font><color indexed="10"/></font></dxf><dxf><font><color indexed="64"/></font></dxf>"#,
        r#"<dxf><font><color indexed="65"/></font></dxf></dxfs><colors><indexedColors>"#,
        r#"<rgbColor rgb="FF123456"/><rgbColor rgb="bad"/><rgbColor rgb="FF404040"/></indexedColors></colors></styleSheet>"#,
    )).unwrap();
    let styles = Styles::read(&root, &[]);
    assert_eq!(styles.rules, [Some(0x123456), Some(0xFFFFFF), Some(0x202020), Some(0xFF0000), None, None]);

    let entries = r#"<rgbColor rgb="FF123456"/>"#.repeat(66);
    let root = ooxml::parse(&format!("<styleSheet><colors><indexedColors>{entries}</indexedColors></colors></styleSheet>")).unwrap();
    let palette = Palette::read(&root, &[]);
    let lookup = |i| palette.color(Some(&ooxml::parse(&format!(r#"<color indexed="{i}"/>"#)).unwrap()));
    assert_eq!([lookup(63), lookup(64), lookup(65)], [Some(0x123456), None, None]);
}

#[test]
fn formulas_stay_only_while_they_agree_with_excel() {
    let (s, notes) = File::sheet(concat!(
        r#"<sheetData><row r="1"><c r="A1"><v>1</v></c><c r="B1"><f t="shared" si="0" ref="B1:B3">A1*$A$1</f><v>1</v></c></row>"#,
        r#"<row r="2"><c r="A2"><v>2</v></c><c r="B2"><f t="shared" si="0"/><v>2</v></c></row>"#,
        r#"<row r="3"><c r="A3"><v>3</v></c><c r="B3"><f t="shared" si="0"/><v>3</v></c></row>"#,
        // Неизвестная функция, она же под IFERROR, другой лист и расхождение в значении.
        r#"<row r="4"><c r="A4"><f>UNKNOWN(A1:A3)</f><v>2</v></c><c r="B4"><f>IFERROR(UNKNOWN(1,A1:B3,2),"none")</f><v>1</v></c>"#,
        r#"<c r="C4"><f>Other!A1</f><v>7</v></c><c r="D4"><f>ROUND(-2.5,0)*A1</f><v>-99</v></c><c r="E4"><f>D4+1</f><v>-98</v></c></row>"#,
        r#"<row r="5"><c r="A5"><f>1/0</f><v>1</v></c><c r="B5"><f>1/0</f></c><c r="C5" t="e"><f>LOOKUP(1)</f><v>#N/A</v></c></row></sheetData>"#,
    ))
    .one();
    let input = |p: &str| s.input(at(p)).to_owned();
    assert_eq!([input("B1"), input("B2"), input("B3")], ["=A1*$A$1", "=A2*$A$1", "=A3*$A$1"]);
    assert_eq!([input("A4"), input("B4"), input("C4"), input("D4")], ["2", "1", "7", "-99"]);
    assert_eq!(input("E4"), "=D4+1", "зависимая формула верна, раз верен её источник");
    assert_eq!([input("A5"), input("B5"), input("C5")], ["1", "=1/0", "=LOOKUP(1)"]);
    assert_eq!(notes, [
        "5 formulas were replaced with their values.",
        "1 formula uses something Leko can’t calculate.",
    ]);
}

#[test]
fn whole_columns_become_full_height_ranges() {
    assert_eq!(whole_columns("SUM(B:B,$C:D,B2:B3)&\"A:A\""), "SUM(B$1:B$10000,$C$1:D$10000,B2:B3)&\"A:A\"");
    let (s, notes) = File::sheet(
        r#"<sheetData><row><c><v>1</v></c><c><f>SUM(A:A)</f><v>3</v></c></row><row><c><v>2</v></c></row></sheetData>"#,
    )
    .one();
    assert_eq!((s.input(at("B1")), notes.len()), ("=SUM(A$1:A$10000)", 0));
}

#[test]
fn values_from_programs_that_do_not_calculate_are_not_trusted() {
    let mut f = File::sheet(
        r#"<sheetData><row r="1"><c r="A1"><v>2</v></c><c r="B1"><f>A1*2</f><v>0</v></c><c r="C1"><f>MEDIAN(A1)</f><v>0</v></c><c r="D1"><f>MEDIAN(A1)</f><v></v></c></row></sheetData>"#,
    );
    f.workbook = r#"<calcPr fullCalcOnLoad="1"/>"#;
    let (s, notes) = f.one();
    assert_eq!((s.input(at("B1")), s.display(at("B1")).as_str()), ("=A1*2", "4"));
    assert_eq!([s.input(at("C1")), s.input(at("D1"))], ["=MEDIAN(A1)"; 2]);
    assert!(notes.is_empty());
    assert_eq!([s.display(at("C1")), s.display(at("D1"))], ["2", "2"]);
}

#[test]
fn a_workbook_is_one_document_with_all_its_sheets() {
    const A: &str = "<sheetData><row><c><v>1</v></c></row></sheetData>";
    let docs = File { sheets: vec![A, "", A], ..File::sheet("") }.open();
    let names: Vec<&str> = docs[0].body.sheet.pages().iter().map(|p| p.name.as_str()).collect();
    assert_eq!((docs.len(), &docs[0].name, names), (1, &None, vec!["S0", "S1", "S2"]));
}

#[test]
fn dates_from_the_1904_system_are_shifted() {
    let mut f = File::sheet(r#"<sheetData><row><c s="1"><v>0</v></c></row></sheetData>"#);
    f.workbook = r#"<workbookPr date1904="1"/>"#;
    f.styles = r#"<cellXfs><xf/><xf numFmtId="14"/></cellXfs>"#;
    assert_eq!(f.one().0.display(at("A1")), "Jan 1, 1904");
    assert_eq!(from_serial(1.0, false), 1.0);
    assert_eq!(from_serial(0.0, true), 1462.0);
    for n in [1.0, 59.0, 60.0, 61.0, 25_569.0, 46_123.0] {
        assert_eq!(format::parse_input(&format::date(n).unwrap()).0, Value::Num(n));
    }
}

#[test]
fn tints_and_sheet_names_follow_excel() {
    assert_eq!(tinted(0x4472C4, 0.0), 0x4472C4);
    assert_eq!(tinted(0x000000, 0.5), 0x808080);
    assert_eq!(tinted(0xFFFFFF, -0.05), 0xF2F2F2);
    let light = tinted(0x4472C4, 0.8);
    assert!([16, 8, 0].iter().all(|s| (light >> s & 0xFF).abs_diff(0xDAE3F3 >> s & 0xFF) <= 1), "{light:06X}");
    assert_eq!(sheet_name("Q1/Q2: [draft]?"), "Q1 Q2   draft");
    assert_eq!(sheet_name("''"), "Sheet1");
    assert_eq!(sheet_name(&"я".repeat(40)).chars().count(), 31);
}

#[test]
fn broken_workbooks_are_refused() {
    let doc = Part { path: "word/document.xml", content_type: "w", xml: "<document/>".into() };
    assert!(read(ooxml::build(&[doc], "").unwrap()).err().unwrap().contains("Excel"));
    let empty = Part { path: "xl/workbook.xml", content_type: "w", xml: "<workbook/>".into() };
    assert!(read(ooxml::build(&[empty], "").unwrap()).is_err());
    let good = File::sheet("<sheetData/>").bytes();
    for cut in (0..good.len()).step_by(37) {
        let _ = read(good[..cut].to_vec());
    }
}

#[test]
fn layout_and_borders_round_trip_even_without_values() {
    let mut book = Book::default();
    book.sheet.lay(|l| {
        l.resize(0, Some(40.0));
        l.resize(7, Some(35.0));
        l.hidden.extend([0, 2, 9999]);
        l.frozen = (2, 1);
        l.merge(Range::new(at("B2"), at("E3")));
    });
    book.sheet.set(at("B2"), "один\nдва\r\nтри");
    let line = |kind, color| Some(Line { kind, color });
    book.sheet.restyle(Range::new(at("B2"), at("B2")), |s| {
        s.borders = [line(LineKind::Thin, None), line(LineKind::Medium, Some(0)), line(LineKind::Thick, Some(0x102030)), None];
        s.valign = Some(VAlign::Middle);
        s.wrap = true;
    });
    book.sheet.restyle(Range::new(at("H8"), at("J8")), |s| {
        s.borders = [line(LineKind::Double, None), None, line(LineKind::Dashed, None), line(LineKind::Dotted, Some(0xABCDEF))];
        s.valign = Some(VAlign::Bottom);
    });
    book.sheet.add_page("Пустой".into());
    book.sheet.lay(|l| l.frozen = (0, 3));
    let back = round_trip(&book);
    assert!(is_same(&book, &back));
    assert_eq!(back.sheet.pages()[0].input(at("B2")), "один\nдва\r\nтри");
    let mut pkg = Package::open(write(&book).unwrap()).unwrap();
    let first = pkg.part("xl/worksheets/sheet1.xml").unwrap().unwrap();
    let pane = first.find(&["sheetViews", "sheetView", "pane"]).unwrap();
    assert_eq!((pane.attr("topLeftCell"), pane.attr("activePane")), (Some("B3"), Some("bottomRight")));
    let rows = first.child("sheetData").unwrap().all("row").collect::<Vec<_>>();
    assert_eq!(rows.iter().filter_map(|n| n.attr("r")).collect::<Vec<_>>(), ["1", "2", "3", "8", "10000"]);
    assert_eq!((rows[0].attr("ht"), rows[0].attr("hidden")), (Some("30"), Some("1")));
    let styles = pkg.part("xl/styles.xml").unwrap().unwrap();
    let borders = styles.child("borders").unwrap();
    assert_eq!(borders.attr("count"), Some("3"));
    let first = borders.all("border").nth(1).unwrap();
    assert_eq!(first.child("right").unwrap().attr("style"), Some("medium"));
    assert_eq!(first.find(&["bottom", "color"]).unwrap().attr("rgb"), Some("FF102030"));
    let second = pkg.part("xl/worksheets/sheet2.xml").unwrap().unwrap();
    let pane = second.find(&["sheetViews", "sheetView", "pane"]).unwrap();
    assert_eq!((pane.attr("topLeftCell"), pane.attr("activePane"), pane.attr("ySplit")), (Some("D1"), Some("topRight"), None));
}

#[test]
fn imported_layout_and_styles_survive_partial_changes() {
    let file = File {
        styles: concat!(
            r#"<borders count="2"><border/><border diagonalUp="1"><left style="dashDot"><color indexed="10"/></left>"#,
            r#"<bottom style="double"/><diagonal style="hair"/></border></borders>"#,
            r#"<cellXfs count="2"><xf/><xf borderId="1"><alignment horizontal="centerContinuous" vertical="top" wrapText="true" indent="1"></alignment><protection locked="1"/></xf></cellXfs>"#,
        ),
        ..File::sheet(concat!(
            r#"<sheetViews><sheetView workbookViewId="0"><pane state="frozenSplit" xSplit="2.0" ySplit="3" topLeftCell="F15"/></sheetView></sheetViews>"#,
            r#"<sheetData><row hidden="true" ht="18"><c s="1"/><c s="1"/></row><row ht="bad"/></sheetData>"#,
            r#"<mergeCells><mergeCell ref="D2:F3"/></mergeCells>"#,
        ))
    };
    let (sheet, notes) = file.one();
    assert!(notes.is_empty(), "{notes:?}");
    let l = sheet.layout();
    assert_eq!((l.frozen, l.heights[&0], l.hidden.contains(&0)), ((3, 2), 24.0, true));
    assert_eq!(l.merges, [Range::new(at("D2"), at("F3"))]);
    let a = sheet.style(at("A1"));
    assert_eq!(a.borders[LEFT], Some(Line { kind: LineKind::Dashed, color: Some(0xFF0000) }));
    assert_eq!((a.wrap, a.valign, a.align), (true, Some(VAlign::Top), Some(HAlign::Center)));
    let mut b = Book::new(sheet);
    b.sheet.restyle(Range::new(at("A1"), at("A1")), |s| {
        s.valign = None;
        s.wrap = false;
        s.borders[RIGHT] = Some(Line { kind: LineKind::Thick, color: Some(0x0000FF) });
        s.borders[TOP] = Some(Line { kind: LineKind::Medium, color: None });
        s.borders[BOTTOM] = None;
    });
    let edited = patch(&b, file.bytes(), "").unwrap();
    assert!(is_same(&b, &read(edited.clone()).unwrap()[0].body));
    let mut pkg = Package::open(edited.clone()).unwrap();
    let xml = pkg.text("xl/st.xml").unwrap().unwrap();
    assert!(xml.contains(file.styles.split("</borders>").next().unwrap().trim_start_matches(r#"<borders count="2">"#)));
    let root = ooxml::parse(&xml).unwrap();
    let border = root.child("borders").unwrap().all("border").last().unwrap();
    assert_eq!(border.attr("diagonalUp"), Some("1"));
    assert_eq!(border.child("diagonal").unwrap().attr("style"), Some("hair"));
    assert_eq!(border.child("left").unwrap().attr("style"), Some("dashDot"));
    assert_eq!(border.nodes().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["left", "right", "top", "bottom", "diagonal"]);
    let xf = root.child("cellXfs").unwrap().all("xf").last().unwrap();
    let alignment = xf.child("alignment").unwrap();
    assert_eq!((alignment.attr("horizontal"), alignment.attr("indent")), (Some("centerContinuous"), Some("1")));
    assert_eq!(xf.child("protection").unwrap().attr("locked"), Some("1"));
    b.sheet.restyle(Range::new(at("A1"), at("A1")), |s| s.borders[LEFT].as_mut().unwrap().color = Some(0x00DEAD));
    let recolored = patch(&b, edited, "").unwrap();
    let xml = Package::open(recolored.clone()).unwrap().text("xl/st.xml").unwrap().unwrap();
    assert!(xml.contains(r#"<left style="dashDot"><color rgb="FF00DEAD"/></left>"#));
    assert!(is_same(&b, &read(recolored).unwrap()[0].body));
}

#[test]
fn yesterday_is_not_a_reason_to_freeze_dependents() {
    let file = File {
        workbook: "",
        strings: "",
        styles: r#"<cellXfs><xf/><xf numFmtId="14"/></cellXfs>"#,
        sheets: vec![
            r#"<sheetData><row><c r="A1" s="1"><f>TODAY()</f><v>32000</v></c><c r="B1"><f>RAND()</f><v>4</v></c></row></sheetData>"#,
            r#"<sheetData><row><c r="A1"><f>S0!A1+1</f><v>32001</v></c><c r="B1"><f>SUM(S0!A1:B1)</f><v>32004</v></c><c r="C1"><f>INDIRECT("S0!A1")</f><v>32000</v></c></row></sheetData>"#,
        ],
    };
    let a = file.open().remove(0).body;
    let b = file.open().remove(0).body;
    assert!(is_same(&a, &b));
    let p = &a.sheet.pages()[1];
    assert_eq!(p.input(at("A1")), "=S0!A1+1");
    assert_eq!(p.input(at("B1")), "=SUM(S0!A1:B1)");
    assert_eq!(p.input(at("C1")), "=INDIRECT(\"S0!A1\")");
    assert_eq!(p.value(at("C1")), a.sheet.value(at("A1")));
    assert_ne!(p.value(at("C1")), Value::Num(32000.0));
}

#[test]
fn future_names_are_excel_only_and_never_change_quoted_text() {
    let mut b =
        File::sheet(r#"<sheetData><row><c r="A1"><v>5</v></c><c r="B1"><f>_xlfn._xlws.XLOOKUP(5,A1,A1)</f><v>5</v></c></row></sheetData>"#)
            .open()
            .remove(0)
            .body;
    assert_eq!(b.sheet.input(at("B1")), "=XLOOKUP(5,A1,A1)");
    b.sheet.set(at("C1"), "=TEXTJOIN(\";\",TRUE,\"XLOOKUP(\",{1,2;3,4})");
    let mut pkg = Package::open(write(&b).unwrap()).unwrap();
    let xml = pkg.part("xl/worksheets/sheet1.xml").unwrap().unwrap();
    let mut formulas = xml.child("sheetData").unwrap().all("row").flat_map(|r| r.all("c")).filter_map(|c| c.child("f").map(Node::text));
    assert_eq!(formulas.next().unwrap(), "_xlfn.XLOOKUP(5,A1,A1)");
    assert_eq!(formulas.next().unwrap(), "_xlfn.TEXTJOIN(\";\",TRUE,\"XLOOKUP(\",{1,2;3,4})");
}
