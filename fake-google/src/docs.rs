//! Документы: плоская последовательность знаков UTF-16, концов абзацев и особых элементов.

use std::collections::BTreeMap;

use rune::rune_json::{Value, json};

use crate::{Refusal, apply, at, bad, int, nest, text};

const TEXT: [&str; 8] =
    ["bold", "italic", "underline", "strikethrough", "foregroundColor", "weightedFontFamily", "fontSize", "link"];
const PARAGRAPH: [&str; 7] =
    ["namedStyleType", "borderLeft", "borderBottom", "shading", "indentStart", "indentFirstLine", "alignment"];

type Fields = BTreeMap<String, Value>;

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Unit(u16, Fields),
    /// Конец абзаца: оформление и место в списке (номер списка и уровень).
    End(Fields, Option<(usize, usize)>),
    /// Элемент внутри абзаца: картинка, сноска.
    Object(Value, usize),
    /// Структурные знаки таблицы тоже занимают по одной позиции UTF-16.
    Table(Vec<Fields>, bool),
    Row,
    Cell(Fields),
    EndTable,
    /// Неподдерживаемые элементы между абзацами.
    Lock(Value, usize),
}

impl Item {
    fn len(&self) -> usize {
        match self {
            Self::Unit(..) | Self::End(..) | Self::Table(..) | Self::Row | Self::Cell(_) | Self::EndTable => 1,
            Self::Object(_, n) | Self::Lock(_, n) => *n,
        }
    }
}

#[derive(Clone)]
pub struct File {
    pub title: String,
    pub items: Vec<Item>,
    /// Вложенные вкладки для чтения. Правки поддерживаются только в t.0.
    pub child_tabs: Vec<Value>,
    /// Нумерованный ли список.
    lists: Vec<bool>,
    revision: usize,
    /// Меняется при каждом обращении: от него зависит то, чего документация не обещает.
    pub whim: usize,
}

fn plain(s: &str) -> impl Iterator<Item = Item> {
    s.encode_utf16().map(|u| Item::Unit(u, Fields::new()))
}

fn named(style: &str) -> Item {
    Item::End(Fields::from([("namedStyleType".to_owned(), style.into())]), None)
}

impl File {
    pub fn new(title: &str) -> Self {
        Self { title: title.into(), items: vec![named("NORMAL_TEXT")], child_tabs: Vec::new(), lists: Vec::new(), revision: 1, whim: 0 }
    }

    pub fn sample() -> Self {
        let mut f = Self::new("Studio brief");
        f.items = plain("Studio brief").chain([named("TITLE")]).collect();
        f.items.extend(plain("The room gets morning light. "));
        f.items.push(Item::Object(json!({ "inlineObjectElement": { "inlineObjectId": "kix.photo" } }), 1));
        f.items.extend(plain(" Paint comes first.").chain([named("NORMAL_TEXT")]));
        f.items.push(Item::Lock(json!({ "table": { "rows": 2, "columns": 3 } }), 14));
        f.items.extend(plain("Next steps").chain([named("HEADING_1")]));
        f.lists.push(false);
        for s in ["Measure the walls", "Order lights 💡"] {
            f.items.extend(plain(s));
            f.items.push(Item::End(Fields::from([("namedStyleType".to_owned(), "NORMAL_TEXT".into())]), Some((0, 0))));
        }
        f
    }

    /// Вставляет элемент перед позицией `at` в списке элементов.
    pub fn place(&mut self, at: usize, item: Item) {
        self.items.insert(at, item);
        self.revision += 1;
    }

    /// Чужая правка: заменяет первое вхождение `from`.
    pub fn replace(&mut self, from: &str, to: &str) {
        let from: Vec<u16> = from.encode_utf16().collect();
        let is = |w: &[Item]| w.iter().zip(&from).all(|(i, u)| matches!(i, Item::Unit(v, _) if v == u));
        let i = self.items.windows(from.len()).position(is).expect("текст есть в документе");
        self.items.splice(i..i + from.len(), plain(to));
        self.revision += 1;
    }

