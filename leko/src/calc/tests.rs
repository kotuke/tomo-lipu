use super::*;
use crate::Book;
use crate::format::Format;
use crate::sheet::Sheet;

fn at(s: &str) -> Pos {
    Pos::parse(s).unwrap()
}

// Этот же лист можно пересчитать в другой программе, см. `examples_for_comparison`.
const CASES: &[(&str, &str)] = &[
    ("VLOOKUP(3,A1:B4,2,FALSE)", "30"),
    ("VLOOKUP(2.5,A1:B4,2)", "20"),
    ("VLOOKUP(0,A1:B4,2)", "#N/A"),
    ("HLOOKUP(2,{1,2;3,4},2,FALSE)", "4"),
    ("XLOOKUP(3,A1:A4,B1:B4)", "30"),
    ("XLOOKUP(8,A1:A4,B1:B4,\"none\")", "none"),
    ("XLOOKUP(3.5,A1:A4,B1:B4,,-1)", "30"),
    ("XMATCH(\"a*\",C1:C4,2,-1)", "3"),
    ("INDEX(B1:B4,MATCH(3,A1:A4,0))", "30"),
    ("MATCH(3,{5,4,2},-1)", "2"),
    ("CHOOSE(2,NA(),\"yes\")", "yes"),
    ("IFNA(NA(),42)", "42"),
    ("IFNA(1/0,42)", "#DIV/0!"),
    ("IFS(FALSE,1,TRUE,2)", "2"),
    ("SWITCH(2,1,4,2,8,0)", "8"),
    ("ROW(A2)+COLUMN(B1)+ROWS(A2:B4)+COLUMNS(A2:B4)", "9"),
    ("SUM(OFFSET(A1,1,1,2))", "50"),
    ("INDIRECT(\"B\"&A3)", "30"),
    ("SUM(A1:INDEX(A1:A4,3))", "6"),
    ("SUMIF(C1:C4,\"a*\",B1:B4)", "40"),
    ("SUMIFS(B1:B4,A1:A4,\">1\",C1:C4,\"a?\")", "30"),
    ("COUNTIF(C1:C4,\"~*\")", "1"),
    ("COUNTIFS(A1:A4,\"<>2\",B1:B4,\"<40\")", "2"),
    ("AVERAGEIF(A1:A4,\">=2\",B1:B4)", "30"),
    ("AVERAGEIFS(B1:B4,C1:C4,\"a*\")", "20"),
    ("MINIFS(B1:B4,C1:C4,\"a*\")", "10"),
    ("MAXIFS(B1:B4,C1:C4,\"a*\")", "30"),
    ("SUMPRODUCT(A1:A4,B1:B4)", "300"),
    ("SUMPRODUCT((A1:A4>1)*(B1:B4<40)*B1:B4)", "50"),
    ("SUMPRODUCT({1,2;3,4},{2,3;4,5})", "40"),
    ("COUNTBLANK(C1:C6)", "2"),
    ("DATE(2024,3,0)+1", "45352"),
    ("YEAR(DATE(2024,13,1))", "2025"),
    ("MONTH(EDATE(DATE(2024,1,31),1))", "2"),
    ("DAY(EOMONTH(DATE(2024,1,31),1))", "29"),
    ("WEEKDAY(DATE(2024,1,1),2)", "1"),
    ("WEEKNUM(DATE(2024,1,8),2)", "2"),
    ("ISOWEEKNUM(DATE(2021,1,1))", "53"),
    ("DATEDIF(DATE(2020,2,29),DATE(2023,2,28),\"Y\")", "2"),
    ("DAYS(DATE(2024,3,1),DATE(2024,2,1))", "29"),
    ("NETWORKDAYS(DATE(2024,1,1),DATE(2024,1,7))", "5"),
    ("DAY(WORKDAY(DATE(2024,1,5),1))", "8"),
    ("DATEVALUE(\"2024-01-01\")", "45292"),
    ("HOUR(TIME(23,45,12))", "23"),
    ("MINUTE(0.25+TIME(0,5,0))", "5"),
    ("SECOND(TIME(23,45,12))", "12"),
    ("LEFT(\"Москва\",3)&RIGHT(\"Москва\",3)", "Москва"),
    ("MID(\"abcd\",2,2)", "bc"),
    ("LEN(TRIM(\" a   b \"))", "3"),
    ("UPPER(LOWER(\"Abc\"))", "ABC"),
    ("PROPER(\"hELLO world\")", "Hello World"),
    ("CONCATENATE(\"AB\",2)", "AB2"),
    ("CONCAT(A1:A3)", "123"),
    ("TEXTJOIN(\"/\",TRUE,C1:C6)", "aa/bb/Ab/*"),
    ("SUBSTITUTE(\"aba\",\"a\",\"!\",2)", "ab!"),
    ("REPLACE(\"abc\",2,2,\"z\")", "az"),
    ("FIND(\"b\",\"abc\")", "2"),
    ("SEARCH(\"B?\",\"abc\")", "2"),
    ("TEXT(1234.5,\"#,##0.00\")", "1,234.50"),
    ("TEXT(DATE(2024,2,29)+TIME(9,8,7),\"yyyy-mm-dd hh:mm:ss\")", "2024-02-29 09:08:07"),
    ("TEXT(0.123,\"0.0%\")", "12.3%"),
    ("VALUE(\"12.5%\")", "0.125"),
    ("REPT(\"ab\",2)", "abab"),
    ("EXACT(\"A\",\"a\")", "FALSE"),
    ("CODE(CHAR(65))", "65"),
    ("ROUNDUP(-2.12,1)", "-2.2"),
    ("ROUNDDOWN(-2.12,1)", "-2.1"),
    ("INT(-2.1)+TRUNC(-2.1)", "-5"),
    ("MOD(-5,3)", "1"),
    ("POWER(2,3)+SQRT(4)", "10"),
    ("SQRT(-1)", "#NUM!"),
    ("CEILING(0.3,0.1)", "0.3"),
    ("FLOOR(3.5,2)+MROUND(7,2)", "10"),
    ("SIGN(-2)+LN(EXP(3))+LOG(8,2)+LOG10(100)", "7"),
    ("ROUND(PI(),2)", "3.14"),
    ("PRODUCT(A1:A4)", "24"),
    ("MEDIAN(A1:A4)", "2.5"),
    ("STDEV.S(A1:A3)", "1"),
    ("VAR.P(A1:A4)", "1.25"),
    ("LARGE(A1:A4,2)+SMALL(A1:A4,2)", "5"),
    ("RANK(3,A1:A4)", "2"),
    ("QUOTIENT(-5,2)", "-2"),
    ("SUBTOTAL(9,A1:A4)", "10"),
    ("PMT(0,10,500)", "-50"),
    ("PV(0,10,-50)", "500"),
    ("FV(0,10,-50)", "500"),
    ("NPER(0,-50,500)", "10"),
    ("ROUND(RATE(1,-110,100),6)", "0.1"),
    ("NPV(0.1,110)", "100"),
    ("ROUND(IRR({-100;110}),6)", "0.1"),
    ("AND(TRUE(),NOT(FALSE()),OR(FALSE,TRUE),XOR(1,0))", "TRUE"),
    ("AND(ISBLANK(C5),ISNUMBER(A1),ISTEXT(C1),ISERROR(1/0),ISNA(NA()),ISEVEN(2),ISODD(1))", "TRUE"),
    ("N(TRUE)+N(\"12\")", "1"),
    ("IFERROR(1/0,2)", "2"),
];

