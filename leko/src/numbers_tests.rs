use super::*;
use crate::formula::Range;

fn at(s: &str) -> Pos {
    Pos::parse(s).unwrap()
}

/// Файл из двух листов. На первом таблица с шапкой, ценами и суммой, на втором две таблицы.
fn file() -> Vec<u8> {
    let mut doc = Document::new_spreadsheet("Budget", "Costs", 5, 3).unwrap();
    {
        let mut t = doc.table_mut("Costs").unwrap();
        t.set_block("A1", &[vec!["Item", "Price", "Share"]]).unwrap();
        for (i, (name, price)) in [("Rent", 1200.0), ("Paint", 85.5)].into_iter().enumerate() {
            t.set((i + 1, 0), name).unwrap();
            t.set((i + 1, 1), Decimal::from_f64(price)).unwrap();
        }
        t.set("A4", "Total").unwrap();
        t.formula("B4", "=SUM(B2:B3)", Decimal::from_f64(1285.5)).unwrap();
        t.formula("C2", "=B2/$B$4", Decimal::from_f64(1200.0 / 1285.5)).unwrap();
        t.format("C2", &There::Percent { decimals: Some(1) }).unwrap();
        t.column_width(0, Some(150.0)).unwrap();
    }
    doc.add_sheet("Notes", "Left", 3, 2).unwrap();
    doc.sheet_mut("Notes").unwrap().add(iwork::Table::new("Right", 3, 2).at(400.0, 0.0)).unwrap();
    saved(&mut doc).unwrap()
}

fn open(bytes: &[u8]) -> Book {
    <Book as shelf::Body>::import(bytes.to_vec()).unwrap().remove(0).body
}

/// Правит файл и проверяет, что в нём ровно то, что в книге.
fn edit(bytes: &[u8], f: impl FnOnce(&mut Sheet)) -> Result<Vec<u8>, String> {
    let mut b = open(bytes);
    f(&mut b.sheet);
    let out = shelf::Body::update(&b, bytes.to_vec(), "")?;
    let back = open(&out);
    let formula = |x: &Page, p: Pos| Some(x.input(p).to_owned()).filter(|i| i.starts_with('='));
    for (x, y) in b.sheet.pages().iter().zip(back.sheet.pages()) {
        for p in positions(x, y) {
            assert_eq!((formula(x, p), x.display(p)), (formula(y, p), y.display(p)), "{} {p}", x.name);
        }
    }
    assert!(shelf::Body::is_same(&b, &back));
    Ok(out)
}

#[test]
fn memory_save_preserves_unedited_parts_and_declares_references() {
    let bytes = file();
    let mut original = Opened::new(&bytes).unwrap().doc;
    let reloaded = Opened::new(&saved(&mut original).unwrap()).unwrap().doc;
    let parts = |doc: &Document| doc.package().names().map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(parts(&original), parts(&reloaded));
    for name in original.package().names() {
        assert_eq!(original.package().get(name), reloaded.package().get(name), "{name}");
    }
    original.table_mut("Right").unwrap().set("B2", "Правка").unwrap();
    let mut edited = Opened::new(&saved(&mut original).unwrap()).unwrap().doc;
    assert_eq!(edited.declare_object_references(), 0);
    assert_eq!(edited.tables().iter().find(|t| t.name == "Right").unwrap().value(1, 1), CellValue::Text("Правка".into()));
}

fn dark_file() -> Vec<u8> {
    let mut doc = Opened::new(&file()).unwrap().doc;
    // Созданные листы делят один стиль. Первый оставляем без ссылки на него.
    let first = doc.sheets()[0].identifier;
    let mut plain = doc.archive(first).unwrap();
    plain.clear(iwork::table::sheet_field::STYLE);
    doc.set_archive_for(first, &plain).unwrap();
    let sheet = doc.archive(doc.sheets()[1].identifier).unwrap();
    let id = reference_at(&sheet, &[iwork::table::sheet_field::STYLE, 1]).unwrap();
    let mut style = doc.archive(id).unwrap();
    let Pb::Bytes(raw) = get_path(&style, &[3, 1, 1]).unwrap() else { panic!() };
    let mut paint = decode_nested(&raw).unwrap();
    iwork::style::set_channels(&mut paint, 0.0, 0.0, 0.0, 1.0);
    set_path(&mut style, &[3, 1, 1], Some(Pb::Bytes(paint.encode()))).unwrap();
    doc.set_archive_for(id, &style).unwrap();
    let mut t = doc.table_mut("Right").unwrap();
    t.fill("B2", color(WHITE)).unwrap();
    t.fill("B3", color(0x204060).with_alpha(0.5)).unwrap();
    saved(&mut doc).unwrap()
}

