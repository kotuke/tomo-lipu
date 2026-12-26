use super::*;
use rune::rune_json::parse_owned;

fn table(rows: &[&[(&str, usize, usize)]]) -> Table {
    let cell = |(t, down, right): &(&str, usize, usize)| Cell { span: (*down, *right), ..Cell::new(TextEdit::new(*t)) };
    Table::build(Vec::new(), rows.iter().map(|r| r.iter().map(cell).collect()).collect(), true)
}

fn shown(t: &Table) -> Vec<String> {
    let cell = |c: &Cell| if c.is_covered() { "·".to_owned() } else { c.edit.text.clone() };
    t.rows.iter().map(|r| r.iter().map(cell).collect::<Vec<_>>().join(" ")).collect()
}

/// a a b
/// a a c
/// d e e
fn merged() -> Table {
    table(&[&[("a", 2, 2), ("b", 1, 1)], &[("c", 1, 1)], &[("d", 1, 1), ("e", 1, 2)]])
}

#[test]
fn merged_cells_take_their_places() {
    let t = merged();
    assert!(t.is_sound());
    assert_eq!(shown(&t), ["a · b", "· · c", "d e ·"]);
    assert_eq!((t.owner((1, 1)), t.owner((2, 2)), t.owner((0, 2))), ((0, 0), (2, 1), (0, 2)));
    assert_eq!(t.step((0, 0), true), Some((0, 2)));
    assert_eq!(t.step((1, 2), true), Some((2, 0)));
    assert_eq!((t.step((0, 0), false), t.step((2, 1), true)), (None, None));
    assert_eq!(t.block((1, 2), (2, 2)), (0..3, 0..3), "объединённую ячейку не режем");
}

#[test]
fn rows_and_columns_come_and_go_around_merged_cells() {
    for at in 0..=3 {
        let mut t = merged();
        t.insert_row(at, at.min(2));
        assert!(t.is_sound() && t.rows.len() == 4, "строка {at}: {:?}", shown(&t));
        let mut t = merged();
        t.insert_column(at, at.min(2));
        assert!(t.is_sound() && t.columns() == 4 && t.widths.len() == 4, "столбец {at}: {:?}", shown(&t));
        assert!((t.widths.iter().sum::<f32>() - PAGE_WIDTH).abs() < 0.1);
    }
    for from in 0..3 {
        for to in from + 1..=3 {
            let mut t = merged();
            assert_eq!(t.remove_rows(from..to), to - from < 3);
            assert!(t.is_sound(), "строки {from}..{to}: {:?}", shown(&t));
            let mut t = merged();
            assert_eq!(t.remove_columns(from..to), to - from < 3);
            assert!(t.is_sound(), "столбцы {from}..{to}: {:?}", shown(&t));
        }
    }
    let mut t = merged();
    t.remove_rows(0..1);
    assert_eq!(shown(&t), ["a · c", "d e ·"], "текст объединённой ячейки остаётся");
}

#[test]
fn odd_rows_are_completed() {
    let t = table(&[&[("a", 9, 1)], &[("b", 1, 1), ("c", 1, 1)], &[]]);
    assert!(t.is_sound() && t.columns() == 3);
    let none = Table::build(Vec::new(), Vec::new(), false);
    assert!(none.is_sound() && none.columns() == 1 && none.rows.len() == 1);
}

#[test]
fn a_table_reads_back() {
    let mut t = merged();
    t.rows[0][0].fill = Some(0xFF_EE00);
    t.rows[0][2].edit = Text::new(TextEdit::from_html_with_color("<p>one <b>two</b></p><ul><li>three</li></ul>")).edit;
    t.rows[1][2].edit.replace_text("");
    t.rows[1][2].face = Face { size: Some(30), ..Face::default() };
    t.lined = false;
    let back = Table::load(&parse_owned(&t.save().to_string()).unwrap()).unwrap();
    assert_eq!(back, t);
    for bad in [r#"{"rows":[],"widths":[]}"#, r#"{"rows":[[null]],"widths":[1]}"#, r#"{"rows":[[null,null],[null]],"widths":[1]}"#] {
        assert!(Table::load(&parse_owned(bad).unwrap()).is_none(), "{bad}");
    }
}

#[test]
fn tables_are_found_in_html() {
    let t = merged();
    let html = format!("<p>before</p>{}<p>after</p>", t.to_html(0..3, 0..3));
    let found = of_html(&html).unwrap();
    let [Piece::Html(a), Piece::Table(b), Piece::Html(c)] = &found[..] else { panic!() };
    assert_eq!((a.as_str(), c.as_str()), ("<p>before</p>", "<p>after</p>"));
    assert_eq!(shown(b), shown(&t));
    // Так пишут Excel и страницы в интернете: регистр любой, часть тегов не закрыта, внутри своя таблица.
    let odd = "<TABLE><TBODY><TR><TD bgcolor='#ffee00'>1<td colspan=2 style=\"color:red; background: rgb(1,2,3)\"><table><tr><td>in</td></tr></table>x</td></TR><tr><th>2</th></tr></TBODY></TABLE>";
    let parts = of_html(odd);
    let Some([_, Piece::Table(t), _]) = parts.as_deref().and_then(|p| <&[Piece; 3]>::try_from(p).ok()) else { panic!() };
    assert_eq!((t.rows.len(), t.columns()), (2, 3));
    assert_eq!((t.rows[0][0].fill, t.rows[0][1].fill), (Some(0xFF_EE00), Some(0x01_0203)));
    assert!(t.rows[0][1].edit.text.contains("in") && t.rows[1][0].edit.text == "2");
    assert!(of_html("<p>table</p><tablet>").is_none());
    assert!(of_html("<table>").is_none());
}

#[test]
fn a_block_of_cells_is_copied_as_rows() {
    let mut t = table(&[&[("a", 1, 1), ("b\tc", 1, 1)], &[("1", 1, 1), ("say \"no\"\nyes", 1, 1)]]);
    t.rows[0][0].fill = Some(0);
    assert_eq!(t.to_plain(0..2, 0..2), "a\t\"b\tc\"\n1\t\"say \"\"no\"\"\nyes\"");
    assert_eq!(t.to_plain(1..2, 0..1), "1");
}
