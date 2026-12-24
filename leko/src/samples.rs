//! Листы, с которыми открывается прототип.

use shelf::Doc;

use crate::currency::Currency;
use crate::format::Format;
use crate::formula::{Pos, Range};
use crate::sheet::{Alert, HAlign, Sheet, Style};
use crate::state::Book;

const HEADER_FILL: u32 = 0xF1F1F3;
const SUMMARY_FILL: u32 = 0xE3F1E7;
const GREEN: u32 = 0x2F8A48;

fn at(s: &str) -> Pos {
    Pos::parse(s).expect("адрес в примере задан верно")
}

fn range(a: &str, b: &str) -> Range {
    Range::new(at(a), at(b))
}

/// Заполняет лист строками начиная с `origin`; пустая строка оставляет ячейку пустой.
fn put(sheet: &mut Sheet, origin: &str, rows: &[&[&str]]) {
    let o = at(origin);
    sheet.set_many(rows.iter().enumerate().flat_map(|(r, row)| {
        row.iter()
            .enumerate()
            .filter(|(_, v)| !v.is_empty())
            .map(move |(c, v)| (Pos::new(o.row + r, o.col + c), (*v).to_owned()))
    }));
}

fn header(st: &mut Style) {
    st.bold = true;
    st.fill = Some(HEADER_FILL);
}

/// Давность примеров разная, чтобы список сразу выглядел жилым.
pub fn all(now: i64) -> Vec<Doc<Book>> {
    const DAY: i64 = 86_400_000;
    let doc = |id: &str, title: &str, days: i64, sheet: Sheet, widths: &[(usize, f32)]| {
        let mut book = Book::new(sheet);
        for (col, w) in widths {
            book.widths[*col] = *w;
        }
        Doc::new(id, title, now - days * DAY, book)
    };
    let budget_widths =
        [(0, 132.0), (1, 100.0), (2, 100.0), (3, 100.0), (4, 76.0), (5, 36.0), (6, 124.0)];
    vec![
        doc("monthly-budget", "Monthly Budget", 0, budget(), &budget_widths),
        doc("lisbon-in-april", "Lisbon in April", 1, lisbon(), &[(1, 180.0)]),
        doc("mortgage-calculator", "Mortgage Calculator", 4, mortgage(), &[(0, 140.0)]),
        doc("reading-list", "Reading List", 13, reading(), &[(0, 200.0), (1, 150.0)]),
    ]
}

fn budget() -> Sheet {
    let mut s = Sheet::default();
    put(&mut s, "A1", &[&["Category", "Budget", "Actual", "Left", "Used"]]);
    let spent = [
        ("Rent", "$2,400", "$2,400"),
        ("Groceries", "$650", "$583.42"),
        ("Dining out", "$300", "$352.80"),
        ("Utilities", "$220", "$241.10"),
        ("Internet", "$75", "$75"),
        ("Transport", "$180", "$121.50"),
        ("Subscriptions", "$64", "$58.97"),
        ("Health", "$150", "$40"),
        ("Fun", "$250", "$187.25"),
    ];
    for (i, (name, budget, actual)) in spent.iter().enumerate() {
        let r = i + 2;
        put(&mut s, &format!("A{r}"), &[&[name, budget, actual, &format!("=B{r}-C{r}"), &format!("=C{r}/B{r}")]]);
    }
    put(&mut s, "A11", &[&["Total", "=SUM(B2:B10)", "=SUM(C2:C10)", "=B11-C11", "=C11/B11"]]);
    put(
        &mut s,
        "G1",
        &[
            &["Summary"],
            &["Take-home pay", "$6,800"],
            &["Spent", "=C11"],
            &["Left over", "=H2-H3"],
            &["Savings rate", "=H4/H2"],
            &["Over budget", "=COUNTIF(D2:D10,\"<0\")"],
        ],
    );
    s.restyle(range("A1", "E1"), header);
    s.restyle(range("B1", "E1"), |st| st.align = Some(HAlign::Right));
    s.restyle(range("B2", "D11"), |st| st.format = Format::Currency(Currency::Usd));
    s.restyle(range("D2", "D11"), |st| st.alert = Some(Alert::Negative));
    s.restyle(range("E2", "E11"), |st| {
        st.format = Format::Percent(0);
        st.alert = Some(Alert::OverOne);
    });
    s.restyle(range("A11", "E11"), |st| st.bold = true);
    s.restyle(range("G1", "H1"), |st| {
        st.bold = true;
        st.fill = Some(SUMMARY_FILL);
    });
    s.restyle(range("H2", "H4"), |st| st.format = Format::Currency(Currency::Usd));
    s.restyle(range("H4", "H4"), |st| {
        st.bold = true;
        st.color = Some(GREEN);
    });
    s.restyle(range("H5", "H5"), |st| st.format = Format::Percent(1));
    s.forget_history();
    s
}