#[test]
fn sheet_background_under_transparent_cells_survives_edits() {
    let bytes = dark_file();
    let book = open(&bytes);
    let local = <Book as shelf::Body>::load(&shelf::Body::save(&book)).unwrap();
    let out = edit(&bytes, |s| s.on(2, |s| s.set(at("B2"), "123"))).unwrap();
    for b in [&book, &local, &open(&out)] {
        assert!(!shelf::Body::is_outdated(b));
        let pages = b.sheet.pages();
        assert_eq!(pages[0].numbers_background, Some(WHITE));
        assert_eq!(pages[1].numbers_background, Some(0));
        assert_eq!(pages[2].numbers_background, Some(0));
        assert_eq!(pages[1].style(at("B2")).fill, None);
        assert_eq!(pages[2].style(at("B2")).fill, Some(WHITE));
        assert_eq!(pages[2].style(at("B3")).fill, Some(0x102030));
    }
    let cleared = edit(&out, |s| s.on(2, |s| s.restyle(Range::new(at("B2"), at("B2")), |st| st.fill = None))).unwrap();
    assert_eq!(open(&cleared).sheet.pages()[2].style(at("B2")).fill, None);
    assert_eq!(open(&file()).sheet.pages()[0].numbers_background, Some(WHITE));
    assert_eq!(cell_fill(color(WHITE).with_alpha(0.0), 0x102030), None);
}

#[test]
fn old_local_colors_do_not_overwrite_numbers_fills() {
    let bytes = dark_file();
    let mut pages = open(&bytes).sheet.pages().to_vec();
    for p in &mut pages {
        p.numbers_background = None;
    }
    let mut b = Book::new(Sheet::from_pages(pages));
    b.sheet.on(2, |s| {
        s.restyle(Range::new(at("B2"), at("B2")), |st| st.fill = None);
        s.restyle(Range::new(at("B3"), at("B3")), |st| st.fill = Some(0x90A0B0));
        s.set(at("B2"), "42");
    });
    let local = <Book as shelf::Body>::load(&shelf::Body::save(&b)).unwrap();
    assert!(shelf::Body::is_outdated(&local));
    let back = open(&shelf::Body::update(&local, bytes, "").unwrap());
    let p = &back.sheet.pages()[2];
    assert_eq!(p.input(at("B2")), "42");
    assert_eq!(p.style(at("B2")).fill, Some(WHITE));
    assert_eq!(p.style(at("B3")).fill, Some(0x102030));
}

#[test]
fn gradient_is_shared_and_preserves_alpha_across_local_and_file_saves() {
    let mut doc = Opened::new(&dark_file()).unwrap().doc;
    let sheet = doc.archive(doc.sheets()[1].identifier).unwrap();
    let id = reference_at(&sheet, &[iwork::table::sheet_field::STYLE, 1]).unwrap();
    let mut style = doc.archive(id).unwrap();
    let mut gradient = Message::default();
    gradient.set(1, Pb::Varint(0));
    for v in [0.0f32, 0.5, 1.0] {
        let mut rgb = Message::default();
        rgb.set(1, Pb::Varint(1));
        iwork::style::set_channels(&mut rgb, v, 0.25, 1.0 - v, 1.0);
        let mut stop = Message::default();
        stop.set(1, Pb::Bytes(rgb.encode()));
        stop.set(2, Pb::Fixed32(v.to_le_bytes()));
        gradient.append_in_order(2, Pb::Bytes(stop.encode()));
    }
    let mut fill = Message::default();
    fill.set(2, Pb::Bytes(gradient.encode()));
    set_path(&mut style, &[3, 1], Some(Pb::Bytes(fill.encode()))).unwrap();
    doc.set_archive_for(id, &style).unwrap();
    let bytes = saved(&mut doc).unwrap();
    let b = open(&bytes);
    let local = shelf::Body::save(&b);
    assert_eq!(local.get("numbersPapers").unwrap().as_object().unwrap().len(), 1);
    let mut restored = <Book as shelf::Body>::load(&local).unwrap();
    restored.sheet.on(2, |s| s.set(at("B3"), "321"));
    let out = shelf::Body::update(&restored, bytes.clone(), "").unwrap();
    let back = open(&out);
    assert_eq!(back.sheet.pages()[2].input(at("B3")), "321");
    for book in [&b, &restored, &back] {
        let p = book.sheet.pages();
        assert!(p[0].paper.is_none());
        assert!(Rc::ptr_eq(p[1].paper.as_ref().unwrap(), p[2].paper.as_ref().unwrap()));
        assert_eq!(p[2].style(at("B2")).fill, Some(WHITE));
        let st = p[2].style(at("B3"));
        assert_eq!((st.fill, st.fill_alpha), (Some(0x204060), Some(128)));
    }
    assert_eq!(Opened::new(&out).unwrap().doc.archive(id).unwrap().encode(), style.encode());

    // Старая копия видела только белый лист с уже смешанными цветами.
    let mut legacy = open(&bytes);
    legacy.sheet.on(2, |s| {
        s.restyle(Range::new(at("B2"), at("B2")), |st| st.fill = None);
        s.restyle(Range::new(at("B3"), at("B3")), |st| st.fill = Some(0x90A0B0));
        s.set(at("B3"), "42");
    });
    let mut data = shelf::Body::save(&legacy);
    let rune::rune_json::Value::Object(fields) = &mut data else { panic!() };
    fields.retain(|(k, _)| k != "numbersPapers");
    let old = <Book as shelf::Body>::load(&data).unwrap();
    assert!(shelf::Body::is_outdated(&old));
    let back = open(&shelf::Body::update(&old, bytes, "").unwrap());
    let p = &back.sheet.pages()[2];
    assert_eq!(p.input(at("B3")), "42");
    assert_eq!(p.style(at("B3")).fill_alpha, Some(128));
    assert_eq!(p.style(at("B2")).fill, Some(WHITE));
}

