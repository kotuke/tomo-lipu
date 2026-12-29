//! Сверка до подстановки сохранённых значений вместо расходящихся формул.
use super::*;
use std::cell::RefCell;

#[derive(Default, Debug)]
struct Counts {
    all: usize,
    new: usize,
    different: usize,
    missing: usize,
    volatile: usize,
    old_different: usize,
}
thread_local! {static TOTAL:RefCell<Option<Counts>> = const {RefCell::new(None)};}

pub(super) fn record(pages: &[Raw], sheet: &Sheet, kept: &HashMap<(usize, Pos), Expr>, cx: &Context) {
    TOTAL.with_borrow_mut(|counts| {
        let Some(counts) = counts else { return };
        let old = [
            "SUM", "COUNT", "AVERAGE", "MIN", "MAX", "COUNTA", "COUNTIF", "SUMIF", "ABS", "ROUND", "PMT", "IF", "IFERROR", "AND",
            "OR", "NOT",
        ];
        let added: Vec<_> = crate::calc::ALL.iter().map(|f| f.name).filter(|f| !old.contains(f)).collect();
        for (&(i, p), e) in kept {
            let c = &pages[i].cells[&p];
            let page = &sheet.pages()[i];
            let new = e.uses(&added);
            if c.saved == Saved::Nothing || cx.stale && (c.saved == Saved::Num(0.0) || c.saved == Saved::Text(String::new())) {
                counts.missing += 1;
                continue;
            }
            if page.volatile.contains(&p) {
                counts.volatile += 1;
                continue;
            }
            counts.all += 1;
            counts.new += usize::from(new);
            let ok = match &c.saved {
                Saved::Err(msg) => page.display(p) == *msg,
                _ => agrees(page, p, c, cx),
            };
            if !ok {
                if new {
                    counts.different += 1;
                } else {
                    counts.old_different += 1;
                }
                println!(
                    "{} {} {p}: {} => {:?} / {:?} stale={}",
                    if new { "NEW" } else { "OLD" },
                    page.name,
                    c.formula.as_deref().unwrap_or_default(),
                    page.value(p),
                    c.saved,
                    cx.stale
                );
            }
        }
    });
}

#[test]
#[ignore = "нужны книги для сравнения в OFFICE"]
fn real_workbooks_compare_formulas() {
    let dir = std::env::var("OFFICE").unwrap();
    let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().map(|f| f.unwrap().path()).filter(|p| p.is_file()).collect();
    files.sort();
    TOTAL.set(Some(Counts::default()));
    let mut read = 0;
    for file in files {
        println!("FILE {}", file.file_name().unwrap().to_string_lossy());
        match read_old(std::fs::read(file).unwrap()) {
            Ok(_) => read += 1,
            Err(e) => println!("отказ: {e}"),
        }
    }
    let counts = TOTAL.take().unwrap();
    println!("Прочитано {read}: {counts:?}");
    assert!(counts.all > 0, "нет формул с сохранённым результатом для сравнения");
    assert_eq!(counts.different + counts.old_different, 0, "пересчёт расходится с сохранёнными результатами");
}