    pub fn text(&self) -> String {
        let units: Vec<u16> = self
            .items
            .iter()
            .map(|i| match i {
                Item::Unit(u, _) => *u,
                Item::End(..) => 10,
                Item::Object(..) => u16::from(b'@'),
                Item::Lock(..) | Item::Table(..) => u16::from(b'#'),
                Item::Row | Item::Cell(_) | Item::EndTable => u16::from(b'|'),
            })
            .collect();
        String::from_utf16(&units).expect("суррогатные пары целы")
    }

    pub fn read(&self) -> Value {
        let mut content = vec![json!({ "endIndex": 1, "sectionBreak": {} })];
        let (mut index, mut start) = (1, 1);
        let mut elements: Vec<Value> = Vec::new();
        let mut i = 0;
        let mut table = None;
        let mut rows: Vec<Value> = Vec::new();
        let mut row = 0;
        let mut cells: Vec<Value> = Vec::new();
        let mut cell = None;
        let mut inner = Vec::new();
        while i < self.items.len() {
            let from = index;
            if matches!(self.items[i], Item::Cell(_) | Item::Row | Item::EndTable) {
                if let Some((a, style)) = cell.take() {
                    cells.push(json!({"startIndex":a, "endIndex":index, "tableCellStyle":style,"content":std::mem::take(&mut inner)}));
                }
                if !matches!(self.items[i], Item::Cell(_)) && row != 0 {
                    rows.push(json!({"startIndex":row,"endIndex":index,"tableCells":std::mem::take(&mut cells)}));
                    row = 0;
                }
            }
            match &self.items[i] {
                Item::Table(columns, _) => {
                    table = Some((index, columns));
                    index += 1;
                }
                Item::Row => {
                    row = index;
                    index += 1;
                }
                Item::Cell(style) => {
                    cell = Some((index, nest(style)));
                    index += 1;
                    start = index;
                }
                Item::EndTable => {
                    let (a, columns) = table.take().unwrap();
                    index += 1;
                    start = index;
                    let props: Vec<Value> = columns.iter().map(nest).collect();
                    content.push(json!({"startIndex":a, "endIndex":index,"table":{
                        "rows":rows.len(),"columns":columns.len(),"tableRows":std::mem::take(&mut rows),"tableStyle":{"tableColumnProperties":props}
                    }}));
                }
                Item::Unit(_, style) => {
                    // Знаки с одним оформлением идут одним куском. Перевод строки входит в последний.
                    let mut units = Vec::new();
                    while let Some(Item::Unit(u, s)) = self.items.get(i)
                        && s == style
                    {
                        units.push(*u);
                        i += 1;
                    }
                    if let Some(Item::End(..)) = self.items.get(i) {
                        units.push(10);
                    }
                    index += units.len();
                    let content = String::from_utf16(&units).expect("суррогатные пары целы");
                    elements.push(json!({
                        "startIndex": from as i64,
                        "endIndex": index as i64,
                        "textRun": { "content": content, "textStyle": nest(style) },
                    }));
                    if units.last() == Some(&10) {
                        index -= 1;
                    }
                    continue;
                }
                Item::Object(v, n) => {
                    index += n;
                    let mut v = v.as_object().unwrap_or_default().to_vec();
                    v.push(("startIndex".into(), (from as i64).into()));
                    v.push(("endIndex".into(), (index as i64).into()));
                    elements.push(Value::Object(v));
                }
                Item::Lock(v, n) => {
                    index += n;
                    start = index;
                    let mut v = v.as_object().unwrap_or_default().to_vec();
                    v.push(("startIndex".into(), (from as i64).into()));
                    v.push(("endIndex".into(), (index as i64).into()));
                    content.push(Value::Object(v));
                }
                Item::End(style, bullet) => {
                    index += 1;
                    if !matches!(self.items.get(i.wrapping_sub(1)), Some(Item::Unit(..))) {
                        elements.push(json!({
                            "startIndex": from as i64,
                            "endIndex": index as i64,
                            "textRun": { "content": "\n", "textStyle": style.get("_text").cloned().unwrap_or_else(|| json!({})) },
                        }));
                    }
                    let mut paragraph = style.clone();
                    paragraph.remove("_text");
                    let mut p = vec![
                        ("elements".to_owned(), Value::Array(std::mem::take(&mut elements))),
                        ("paragraphStyle".to_owned(), nest(&paragraph)),
                    ];
                    if let Some((list, level)) = bullet {
                        let mut b = vec![("listId".to_owned(), Value::from(format!("kix.{list}")))];
                        if *level > 0 {
                            b.push(("nestingLevel".to_owned(), (*level as i64).into()));
                        }
                        p.push(("bullet".into(), Value::Object(b)));
                    }
                    let target = if table.is_some() { &mut inner } else { &mut content };
                    target.push(json!({
                        "startIndex": start as i64,
                        "endIndex": index as i64,
                        "paragraph": Value::Object(p),
                    }));
                    start = index;
                }
            }
            i += 1;
        }
        let lists: Vec<(String, Value)> = self
            .lists
            .iter()
            .enumerate()
            .map(|(i, numbered)| {
                let level = if *numbered { json!({ "glyphType": "DECIMAL" }) } else { json!({ "glyphSymbol": "●" }) };
                (format!("kix.{i}"), json!({ "listProperties": { "nestingLevels": vec![level; 9] } }))
            })
            .collect();
        json!({
            "title": self.title.clone(),
            "revisionId": format!("r{}", self.revision),
            "tabs": [{
                "tabProperties": { "tabId": "t.0", "title": "Tab 1" },
                "childTabs": self.child_tabs.clone(),
                "documentTab": { "body": { "content": content }, "lists": Value::Object(lists) },
            }],
        })
    }