#[test]
fn every_table_becomes_a_sheet() {
    let b = open(&file());
    let names: Vec<&str> = b.sheet.pages().iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["Budget", "Notes – Left", "Notes – Right"]);
    let sources: Vec<_> = b.sheet.pages().iter().map(|p| p.numbers.as_ref().unwrap()).collect();
    let titles: Vec<_> = sources.iter().map(|s| (s.sheet_name.as_str(), s.table_name.as_str())).collect();
    assert_eq!(titles, [("Budget", "Costs"), ("Notes", "Left"), ("Notes", "Right")]);
    assert_ne!(sources[0].sheet_id, sources[1].sheet_id);
    assert_eq!(sources[1].sheet_id, sources[2].sheet_id);
    assert_ne!(sources[1].table_id, sources[2].table_id);
    let s = &b.sheet;
    assert_eq!((s.input(at("B4")), s.display(at("B4")).as_str()), ("=SUM(B2:B3)", "1285.5"));
    assert_eq!((s.input(at("C2")), s.display(at("C2")).as_str()), ("=B2/$B$4", "93.3%"));
    assert!(s.style(at("A1")).bold && s.style(at("C1")).fill.is_some(), "шапка выделена");
    assert_eq!(b.widths()[0], 150.0);
}

#[test]
fn many_tables_keep_their_identity_after_local_and_file_saves() {
    let name = "Длинное название листа на весь учебный год";
    let mut doc = Document::new_spreadsheet(name, "Период 1", 3, 3).unwrap();
    for n in 2..=32 {
        doc.sheet_mut(name).unwrap().add(iwork::Table::new(format!("Период {n}"), 3, 3).at(0.0, 200.0 * n as f32)).unwrap();
    }
    let bytes = saved(&mut doc).unwrap();
    let mut b = open(&bytes);
    let native = &doc.sheets()[0];
    assert_eq!(b.sheet.pages().len(), 32);
    assert!(shelf::Body::contains(&b, "учебный год"));
    assert!(shelf::Body::contains(&b, "период 32"));
    let names: HashSet<_> = b.sheet.pages().iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names.len(), 32);
    for i in [0, 15, 31] {
        b.sheet.on(i, |s| s.set(at("B2"), format!("Правка {i}")));
    }
    let local = <Book as shelf::Body>::load(&shelf::Body::save(&b)).unwrap();
    let back = open(&shelf::Body::update(&local, bytes, "").unwrap());
    for book in [&local, &back] {
        assert_eq!(book.sheet.pages().len(), 32);
        for (i, page) in book.sheet.pages().iter().enumerate() {
            let source = page.numbers.as_ref().unwrap();
            assert_eq!(source.sheet_id, native.identifier);
            assert_eq!(source.table_id, native.drawables[i]);
            assert_eq!(source.sheet_name, name);
            assert_eq!(source.table_name, format!("Период {}", i + 1));
            assert_eq!(page.input(at("B2")), if [0, 15, 31].contains(&i) { format!("Правка {i}") } else { String::new() });
        }
    }
    let xlsx = open(&shelf::Body::export(&back, "").unwrap());
    assert!(xlsx.sheet.pages().iter().all(|p| p.numbers.is_none()));
}

#[test]
fn old_copies_still_update_but_a_different_source_is_refused() {
    let bytes = file();
    let mut pages = open(&bytes).sheet.pages().to_vec();
    for page in &mut pages {
        page.numbers = None;
    }
    let data = shelf::Body::save(&Book::new(Sheet::from_pages(pages)));
    assert!(data.get("sheets").unwrap().as_array().unwrap().iter().all(|p| p.get("numbers").is_none()));
    let mut old = <Book as shelf::Body>::load(&data).unwrap();
    old.sheet.on(2, |s| s.set(at("B2"), "7"));
    let out = open(&shelf::Body::update(&old, bytes.clone(), "").unwrap());
    assert_eq!(out.sheet.pages()[2].input(at("B2")), "7");
    assert_eq!(page_ids([u64::MAX, 1, 2, u64::MAX - 1].into_iter()), [3, 1, 2, 4]);
    let mut source = out.sheet.pages()[2].numbers.clone().unwrap();
    source.sheet_id = u64::MAX - 1;
    source.table_id = u64::MAX;
    old.sheet.set_numbers_table(2, source.clone(), WHITE);
    let changed = <Book as shelf::Body>::load(&shelf::Body::save(&old)).unwrap();
    assert_eq!(changed.sheet.pages()[2].numbers.as_ref(), Some(&source));
    assert!(shelf::Body::update(&changed, bytes, "").is_err());
}