fn sample() -> Book {
    let mut b = Book::default();
    for (c, v) in [
        ("A1", "1"),
        ("A2", "2"),
        ("A3", "3"),
        ("A4", "4"),
        ("B1", "10"),
        ("B2", "20"),
        ("B3", "30"),
        ("B4", "40"),
        ("C1", "aa"),
        ("C2", "bb"),
        ("C3", "Ab"),
        ("C4", "*"),
    ] {
        b.sheet.set(at(c), v);
    }
    b.sheet.set_many(CASES.iter().enumerate().map(|(i, (src, _))| (Pos::new(i, 3), format!("={src}"))));
    b
}

#[test]
fn reference_values_and_round_trip() {
    let b = sample();
    let back = crate::xlsx::read(crate::xlsx::write(&b).unwrap()).unwrap().remove(0).body;
    for (i, (src, want)) in CASES.iter().enumerate() {
        let p = Pos::new(i, 3);
        assert_eq!(b.sheet.display(p), *want, "{src}");
        assert_eq!(back.sheet.input(p), b.sheet.input(p), "{src}");
        assert_eq!(back.sheet.display(p), *want, "{src}");
    }
}

#[test]
#[ignore = "пишет книгу для пересчёта LibreOffice"]
fn examples_for_comparison() {
    let dir = std::path::PathBuf::from(std::env::var("OFFICE").unwrap());
    std::fs::write(dir.join("out/functions.xlsx"), crate::xlsx::write(&sample()).unwrap()).unwrap();
}