    pub fn update(&mut self, body: &Value) -> Result<Value, Refusal> {
        // Настоящий Google перенёс бы правки на новую версию. Этот отказывает, как при устаревшей.
        if at(body, "writeControl.targetRevisionId")
            .or_else(|| at(body, "writeControl.requiredRevisionId"))
            .is_some_and(|r| r.as_str() != Some(&format!("r{}", self.revision)))
        {
            return bad("The target revision is too old.");
        }
        let before = self.clone();
        for r in at(body, "requests").and_then(Value::as_array).into_iter().flatten() {
            if let Err((code, why)) = self.request(r) {
                *self = before;
                return Err((code, format!("{why} in {r}")));
            }
        }
        for item in &mut self.items {
            if let Item::Table(_, fresh) = item {
                *fresh = false;
            }
        }
        self.revision += 1;
        Ok(json!({}))
    }

    /// Номер элемента, который начинается с индекса.
    fn find(&self, index: usize) -> Result<usize, Refusal> {
        let mut at = 1;
        for (i, item) in self.items.iter().enumerate() {
            if at == index {
                return Ok(i);
            }
            at += item.len();
        }
        if at == index { Ok(self.items.len()) } else { bad(format!("Index {index} is inside an element or outside")) }
    }

    fn range(&self, r: &Value) -> Result<std::ops::Range<usize>, Refusal> {
        if text(r, "range.tabId") != "t.0" {
            return bad("tabId");
        }
        let (a, b) = (self.find(int(r, "range.startIndex"))?, self.find(int(r, "range.endIndex"))?);
        if a < b { Ok(a..b) } else { bad("Empty range") }
    }

    /// Абзацы, которые задевает диапазон, вместе с их концами.
    fn ends(&self, r: std::ops::Range<usize>) -> Vec<usize> {
        let is_end = |i: &usize| matches!(self.items[*i], Item::End(..));
        let mut out: Vec<usize> = r.clone().filter(is_end).collect();
        if !is_end(&(r.end - 1)) {
            out.extend((r.end..self.items.len()).find(is_end));
        }
        out
    }

    fn is_boundary(&self, i: usize) -> bool {
        i > 0 && i < self.items.len() && {
            let low = matches!(self.items[i], Item::Unit(u, _) if (0xDC00..0xE000).contains(&u));
            let high = matches!(self.items[i - 1], Item::Unit(u, _) if (0xD800..0xDC00).contains(&u));
            low && high
        }
    }