fn lisbon() -> Sheet {
    let mut s = Sheet::default();
    put(
        &mut s,
        "A1",
        &[
            &["Date", "Plan", "Cost"],
            &["Apr 10, 2027", "Flight and check-in", "$412"],
            &["Apr 11, 2027", "Alfama walk", "$35"],
            &["Apr 12, 2027", "Day trip to Sintra", "$68.50"],
            &["Apr 13, 2027", "Tile museum", "$24"],
            &["Total", "", "=SUM(C2:C5)"],
        ],
    );
    s.restyle(range("A1", "C1"), header);
    s.restyle(range("C1", "C1"), |st| st.align = Some(HAlign::Right));
    s.restyle(range("A2", "A5"), |st| st.align = Some(HAlign::Left));
    s.restyle(range("A6", "C6"), |st| st.bold = true);
    s.restyle(range("C2", "C6"), |st| st.format = Format::Currency(Currency::Usd));
    s.forget_history();
    s
}

fn mortgage() -> Sheet {
    let mut s = Sheet::default();
    put(
        &mut s,
        "A1",
        &[
            &["Home price", "$520,000"],
            &["Down payment", "20%"],
            &["Interest rate", "6.25%"],
            &["Term, years", "30"],
            &["Loan amount", "=B1*(1-B2)"],
            &["Monthly payment", "=-PMT(B3/12,B4*12,B5)"],
            &["Total interest", "=B6*B4*12-B5"],
        ],
    );
    s.restyle(range("B5", "B7"), |st| st.format = Format::Currency(Currency::Usd));
    s.restyle(range("A6", "B6"), |st| st.bold = true);
    s.forget_history();
    s
}

fn reading() -> Sheet {
    let mut s = Sheet::default();
    put(
        &mut s,
        "A1",
        &[
            &["Title", "Author", "Pages"],
            &["The Timeless Way of Building", "Christopher Alexander", "552"],
            &["Thinking in Systems", "Donella Meadows", "240"],
            &["The Design of Everyday Things", "Don Norman", "368"],
        ],
    );
    s.restyle(range("A1", "C1"), header);
    s.restyle(range("C1", "C1"), |st| st.align = Some(HAlign::Right));
    s.forget_history();
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_matches_the_mockup() {
        let s = budget();
        for (cell, want) in [
            ("B11", "$4,289.00"),
            ("C11", "$4,060.04"),
            ("D11", "$228.96"),
            ("E11", "95%"),
            ("D4", "-$52.80"),
            ("E4", "118%"),
            ("H4", "$2,739.96"),
            ("H5", "40.3%"),
            ("H6", "2"),
        ] {
            assert_eq!(s.display(at(cell)), want, "{cell}");
        }
        assert!(s.is_alert(at("D4")) && s.is_alert(at("E5")));
        assert!(!s.is_alert(at("E6")), "ровно 100% ещё не перерасход");
        let sum = s.summary(range("C2", "C10")).unwrap();
        assert_eq!(crate::format::number(sum.average, sum.format), "$451.12");
    }

    #[test]
    fn mortgage_payment_is_correct() {
        assert_eq!(mortgage().display(at("B6")), "$2,561.38");
    }
}