#[test]
fn changing_a_dynamic_address_rebuilds_its_dependencies() {
    let mut s = Sheet::default();
    for (p, src) in [("A1", "=INDIRECT(B1)"), ("B1", "D1"), ("C1", "=A1+2"), ("D1", "=OFFSET(A1,1,0)"), ("A2", "=5+1")] {
        s.set(at(p), src);
    }
    assert_eq!(s.display(at("C1")), "8");
    s.set(at("B1"), "C1");
    assert_eq!(s.display(at("C1")), "#CYCLE!");
    s.set(at("A1"), "=IF(FALSE,C1,ROW(A1))");
    assert_eq!(s.display(at("C1")), "3");
    s.set(at("D1"), "=SUMIF(A1:A2,\">0\",E1)");
    s.set(at("E2"), "=A1*8");
    assert_eq!(s.display(at("D1")), "8");
}

#[test]
fn clock_random_and_serial_numbers() {
    let mut s = Sheet::default();
    for (p, src) in [
        ("A1", "1970-01-01"),
        ("A2", "=A1+1"),
        ("A3", "=TODAY()"),
        ("A4", "=NOW()"),
        ("B1", "=A3=INT(A4)"),
        ("B2", "=RAND()"),
        ("B3", "=B2"),
        ("B4", "=RANDBETWEEN(7,7)"),
    ] {
        s.set(at(p), src);
    }
    assert_eq!(s.display(at("A2")), "25570");
    assert_eq!(s.style(at("A3")).format, Format::Date);
    assert_eq!(s.style(at("A4")).format, Format::DateTime);
    assert_eq!(s.display(at("B1")), "TRUE");
    assert_eq!(s.display(at("B4")), "7");
    let old = s.value(at("B2"));
    s.set(at("Z1"), "1");
    assert_ne!(s.value(at("B2")), old);
    assert_eq!(s.value(at("B2")), s.value(at("B3")));
}

#[test]
fn localized_names_and_separators_leave_literals_alone() {
    shelf::lang::in_russian(|| {
        let english = "=SUMIFS(A1:A4,C1:C4,\"ВПР(\")+STDEV.P({1,2;3,4})";
        assert_eq!(format::typed("=СУММЕСЛИМН(A1:A4;C1:C4;\"ВПР(\")+СТАНДОТКЛОН.Г({1\\2;3\\4})"), english);
        assert_eq!(format::typed(&format::shown(english)), english);
        assert_eq!(format::typed("=впр(2;A1:B4;2;ложь)"), "=VLOOKUP(2,A1:B4,2,FALSE)");
        assert_eq!(format::typed("=СЕГОДНЯ()"), "=TODAY()");
    });
}

#[test]
fn bad_arrays_and_huge_arguments_are_refused() {
    for bad in ["{1,2;3;4,5,6}", "{A1}", &"{".repeat(10000), &format!("1{}", "%".repeat(10000))] {
        assert!(Expr::parse(bad).is_err());
    }
    let mut s = Sheet::default();
    for src in ["=OFFSET(B2,1E99,0)", "=REPT(\"u\",1E60)", "=SUM(A1:A10000*B1:ZZ1)"] {
        s.set(at("C3"), src);
        assert!(matches!(s.value(at("C3")), Value::Err(_)), "{src}");
    }
}

