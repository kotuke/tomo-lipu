use super::*;
use shelf::Body;
use shelf::commands::{Turn, run, version};

fn text(html: &str) -> Text {
    let mut t = Text::new(TextEdit::from_html_with_color(html));
    t.edit.clear_history();
    t
}

fn ask(t: &mut Text, name: &str, mut args: Value) -> Result<Value, String> {
    if ALL.iter().any(|c| c.name == name && c.edits) {
        args.as_object_mut().unwrap().push(("version".to_owned(), version(t).into()));
    }
    run(t, name, &args)
}

const LETTER: &str = "<h1>План</h1><p>Один <b>жирный</b><br>перенос</p><ul><li>раз</li><li>два</li></ul><p>Конец</p>";

fn shown(t: &Text) -> Vec<(Block, String)> {
    let blocks = t.edit.blocks();
    paragraphs(&t.edit).iter().map(|p| (blocks[p.lines.start], t.edit.text[body_range(p, blocks.len())].to_owned())).collect()
}

#[test]
fn what_was_read_writes_back_the_same() {
    for d in crate::samples::all(0).iter().map(|d| Text::load(&d.save()).unwrap()).chain([text(LETTER)]) {
        let mut t = d;
        let was = Content::of(&t.edit);
        let read = ask(&mut t, "read", json!({})).unwrap();
        for p in read.get("paragraphs").unwrap().as_array().unwrap() {
            let html = p.get("html").unwrap().as_str().unwrap();
            if html.contains("></p>") && html.starts_with("<p data-style") {
                continue;
            }
            ask(&mut t, "write", json!({ "from": p.get("n").unwrap().clone(), "html": html })).unwrap();
            assert!(Content::of(&t.edit) == was, "{html}\n{:?}\n{:?}", t.edit.text, was.text);
        }
    }
}

#[test]
fn paragraphs_are_added_changed_and_removed() {
    let mut t = text(LETTER);
    t.edit.set_caret(t.edit.text.len());
    ask(&mut t, "insert", json!({ "after": 2, "html": "<h2>Новый</h2><p>x <a href=\"https://a.b\">y</a></p>" })).unwrap();
    ask(&mut t, "insert", json!({ "after": 0, "html": "<p>верх</p>" })).unwrap();
    ask(&mut t, "insert", json!({ "after": 8, "html": "<p><i>низ</i></p>" })).unwrap();
    let names: Vec<_> = shown(&t).into_iter().map(|(_, s)| s).collect();
    assert_eq!(names, ["верх", "План", "Один жирный\nперенос", "Новый", "x y", "раз", "два", "Конец", "низ"]);
    assert_eq!(t.edit.soft_breaks(), [3]);
    let marked = |t: &Text| -> Vec<String> { t.edit.marks().iter().map(|m| t.edit.text[m.start..m.end].to_owned()).collect() };
    assert_eq!(marked(&t), ["жирный", "y", "низ"]);
    ask(&mut t, "remove", json!({ "from": 9 })).unwrap();
    ask(&mut t, "remove", json!({ "from": 1, "to": 3 })).unwrap();
    assert_eq!(shown(&t)[0], (Block::Heading(2), "Новый".into()));
    assert_eq!((t.edit.range().0, marked(&t)), (t.edit.text.len(), vec!["y".to_owned()]), "курсор остался в конце");
    ask(&mut t, "style", json!({ "from": 1, "to": 2, "style": "quote" })).unwrap();
    assert!(shown(&t)[..2].iter().all(|(b, _)| *b == Block::Quote));
    ask(&mut t, "remove", json!({ "from": 1, "to": 5 })).unwrap();
    assert_eq!(shown(&t), [(Block::Paragraph, String::new())]);
    ask(&mut t, "insert", json!({ "after": 1, "html": "<h1>Снова</h1>" })).unwrap();
    assert_eq!(shown(&t), [(Block::Heading(1), "Снова".into())]);
}

#[test]
fn replacing_words_keeps_their_look() {
    let mut t = text("<p>Цена <b>10</b> и 10</p>");
    assert!(ask(&mut t, "replace", json!({ "find": "10", "with": "250" })).unwrap_err().contains("2 times"));
    ask(&mut t, "replace", json!({ "find": "10", "with": "250", "all": true })).unwrap();
    assert_eq!(
        (t.edit.text.as_str(), t.edit.to_html().contains("<strong>250</strong>") || t.edit.to_html().contains("<b>250</b>")),
        ("Цена 250 и 250", true),
        "{}",
        t.edit.to_html()
    );
    let found = ask(&mut t, "find", json!({ "text": "ЦЕНА" })).unwrap();
    assert_eq!(found.get("matches").unwrap().as_array().unwrap().len(), 1);
}