#[test]
fn values_formulas_and_looks_are_written() {
    // Новое значение попадает и в формулы, которые от него зависят.
    let out = edit(&file(), |s| s.set(at("B3"), "100")).unwrap();
    let there = Opened::new(&out).unwrap();
    let CellValue::Number(total) = there.tables[0].value(3, 1) else { panic!() };
    assert_eq!(total.to_f64(), 1300.0);
    assert!(there.tables[0].formula(3, 1).is_some());

    let out = edit(&out, |s| {
        s.set(at("B4"), "=SUM(B2:B3)*2");
        s.set(at("C2"), "");
        s.set(at("C3"), "=IF(B3>50,\"много\",\"мало\")");
        for (p, v) in [("A6", "Срок"), ("B6", "Apr 10, 2027"), ("A7", "12.5%"), ("B7", "9 ₽"), ("C7", "TRUE"), ("A5", "Имя & <co>")] {
            s.set(at(p), v);
        }
        s.restyle(Range::new(at("A2"), at("B3")), |st| {
            st.bold = true;
            st.italic = true;
            st.fill = Some(0xFFEEAA);
            st.color = Some(0xCC0000);
            st.align = Some(HAlign::Center);
        });
        s.restyle(Range::new(at("A1"), at("A1")), |st| (st.bold, st.fill) = (false, None));
        s.widths_mut()[1] = 90.0;
    })
    .unwrap();
    assert_eq!(open(&out).sheet.display(at("B7")), "9.00\u{A0}₽");
    let out = edit(&out, |s| s.on(2, |s| s.set(at("B2"), "7"))).unwrap();
    let t = &Opened::new(&out).unwrap().tables;
    assert_eq!((t[0].rows, t[2].value(1, 1).to_text().as_str()), (7, "7"), "таблица выросла");
    // Формула, которую заменили значением, уходит отовсюду, и файл остаётся исправным.
    edit(&out, |s| s.set(at("B4"), "5")).unwrap();
}

#[test]
fn rows_and_columns_go_into_the_middle() {
    let out = edit(&file(), |s| {
        s.on(1, |s| s.set(at("A1"), "Имя"));
        s.on(1, |s| s.set(at("A3"), "конец"));
    })
    .unwrap();
    let out = edit(&out, |s| {
        s.on(1, |s| {
            s.insert(Axis::Rows, 1, 2, Some(1)).unwrap();
            s.set(at("A2"), "новая");
            s.insert(Axis::Cols, 1, 1, Some(0)).unwrap();
        });
    })
    .unwrap();
    let t = &Opened::new(&out).unwrap().tables[1];
    assert_eq!((t.rows, t.columns, t.value(4, 0).to_text().as_str(), t.value(1, 0).to_text().as_str()), (5, 3, "конец", "новая"));
    let out = edit(&out, |s| s.on(1, |s| s.delete(Axis::Rows, 1, 2))).unwrap();
    assert_eq!(Opened::new(&out).unwrap().tables[1].rows, 3);
    // Формулы, которым сдвиг меняет ссылки, крейт переписать не умеет: это делаем мы.
    let out = edit(&file(), |s| s.insert(Axis::Rows, 2, 1, Some(1)).unwrap()).unwrap();
    let b = open(&out);
    let page = &b.sheet.pages()[0];
    assert_eq!((page.input(at("C2")), page.input(at("B5")), page.display(at("B5"))), ("=B2/$B$5", "=SUM(B2:B4)", "1285.5".into()));
}

#[test]
fn heights_merges_and_frozen_headers_follow_edits() {
    let mut doc = Document::new_spreadsheet("Sheet", "Table", 5, 3).unwrap();
    {
        let mut t = doc.table_mut("Table").unwrap();
        t.row_height(2, Some(52.0)).unwrap();
        t.merge("B3:C3").unwrap();
    }
    let bytes = saved(&mut doc).unwrap();
    let b = open(&bytes);
    let l = b.sheet.layout();
    assert_eq!(l.frozen, (1, 1));
    assert_eq!(l.heights.get(&2), Some(&52.0));
    assert_eq!(l.home(at("C3")), at("B3"));
    let out = edit(&bytes, |s| {
        s.lay(|l| {
            l.frozen = (0, 1);
            l.resize(2, None);
            l.resize(5, Some(41.0));
            l.unmerge(Range::new(at("B3"), at("C3")));
        });
        s.set(at("C3"), "New");
        s.merge(Range::new(at("C5"), at("D5")));
    }).unwrap();
    let f = Opened::new(&out).unwrap();
    let t = &f.tables[0];
    assert!(!t.header_rows_frozen && t.header_columns_frozen);
    assert_eq!(t.row_extents[2].size, None);
    assert_eq!(t.row_height(5), 41.0);
    assert_eq!(t.value(2, 2).to_text(), "New");
    assert_eq!(t.merge_at(4, 2).unwrap().columns, 2);
    let out = edit(&out, |s| {
        s.insert(Axis::Rows, 2, 1, Some(1)).unwrap();
        s.lay(|l| l.frozen = (1, 1));
    }).unwrap();
    let b = open(&out);
    assert_eq!(b.sheet.layout().home(at("D6")), at("C6"));
    assert_eq!(b.sheet.layout().heights.get(&6), Some(&41.0));
}