#[test]
#[ignore = "замер пересчёта рабочей книги в release"]
fn ten_thousand_rows() {
    let mut sheet = Sheet::default();
    let cells = (0..ROWS).flat_map(|r| {
        let n = r + 1;
        [
            n.to_string(),
            (n * 2).to_string(),
            format!("=VLOOKUP(A{n},A$1:B$10000,2,FALSE)"),
            format!("=SUMIFS(B$1:B$10000,A$1:A$10000,A{n})"),
        ]
        .into_iter()
        .enumerate()
        .map(move |(c, v)| (Pos::new(r, c), v))
    });
    sheet.set_many(cells);
    let start = std::time::Instant::now();
    sheet.set(at("B10000"), "42");
    println!("Пересчёт 20 000 формул: {:?}", start.elapsed());
    assert_eq!(sheet.display(at("C10000")), "42");
    assert_eq!(sheet.display(at("D10000")), "42");
}

#[test]
fn subtotal_reacts_to_hidden_rows_and_skips_nested_totals() {
    let mut s = Sheet::default();
    for (p, src) in [("A1", "3"), ("A2", "4"), ("A3", "=SUBTOTAL(9,A1:A2)"), ("A4", "=SUBTOTAL(109,A1:A3)")] {
        s.set(at(p), src);
    }
    assert_eq!(s.display(at("A4")), "7");
    s.lay(|layout| {
        layout.hidden.insert(1);
    });
    assert_eq!(s.display(at("A3")), "7");
    assert_eq!(s.display(at("A4")), "3");
}

#[test]
fn public_lookup_also_supplies_dynamic_ranges() {
    struct Data;
    impl crate::formula::Lookup for Data {
        fn value(&self, p: Pos) -> Value {
            Value::Num((p.row + 1) as f64)
        }
        fn far(&self, name: &str) -> Option<&dyn crate::formula::Lookup> {
            (name == "Log").then_some(self)
        }
    }
    for (src, value) in
        [("SUM(OFFSET(A1,1,1,2))", 5.0), ("SUM(INDIRECT(\"Log!B2:B4\"))", 9.0), ("DATEVALUE(\"01-FEBRUARY-2020\")", 43862.0)]
    {
        assert_eq!(Expr::parse(src).unwrap().eval(&Data), Value::Num(value), "{src}");
    }
}

#[test]
fn registry_names_parse_in_both_languages() {
    let mut names = std::collections::HashSet::new();
    for f in &ALL {
        assert!(names.insert(f.name));
        assert_eq!(english(&format!("{}()", f.russian)), format!("{}()", f.name));
        for n in [*f.arity.start(), *f.arity.end()] {
            let args = vec!["1"; n].join(",");
            let src = format!("{}({args})", f.name);
            let e = Expr::parse(&src).unwrap_or_else(|_| panic!("{src}"));
            assert!(e.supported(), "{src}");
            if f.takes(n) {
                let board = Board::new(1, HashMap::new(), Moment::now());
                assert!(board.eval(&e, (0, Pos::default())).is_ok(), "{src}");
            }
        }
    }
}

#[test]
fn errors_and_blank_cells_are_not_zeroes() {
    let mut sheet = Sheet::default();
    for (p, v) in [
        ("A1", "0"),
        ("A2", "=\"\""),
        ("A3", "#N/A"),
        ("A4", "'0"),
        ("B1", "=COUNTIF(A1:A5,0)"),
        ("B2", "=COUNTIF(A1:A5,\"\")"),
        ("B3", "=IFNA(A3,7)"),
        ("B4", "=SUMPRODUCT(IFERROR(A1:A5*1,0))"),
        ("B5", "=COUNTBLANK(A:A)"),
    ] {
        sheet.set(at(p), v);
    }
    for (p, want) in [("B1", "2"), ("B2", "2"), ("B3", "7"), ("B4", "0"), ("B5", "9997")] {
        assert_eq!(sheet.display(at(p)), want, "{p}");
    }
    let data = HashMap::from([(at("A1"), Value::Num(4.0))]);
    assert_eq!(Expr::parse("A1+3").unwrap().eval(&data), Value::Num(7.0));
}