    fn table_at(&self, r: &Value) -> Result<usize, Refusal> {
        if text(r, "tabId") != "t.0" {
            return bad("tabId");
        }
        let i = self.find(int(r, "index"))?;
        if !matches!(self.items.get(i), Some(Item::Table(..))) {
            return bad("tableStartLocation");
        }
        Ok(i)
    }

    fn table_end(&self, i: usize) -> usize {
        i + self.items[i..].iter().position(|v| matches!(v, Item::EndTable)).expect("у таблицы есть конец")
    }

    /// Номера физических ячеек в сетке, до объединения.
    fn cells(&self, i: usize, range: Option<&Value>) -> Result<Vec<usize>, Refusal> {
        let mut rows = Vec::new();
        for j in i + 1..self.table_end(i) {
            match self.items[j] {
                Item::Row => rows.push(Vec::new()),
                Item::Cell(_) => rows.last_mut().unwrap().push(j),
                _ => {}
            }
        }
        let Some(range) = range else { return Ok(rows.into_iter().flatten().collect()) };
        let r = int(range, "tableCellLocation.rowIndex");
        let c = int(range, "tableCellLocation.columnIndex");
        let (down, right) = (int(range, "rowSpan"), int(range, "columnSpan"));
        if down == 0 || right == 0 {
            return bad("tableRange");
        }
        let mut indices = Vec::new();
        for row in rows.get(r..r.saturating_add(down)).ok_or((400, "rowSpan".into()))? {
            indices.extend_from_slice(row.get(c..c.saturating_add(right)).ok_or((400, "columnSpan".into()))?);
        }
        Ok(indices)
    }

    /// Вставка или удаление целой строки или столбца. Стили старых ячеек остаются на месте.
    fn resize(&mut self, kind: &str, r: &Value) -> Result<(), Refusal> {
        let i =
            self.table_at(at(r, "tableCellLocation.tableStartLocation").ok_or((400, "tableStartLocation".into()))?)?;
        let row = int(r, "tableCellLocation.rowIndex");
        let col = int(r, "tableCellLocation.columnIndex");
        let Item::Table(columns, _) = &self.items[i] else { unreachable!() };
        let cols = columns.len();
        let end = self.table_end(i);
        let mut rows: Vec<usize> = (i + 1..end).filter(|j| matches!(self.items[*j], Item::Row)).collect();
        if row >= rows.len() || col >= cols {
            return bad("tableCellLocation");
        }
        let cells = self.cells(i, None)?;
        if cells.len() != cols * rows.len() {
            return bad("merged table");
        }
        let vertical = kind.ends_with("Row");
        let insert = kind.starts_with("insert");
        if !insert && (if vertical { rows.len() } else { cols }) == 1 {
            return bad("last row or column");
        }
        let after =
            r.get(if vertical { "insertBelow" } else { "insertRight" }).and_then(Value::as_bool).unwrap_or(false);
        rows.push(end);
        let empty = |index: usize| [self.items[index].clone(), named("NORMAL_TEXT")];
        if vertical {
            if insert {
                let mut added = vec![Item::Row];
                for c in 0..cols {
                    added.extend(empty(cells[row * cols + c]));
                }
                let at = rows[row + usize::from(after)];
                self.items.splice(at..at, added);
            } else {
                self.items.drain(rows[row]..rows[row + 1]);
            }
        } else {
            for y in (0..rows.len() - 1).rev() {
                let a = cells[y * cols + col];
                let b = if col + 1 == cols { rows[y + 1] } else { cells[y * cols + col + 1] };
                if insert {
                    let pos = if after { b } else { a };
                    let cell = [self.items[a].clone(), named("NORMAL_TEXT")];
                    self.items.splice(pos..pos, cell);
                } else {
                    self.items.drain(a..b);
                }
            }
            let Item::Table(columns, _) = &mut self.items[i] else { unreachable!() };
            if insert {
                columns.insert(col + usize::from(after), Fields::new());
            } else {
                columns.remove(col);
            }
        }
        Ok(())
    }

