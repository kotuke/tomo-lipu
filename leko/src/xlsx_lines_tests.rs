use super::super::tests::{at, edit, open, part};
use super::*;
use crate::sheet::Sheet;
use shelf::ooxml::Part;

const NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

/// Книга, где на строки и столбцы первого листа опирается всё, что бывает в Excel.
fn rich() -> Vec<u8> {
    let part = |path, xml: String| Part { path, content_type: "x", xml };
    let first = concat!(
        r#"<dimension ref="A1:D6"/><sheetViews><sheetView workbookViewId="0"><pane ySplit="1" topLeftCell="A4"/><selection activeCell="B3" sqref="B3:C4"/></sheetView></sheetViews>"#,
        r#"<cols><col min="1" max="1" width="20" customWidth="1"/><col min="2" max="3" width="12" customWidth="1"/></cols><sheetData>"#,
        r#"<row r="1" spans="1:4"><c r="A1" s="1"><v>1</v></c><c r="B1" s="1"><v>2</v></c></row>"#,
        r#"<row r="2" ht="30" customHeight="1"><c r="A2" s="2"><v>10</v></c><c r="B2"><f t="shared" ref="B2:B4" si="0">A2*$A$1</f><v>10</v></c></row>"#,
        r#"<row r="3"><c r="A3" s="2"><v>20</v></c><c r="B3"><f t="shared" si="0"/><v>20</v></c></row>"#,
        r#"<row r="4"><c r="A4" s="2"><v>30</v></c><c r="B4"><f t="shared" si="0"/><v>30</v></c></row>"#,
        r#"<row r="6"><c r="A6"><f>SUM(A2:A4)</f><v>60</v></c><c r="B6"><f>MEDIAN(A2:A4)+D9</f><v>20</v></c></row></sheetData>"#,
        r#"<autoFilter ref="A1:B4"/><mergeCells count="2"><mergeCell ref="C3:C4"/><mergeCell ref="C6:D6"/></mergeCells>"#,
        r#"<conditionalFormatting sqref="A2:A4 D3"><cfRule type="expression" priority="1"><formula>$A2&gt;$A$6</formula></cfRule></conditionalFormatting>"#,
        r#"<dataValidations count="1"><dataValidation type="list" sqref="D4"><formula1>$A$2:$A$4</formula1></dataValidation></dataValidations>"#,
        r#"<hyperlinks><hyperlink ref="A6" location="Two!A1"/></hyperlinks><rowBreaks count="1"><brk id="4"/></rowBreaks><drawing r:id="d"/><legacyDrawing r:id="v"/>"#,
    );
    let page = |xml: &str| format!(r#"<worksheet xmlns="{NS}" xmlns:r="{RELS}">{xml}</worksheet>"#);
    let parts = [
        part("xl/workbook.xml", format!(r##"<workbook xmlns="{NS}" xmlns:r="{RELS}"><sheets><sheet name="One" sheetId="1" r:id="a"/><sheet name="Two" sheetId="2" r:id="b"/><sheet name="Hidden" sheetId="3" state="hidden" r:id="c"/></sheets><definedNames><definedName name="x">One!$A$2:$A$4</definedName><definedName name="_xlnm.Print_Titles" localSheetId="0">One!$1:$3</definedName></definedNames></workbook>"##)),
        part("xl/worksheets/sheet1.xml", page(first)),
        part("xl/worksheets/sheet2.xml", page(r#"<sheetData><row r="1"><c r="A1"><f>One!A3+A3</f><v>20</v></c><c r="B1"><f>SUM(One!A2:A4)</f><v>60</v></c></row></sheetData>"#)),
        part("xl/worksheets/sheet3.xml", page(r#"<sheetData><row r="1"><c r="A1"><f>One!A6</f><v>60</v></c></row></sheetData>"#)),
        part("xl/styles.xml", format!(r#"<styleSheet xmlns="{NS}"><fonts count="1"><font><sz val="11"/></font></fonts><fills count="1"><fill><patternFill patternType="none"/></fill></fills><borders count="2"><border/><border><top style="thin"/></border></borders><cellXfs count="3"><xf/><xf borderId="1"/><xf borderId="1" numFmtId="4"/></cellXfs></styleSheet>"#)),
        part("xl/drawings/drawing1.xml", r#"<xdr:wsDr xmlns:xdr="x"><xdr:twoCellAnchor><xdr:from><xdr:col>1</xdr:col><xdr:row>4</xdr:row></xdr:from><xdr:to><xdr:col>3</xdr:col><xdr:row>9</xdr:row></xdr:to></xdr:twoCellAnchor></xdr:wsDr>"#.into()),
        part("xl/charts/chart1.xml", r#"<c:chartSpace xmlns:c="c"><c:f>One!$A$2:$A$4</c:f></c:chartSpace>"#.into()),
        part("xl/comments1.xml", format!(r#"<comments xmlns="{NS}"><commentList><comment ref="A3"/><comment ref="A4"/></commentList></comments>"#)),
        part("xl/drawings/vml1.vml", r#"<xml xmlns:v="v" xmlns:x="x"><v:shape id="s"><x:ClientData><x:Anchor>1, 15, 3, 10, 3, 15, 7, 4</x:Anchor><x:Row>3</x:Row><x:Column>0</x:Column></x:ClientData></v:shape></xml>"#.into()),
        part("xl/worksheets/_rels/sheet1.xml.rels", format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="d" Type="{RELS}/drawing" Target="../drawings/drawing1.xml"/><Relationship Id="v" Type="{RELS}/vmlDrawing" Target="../drawings/vml1.vml"/><Relationship Id="k" Type="{RELS}/comments" Target="../comments1.xml"/></Relationships>"#)),
    ];
    let rel = |id: &str, n: u32| format!(r#"<Relationship Id="{id}" Type="{RELS}/worksheet" Target="worksheets/sheet{n}.xml"/>"#);
    let styles = format!(r#"<Relationship Id="s" Type="{RELS}/styles" Target="styles.xml"/>"#);
    ooxml::build(&parts, &[rel("a", 1), rel("b", 2), rel("c", 3), styles].concat()).unwrap()
}

fn one(bytes: &[u8]) -> String {
    part(bytes, "xl/worksheets/sheet1.xml")
}

/// Порядок свойств в теге ничего не значит, поэтому сравниваем их отсортированными.
fn sorted(xml: &str) -> String {
    let tag = |t: &str| {
        let (body, end) = t.strip_suffix('/').map_or((t, ""), |t| (t, "/"));
        let mut parts: Vec<&str> = body.split_inclusive("\" ").map(str::trim).collect();
        let head = parts.remove(0);
        let (name, first) = head.split_once(' ').unwrap_or((head, ""));
        parts.push(first);
        parts.retain(|p| !p.is_empty());
        parts.sort_unstable();
        format!("{name} {}{end}", parts.join(" ")).trim_end().to_owned()
    };
    xml.split('<').map(|p| p.split_once('>').map_or(p.to_owned(), |(t, rest)| format!("{}>{rest}", tag(t)))).collect::<Vec<_>>().join("<")
}

fn has(xml: &str, wanted: &[&str]) {
    let xml = sorted(xml);
    for w in wanted {
        assert!(xml.contains(w) || xml.contains(&sorted(w)), "нет {w}\n{xml}");
    }
}

fn insert(s: &mut Sheet, axis: Axis, at: usize, count: usize) {
    s.insert(axis, at, count, at.checked_sub(1)).unwrap();
}

#[test]
fn inserted_rows_move_everything_below() {
    let out = edit(&rich(), |b| {
        insert(&mut b.sheet, Axis::Rows, 2, 2);
        b.sheet.set(at("A3"), "15");
    })
    .unwrap();
    has(&one(&out), &[
        // Новые строки с рамками и высотой соседа.
        r#"<row r="3" ht="30" customHeight="1"><c r="A3" s="2"><v>15</v></c></row><row r="4" ht="30" customHeight="1"><c r="A4" s="2"/></row>"#,
        r#"<row r="2" ht="30" customHeight="1">"#,
        r#"<c r="B5"><f>A5"#,
        "<f>A5*$A$1</f><v>20</v>",
        "<f>SUM(A2:A6)</f><v>75</v>",
        "<f>MEDIAN(A2:A6)+D11</f>",
        r#"topLeftCell="A6""#,
        r#"<selection activeCell="B5" sqref="B5:C6"/>"#,
        r#"<autoFilter ref="A1:B6"/>"#,
        r#"<mergeCell ref="C5:C6"/><mergeCell ref="C8:D8"/>"#,
        r#"<conditionalFormatting sqref="A2:A6 D5">"#,
        "<formula>$A2&gt;$A$8</formula>",
        "<formula1>$A$2:$A$6</formula1>",
        r#"<dataValidation sqref="D6" type="list">"#,
        r#"<hyperlink location="Two!A1" ref="A8"/>"#,
        r#"<brk id="6"/>"#,
    ]);
    assert!(!one(&out).contains("shared") && !one(&out).contains("<dimension"));
    has(&part(&out, "xl/worksheets/sheet2.xml"), &["<f>One!A5+A3</f>", "<f>SUM(One!A2:A6)</f><v>75</v>"]);
    has(&part(&out, "xl/worksheets/sheet3.xml"), &["<f>One!A8</f>"]);
    has(&part(&out, "xl/workbook.xml"), &["One!$A$2:$A$6<", "One!$1:$5<", "fullCalcOnLoad"]);
    has(&part(&out, "xl/charts/chart1.xml"), &["One!$A$2:$A$6"]);
    has(&part(&out, "xl/drawings/drawing1.xml"), &["<xdr:row>6</xdr:row>", "<xdr:row>11</xdr:row>"]);
    has(&part(&out, "xl/comments1.xml"), &[r#"ref="A5""#, r#"ref="A6""#]);
    has(&part(&out, "xl/drawings/vml1.vml"), &["1, 15, 5, 10, 3, 15, 9, 4", "<x:Row>5</x:Row>"]);
}

#[test]
fn deleted_rows_take_their_own_with_them() {
    let out = edit(&rich(), |b| b.sheet.delete(Axis::Rows, 2, 2)).unwrap();
    let xml = one(&out);
    has(&xml, &[
        "<f>SUM(A2:A2)</f><v>10</v>",
        r#"<mergeCells count="1"><mergeCell ref="C4:D4"/></mergeCells>"#,
        r#"<conditionalFormatting sqref="A2:A2">"#,
        r#"<hyperlink location="Two!A1" ref="A4"/>"#,
        r#"<selection activeCell="A1" sqref="A1"/>"#,
    ]);
    // Правило стояло только на удалённой ячейке, и пустой перечень не остаётся.
    assert!(!xml.contains("dataValidation"), "{xml}");
    has(&part(&out, "xl/worksheets/sheet2.xml"), &["<f>One!#REF!+A3</f><v>#REF!</v>"]);
    assert!(!part(&out, "xl/comments1.xml").contains("<comment ") && !part(&out, "xl/drawings/vml1.vml").contains("shape"));
    assert_eq!(open(&out).sheet.pages()[1].display(at("A1")), "#REF!");
}

#[test]
fn columns_move_with_their_widths() {
    let out = edit(&rich(), |b| insert(&mut b.sheet, Axis::Cols, 1, 1)).unwrap();
    has(&one(&out), &[
        r#"<col customWidth="1" max="2" min="1" width="20"/>"#,
        r#"<col customWidth="1" max="4" min="3" width="12"/>"#,
        r#"<c r="A2" s="2"><v>10</v></c><c r="B2" s="2"/><c r="C2">"#,
        "<f>A2*$A$1</f>",
        r#"<mergeCell ref="D3:D4"/>"#,
        r#"<brk id="4"/>"#,
    ]);
    has(&part(&out, "xl/drawings/drawing1.xml"), &["<xdr:col>2</xdr:col>", "<xdr:col>4</xdr:col>", "<xdr:row>4</xdr:row>"]);
    let out = edit(&out, |b| b.sheet.delete(Axis::Cols, 0, 1)).unwrap();
    has(&one(&out), &["<f>#REF!*#REF!</f>", r#"<col customWidth="1" max="1" min="1" width="20"/>"#]);
}

/// Правка после отмены и нескольких вставок подряд: файл видит только то, что получилось.
#[test]
fn a_chain_of_changes_is_written_at_once() {
    let out = edit(&rich(), |b| {
        insert(&mut b.sheet, Axis::Rows, 1, 1);
        insert(&mut b.sheet, Axis::Cols, 0, 2);
        b.sheet.undo();
        b.sheet.delete(Axis::Rows, 4, 1);
        insert(&mut b.sheet, Axis::Rows, 5, 3);
        b.sheet.set(at("A2"), "5");
        b.sheet.on(1, |s| s.set(at("A5"), "=One!A3"));
    })
    .unwrap();
    has(&one(&out), &["<f>SUM(A3:A4)</f><v>30</v>", r#"<row r="9">"#]);
    has(&part(&out, "xl/worksheets/sheet2.xml"), &["<f>SUM(One!A3:A4)</f><v>30</v>", "<f>One!A3</f><v>10</v>"]);
    // После записи номера сходятся, и дальше правки идут как обычно.
    let mut b = open(&rich());
    insert(&mut b.sheet, Axis::Rows, 2, 1);
    let sent = shelf::Body::shape(&b).unwrap();
    let out = patch(&b, rich(), "").unwrap();
    insert(&mut b.sheet, Axis::Rows, 3, 1);
    let mut b = <Book as shelf::Body>::load(&shelf::Body::save(&b)).unwrap();
    shelf::Body::synced(&mut b, &sent);
    assert_eq!(b.sheet.pages()[0].ops(), [Op { axis: Axis::Rows, at: 3, count: 1, insert: true }]);
    let out = patch(&b, out, "").unwrap();
    assert!(is_same(&b, &open(&out)));
    has(&one(&out), &["<f>SUM(A2:A6)</f>"]);
}

#[test]
fn what_excel_must_do_itself_is_refused() {
    let array = String::from_utf8(one(&rich()).into_bytes()).unwrap().replace("<f>SUM(A2:A4)</f>", r#"<f t="array" ref="A6:A7">A2:A3</f>"#);
    let mut changes = BTreeMap::new();
    changes.insert("xl/worksheets/sheet1.xml".to_owned(), Some(array));
    let bytes = Package::open(rich()).unwrap().rebuild(changes).unwrap();
    assert!(edit(&bytes, |b| insert(&mut b.sheet, Axis::Rows, 6, 1)).unwrap_err().contains("array formula"));
    edit(&bytes, |b| insert(&mut b.sheet, Axis::Rows, 3, 1)).unwrap();
    edit(&bytes, |b| b.sheet.delete(Axis::Rows, 5, 2)).unwrap();
}

/// Вставляет и удаляет строки в книгах из `$OFFICE`, чтобы их проверили другие программы.
#[test]
#[ignore = "нужны файлы из других программ"]
fn real_workbooks_take_new_rows() {
    let dir = std::path::PathBuf::from(std::env::var("OFFICE").unwrap());
    std::fs::create_dir_all(dir.join("out")).unwrap();
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("xlsx")))
        .collect();
    files.sort();
    let (mut good, mut bad) = (0, 0);
    for path in files {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let bytes = std::fs::read(&path).unwrap();
        let mut b = read(bytes.clone()).unwrap_or_else(|e| panic!("{name}: {e}")).remove(0).body;
        let last = b.sheet.last_used();
        // Отказ записи допустим, расхождение после успешной записи — нет, даже до вставки.
        if last.row + 1 < ROWS {
            b.sheet.set(Pos::new(last.row + 1, 0), "77");
            match patch(&b, bytes.clone(), "") {
                Ok(out) => assert!(is_same(&b, &read(out).unwrap().remove(0).body), "{name}: расходится простая правка"),
                Err(e) => println!("{name}: простая правка: отказ: {e}"),
            }
        }
        type Step = Box<dyn Fn(&mut Sheet) -> bool>;
        let mut steps: Vec<(&str, Step)> = Vec::new();
        let middle = last.row / 2;
        steps.push(("строка", Box::new(move |s| s.insert(Axis::Rows, middle, 2, middle.checked_sub(1)).is_ok())));
        steps.push(("столбец", Box::new(move |s| s.insert(Axis::Cols, 1, 1, Some(0)).is_ok())));
        steps.push(("удаление", Box::new(move |s| {
            s.delete(Axis::Rows, middle, 1);
            true
        })));
        for (what, f) in steps {
            let mut b = read(bytes.clone()).unwrap().remove(0).body;
            let before = b.sheet.revision();
            if !f(&mut b.sheet) || b.sheet.revision() == before {
                println!("{name}: {what}: нет изменений");
                continue;
            }
            match patch(&b, bytes.clone(), "") {
                Err(e) => println!("{name}: {what}: отказ: {e}"),
                Ok(out) => {
                    let back = read(out.clone()).unwrap().remove(0).body;
                    if is_same(&b, &back) {
                        good += 1;
                        std::fs::write(dir.join("out").join(format!("{what}-{name}")), out).unwrap();
                    } else {
                        bad += 1;
                        println!("{name}: {what}: РАЗОШЛОСЬ");
                        for (x, y) in b.sheet.pages().iter().zip(back.sheet.pages()) {
                            for p in positions(x, y).into_iter().filter(|p| x.display(*p) != y.display(*p) || look(x, *p) != look(y, *p)).take(3) {
                                println!("   {} {p}: {:?} {:?} | {:?} {:?}", x.name, x.input(p), x.display(p), y.input(p), y.display(p));
                            }
                        }
                    }
                }
            }
        }
    }
    println!("верно {good}, разошлось {bad}");
    assert_eq!(bad, 0, "правки XLSX разошлись с прочитанным файлом");
    assert!(good > 0, "нет проверенных правок XLSX");
}

/// Сверяет `$OFFICE/out` с тем, что после своего пересчёта записал LibreOffice в `$OFFICE/lo`.
#[test]
#[ignore = "нужны файлы из других программ"]
fn libreoffice_agrees() {
    let dir = std::path::PathBuf::from(std::env::var("OFFICE").unwrap());
    let (mut cells, mut wrong, mut files) = (0, 0, 0);
    // Начинаем с исходных книг, чтобы не пропустить файл, который LibreOffice не пересчитал.
    for e in std::fs::read_dir(dir.join("out")).unwrap() {
        let path = e.unwrap().path();
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("xlsx")) {
            continue;
        }
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let open = |p| {
            let bytes = std::fs::read(p).unwrap_or_else(|e| panic!("{name}: {e}"));
            read(bytes).unwrap_or_else(|e| panic!("{name}: {e}")).remove(0).body.sheet
        };
        let (ours, theirs) = (open(path), open(dir.join("lo").join(&name)));
        assert_eq!(ours.pages().len(), theirs.pages().len(), "{name}: число листов");
        files += 1;
        let mut shown = 0;
        for (a, b) in ours.pages().iter().zip(theirs.pages()) {
            assert_eq!(a.name, b.name, "{name}: имя листа");
            for (p, input, _) in a.cells().filter(|c| c.1.starts_with('=')) {
                cells += 1;
                if !b.input(p).starts_with('=') || !near(&a.value(p), &b.value(p)) {
                    wrong += 1;
                    shown += 1;
                    if shown < 4 {
                        println!("{name}: {} {p} {input}: {:?} | {:?} {:?}", a.name, a.display(p), b.input(p), b.display(p));
                    }
                }
            }
        }
    }
    println!("файлов {files}, формул {cells}, иначе {wrong}");
    assert!(cells > 0, "нет формул для сравнения с LibreOffice");
    assert_eq!(wrong, 0, "формулы расходятся с LibreOffice");
}

/// Программы, которые сами не считают, показывают записанное в файле: после удаления это новые суммы.
#[test]
fn sums_in_the_file_are_counted_again() {
    let out = edit(&rich(), |s| s.sheet.delete(Axis::Rows, 2, 1)).unwrap();
    assert!(one(&out).contains("<f>SUM(A2:A3)</f><v>40</v>"), "{}", one(&out));
    assert!(part(&out, "xl/worksheets/sheet2.xml").contains("<f>SUM(One!A2:A3)</f><v>40</v>"));
}