#[test]
fn text_flow_does_not_change_a_shared_cell_style() {
    let mut doc = Opened::new(&file()).unwrap().doc;
    doc.table_mut("Costs").unwrap().fill("B2:B3", color(0x1278FA)).unwrap();
    let bytes = saved(&mut doc).unwrap();
    let old = open(&bytes).sheet.style(at("B3"));
    assert!(old.wrap);
    assert_eq!(old.valign, Some(VAlign::Top));
    let out = edit(&bytes, |s| {
        s.set(at("A5"), "первая\nвторая");
        s.restyle(Range::new(at("B4"), at("C5")), |st| st.wrap = false);
        s.restyle(Range::new(at("B2"), at("B2")), |st| {
            st.valign = Some(VAlign::Bottom);
            st.wrap = false;
        });
        s.restyle(Range::new(at("A1"), at("A1")), |st| st.valign = Some(VAlign::Middle));
    }).unwrap();
    let b = open(&out);
    assert_eq!(b.sheet.style(at("B3")), old);
    assert_eq!(b.sheet.style(at("B2")), Style { wrap: false, valign: Some(VAlign::Bottom), ..old });
    let f = Opened::new(&out).unwrap();
    let t = &f.tables[0];
    assert_eq!(t.value(4, 0).to_text(), "первая\nвторая");
    let block = t.cell(3, 1).unwrap().record.cell_style_id.unwrap();
    assert_eq!(t.cell(4, 2).unwrap().record.cell_style_id, Some(block));
    let key = t.cell(1, 1).unwrap().record.cell_style_id.unwrap();
    let archive = f.doc.archive(t.side_tables().styles.entries[&key].reference.unwrap()).unwrap();
    assert_eq!(archive.varint(10), Some(3));
    assert_eq!(get_path(&archive, &[11, 8]), Some(Pb::Varint(2)));
    assert_eq!(get_path(&archive, &[11, 3]), Some(Pb::Varint(0)));
    edit(&out, |s| s.restyle(Range::new(at("B2"), at("B2")), |st| {
        st.wrap = true;
        st.fill = Some(0xAA5500);
    })).unwrap();
}

#[test]
fn text_flow_preserves_an_area_fill_even_when_it_is_explicitly_empty() {
    let mut doc = Document::new_spreadsheet("Budget", "Costs", 3, 3).unwrap();
    doc.table_mut("Costs").unwrap().fill("A1", color(0x1278FA)).unwrap();
    let t = &doc.tables()[0];
    let key = t.cell(0, 0).unwrap().record.cell_style_id.unwrap();
    let variant = t.side_tables().styles.entries[&key].reference.unwrap();
    // Как в шаблонах: у шапки свой вариант стиля, а у B1 и C1 нет записей об оформлении.
    let mut model = doc.archive(t.model).unwrap();
    set_path(&mut model, &[19, 1], Some(Pb::Varint(variant))).unwrap();
    doc.set_archive_for(t.model, &model).unwrap();
    for fill in [Some(0x1278FA), None] {
        if fill.is_none() {
            let mut style = doc.archive(variant).unwrap();
            set_path(&mut style, &[11, 1], Some(Pb::Bytes(Vec::new()))).unwrap();
            doc.set_archive_for(variant, &style).unwrap();
        }
        let bytes = saved(&mut doc).unwrap();
        let before = open(&bytes).sheet.style(at("B1"));
        assert_eq!(before.fill, fill);
        let out = edit(&bytes, |s| s.restyle(Range::new(at("B1"), at("C1")), |st| st.wrap = !st.wrap)).unwrap();
        let back = open(&out);
        for p in ["B1", "C1"] {
            assert_eq!(back.sheet.style(at(p)), Style { wrap: !before.wrap, ..before });
        }
    }
}

#[test]
fn autosave_reuses_the_style_of_new_rows() {
    let bytes = file();
    let mut b = open(&bytes);
    b.sheet.set(at("B6"), "New");
    let first = patch(&b, bytes).unwrap();
    let styles = |bytes: &[u8]| Opened::new(bytes).unwrap().doc.cell_styles().len();
    let before = styles(&first);
    b.sheet.set(at("B6"), "Change");
    assert_eq!(styles(&patch(&b, first).unwrap()), before);
}

#[test]
fn a_pending_edit_from_before_xlsx_palettes_keeps_a_formula_replacement() {
    let bytes = file();
    let mut old = open(&bytes);
    old.grade = 3;
    old.sheet.set(at("B4"), "1285.5");
    let back = open(&patch(&old, bytes).unwrap());
    assert_eq!(back.sheet.input(at("B4")), "1285.5");
    assert!(shelf::Body::is_same(&old, &back));
}

#[test]
fn older_books_leave_new_properties_in_place() {
    let mut doc = Document::new_spreadsheet("Sheet", "Table", 5, 3).unwrap();
    let mut t = doc.table_mut("Table").unwrap();
    t.set("B4", "строка\nвторая").unwrap();
    t.row_height(2, Some(65.0)).unwrap();
    t.merge("B3:C3").unwrap();
    // Скрытая фильтром строка. Само правило к ней в этой проверке не нужно.
    let model = doc.archive(doc.tables()[0].model).unwrap();
    let id = reference_at(&model, &[4, 1, 2, 1]).unwrap();
    let mut bucket = doc.archive(id).unwrap();
    for f in bucket.fields.iter_mut().filter(|f| f.number == 2) {
        let mut row = nested(&f.value).unwrap();
        if row.varint(1) == Some(2) {
            row.set(3, Pb::Varint(2));
            f.value = Pb::Bytes(row.encode());
        }
    }
    doc.set_archive_for(id, &bucket).unwrap();
    let bytes = saved(&mut doc).unwrap();
    let original = open(&bytes);
    assert!(original.sheet.layout().hidden.contains(&2));
    for grade in [0, 1] {
        let mut old = open(&bytes);
        old.grade = grade;
        old.sheet.lay(|l| *l = Layout::default());
        old.sheet.restyle(Range::new(at("A1"), at("C5")), |s| (s.wrap, s.valign) = (false, None));
        old.sheet.set(at("B4"), "строка вторая");
        old.sheet.set(at("B2"), "Test");
        let b = open(&patch(&old, bytes.clone()).unwrap());
        assert_eq!(b.sheet.layout(), original.sheet.layout());
        assert_eq!(b.sheet.style(at("B2")), original.sheet.style(at("B2")));
        assert_eq!(b.sheet.input(at("B2")), "Test");
        assert_eq!(b.sheet.input(at("B4")), "строка\nвторая");
    }
    assert!(edit(&bytes, |s| s.lay(|l| l.hidden.clear())).unwrap_err().contains("hidden"));
}