    fn request(&mut self, r: &Value) -> Result<(), Refusal> {
        let [(kind, r)] = r.as_object().unwrap_or_default() else { return bad("one request at a time") };
        self.whim += 1;
        let fields = text(r, "fields");
        let mask: Vec<&str> = fields.split(',').collect();
        match kind.as_str() {
            "insertTable" => {
                let (rows, columns) = (int(r, "rows"), int(r, "columns"));
                let i = self.find(int(r, "location.index"))?;
                if text(r, "location.tabId") != "t.0"
                    || !matches!(self.items.get(i), Some(Item::Unit(..) | Item::End(..) | Item::Object(..)))
                    || self.is_boundary(i)
                    || !(1..=20_000).contains(&rows.saturating_mul(columns))
                {
                    return bad("invalid insertTable");
                }
                let end = self.items[i..].iter().find(|v| matches!(v, Item::End(..))).unwrap().clone();
                let mut new = vec![end, Item::Table(vec![Fields::new(); columns], true)];
                for _ in 0..rows {
                    new.push(Item::Row);
                    for _ in 0..columns {
                        new.extend([Item::Cell(Fields::new()), named("NORMAL_TEXT")]);
                    }
                }
                new.push(Item::EndTable);
                self.items.splice(i..i, new);
            }
            "insertTableRow" | "deleteTableRow" | "insertTableColumn" | "deleteTableColumn" => self.resize(kind, r)?,
            "updateTableColumnProperties" => {
                let i = self.table_at(r.get("tableStartLocation").ok_or((400, "tableStartLocation".into()))?)?;
                let Item::Table(columns, _) = &mut self.items[i] else { unreachable!() };
                let style = r.get("tableColumnProperties").ok_or((400, "tableColumnProperties".into()))?;
                if mask.contains(&"width") && int(style, "width.magnitude") < 5 {
                    return bad("column width");
                }
                for index in r.get("columnIndices").and_then(Value::as_array).into_iter().flatten() {
                    let col = columns
                        .get_mut(index.as_u64().unwrap_or(u64::MAX) as usize)
                        .ok_or((400, "columnIndices".into()))?;
                    apply(col, style, &mask, &["widthType", "width"])?;
                }
            }
            "updateTableCellStyle" | "mergeTableCells" => {
                let location =
                    r.get("tableStartLocation").or_else(|| at(r, "tableRange.tableCellLocation.tableStartLocation"));
                let i = self.table_at(location.ok_or((400, "tableStartLocation".into()))?)?;
                let cells = self.cells(i, r.get("tableRange"))?;
                if kind == "mergeTableCells" {
                    let Item::Cell(s) = &mut self.items[cells[0]] else { unreachable!() };
                    for key in ["rowSpan", "columnSpan"] {
                        s.insert(key.into(), int(r, &format!("tableRange.{key}")).into());
                    }
                    for j in cells.into_iter().skip(1).rev() {
                        if !matches!(self.items[j + 1], Item::End(..))
                            || !matches!(self.items[j + 2], Item::Row | Item::Cell(_) | Item::EndTable)
                        {
                            return bad("merge would discard content");
                        }
                        self.items.drain(j..j + 2);
                    }
                } else {
                    let style = r.get("tableCellStyle").ok_or((400, "tableCellStyle".into()))?;
                    for j in cells {
                        let Item::Cell(s) = &mut self.items[j] else { unreachable!() };
                        apply(
                            s,
                            style,
                            &mask,
                            &["backgroundColor", "borderLeft", "borderTop", "borderRight", "borderBottom"],
                        )?;
                    }
                }
            }
            "insertText" => {
                if text(r, "location.tabId") != "t.0" {
                    return bad("tabId");
                }
                let i = self.find(int(r, "location.index"))?;
                if !matches!(self.items.get(i), Some(Item::Unit(..) | Item::End(..) | Item::Object(..)))
                    || self.is_boundary(i)
                {
                    return bad("The insertion index must be inside the bounds of an existing paragraph");
                }
                if matches!(
                    self.items[..i].iter().rev().find(|v| matches!(v, Item::Table(..) | Item::EndTable)),
                    Some(Item::Table(_, true))
                ) {
                    return bad("Cannot insert text in a new table in the same batchUpdate");
                }
                let style = match self.items.get(i.wrapping_sub(1)) {
                    Some(Item::Unit(_, s)) => s.clone(),
                    _ => Fields::new(),
                };
                let end = self.items[i..].iter().find(|i| matches!(i, Item::End(..))).cloned();
                let end = end.ok_or((400, "no paragraph".to_owned()))?;
                let inserted: Vec<Item> = text(r, "text")
                    .encode_utf16()
                    .filter(|u| !matches!(u, 0..=8 | 12..=31 | 0xE000..=0xF8FF))
                    .map(|u| if u == 10 { end.clone() } else { Item::Unit(u, style.clone()) })
                    .collect();
                if inserted.is_empty() {
                    return bad("Insert text requests must specify text to insert.");
                }
                self.items.splice(i..i, inserted);
            }
            "deleteContentRange" => {
                let r = self.range(r)?;
                if self.is_boundary(r.start) || self.is_boundary(r.end) {
                    return bad("Surrogate pair is cut");
                }
                if r.end == self.items.len() {
                    return bad("The range cannot include the newline character at the end of the segment.");
                }
                if matches!(self.items[r.start], Item::Table(..)) && self.table_end(r.start) + 1 == r.end {
                    self.items.drain(r);
                    return Ok(());
                }
                if self.items[r.clone()]
                    .iter()
                    .any(|i| matches!(i, Item::Table(..) | Item::Row | Item::Cell(_) | Item::EndTable))
                {
                    return bad("cannot delete part of a table");
                }
                let next = matches!(
                    self.items[r.end],
                    Item::Lock(..) | Item::Table(..) | Item::Cell(_) | Item::Row | Item::EndTable
                );
                if next && matches!(self.items[r.end - 1], Item::End(..)) {
                    return bad("Cannot delete the newline before a table");
                }
                if self.items[r.clone()].iter().any(|i| matches!(i, Item::Lock(..) | Item::Object(..))) {
                    return bad("приложение не должно удалять особые элементы");
                }
                let first = self.items[r.clone()].iter().find(|i| matches!(i, Item::End(..))).cloned();
                self.items.drain(r.clone());
                // Чей стиль останется у слитого абзаца, документация не говорит.
                if let (Some(first), true) = (first, self.whim.is_multiple_of(2))
                    && let Some(end) = self.items[r.start..].iter_mut().find(|i| matches!(i, Item::End(..)))
                {
                    *end = first;
                }
            }
            "updateTextStyle" => {
                let range = self.range(r)?;
                let empty = json!({});
                let style = r.get("textStyle").unwrap_or(&empty);
                for item in &mut self.items[range] {
                    if let Item::End(s, _) = item {
                        let mut marks: Fields =
                            s.get("_text").and_then(Value::as_object).unwrap_or_default().iter().cloned().collect();
                        apply(&mut marks, style, &mask, &TEXT)?;
                        s.insert("_text".into(), nest(&marks));
                    }
                    if let Item::Unit(_, s) = item {
                        let linked = s.contains_key("link");
                        apply(s, style, &mask, &TEXT)?;
                        // Google сам красит и подчёркивает ссылку, а вместе с ней убирает и это.
                        if mask.contains(&"link") && linked != s.contains_key("link") {
                            for (key, v) in [("underline", Value::from(true)), ("foregroundColor", link_color())] {
                                if mask.contains(&key) {
                                    continue;
                                }
                                if linked {
                                    s.remove(key)
                                } else {
                                    s.insert(key.into(), v)
                                };
                            }
                        }
                    }
                }
            }
            "updateParagraphStyle" => {
                let ends = self.ends(self.range(r)?);
                let empty = json!({});
                let style = r.get("paragraphStyle").unwrap_or(&empty);
                for e in ends {
                    if let Item::End(s, _) = &mut self.items[e] {
                        apply(s, style, &mask, &PARAGRAPH)?;
                    }
                    if mask.contains(&"namedStyleType") && self.whim.is_multiple_of(3) {
                        for item in self.items[..e].iter_mut().rev() {
                            match item {
                                Item::Unit(_, s) => s.retain(|k, _| k == "link" || k == "weightedFontFamily"),
                                Item::Object(..) => {}
                                _ => break,
                            }
                        }
                    }
                }
            }
            "deleteParagraphBullets" => {
                for e in self.ends(self.range(r)?) {
                    if let Item::End(s, b) = &mut self.items[e]
                        && b.take().is_some()
                    {
                        s.insert("indentStart".into(), json!({ "magnitude": 36, "unit": "PT" }));
                    }
                }
            }
            "createParagraphBullets" => {
                let numbered = match text(r, "bulletPreset").as_str() {
                    "BULLET_DISC_CIRCLE_SQUARE" => false,
                    "NUMBERED_DECIMAL_ALPHA_ROMAN" => true,
                    p => return bad(format!("bulletPreset {p}")),
                };
                let range = self.range(r)?;
                let ends = self.ends(range.clone());
                let before = self.items[..range.start].iter().rev().find_map(|i| match i {
                    Item::End(_, b) => Some(*b),
                    _ => None,
                });
                let list = match before.flatten() {
                    Some((l, _)) if self.lists[l] == numbered => l,
                    _ => {
                        self.lists.push(numbered);
                        self.lists.len() - 1
                    }
                };
                for e in ends.into_iter().rev() {
                    let start = self.items[..e]
                        .iter()
                        .rposition(|i| matches!(i, Item::End(..) | Item::Lock(..) | Item::Cell(_) | Item::EndTable))
                        .map_or(0, |i| i + 1);
                    let tabs = self.items[start..e].iter().take_while(|i| matches!(i, Item::Unit(9, _))).count();
                    if let Item::End(_, b) = &mut self.items[e] {
                        *b = Some((list, tabs));
                    }
                    self.items.drain(start..start + tabs);
                }
            }
            _ => return bad(format!("Unknown request {kind}")),
        }
        Ok(())
    }
}