#[test]
fn bad_html_does_no_harm() {
    let mut t = text("<p>x</p>");
    assert!(ask(&mut t, "write", json!({ "from": 1, "html": "" })).is_err());
    let html = "<script>alert(1)</script><p><a href=\"javascript:alert(1)\">ссылка</a> <b>не закрыт";
    ask(&mut t, "write", json!({ "from": 1, "html": html })).unwrap();
    assert!(!t.edit.text.contains("alert") && t.edit.text.contains("ссылка"), "{}", t.edit.text);
    assert!(t.edit.marks().iter().all(|m| !matches!(m.mark, Mark::Link(_))));
    assert!(Text::load(&t.save()).is_some());
}

#[test]
fn a_whole_answer_is_undone_at_once() {
    let mut t = text(LETTER);
    let was = Content::of(&t.edit);
    let turn = Turn::begin(&mut t);
    ask(&mut t, "style", json!({ "from": 2, "style": "heading" })).unwrap();
    ask(&mut t, "write", json!({ "from": 1, "html": "<h1>Новый <u>план</u></h1>" })).unwrap();
    ask(&mut t, "remove", json!({ "from": 5 })).unwrap();
    turn.finish(&mut t);
    let now = Content::of(&t.edit);
    t.edit.undo();
    assert!(Content::of(&t.edit) == was);
    t.edit.redo();
    assert!(Content::of(&t.edit) == now);
    assert_eq!(t.edit.history_len(), (1, 0));
}

fn table(t: &Text) -> &table::Table {
    t.tables.get(t.anchors()[0].1).unwrap()
}

#[test]
fn tables_have_paragraph_numbers_and_cells_have_paragraphs() {
    let mut t = text("<p>До<br>таблицы</p><p>После</p>");
    let start = version(&t);
    let result = ask(&mut t, "insert", json!({ "after": 1, "rows": [["A", "B"], [1, null]] })).unwrap();
    assert_eq!(result.get("table").unwrap().as_u64(), Some(2));
    let read = ask(&mut t, "read", json!({})).unwrap();
    let all = read.get("paragraphs").unwrap().as_array().unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(all[1].get("rows").unwrap().as_u64(), Some(2));
    assert!(!read.to_string().contains(ANCHOR));
    let turn = Turn::begin(&mut t);
    let before = version(&t);
    ask(&mut t, "insert", json!({ "table": 2, "after": 1, "rows": [["раз", 2], ["три", true]] })).unwrap();
    ask(&mut t, "remove", json!({ "table": 2, "from": 3, "to": 4 })).unwrap();
    ask(&mut t, "write", json!({ "table": 2, "row": 2, "column": 1, "from": 1, "html": "<b>два</b><br>три" })).unwrap();
    ask(&mut t, "insert", json!({ "table": 2, "row": 2, "column": 1, "after": 0, "html": "<p>один</p>" })).unwrap();
    let read = ask(&mut t, "read", json!({ "table": 2, "row": 2, "column": 1, "from": 2 })).unwrap();
    assert_eq!(read.get("total").unwrap().as_u64(), Some(2));
    assert!(read.to_string().contains("два"));
    ask(&mut t, "remove", json!({ "table": 2, "row": 2, "column": 1, "from": 1 })).unwrap();
    assert_eq!(table(&t).rows[1][0].edit.text, "два\nтри");
    assert_eq!(table(&t).rows[1][0].edit.soft_breaks(), [1]);
    let read = ask(&mut t, "read", json!({ "table": 2 })).unwrap();
    let cells = read.get("cells").unwrap().as_array().unwrap();
    assert_eq!(cells.len(), 4);
    assert_eq!(cells[3].get("text").unwrap().as_str(), Some("2"));
    assert!(turn.finish(&mut t));
    assert_eq!(commands::lit(&t), &[t.anchors()[0].0.clone()]);
    let after = version(&t);
    assert_ne!(before, after);
    assert_eq!(version(&Text::load(&t.save()).unwrap()), after);
    t.edit.undo();
    assert_eq!(version(&t), before);
    t.edit.redo();
    assert_eq!(version(&t), after);
    ask(&mut t, "remove", json!({ "from": 2 })).unwrap();
    assert_eq!(version(&t), start);
}