#[test]
fn what_numbers_must_do_itself_is_refused() {
    let no = |f: fn(&mut Sheet)| edit(&file(), f).unwrap_err();
    assert!(no(|s| s.add_page("New".into())).contains("only be added"));
    assert!(no(|s| s.lay(|l| l.frozen = (2, 0))).contains("header"));
    assert!(no(|s| s.lay(|l| { l.hidden.insert(3); })).contains("hidden"));
    assert!(no(|s| s.restyle(Range::new(at("B2"), at("B2")), |st| {
        st.borders[0] = Some(crate::sheet::Line { kind: crate::sheet::LineKind::Thin, color: None });
    })).contains("borders"));
    assert!(no(|s| s.restyle(Range::new(at("B2"), at("B2")), |st| st.alert = Some(Alert::Negative))).contains("highlighting"));
    assert!(no(|s| s.set(at("A2"), "='Notes – Left'!A1")).contains("other tables"));
    assert!(no(|s| s.set(at("A2"), "=1/0")).contains("error"));
    assert!(no(|s| s.set(at("A900"), "far")).contains("C5"));
    assert!(read(b"PK Index/Document.iwa".to_vec()).is_err());
}

fn spreadsheets(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("numbers")))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "нет книг Numbers в {}", dir.display());
    files
}

fn round_trip_matches(before: &Book, after: &Book) -> bool {
    super::super::is_same(before, after)
        && before.sheet.pages().iter().zip(after.sheet.pages()).all(|(x, y)| {
            x.numbers == y.numbers && x.numbers_background == y.numbers_background && positions(x, y).into_iter().all(|p| x.display(p) == y.display(p))
        })
}

/// Проходит по всем шаблонам Numbers из `$OFFICE`: читает, правит и сверяет с тем, что записалось.
#[test]
#[ignore = "нужны файлы Numbers"]
fn real_spreadsheets() {
    let dir = std::path::PathBuf::from(std::env::var("OFFICE").unwrap());
    let (mut good, mut bad, mut refused) = (0, 0, 0);
    for path in spreadsheets(&dir) {
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        let bytes = std::fs::read(&path).unwrap();
        let d = read(bytes.clone()).unwrap_or_else(|e| panic!("{name}: {e}")).remove(0);
        let formulas = d.body.sheet.pages().iter().flat_map(|p| p.cells().filter(|(_, i, _)| i.starts_with('=')).collect::<Vec<_>>()).count();
        println!("{name}: листов {}, формул {formulas}, {:?}", d.body.sheet.pages().len(), d.notes.clone().into_notes());
        assert!(round_trip_matches(&d.body, &read(patch(&d.body, bytes.clone()).unwrap()).unwrap()[0].body), "{name}");
        // Число побольше в первой числовой ячейке каждого листа.
        let mut b = d.body;
        for i in 0..b.sheet.pages().len() {
            let page = &b.sheet.pages()[i];
            let found = page.cells().find(|(p, input, _)| !input.starts_with('=') && matches!(page.value(*p), Value::Num(n) if n > 0.0)).map(|(p, ..)| p);
            let Some(p) = found else { continue };
            let Value::Num(n) = page.value(p) else { continue };
            let format = page.style(p).format;
            b.sheet.on(i, |s| s.set(p, format::exact(n + 1.0, format)));
        }
        let started = std::time::Instant::now();
        let done = patch(&b, bytes);
        if started.elapsed().as_secs_f32() > 0.5 {
            println!("    {:?}", started.elapsed());
        }
        match done {
            Err(e) => {
                refused += 1;
                println!("    отказ: {e}");
            }
            Ok(out) => {
                let back = read(out.clone()).unwrap().remove(0).body;
                if round_trip_matches(&b, &back) {
                    println!("    запись верна");
                    good += 1;
                    std::fs::create_dir_all(dir.join("out")).unwrap();
                    std::fs::write(dir.join("out").join(format!("{name}.numbers")), out).unwrap();
                } else {
                    bad += 1;
                    println!("    запись РАЗОШЛАСЬ");
                    for (x, y) in b.sheet.pages().iter().zip(back.sheet.pages()) {
                        for p in positions(x, y).into_iter().filter(|p| x.display(*p) != y.display(*p)).take(5) {
                            println!("      {} {p}: {:?} {:?} / {:?} {:?}", x.name, x.input(p), x.display(p), y.input(p), y.display(p));
                        }
                    }
                }
            }
        }
    }
    println!("Обычные правки: верно {good}, отказов {refused}, расхождений {bad}");
    assert_eq!(bad, 0);
    assert!(good > 0, "не проверена ни одна запись Numbers");
}