fn link_color() -> Value {
    json!({ "color": { "rgbColor": { "red": 0.066_666_67, "green": 0.333_333_34, "blue": 0.8 } } })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_table_needs_a_second_batch_and_uses_utf16_offsets() {
        let mut file = File::new("Table");
        let insert = json!({ "insertTable": { "location": { "tabId": "t.0", "index": 1 }, "rows": 2, "columns": 2 } });
        let text = json!({ "insertText": { "location": { "tabId": "t.0", "index": 5 }, "text": "💡" } });
        let before = file.read();
        assert!(file.update(&json!({ "requests": [insert.clone(), text.clone()] })).is_err());
        assert_eq!(file.read(), before, "весь пакет отменён");
        file.update(&json!({ "requests": [insert] })).unwrap();
        let table = |v: Value| {
            let tab = &v.get("tabs").unwrap().as_array().unwrap()[0];
            at(tab, "documentTab.body.content").unwrap().as_array().unwrap()[2].clone()
        };
        // Смещения из https://developers.google.com/workspace/docs/api/how-tos/tables.
        let blank = table(file.read());
        assert_eq!((int(&blank, "startIndex"), int(&blank, "endIndex")), (2, 14));
        let starts: Vec<_> = at(&blank, "table.tableRows")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|row| row.get("tableCells").unwrap().as_array().unwrap())
            .map(|cell| int(&cell.get("content").unwrap().as_array().unwrap()[0], "startIndex"))
            .collect();
        assert_eq!(starts, [5, 7, 10, 12]);
        file.update(&json!({ "requests": [text] })).unwrap();
        assert_eq!(int(&table(file.read()), "endIndex"), 16);
        let delete = json!({"deleteContentRange":{"range":{"tabId":"t.0", "startIndex":7, "endIndex":8}}});
        assert!(file.update(&json!({"requests":[delete]})).is_err(), "конец ячейки удалить нельзя");
    }
}