#[test]
fn table_at_the_end_keeps_its_own_line_and_empty_paragraph() {
    let mut t = Text::default();
    ask(&mut t, "insert", json!({ "after": 0, "rows": [["a"]] })).unwrap();
    assert_eq!(t.edit.text, format!("{ANCHOR}\n"));
    ask(&mut t, "write", json!({ "from": 2, "html": "конец" })).unwrap();
    ask(&mut t, "remove", json!({ "from": 2 })).unwrap();
    assert_eq!(t.edit.text, format!("{ANCHOR}\n"));
    ask(&mut t, "insert", json!({ "after": 1, "rows": [["b"]] })).unwrap();
    assert_eq!(t.anchors().len(), 2);
    assert_eq!(t.plain(), "a\nb\n");
    ask(&mut t, "remove", json!({ "from": 1, "to": 3 })).unwrap();
    assert!(t.anchors().is_empty() && t.edit.text.is_empty());
}

#[test]
fn matches_across_document_and_cells_are_counted_before_editing() {
    let mut t = text("<p>Цена</p><p>цена</p>");
    ask(&mut t, "insert", json!({ "after": 1, "rows": [["Цена", "1\nЦена"]] })).unwrap();
    let found = ask(&mut t, "find", json!({ "text": "ЦЕНА" })).unwrap();
    let hits = found.get("matches").unwrap().as_array().unwrap();
    assert_eq!(hits.len(), 4);
    assert_eq!(hits[2].get("table").unwrap().as_u64(), Some(2));
    assert_eq!(hits[2].get("column").unwrap().as_u64(), Some(2));
    assert_eq!(hits[2].get("n").unwrap().as_u64(), Some(2));
    assert_eq!(hits[3].get("n").unwrap().as_u64(), Some(3));
    let before = version(&t);
    assert!(ask(&mut t, "replace", json!({ "find": "Цена", "with": "Сумма" })).unwrap_err().contains("3 times"));
    assert_eq!(version(&t), before);
    let turn = Turn::begin(&mut t);
    ask(&mut t, "replace", json!({ "table": 2, "row": 1, "column": 1, "find": "Цена", "with": "Итого" })).unwrap();
    let result = ask(&mut t, "replace", json!({ "find": "Цена", "with": "Сумма", "all": true })).unwrap();
    assert_eq!(result.get("replaced").unwrap().as_u64(), Some(2));
    assert_eq!(t.plain(), "Сумма\nИтого\n1\nСумма\nцена");
    turn.finish(&mut t);
    t.edit.undo();
    assert_eq!(version(&t), before);
}

#[test]
fn styles_use_actual_defaults_and_keep_colour_and_soft_lines() {
    let mut t = text("<p>До <span style=\"color:#cc0022\">ягод 🫐</span><br>после</p><p>ещё</p>");
    t.styles.set(Block::Heading(2), Some("Georgia".into()), Some(30));
    ask(&mut t, "style", json!({ "from": 1, "style": "heading", "font": "Georgia", "size": 15, "align": "center" })).unwrap();
    let at = t.edit.text.find("ягод").unwrap();
    let base = Face { color: Some(0xcc0022), align: Align::Center, ..Face::default() };
    assert_eq!(face::face_at(&t.edit, at), base);
    assert_eq!(paragraphs(&t.edit)[0].align, Align::Center);
    assert_eq!(paragraphs(&t.edit)[1].align, Align::Start);
    ask(&mut t, "style", json!({ "from": 1, "text": "ягод 🫐", "font": "Verdana", "halfPoints": 21 })).unwrap();
    let custom = Face { font: Some("Verdana".into()), size: Some(21), ..base.clone() };
    assert_eq!(face::face_at(&t.edit, at), custom);
    assert_eq!(face::face_at(&t.edit, 0).size, None);
    let read = ask(&mut t, "read", json!({})).unwrap();
    let first = &read.get("paragraphs").unwrap().as_array().unwrap()[0];
    let html = first.get("html").unwrap().as_str().unwrap();
    assert!(html.contains("Verdana") && html.contains("10.5pt") && html.contains("#cc0022"), "{html}");
    assert_eq!(first.get("align").unwrap().as_str(), Some("center"));
    ask(&mut t, "write", json!({ "from": 1, "html": html })).unwrap();
    ask(&mut t, "replace", json!({ "find": "ягод", "with": "ягоды" })).unwrap();
    assert_eq!(face::face_at(&t.edit, at), custom);
    ask(&mut t, "style", json!({ "from": 1, "font": "default", "size": 0 })).unwrap();
    assert_eq!(face::face_at(&t.edit, at), base);
}