/// Леко показывает неподдерживаемые формулы как обычные числа. Место правки
/// выбираем по оригиналу и сверяем сами формулы iWork, включая эти ячейки.
#[test]
#[ignore = "нужны файлы Numbers"]
fn editing_literals_keeps_native_formulas() {
    let dir = std::path::PathBuf::from(std::env::var("OFFICE").unwrap());
    let (mut books, mut total, mut unsupported) = (0, 0, 0);
    for path in spreadsheets(&dir) {
        let name = path.file_stem().unwrap().to_string_lossy();
        let bytes = std::fs::read(&path).unwrap();
        let before = Opened::new(&bytes).unwrap();
        let mut book = open(&bytes);
        let mut edits = Vec::new();
        for (i, table) in before.tables.iter().enumerate() {
            let page = &book.sheet.pages()[i];
            let found = page.cells().find(|(p, _, _)| {
                table.formula(p.row, p.col).is_none() && matches!(page.value(*p), Value::Num(n) if n > 0.0)
            });
            let Some((p, _, style)) = found else { continue };
            let Value::Num(n) = page.value(p) else { continue };
            book.sheet.on(i, |s| s.set(p, format::exact(n + 1.0, style.format)));
            edits.push((i, p, n + 1.0));
        }
        if edits.is_empty() {
            continue;
        }
        let local = <Book as shelf::Body>::load(&shelf::Body::save(&book)).unwrap();
        let out = match patch(&local, bytes) {
            Ok(bytes) => bytes,
            Err(e) => {
                println!("{name}: отказ: {e}");
                continue;
            }
        };
        let back = open(&out);
        for (i, p, n) in edits {
            assert!(near(&back.sheet.pages()[i].value(p), &Value::Num(n)), "{name}, таблица {i}, {p}");
        }
        let after = Opened::new(&out).unwrap();
        assert_eq!(before.sources, after.sources, "{name}");
        assert_eq!(before.backgrounds, after.backgrounds, "{name}");
        let mut count = 0;
        for (i, (a, b)) in before.tables.iter().zip(&after.tables).enumerate() {
            let formulas = a.formula_cells();
            assert_eq!(formulas.len(), b.formula_cells().len(), "{name}, таблица {i}");
            count += formulas.len();
            for (r, c, f) in formulas {
                let p = Pos::new(r, c);
                assert_eq!(b.formula(r, c), Some(f), "{name}, таблица {i}, {p}");
                if r < ROWS && c < COLS && !book.sheet.pages()[i].input(p).starts_with('=') {
                    unsupported += 1;
                }
            }
        }
        books += 1;
        total += count;
        println!("{name}: сохранено формул {count}");
    }
    println!("Проверено книг {books}, формул {total}, из них показаны как значения {unsupported}");
    assert!(unsupported > 0, "не проверены неподдерживаемые формулы");
}