#[test]
fn blank_cells_keep_their_look_when_filled_or_cleared() {
    let mut t = Text::default();
    ask(&mut t, "insert", json!({ "after": 0, "rows": [[null]] })).unwrap();
    ask(&mut t, "style", json!({ "table": 1, "row": 1, "column": 1, "from": 1, "font": "Georgia", "size": 16, "align": "right" })).unwrap();
    let face = Face { font: Some("Georgia".into()), size: Some(32), align: Align::End, ..Face::default() };
    assert_eq!(table(&t).rows[0][0].face, face);
    ask(&mut t, "write", json!({ "table": 1, "row": 1, "column": 1, "from": 1, "html": "<b>123</b>" })).unwrap();
    assert_eq!(face::face_at(&table(&t).rows[0][0].edit, 0), face);
    ask(&mut t, "insert", json!({ "table": 1, "after": 1, "rows": [[456]] })).unwrap();
    assert_eq!(face::face_at(&table(&t).rows[1][0].edit, 0), face);
    ask(&mut t, "remove", json!({ "table": 1, "row": 1, "column": 1, "from": 1 })).unwrap();
    assert_eq!(table(&t).rows[0][0].face, face);
}

#[test]
fn invalid_arguments_never_destroy_a_table() {
    let mut t = Text::from_html("<table><tr><td rowspan=\"2\">да</td><td>нет</td></tr><tr><td>нет</td></tr></table><p>да да</p>");
    let start = version(&t);
    for (name, args) in [
        ("write", json!({ "from": 1, "html": "текст" })),
        ("write", json!({ "row": 1, "column": 1, "from": 2, "html": "текст" })),
        ("write", json!({ "table": 1, "row": 2, "column": 1, "from": 1, "html": "текст" })),
        ("replace", json!({ "find": ANCHOR, "with": "" })),
        ("insert", json!({ "after": 0, "rows": [[], [1]] })),
        ("insert", json!({ "table": 1, "after": 1, "rows": [[1, 2]] })),
        ("insert", json!({ "table": 1, "after": 0, "rows": [[1]] })),
        ("insert", json!({ "after": 0, "rows": [[1]], "html": "нет" })),
        ("remove", json!({ "table": 1, "from": 1, "to": 2 })),
        ("remove", json!({ "table": 1, "from": 1, "column": 0, "row": 1 })),
        ("style", json!({ "from": 1, "align": "center" })),
        ("style", json!({ "from": 2, "size": 12, "text": "да" })),
        ("style", json!({ "from": 2, "font": "  " })),
        ("style", json!({ "from": 2, "size": 1639 })),
        ("style", json!({ "from": 2, "size": 17, "halfPoints": 21 })),
        ("style", json!({ "from": 2 })),
    ] {
        assert!(ask(&mut t, name, args.clone()).is_err(), "{name} {args}");
        assert_eq!(version(&t), start);
    }
    ask(&mut t, "write", json!({ "from": 2, "html": "<span data-pill=\"table:1\">текст</span>" })).unwrap();
    assert_eq!(table::anchors(&t.edit).len(), 1);
    assert!(Text::load(&t.save()).is_some());
}

#[test]
fn a_wide_table_is_read_in_pages_without_skipping_cells() {
    let mut t = Text::default();
    let title = "🍏".repeat(510);
    t.insert_table(table::of_plain(&[vec![title.clone(); 15]]));
    let mut columns = Vec::new();
    let mut from = 1;
    loop {
        let page = ask(&mut t, "read", json!({ "table": 1, "from": from })).unwrap();
        for cell in page.get("cells").unwrap().as_array().unwrap() {
            columns.push(cell.get("column").unwrap().as_u64().unwrap());
            assert_eq!(cell.get("truncated").unwrap().as_bool(), Some(true));
        }
        let Some(next) = page.get("next").and_then(Value::as_u64) else { break };
        assert!(next > from);
        from = next;
    }
    assert!(from > 1);
    assert_eq!(columns, (1..=15).collect::<Vec<_>>());
    let read = ask(&mut t, "read", json!({ "table": 1, "row": 1, "column": 15 })).unwrap();
    assert!(read.to_string().contains(&title));
}

#[test]
fn font_only_overrides_inline_code_in_the_named_text() {
    let mut t = text("<p><code>слово пример</code></p><p>ниже</p>");
    ask(&mut t, "style", json!({ "from": 1, "to": 2, "align": "justify" })).unwrap();
    ask(&mut t, "style", json!({ "from": 1, "text": "слово", "font": "Georgia" })).unwrap();
    let code = t.edit.marks().iter().find(|m| m.mark == Mark::Code).unwrap();
    assert_eq!(&t.edit.text[code.range()], " пример");
    assert_eq!(face::face_at(&t.edit, 0).font.as_deref(), Some("Georgia"));
    assert!(paragraphs(&t.edit).iter().all(|p| p.align == Align::Justify));
    let before = version(&t);
    assert!(ask(&mut t, "style", json!({ "from": 1, "style": "code", "size": 14 })).is_err());
    assert_eq!(version(&t), before);
}