/// Тяжёлые правки тех же шаблонов: формулы, новые строки, форматы и оформление.
#[test]
#[ignore = "нужны файлы Numbers"]
fn real_spreadsheets_take_heavy_edits() {
    let dir = std::path::PathBuf::from(std::env::var("OFFICE").unwrap());
    std::fs::create_dir_all(dir.join("rich")).unwrap();
    let (mut good, mut bad, mut refused) = (0, 0, 0);
    for path in spreadsheets(&dir) {
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        let bytes = std::fs::read(&path).unwrap();
        let file = Opened::new(&bytes).unwrap();
        let mut b = read(bytes.clone()).unwrap().remove(0).body;
        let now = std::cell::RefCell::new(bytes);
        let mut step = |what: &str, i: usize, b: &mut Book, f: &mut dyn FnMut(&mut Sheet)| {
            let before = b.sheet.revision();
            b.sheet.on(i, |s| f(s));
            if b.sheet.revision() == before {
                return;
            }
            let bytes = now.borrow().clone();
            match patch(b, bytes) {
                Err(e) => {
                    refused += 1;
                    println!("{name}: {what}: отказ: {e}");
                    b.sheet.undo();
                }
                Ok(out) => {
                    let back = read(out.clone()).unwrap().remove(0).body;
                    if !round_trip_matches(b, &back) {
                        println!("{name}: {what}: РАЗОШЛОСЬ");
                        for (x, y) in b.sheet.pages().iter().zip(back.sheet.pages()) {
                            for p in positions(x, y).into_iter().filter(|p| x.display(*p) != y.display(*p) || look(x, *p) != look(y, *p)).take(4) {
                                println!("   {} {p}: {:?} {:?} {:?}\n      {:?} {:?} {:?}", x.name, x.input(p), x.display(p), look(x, p), y.input(p), y.display(p), look(y, p));
                            }
                        }
                        bad += 1;
                        b.sheet.undo();
                        return;
                    }
                    good += 1;
                    println!("{name}: {what}: записано");
                    if let Some(shape) = shelf::Body::shape(b) {
                        shelf::Body::synced(b, &shape);
                    }
                    *now.borrow_mut() = out;
                }
            }
        };
        for i in 0..b.sheet.pages().len().min(3) {
            let (rows, columns) = (file.tables[i].rows, file.tables[i].columns);
            step("строки в середине", i, &mut b, &mut |s| s.insert(Axis::Rows, rows / 2, 2, Some(Sheet::like(rows / 2))).unwrap());
            step("столбец в середине", i, &mut b, &mut |s| drop(s.insert(Axis::Cols, columns / 2, 1, Some(Sheet::like(columns / 2)))));
            step("строки прочь", i, &mut b, &mut |s| s.delete(Axis::Rows, rows / 2, 1));
            let changed = Opened::new(&now.borrow()).unwrap();
            let t = &changed.tables[i];
            let formulas: Vec<(Pos, String)> =
                b.sheet.pages()[i].cells().filter(|(_, i, _)| i.starts_with('=')).map(|(p, i, _)| (p, i.to_owned())).collect();
            if let Some((p, src)) = formulas.first() {
                step("другая формула", i, &mut b, &mut |s| s.set(*p, format!("{src}+1")));
            }
            if let Some((p, _)) = formulas.get(1) {
                step("формула стёрта", i, &mut b, &mut |s| s.clear(Range::new(*p, *p)));
            }
            if let Some((p, _)) = formulas.get(2) {
                step("число вместо формулы", i, &mut b, &mut |s| s.set(*p, "77"));
            }
            let last = t.rows;
            let at = |c: usize| Pos::new(last, c.min(t.columns - 1));
            for (c, v) in ["Новое", "12.5", "$99.5", "Apr 10, 2027", "50%", "TRUE"].into_iter().enumerate().take(t.columns) {
                step(&format!("новая строка: {v}"), i, &mut b, &mut |s| s.set(at(c), v));
            }
            step("новая формула", i, &mut b, &mut |s| s.set(Pos::new(last + 1, 0), format!("=SUM(A{0}:C{0})*2", last + 1)));
            step("оформление", i, &mut b, &mut |s| {
                s.restyle(Range::new(at(0), at(2)), |st| {
                    st.bold = true;
                    st.fill = Some(0xFFEEAA);
                    st.color = Some(0xCC0000);
                    st.align = Some(HAlign::Center);
                });
            });
        }
        std::fs::write(dir.join("rich").join(format!("{name}.numbers")), now.into_inner()).unwrap();
    }
    println!("Сложные правки: верно {good}, отказов {refused}, расхождений {bad}");
    assert_eq!(bad, 0);
    assert!(good > 0, "не проверена ни одна сложная правка Numbers");
}

/// Сравнивает файлы `$OFFICE/rich` с тем, что после них сохранил сам Numbers в `$OFFICE/y`.
#[test]
#[ignore = "нужны файлы Numbers"]
fn numbers_itself_agrees() {
    let dir = std::path::PathBuf::from(std::env::var("OFFICE").unwrap());
    let (mut cells, mut wrong) = (0, 0);
    for path in spreadsheets(&dir.join("rich")) {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let open = |path: &std::path::Path| read(std::fs::read(path).unwrap()).unwrap().remove(0).body.sheet;
        let (ours, theirs) = (open(&path), open(&dir.join("y").join(&name)));
        assert_eq!(ours.pages().len(), theirs.pages().len(), "{name}");
        for (a, b) in ours.pages().iter().zip(theirs.pages()) {
            assert_eq!(a.name, b.name, "{name}: имя листа");
            for p in positions(a, b) {
                cells += 1;
                if !near(&a.value(p), &b.value(p)) || look(a, p) != look(b, p) || a.input(p).starts_with('=') != b.input(p).starts_with('=') {
                    wrong += 1;
                    println!("{name}: {} {p} {:?} {:?} / {:?} {:?} {}", a.name, a.input(p), a.value(p), b.input(p), b.value(p), look(a, p) == look(b, p));
                }
            }
        }
    }
    println!("ячеек {cells}, расхождений {wrong}");
    assert!(cells > 0, "нет ячеек для сравнения с Numbers");
    assert_eq!(wrong, 0, "после сохранения в Numbers книга изменилась");
}

#[test]
fn lookup_uses_numbers_name_without_excel_prefix() {
    let out = edit(&file(), |s| s.set(at("A5"), "=XLOOKUP(1200,B2:B3,A2:A3)")).unwrap();
    assert_eq!(open(&out).sheet.input(at("A5")), "=XLOOKUP(1200,B2:B3,A2:A3)");
}

#[test]
fn unmaterialized_numbers_data_is_not_a_blank_sheet() {
    use iwork::metadata::{PROPERTIES, key};
    use iwork::plist::{self, Plist};

    let marked = |key| {
        let mut pkg = Package::from_bytes(&file()).unwrap();
        let mut props = plist::parse(pkg.get(PROPERTIES).unwrap()).unwrap();
        props.set(key, Plist::Bool(true));
        pkg.set(PROPERTIES, plist::write(&props));
        saved(&mut Document::from_package(pkg).unwrap()).unwrap()
    };
    assert!(read(marked(key::HAS_UNMATERIALIZED_REMOTE_DATA)).is_err());
    let bytes = marked(key::HAS_EXTERNAL_REFERENCE);
    assert!(patch(&open(&bytes), bytes).is_err());
}
