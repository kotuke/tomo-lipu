//! Чтение и правка таблиц Numbers. Программа Apple для этого не нужна: формат разбирает крейт `iwork`.
//!
//! На листе Numbers лежит сколько угодно таблиц, а у нас лист это одна сетка. Поэтому листом здесь
//! становится каждая таблица. Правки вносятся в сам файл, и всё, чего мы не показываем, остаётся в нём
//! как было. Правка, которую так внести нельзя, возвращает ошибку.
//!
//! Numbers хранит в ячейке с формулой посчитанное значение, и крейт его не меняет. Без нового значения
//! сумма осталась бы прежней до пересчёта в самом Numbers, поэтому значения записываем мы: формула на
//! время записи прячется и сразу возвращается на место.

use std::collections::{BTreeSet, HashSet};

use iwork::calc::{TYPE_CELL_RECORD_TILE, TYPE_ENGINE, TYPE_OWNER_DEPENDENCIES};
use iwork::drawable::{Color, Fill};
use iwork::formula::{Ast, column_letters, function_name, node};
use iwork::pb::{Message, Value as Pb, decode_nested};
use iwork::style::{IS_VARIATION, get_path, property, reference_at, refresh_override_count, set_path};
use iwork::table::{Align, CellFormat, CellRange, CellRecord, CellRef, Decimal, Format as There, FormatSlot, Uuid, decode_cell, encode_row, reference, row_cells};
use iwork::{CellValue, Document, Package, Refusal, TableInfo, TextLook};

use super::patch::{content_of, look, near, positions, same_content};
use super::*;
use crate::lines::{Axis, Op, reline};
use crate::paper::Paper;
use crate::sheet::{Entry, NumbersTable};

/// Номер дня 1 января 2001 года, с которого считает Numbers.
const SINCE_2001: f64 = 11_323.0 + format::EPOCH;
const DAY: f64 = 86_400.0;
/// Столько строк и столбцов добавляем в таблицу за одну запись.
const GROWTH: usize = 200;

fn broken(e: impl std::fmt::Display) -> String {
    tr!("The Numbers file can’t be read: {}", e)
}

fn unsafe_edit() -> String {
    tr!("This file is built in a way that can’t be changed safely.").to_owned()
}

/// Файл и его таблицы в том порядке, в каком они стоят листами у нас.
struct Opened {
    doc: Document,
    tables: Vec<TableInfo>,
    names: Vec<String>,
    sources: Vec<NumbersTable>,
    backgrounds: Vec<u32>,
    papers: HashMap<u64, Rc<Paper>>,
    ids: Vec<PageId>,
    by_uid: HashMap<Uuid, usize>,
}

/// Раньше для 64-битного номера брали позицию в книге. Оставляем её, только
/// если она не совпадает с настоящим номером другой сетки.
fn page_ids(ids: impl Iterator<Item = u64> + Clone) -> Vec<PageId> {
    let mut taken: HashSet<_> = ids.clone().filter_map(|id| PageId::try_from(id).ok()).collect();
    let mut free = 1;
    ids.enumerate().map(|(at, id)| {
        if let Ok(id) = PageId::try_from(id) { return id; }
        let old = at as PageId + 1;
        if taken.insert(old) { return old; }
        while !taken.insert(free) { free += 1; }
        free
    }).collect()
}

impl Opened {
    fn new(bytes: &[u8]) -> Result<Self, String> {
        let doc = Package::from_bytes(bytes).and_then(Document::from_package).map_err(broken)?;
        if doc.kind() != iwork::Kind::Numbers {
            return Err(tr!("The file isn’t a Numbers spreadsheet.").into());
        }
        // Ярлыков .icloud может уже не быть, а часть таблиц и вложений всё ещё
        // только в облаке. Иначе при сохранении неполная книга стала бы основной.
        let parts: BTreeSet<_> = doc.package().names().collect();
        let props = iwork::metadata::Properties::read(doc.package()).map_err(broken)?;
        if props.is_some_and(|p| p.has_unmaterialized_remote_data == Some(true))
            || doc.components().iter().any(|c| !parts.contains(c.stream_name().as_str()))
            || doc.data_files().iter().filter_map(|f| f.entry_name()).any(|n| !parts.contains(n.as_str()))
        {
            return Err(tr!("This Numbers package is incomplete or contains unsupported files. Download the whole document and try again.").into());
        }
        // Названия таблиц повторяются на разных листах. Порядок задают сами
        // листы, а не порядок файлов в Index/Tables или номера объектов.
        let mut found: HashMap<_, _> = doc.tables().into_iter().map(|t| (t.identifier.get(), t)).collect();
        let mut tables = Vec::new();
        let mut names = Vec::new();
        let mut sources = Vec::new();
        let mut backgrounds = Vec::new();
        let mut papers = HashMap::new();
        // Одна и та же часть пакета может быть указана на тысячах листов.
        let mut remaining = 64 * 1024 * 1024;
        let mut by_uid = HashMap::new();
        for s in doc.sheets() {
            let on: Vec<_> = s.drawables.iter().filter_map(|id| found.remove(id)).collect();
            let sole = on.len() == 1;
            if on.is_empty() { continue; }
            let background = sheet_background(&doc, s.identifier, &mut papers, &mut remaining).unwrap_or(WHITE);
            for t in on {
                names.push(if sole { s.name.clone() } else { format!("{} – {}", s.name, t.name) });
                sources.push(NumbersTable {
                    sheet_id: s.identifier, sheet_name: s.name.clone(),
                    table_id: t.identifier.get(), table_name: t.name.clone(),
                });
                backgrounds.push(background);
                by_uid.entry(t.base_uid).or_insert(tables.len());
                tables.push(t);
            }
        }
        if tables.is_empty() {
            return Err(tr!("There are no tables to open in this file.").into());
        }
        let names = unique(names.iter().map(String::as_str));
        let ids = page_ids(sources.iter().map(|t| t.table_id));
        Ok(Self { doc, tables, names, sources, backgrounds, papers, ids, by_uid })
    }

    fn read(&self, lost: &mut Losses) -> Sheet {
        let looks = Looks { doc: &self.doc, fills: self.doc.cell_styles().into_iter().map(|s| (s.identifier, s.fill)).collect() };
        let mut old = Vec::with_capacity(self.tables.len());
        let pages = self.tables.iter().enumerate().map(|(i, t)| {
            let mut colors = HashMap::new();
            let page = self.page(i, t, &looks, lost, &mut colors);
            old.push(colors);
            page
        }).collect();
        let layouts = self.tables.iter().map(layout).collect();
        let mut sheet = settle_with_layout(pages, layouts, &Context { strings: Vec::new(), styles: Styles::default(), since_1904: false, stale: false }, lost);
        for (i, colors) in old.into_iter().enumerate() {
            sheet.set_numbers_table(i, self.sources[i].clone(), self.backgrounds[i]);
            if let Some(paper) = self.papers.get(&self.sources[i].sheet_id) {
                sheet.set_paper(i, paper.clone());
            }
            sheet.remember_colors(i, colors);
        }
        crate::charts::other::numbers(&self.doc, &self.tables, &mut sheet);
        sheet
    }

    fn page(&self, at: usize, t: &TableInfo, looks: &Looks, lost: &mut Losses, old: &mut HashMap<Pos, Rc<Style>>) -> Raw {
        let mut cells = BTreeMap::new();
        // Номера стилей принадлежат таблице. Не разбираем цепочку наследования
        // многократно для одинаковых ячеек и не смешиваем стили разных таблиц.
        let mut styles = HashMap::new();
        let background = (!self.papers.contains_key(&self.sources[at].sheet_id)).then_some(self.backgrounds[at]);
        let mut style_for = |row, col, record: Option<&CellRecord>| {
            let key = (area(t, row, col), record.and_then(|c| c.cell_style_id), record.and_then(|c| c.text_style_id));
            styles.entry(key).or_insert_with(|| looks.of(t, row, col, record, background)).clone()
        };
        let mut outside = 0;
        for c in t.cells() {
            if c.row >= ROWS || c.column >= COLS {
                outside += usize::from(!c.value.is_empty());
                continue;
            }
            let kind = kind_of(t, c);
            let formula = t.formula(c.row, c.column).map(|f| {
                self.formula(&f.ast, at, (c.column as i64, c.row as i64)).unwrap_or_else(|| format!("{}(…)", first_function(&f.ast)))
            });
            let saved = match &c.value {
                CellValue::Empty | CellValue::Span => Saved::Nothing,
                CellValue::Text(s) | CellValue::RichText(s) => {
                    Saved::Text(s.trim_end().replace(['\r', '\u{2028}', '\u{2029}'], "\n"))
                }
                CellValue::Number(n) | CellValue::Currency(n) => Saved::Num(n.to_f64()),
                CellValue::Bool(b) => Saved::Bool(*b),
                CellValue::Date(s) if kind.format() == Format::Time => Saved::Num(s / DAY),
                CellValue::Date(s) => Saved::Num(s / DAY + SINCE_2001),
                CellValue::Duration(s) => Saved::Num(s / DAY),
                CellValue::Error => Saved::Err("#ERROR!".into()),
                CellValue::Unknown(_) => Saved::Text("?".into()),
            };
            let p = Pos::new(c.row, c.column);
            let (mut style, before) = style_for(c.row, c.column, Some(&c.record));
            if let Some(before) = before { old.insert(p, before); }
            style.format = kind.format();
            cells.insert(p, Cell { style, kind, formula, saved });
        }
        // Пустые ячейки закрашены вместе со своей частью таблицы, а записи о них в файле нет.
        // В пределах строки стиль области меняется только на границе шапки.
        let end = t.columns.min(COLS);
        let header = (t.header_columns as usize).min(end);
        for r in 0..t.rows.min(ROWS) {
            for cols in [0..header, header..end] {
                if cols.is_empty() { continue; }
                let (style, before) = style_for(r, cols.start, None);
                if style == Style::default() && before.is_none() { continue; }
                for c in cols {
                    let p = Pos::new(r, c);
                    cells.entry(p).or_insert_with(|| {
                        if let Some(before) = &before { old.insert(p, before.clone()); }
                        Cell { style, kind: Kind::default(), formula: None, saved: Saved::Nothing }
                    });
                }
            }
        }
        lost.add(OUTSIDE.0, OUTSIDE.1, outside);
        lost.add("merged area was split into cells.", "merged areas were split into cells.", t.merges.iter().filter(|m| merged(m).is_none()).count());
        lost.add(
            "hidden row or column is now visible.",
            "hidden rows or columns are now visible.",
            t.column_extents.iter().take(COLS).filter(|e| e.hidden()).count(),
        );
        let width = |c: usize| if c < t.columns { (t.column_width(c) as f32).max(MIN_COL) } else { WIDTH };
        Raw { id: self.ids[at], name: self.names[at].clone(), widths: std::array::from_fn(width), cells }
    }

    /// Формула нашей записью. `None`, если в ней есть то, чего у нас не бывает.
    fn formula(&self, ast: &Ast, at: usize, host: (i64, i64)) -> Option<String> {
        let mut stack: Vec<String> = Vec::new();
        for n in &ast.nodes {
            let sign = match n.kind {
                node::ADDITION => "+",
                node::SUBTRACTION => "-",
                node::MULTIPLICATION => "*",
                node::DIVISION => "/",
                node::POWER => "^",
                node::CONCATENATION => "&",
                node::GREATER_THAN => ">",
                node::GREATER_THAN_OR_EQUAL => ">=",
                node::LESS_THAN => "<",
                node::LESS_THAN_OR_EQUAL => "<=",
                node::EQUAL_TO => "=",
                node::NOT_EQUAL_TO => "<>",
                _ => "",
            };
            if !sign.is_empty() {
                let right = stack.pop()?;
                let left = stack.pop()?;
                stack.push(format!("{left}{sign}{right}"));
                continue;
            }
            let mut take = |n: usize| stack.len().checked_sub(n).map(|from| stack.split_off(from));
            let text = match n.kind {
                node::NEGATION => format!("-{}", take(1)?[0]),
                node::PLUS_SIGN => format!("+{}", take(1)?[0]),
                node::PERCENT => format!("{}%", take(1)?[0]),
                node::NUMBER => n.number()?.text(),
                node::BOOLEAN => if n.boolean()? { "TRUE" } else { "FALSE" }.to_owned(),
                node::TOKEN => if n.token_boolean()? { "TRUE" } else { "FALSE" }.to_owned(),
                node::STRING => format!("\"{}\"", n.string()?.replace('"', "\"\"")),
                node::LIST if n.list_args()? == 1 => format!("({})", take(1)?[0]),
                node::FUNCTION => {
                    let (index, count) = n.function()?;
                    format!("{}({})", function_name(index)?, take(count as usize)?.join(","))
                }
                node::THUNK => self.formula(&n.thunk()?, at, host)?,
                // Пробелы между знаками ничего не значат.
                node::APPEND_WHITESPACE | node::PREPEND_WHITESPACE => continue,
                node::BEGIN_THUNK | node::END_THUNK => continue,
                node::CELL_REFERENCE | node::COLON_TRACT | node::UID_REFERENCE => self.reference(&n.reference()?, at, host)?,
                _ => return None,
            };
            stack.push(text);
        }
        stack.pop().filter(|_| stack.is_empty())
    }

    fn reference(&self, r: &iwork::Reference, at: usize, host: (i64, i64)) -> Option<String> {
        if r.is_error {
            return Some("#REF!".into());
        }
        let target = match r.table {
            Some(uid) if uid != Uuid::default() => *self.by_uid.get(&uid)?,
            _ => at,
        };
        let t = &self.tables[target];
        let to = r.resolve(host);
        // Столбец целиком для Numbers это столбец без шапки и итогов. Без итогов он тянется до низа листа:
        // строка, добавленная под таблицей, сразу попадёт в сумму, как и в самом Numbers.
        let last = if t.footer_rows > 0 { t.rows - t.footer_rows as usize } else { ROWS };
        let rows = (i64::from(t.header_rows), last as i64 - 1);
        let columns = (i64::from(t.header_columns), COLS as i64 - 1);
        let from = (to.column.unwrap_or(columns.0), to.row.unwrap_or(rows.0));
        let till = (to.column_end.unwrap_or(columns.1), to.row_end.unwrap_or(rows.1));
        if from.0 < 0 || from.1 < 0 || till.0 < from.0 || till.1 < from.1 {
            return None;
        }
        let dollar = |axis: iwork::formula::Axis| if axis.is_absolute() { "$" } else { "" };
        let cell = |(c, r): (i64, i64), x, y| {
            let end = |edge: i64, at: i64, axis| if at == edge - 1 { "$" } else { dollar(axis) };
            format!("{}{}{}{}", end(COLS as i64, c, x), column_letters(c), end(ROWS as i64, r, y), r + 1)
        };
        let sheet = if target == at { String::new() } else { sheet_ref(&self.names[target]) + "!" };
        let first = cell(from, r.column, r.row);
        let range = r.is_range || to.column.is_none() || to.row.is_none();
        Some(if range && from != till { format!("{sheet}{first}:{}", cell(till, r.column_end, r.row_end)) } else { sheet + &first })
    }
}

/// Имя первой функции: по нему видно, чего здесь не посчитать.
fn first_function(ast: &Ast) -> &'static str {
    ast.nodes.iter().find_map(|n| function_name(n.function()?.0)).unwrap_or("NUMBERS")
}

/// Объединение за краем листа не обрезаем: при записи обрезок заменил бы весь диапазон.
fn merged(m: &iwork::table::Merge) -> Option<Range> {
    let row = m.row.checked_add(m.rows.checked_sub(1)?)?;
    let col = m.column.checked_add(m.columns.checked_sub(1)?)?;
    (row < ROWS && col < COLS).then(|| Range::new(Pos::new(m.row, m.column), Pos::new(row, col)))
}

fn layout(t: &TableInfo) -> Layout {
    let mut l = Layout { merges: t.merges.iter().filter_map(merged).collect(), ..Layout::default() };
    l.merges.sort_by_key(|m| m.lo);
    for (r, e) in t.row_extents.iter().take(ROWS).enumerate() {
        if e.hidden() {
            l.hidden.insert(r);
        }
        if e.size.is_some_and(f32::is_finite) {
            l.resize(r, e.size);
        }
    }
    if t.header_rows_frozen {
        l.frozen.0 = (t.header_rows as usize).min(ROWS - 1);
    }
    if t.header_columns_frozen {
        l.frozen.1 = (t.header_columns as usize).min(COLS - 1);
    }
    l
}

/// Часть таблицы: сама таблица, шапка, левый столбец или итоги. У каждой своё оформление.
fn area(t: &TableInfo, row: usize, col: usize) -> u32 {
    if row < t.header_rows as usize {
        1
    } else if t.footer_rows > 0 && row + t.footer_rows as usize >= t.rows {
        3
    } else {
        2 * u32::from(col < t.header_columns as usize)
    }
}

fn area_style(doc: &Document, t: &TableInfo, row: usize, col: usize, offset: u32) -> Option<u64> {
    reference_at(&doc.archive(t.model).ok()?, &[18 + area(t, row, col) + offset, 1])
}

fn kind_of(t: &TableInfo, c: &iwork::Cell) -> Kind {
    let entry = c.record.format_id().and_then(|id| t.side_tables().formats.entries.get(&id)?.format.as_ref());
    let decimals = entry.and_then(|f| f.varint(2)).filter(|d| *d < 30);
    let number = |n: &Decimal| n.to_f64();
    match &c.value {
        CellValue::Date(s) => {
            let pattern = entry.and_then(|f| f.bytes(14)).and_then(|b| std::str::from_utf8(b).ok()).unwrap_or_default();
            let clock = pattern.contains(['H', 'h', 's']);
            if clock && !pattern.contains(['d', 'y', 'M']) {
                Kind::Cell(Format::Time)
            } else if !clock && s.rem_euclid(DAY) == 0.0 {
                Kind::Cell(Format::Date)
            } else {
                Kind::Time { date: true, elapsed: false }
            }
        }
        CellValue::Duration(_) => Kind::Time { date: false, elapsed: true },
        CellValue::Currency(_) => {
            let entry = c.record.currency_format_id.and_then(|id| t.side_tables().formats.entries.get(&id)?.format.as_ref());
            let code = entry.and_then(|f| f.bytes(3)).and_then(|b| std::str::from_utf8(b).ok()).unwrap_or_default();
            Currency::from_label(code).map_or(Kind::OtherCurrency, |c| Kind::Cell(Format::Currency(c)))
        }
        CellValue::Number(n) if c.format == CellFormat::Percentage => {
            // Без выбранной точности Numbers показывает столько знаков, сколько есть.
            let short = |d: &u8| (number(n) * 100.0 * 10_f64.powi(i32::from(*d))).fract().abs() < 1e-6;
            let auto = || (0..=2).find(short).unwrap_or(2);
            Kind::Cell(Format::Percent(decimals.map_or_else(auto, |d| d.min(6) as u8)))
        }
        CellValue::Number(_) if c.format == CellFormat::Number && decimals == Some(2) => Kind::Cell(Format::Number),
        _ => Kind::Cell(Format::General),
    }
}

/// Оформление ячеек: своё, а если его нет, то той части таблицы, где ячейка стоит.
struct Looks<'a> {
    doc: &'a Document,
    fills: HashMap<u64, Option<Fill>>,
}

impl Looks<'_> {
    fn of(&self, t: &TableInfo, row: usize, col: usize, record: Option<&CellRecord>, background: Option<u32>) -> (Style, Option<Rc<Style>>) {
        let own = |id: Option<u32>| id.and_then(|id| t.side_tables().styles.entries.get(&id)?.reference);
        let area = |offset| area_style(self.doc, t, row, col, offset);
        let cell = own(record.and_then(|r| r.cell_style_id)).or_else(|| area(0));
        let text = own(record.and_then(|r| r.text_style_id)).or_else(|| area(6));
        // TST.CellStyleArchive: перенос и выравнивание, как и заливка, наследуются по отдельности.
        let props = self.chain(cell).filter_map(|id| decode_nested(self.doc.archive(id).ok()?.bytes(11)?));
        let (mut wrap, mut vertical) = (None, None);
        for bag in props {
            wrap = wrap.or_else(|| bag.varint(3));
            vertical = vertical.or_else(|| bag.varint(8));
            if wrap.is_some() && vertical.is_some() {
                break;
            }
        }
        let valign = match vertical {
            Some(0) => Some(VAlign::Top),
            Some(1) => Some(VAlign::Middle),
            Some(2) => Some(VAlign::Bottom),
            _ => None,
        };
        let paint = self.fill(cell);
        // На неоднородной подложке смешиваем цвета только при отрисовке.
        let (fill, fill_alpha) = match (paint, background) {
            (Some(c), None) if c.alpha > 0.0 => {
                let alpha = (c.alpha * 255.0).round().clamp(1.0, 255.0) as u8;
                (Some(over(c.with_alpha(1.0), WHITE)), (alpha < 255).then_some(alpha))
            }
            (Some(c), Some(bg)) => (cell_fill(c, bg), None),
            _ => (None, None),
        };
        let mut st = Style { fill, fill_alpha, wrap: wrap == Some(1), valign, ..Style::default() };
        let chain: Vec<Message> = self.chain(text).filter_map(|id| self.doc.archive(id).ok()).collect();
        let find = |path: &[u32]| chain.iter().find_map(|m| get_path(m, path));
        let on = |path: &[u32]| matches!(find(path), Some(Pb::Varint(1)));
        st.bold = on(property::BOLD);
        st.italic = on(property::ITALIC);
        st.align = match find(property::ALIGNMENT) {
            Some(Pb::Varint(1)) => Some(HAlign::Right),
            Some(Pb::Varint(2)) => Some(HAlign::Center),
            // Ноль здесь это и «слева», и «не задано».
            Some(Pb::Varint(0)) => Some(HAlign::Left),
            _ => None,
        };
        // Рисуется заливка букв, а цвет шрифта лежит рядом для других программ.
        let color = [property::TEXT_FILL_COLOR, property::FONT_COLOR].into_iter().find_map(find);
        st.color = match color {
            Some(Pb::Bytes(raw)) => decode_nested(&raw).and_then(|m| channels(&m)).filter(|c| *c != BLACK),
            _ => None,
        };
        // В старой копии белая заливка исчезала, а полупрозрачная лежала на белом.
        // При первой записи не принимаем эту разницу за правку пользователя.
        let old = paint.and_then(|c| cell_fill(c, WHITE));
        (st, (old != fill || fill_alpha.is_some()).then(|| Rc::new(Style { fill: old, fill_alpha: None, ..st })))
    }

    /// Стиль и все, от кого он наследует.
    fn chain(&self, first: Option<u64>) -> impl Iterator<Item = u64> {
        let parent = |id: &u64| reference_at(&self.doc.archive(*id).ok()?, &[1, 3, 1]).filter(|p| p != id);
        std::iter::successors(first, parent).take(16)
    }

    fn fill(&self, style: Option<u64>) -> Option<Color> {
        let fill = self.chain(style).find_map(|id| self.fills.get(&id)?.as_ref())?;
        match fill {
            Fill::Color(c) => Some(*c),
            _ => None,
        }
    }
}

const WHITE: u32 = 0xFFFFFF;

fn sheet_background(doc: &Document, id: u64, papers: &mut HashMap<u64, Rc<Paper>>, remaining: &mut usize) -> Option<u32> {
    let sheet = doc.archive(id).ok()?;
    let style = reference_at(&sheet, &[iwork::table::sheet_field::STYLE, 1])?;
    // TN.SheetStyleArchive → свойства листа → TSD.FillArchive.
    let Pb::Bytes(raw) = get_path(&doc.archive(style).ok()?, &[3, 1])? else { return None };
    if let Some(c) = decode_nested(&raw)?.bytes(1).and_then(decode_nested).and_then(|m| Color::decode(&m)) {
        return Some(over(c, WHITE));
    }
    papers.insert(id, Paper::read(doc, raw, remaining)?);
    Some(WHITE)
}

fn over(c: Color, background: u32) -> u32 {
    let alpha = c.alpha.clamp(0.0, 1.0);
    let channel = |v: f32, shift: u32| {
        let base = ((background >> shift) & 255) as f32;
        (base + (v.clamp(0.0, 1.0) * 255.0 - base) * alpha).round() as u32
    };
    channel(c.red, 16) << 16 | channel(c.green, 8) << 8 | channel(c.blue, 0)
}

fn cell_fill(c: Color, background: u32) -> Option<u32> {
    let fill = over(c, background);
    (c.alpha > 0.0 && (background != WHITE || fill != WHITE)).then_some(fill)
}

fn channels(m: &Message) -> Option<u32> {
    Some(over(Color::decode(m)?, WHITE))
}

/// Файл Numbers узнаём по главной части: расширение у него могли и сменить.
pub fn is(bytes: &[u8]) -> bool {
    const MAIN: &[u8] = b"Index/Document.iwa";
    bytes.windows(MAIN.len()).any(|w| w == MAIN)
}

pub fn read(bytes: Vec<u8>) -> Result<Vec<Imported<Book>>, String> {
    let file = Opened::new(&bytes)?;
    let mut notes = Losses::default();
    let sheet = file.read(&mut notes);
    Ok(vec![Imported { name: None, place: String::new(), body: Book { loose: true, ..Book::new(sheet) }, notes }])
}

// ── Запись ──────────────────────────────────────────────────────────────────────────────────────

pub fn patch(now: &Book, original: Vec<u8>) -> Result<Vec<u8>, String> {
    let mut file = Opened::new(&original)?;
    if iwork::metadata::Properties::read(file.doc.package()).map_err(broken)?.is_some_and(|p| p.has_external_reference_or_missing_data == Some(true)) {
        return Err(unsafe_edit());
    }
    let mut was = file.read(&mut Losses::default());
    // У старых локальных копий есть только короткие имена и номера вкладок.
    let same = |(i, (a, b)): (usize, (&Page, &Page))| {
        a.id == b.id && a.name == b.name && b.numbers.as_ref().is_none_or(|source| *source == file.sources[i])
    };
    if !now.whole && now.grade < 2 {
        return Err(unsafe_edit());
    }
    if was.pages().len() != now.sheet.pages().len() || !was.pages().iter().zip(now.sheet.pages()).enumerate().all(same) {
        return Err(tr!("Sheets of a Numbers file can only be added, renamed, moved or removed in Numbers.").into());
    }
    let before = problems(&file.doc);
    for (i, page) in now.sheet.pages().iter().enumerate() {
        for op in page.ops() {
            // После каждого шага таблицу читаем заново: и места, и формулы уже другие.
            if lines(&mut file.doc, &file.tables[i], &was.pages()[i], op)? {
                file = Opened::new(&saved(&mut file.doc)?)?;
                was = file.read(&mut Losses::default());
            }
        }
    }
    let mut full = super::patch::learned(now, was.pages());
    // Потом недостающие строки: оформление они берут у таблицы, и дальше сверяемся уже с ним.
    let mut grown = false;
    for (i, page) in full.as_ref().unwrap_or(now).sheet.pages().iter().enumerate() {
        let old = &was.pages()[i];
        let info = &file.tables[i];
        if page.layout.hidden != old.layout.hidden {
            return Err(tr!("Rows in a Numbers file can only be hidden or shown in Numbers.").into());
        }
        let rows = page.layout.heights.keys().next_back().map_or(0, |r| r + 1);
        let cols = (info.columns..COLS).rfind(|c| page.widths[*c] != old.widths[*c]).map_or(0, |c| c + 1);
        let touched = positions(page, old).into_iter().filter(|p| page.entry(*p) != old.entry(*p) || page.style(*p) != old.style(*p));
        let end = touched.chain(page.layout.merges.iter().map(|m| m.hi));
        let (rows, cols) = end.fold((rows, cols), |(r, c), p| (r.max(p.row + 1), c.max(p.col + 1)));
        grown |= grow(&mut file.doc, info, rows, cols)?;
    }
    if grown {
        file = Opened::new(&saved(&mut file.doc)?)?;
        was = file.read(&mut Losses::default());
        full = super::patch::learned(now, was.pages());
    }
    let now = full.as_ref().unwrap_or(now);
    let names = Names::of(&now.sheet);
    for (i, page) in now.sheet.pages().iter().enumerate() {
        let info = &file.tables[i];
        let table = info.identifier.get();
        Editor { doc: &mut file.doc, table, now: page, was: &was.pages()[i], names: &names }.run(info)?;
    }
    // Крейт сам умеет сверить файл с правилами Numbers. Испорченный файл записывать нельзя.
    if let Some(new) = problems(&file.doc).into_iter().find(|p| !before.contains(p)) {
        return Err(tr!("This change would damage the Numbers file: {}", new));
    }
    saved(&mut file.doc)
}

fn area_of(r: Range) -> CellRange {
    CellRange { start: CellRef::Index(r.lo.row, r.lo.col), end: CellRef::Index(r.hi.row, r.hi.col) }
}

/// Вставляет или удаляет строки и столбцы. За краем таблицы двигать нечего.
fn lines(doc: &mut Document, t: &TableInfo, was: &Page, op: Op) -> Result<bool, String> {
    let rows = op.axis == Axis::Rows;
    let size = if rows { t.rows } else { t.columns };
    if op.at >= size {
        return Ok(false);
    }
    let op = Op { count: if op.insert { op.count } else { op.count.min(size - op.at) }, ..op };
    let table = t.identifier.get();
    // Формулы, которым сдвиг меняет ссылки, крейт переписать не умеет. От них остаются значения, а сами
    // формулы запишет дальше общая сверка.
    let mut editor = Editor { doc: &mut *doc, table, now: was, was, names: &Names(HashMap::new()) };
    for p in loose(t, was, op) {
        editor.unhook(p)?;
    }
    // Объединение крейт тоже не двигает, но снять и поставить заново умеет.
    let moved: Vec<_> = t.merges.iter().filter(|m| if rows { m.row + m.rows > op.at } else { m.column + m.columns > op.at }).collect();
    for m in &moved {
        doc.table_mut(t.identifier).and_then(|mut t| t.unmerge((m.row, m.column))).map_err(broken)?;
    }
    // Итоги это просто последние строки. Пока сдвиг идёт выше них, их число не меняется.
    let footers = t.footer_rows as usize;
    let above = rows && footers > 0 && op.at + if op.insert { 0 } else { op.count } <= size - footers;
    if above {
        set_footers(doc, t, 0)?;
    }
    for _ in 0..op.count {
        let mut table = doc.table_mut(t.identifier).map_err(broken)?;
        let done = match (op.axis, op.insert) {
            (Axis::Rows, true) => table.insert_row(op.at),
            (Axis::Rows, false) => table.delete_row(op.at),
            (Axis::Cols, true) => table.insert_column(op.at),
            (Axis::Cols, false) => table.delete_column(op.at),
        };
        // Крейт отказывается, когда здесь фильтр или на эти места смотрят формулы других таблиц.
        done.map_err(|_| match op.axis {
            Axis::Rows => tr!("These rows can only be inserted or deleted in Numbers: a filter, highlighting or formulas of other tables depend on them.").to_owned(),
            Axis::Cols => tr!("These columns can only be inserted or deleted in Numbers: a filter, highlighting or formulas of other tables depend on them.").to_owned(),
        })?;
    }
    if above {
        set_footers(doc, t, footers)?;
    }
    for m in moved {
        let old = Range::new(Pos::new(m.row, m.column), Pos::new(m.row + m.rows - 1, m.column + m.columns - 1));
        if let Some(r) = op.range(old, Pos::new(usize::MAX, usize::MAX)).filter(|r| !r.is_single()) {
            doc.table_mut(t.identifier).and_then(|mut t| t.merge(area_of(r))).map_err(broken)?;
        }
    }
    if !op.insert {
        release_styles(doc, table)?;
    }
    Ok(op.count > 0)
}

/// Формулы таблицы, которые после сдвига смотрели бы не туда, и те, что удаляются вместе со строкой.
fn loose(t: &TableInfo, was: &Page, op: Op) -> Vec<Pos> {
    let name = was.name.to_lowercase();
    let most = Pos::new(ROWS - 1, COLS - 1);
    let stays = |p: Pos| {
        let Some(to) = op.pos(p) else { return false };
        let src = was.input(p);
        // Относительные ссылки едут вместе с ячейкой сами.
        !src.starts_with('=') || shift(src, to.row as isize - p.row as isize, to.col as isize - p.col as isize) == reline(src, &name, true, op, most)
    };
    t.formula_cells().into_iter().map(|(r, c, _)| Pos::new(r, c)).filter(|p| !stays(*p)).collect()
}

fn set_footers(doc: &mut Document, t: &TableInfo, count: usize) -> Result<(), String> {
    let mut model = doc.archive(t.model).map_err(broken)?;
    model.set(11, Pb::Varint(count as u64));
    doc.set_archive_for(t.model, &model).map_err(broken)
}

/// Крейт, удаляя строку, забывает отпустить оформление её пустых ячеек, и счёт в списке стилей врёт.
fn release_styles(doc: &mut Document, table: u64) -> Result<(), String> {
    let Some(t) = doc.tables().into_iter().find(|t| t.identifier.get() == table) else { return Err(broken("table")) };
    let mut used: HashMap<u64, u64> = HashMap::new();
    for id in t.cells().iter().flat_map(|c| [c.record.cell_style_id, c.record.text_style_id]).flatten() {
        *used.entry(u64::from(id)).or_default() += 1;
    }
    let store = doc.archive(t.model).map_err(broken)?.bytes(4).and_then(decode_nested).ok_or_else(|| broken("store"))?;
    let Some(list) = store.bytes(5).and_then(reference) else { return Ok(()) };
    let mut archive = doc.archive(list).map_err(broken)?;
    archive.fields.retain_mut(|f| {
        let Some(mut entry) = (f.number == 3).then(|| nested(&f.value)).flatten() else { return true };
        let count = entry.varint(1).and_then(|id| used.get(&id)).copied().unwrap_or(0);
        entry.set(2, Pb::Varint(count));
        f.value = Pb::Bytes(entry.encode());
        count > 0
    });
    doc.set_archive_for(list, &archive).map_err(broken)
}

/// Таблица Numbers кончается там, где кончаются её строки. Чтобы писать дальше, их добавляют.
fn grow(doc: &mut Document, t: &TableInfo, rows: usize, cols: usize) -> Result<bool, String> {
    let end = Pos::new(t.rows - 1, t.columns - 1);
    let far = || tr!("The Numbers table ends at {}. Add rows or columns in Numbers first.", end);
    if rows > t.rows + GROWTH || cols > t.columns + GROWTH {
        return Err(far());
    }
    let id = t.identifier;
    for r in t.rows..rows {
        doc.table_mut(id).and_then(|mut t| t.insert_row(r)).map_err(|_| far())?;
    }
    for c in t.columns..cols {
        doc.table_mut(id).and_then(|mut t| t.insert_column(c)).map_err(|_| far())?;
    }
    Ok(rows > t.rows || cols > t.columns)
}

fn problems(doc: &Document) -> BTreeSet<String> {
    doc.problems().into_iter().chain(doc.tables().iter().flat_map(TableInfo::audit)).collect()
}

/// Document::save у iwork 0.4.0 принимает только путь. Собираем тот же
/// пакет в памяти: промежуточные данные защищённой книги нельзя писать на диск.
fn saved(doc: &mut Document) -> Result<Vec<u8>, String> {
    use iwork::iwa;
    use std::io::{Cursor, Write};
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

    // Как при обычном сохранении, обновляем ссылки в заголовках объектов.
    // Потоки, где ничего не изменилось, сохраняем с исходными границами Snappy.
    doc.declare_object_references();
    let mut package = doc.package().clone();
    let mut objects = doc.objects().peekable();
    for name in doc.stream_names() {
        let mut stream = Vec::new();
        while let Some((_, obj)) = objects.next_if(|(path, _)| *path == name) {
            stream.push(obj.clone());
        }
        let framed = iwa::serialize_stream(&stream);
        if !package.get(name).and_then(|src| iwa::decompress(src).ok()).is_some_and(|old| old == framed) {
            package.set(name, iwa::compress(&framed));
        }
    }
    if objects.next().is_some() { return Err(unsafe_edit()); }
    let mut out = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored).last_modified_time(zip::DateTime::default());
    for name in package.names() {
        out.start_file(name, options).map_err(broken)?;
        out.write_all(package.get(name).ok_or_else(unsafe_edit)?).map_err(broken)?;
    }
    Ok(out.finish().map_err(broken)?.into_inner())
}

/// Правит одну таблицу.
struct Editor<'a> {
    doc: &'a mut Document,
    table: u64,
    now: &'a Page,
    was: &'a Page,
    names: &'a Names,
}

impl Editor<'_> {
    // До первой правки этой таблицы годится уже прочитанная версия. Повторный
    // вызов Document::tables для каждой вкладки заново разбирал всю книгу.
    fn run(&mut self, info: &TableInfo) -> Result<(), String> {
        let (now, was, names) = (self.now, self.was, self.names);
        let all = positions(now, was);
        let moved: Vec<Pos> =
            all.iter().copied().filter(|p| !same_content(&content_of(now, names, *p), &content_of(was, names, *p))).collect();
        let mut restyled = Vec::new();
        let mut flow = BTreeSet::new();
        for p in all {
            let (a, mut b) = (was.style(p), now.style(p));
            if b.borders != a.borders {
                return Err(tr!("{}: cell borders can only be changed in Numbers.", p));
            }
            if b.alert != a.alert {
                return Err(tr!("{}: conditional highlighting can only be changed in Numbers.", p));
            }
            // На месте обычного выравнивания Леко уже записал середину. Не заводим новый
            // вариант стиля на каждом следующем автосохранении.
            if b.valign.is_none() && a.valign == Some(VAlign::Middle) {
                b.valign = a.valign;
            }
            if a.wrap != b.wrap || a.valign != b.valign {
                flow.insert(p);
            }
            if (Style { wrap: b.wrap, valign: b.valign, ..a }) != b {
                restyled.push(p);
            }
        }
        let (from, to) = (&was.layout, &now.layout);
        if from.frozen != to.frozen {
            self.freeze(info, to.frozen)?;
        }
        // Крейт не пишет под объединением. Снимаем старые до правок, ставим новые после
        // очистки значений и формул. Нетронутые объединения крейту не отдаём.
        let mut merge: Vec<_> = to.merges.iter().copied().filter(|r| !from.merges.contains(r)).collect();
        for &r in &from.merges {
            if to.merges.contains(&r) {
                if !restyled.iter().chain(&flow).any(|p| *p != r.lo && r.contains(*p)) {
                    continue;
                }
                merge.push(r);
            }
            self.doc.table_mut(self.table).and_then(|mut t| t.unmerge((r.lo.row, r.lo.col))).map_err(Self::refused(r.lo))?;
        }
        let recounted: Vec<Pos> = info
            .formula_cells()
            .into_iter()
            .map(|(r, c, _)| Pos::new(r, c))
            .filter(|p| p.row < ROWS && p.col < COLS && !moved.contains(p))
            .filter(|p| matches!(now.entry(*p), Entry::Formula(_)) && !near(&now.value(*p), &was.value(*p)))
            .collect();
        for &p in &moved {
            self.content(p)?;
        }
        for &p in &recounted {
            self.recount(p)?;
        }
        for p in restyled {
            self.style(p)?;
        }
        if !flow.is_empty() {
            self.flows(&self.info()?, flow)?;
        }
        for r in merge {
            if r.cells().skip(1).any(|p| !now.input(p).is_empty()) {
                return Err(tr!("{}: this cell is part of a merged area.", r.lo));
            }
            self.doc.table_mut(self.table).and_then(|mut t| t.merge(area_of(r))).map_err(Self::refused(r.lo))?;
        }
        for c in (0..COLS.min(info.columns)).filter(|c| (now.widths[*c] - was.widths[*c]).abs() >= 0.5) {
            self.doc.table_mut(self.table).and_then(|mut t| t.column_width(c, Some(now.widths[c]))).map_err(broken)?;
        }
        for r in (0..ROWS.min(info.rows)).filter(|r| from.heights.get(r) != to.heights.get(r)) {
            self.doc.table_mut(self.table).and_then(|mut t| t.row_height(r, to.heights.get(&r).copied())).map_err(broken)?;
        }
        Ok(())
    }

    /// В Numbers закрепляется шапка целиком. Размер шапки менять нельзя: от него зависят формулы.
    fn freeze(&mut self, info: &TableInfo, (rows, cols): (usize, usize)) -> Result<(), String> {
        if (rows != 0 && rows != info.header_rows as usize) || (cols != 0 && cols != info.header_columns as usize) {
            return Err(tr!("Only header rows and columns can be frozen in a Numbers file.").into());
        }
        if self.doc.patched_objects().iter().any(|(id, _)| *id == info.model) {
            return Err(unsafe_edit());
        }
        let mut model = self.doc.archive(info.model).map_err(broken)?;
        if rows != self.was.layout.frozen.0 {
            model.set_in_order(12, Pb::Varint(u64::from(rows > 0)));
        }
        if cols != self.was.layout.frozen.1 {
            model.set_in_order(13, Pb::Varint(u64::from(cols > 0)));
        }
        self.doc.set_archive_for(info.model, &model).map_err(broken)
    }

    fn info(&self) -> Result<TableInfo, String> {
        self.doc.tables().into_iter().find(|t| t.identifier.get() == self.table).ok_or_else(|| broken("table"))
    }

    fn refused(p: Pos) -> impl Fn(iwork::Error) -> String {
        move |e| match e.refusal() {
            Some(Refusal::Merged) => tr!("{}: this cell is part of a merged area.", p),
            Some(Refusal::HoldsRichText) => tr!("{}: this text has its own formatting inside, so it can only be changed in Numbers.", p),
            Some(Refusal::FormulaReference | Refusal::NotACell) => {
                tr!("{}: a formula that uses other tables can only be changed in Numbers.", p)
            }
            _ => tr!("{}: this cell can only be changed in Numbers. {}", p, e),
        }
    }

    fn content(&mut self, p: Pos) -> Result<(), String> {
        let at = (p.row, p.col);
        let info = self.info()?;
        if let Some(m) = info.merge_covering(p.row, p.col).filter(|m| (m.row, m.column) != at) {
            return Err(tr!("{}: this cell is part of a merged area.", Pos::new(m.row, m.column)));
        }
        if info.pivot.is_some() {
            return Err(format!("{p}: {}", tr!("This cell belongs to a pivot table.")));
        }
        let formula = info.formula(p.row, p.col).is_some();
        if formula {
            self.unhook(p)?;
        }
        let value = self.now.value(p);
        match self.now.entry(p) {
            Entry::Empty => {
                if info.cell(p.row, p.col).is_some() {
                    self.doc.table_mut(self.table).and_then(|mut t| t.set(at, CellValue::Empty)).map_err(Self::refused(p))?;
                }
            }
            Entry::Const(v) => self.write(p, &v)?,
            Entry::Formula(src) => {
                let Some(text) = foreign_formula(src.trim_start_matches('='), self.names) else {
                    return self.write(p, &Value::Text(src));
                };
                if whole(&text) {
                    return Err(tr!("{}: a formula that uses whole rows or columns can only be changed in Numbers.", p));
                }
                // Сначала значение: вместе с ним ячейка получает и формат.
                self.write(p, &result_of(p, &value)?)?;
                let shown = self.info()?.value(p.row, p.col);
                self.doc.table_mut(self.table).and_then(|mut t| t.formula(at, &format!("={text}"), shown)).map_err(Self::refused(p))?;
            }
        }
        Ok(())
    }

    /// Новое значение формулы, которую не меняли.
    fn recount(&mut self, p: Pos) -> Result<(), String> {
        let value = result_of(p, &self.now.value(p))?;
        self.hidden(p, |e| e.write(p, &value))
    }

    /// Выполняет `f`, пока ячейка выглядит обычной, без формулы.
    fn hidden(&mut self, p: Pos, f: impl FnOnce(&mut Self) -> Result<(), String>) -> Result<(), String> {
        let mut key = None;
        self.record(p, |r| key = r.formula_id.take())?;
        let done = f(self);
        self.record(p, |r| r.formula_id = key)?;
        done
    }

    /// Записывает значение в формате, который выбран у ячейки здесь.
    fn write(&mut self, p: Pos, value: &Value) -> Result<(), String> {
        let at = (p.row, p.col);
        let format = look(self.now, p).format;
        let refused = Self::refused(p);
        let there = match (value, format) {
            (Value::Num(n), Format::Currency(c)) => {
                let mut t = self.doc.table_mut(self.table).map_err(&refused)?;
                return t.currency_with(at, Decimal::from_f64(*n), &code(c), Some(2)).map(|_| ()).map_err(&refused);
            }
            (Value::Num(n), Format::Time) => CellValue::Date(n * DAY),
            (Value::Num(n), Format::Date | Format::DateTime) => CellValue::Date((n - SINCE_2001) * DAY),
            (Value::Num(n), _) => CellValue::Number(Decimal::from_f64(*n)),
            (Value::Text(s), _) => CellValue::Text(s.clone()),
            (Value::Bool(b), _) => CellValue::Bool(*b),
            (Value::Empty, _) => CellValue::Number(Decimal::from_f64(0.0)),
            (Value::Err(_), _) => return Err(failed(p)),
        };
        let table = self.table;
        let set = |doc: &mut Document, v: CellValue| doc.table_mut(table).and_then(|mut t| t.set(at, v)).map(|_| ());
        if let Err(e) = set(self.doc, there.clone()) {
            if e.refusal() != Some(Refusal::NoDonorFormat) {
                return Err(refused(e));
            }
            // В таблице нет ни одной ячейки такого вида, и формат перенять не у кого: заводим его сами.
            self.seed(p, &there)?;
            set(self.doc, there).map_err(&refused)?;
        }
        // Формат, который уже такой же, остаётся со всеми своими подробностями.
        let info = self.info()?;
        let have = info.cell(p.row, p.col).map(|c| kind_of(&info, c).format());
        let want = match (value, format) {
            (Value::Num(_), Format::Number) => There::Number { decimals: Some(2) },
            (Value::Num(_), Format::Percent(d)) => There::Percent { decimals: Some(d) },
            (Value::Num(_), Format::Time) => There::DateTime { pattern: "HH:mm:ss".into() },
            (Value::Num(_), Format::DateTime) => There::DateTime { pattern: "dd.MM.y HH:mm:ss".into() },
            (Value::Num(_), Format::Date) => There::DateTime { pattern: "dd.MM.y".into() },
            (Value::Num(_), Format::General) => There::Automatic,
            _ => return Ok(()),
        };
        if have == Some(format) {
            return Ok(());
        }
        self.doc.table_mut(self.table).and_then(|mut t| t.format(at, &want)).map(|_| ()).map_err(refused)
    }

    /// В новом столбце бывают тысячи ячеек с одной правкой. Крейт заводит один вариант
    /// стиля на весь прямоугольник, если у ячеек одна и та же основа.
    fn flows(&mut self, info: &TableInfo, mut pending: BTreeSet<Pos>) -> Result<(), String> {
        let used: BTreeSet<_> = self.doc.cell_styles().into_iter().filter_map(|s| match s.fill {
            Some(Fill::Color(c)) => Some(over(c, WHITE)),
            _ => None,
        }).collect();
        let marker = (0..=0xFFFFFF).find(|n| !used.contains(n)).ok_or_else(unsafe_edit)?;
        while let Some(p) = pending.pop_first() {
            let key = |q: Pos| {
                let (a, b) = (self.was.style(q), self.now.style(q));
                let own = info.cell(q.row, q.col).and_then(|c| c.record.cell_style_id);
                (area(info, q.row, q.col), own, a.wrap, a.valign, b.wrap, b.valign)
            };
            let start = key(p);
            let same = |q| pending.contains(&q) && key(q) == start;
            let mut end = p;
            while same(Pos::new(p.row, end.col + 1)) {
                end.col += 1;
            }
            while (p.col..=end.col).all(|c| same(Pos::new(end.row + 1, c))) {
                end.row += 1;
            }
            let r = Range::new(p, end);
            for q in r.cells().skip(1) {
                pending.remove(&q);
            }
            self.flow(info, r, color(marker))?;
        }
        Ok(())
    }

    /// У крейта нет отдельной правки переноса и выравнивания по высоте. Через заливку
    /// отсутствующим в файле цветом он создаёт новый вариант со всеми ссылками и счётчиками.
    /// Убеждаемся, что стиль новый и только наш, возвращаем заливку и меняем нужные поля.
    fn flow(&mut self, info: &TableInfo, r: Range, marker: Color) -> Result<(), String> {
        let p = r.lo;
        let (from, to) = (self.was.style(p), self.now.style(p));
        let own = |t: &TableInfo, p: Pos| {
            let key = t.cell(p.row, p.col)?.record.cell_style_id?;
            t.side_tables().styles.entries.get(&key)?.reference
        };
        // Крейт разворачивает вариант стиля до родителя даже у ячейки без собственной
        // записи. Её заливку (включая явное «без заливки») берём из варианта области.
        let base = own(info, p).or_else(|| area_style(self.doc, info, p.row, p.col, 0));
        let old = base.map(|id| self.doc.archive(id)).transpose().map_err(broken)?;
        let fill = old.filter(|s| get_path(s, IS_VARIATION) == Some(Pb::Varint(1))).and_then(|s| get_path(&s, &[11, 1]));
        let next = self.doc.next_object_identifier();
        self.doc.table_mut(self.table).and_then(|mut t| t.fill(area_of(r), marker)).map_err(Self::refused(p))?;
        let after = self.info()?;
        let id = own(&after, p).filter(|id| *id >= next).ok_or_else(unsafe_edit)?;
        if r.cells().any(|q| own(&after, q) != Some(id)) {
            return Err(unsafe_edit());
        }
        let mut style = self.doc.archive(id).map_err(broken)?;
        set_path(&mut style, &[11, 1], fill).map_err(broken)?;
        if from.wrap != to.wrap {
            set_path(&mut style, &[11, 3], Some(Pb::Varint(u64::from(to.wrap)))).map_err(broken)?;
        }
        if from.valign != to.valign {
            let value = match to.valign.unwrap_or(VAlign::Middle) {
                VAlign::Top => 0,
                VAlign::Middle => 1,
                VAlign::Bottom => 2,
            };
            set_path(&mut style, &[11, 8], Some(Pb::Varint(value))).map_err(broken)?;
        }
        refresh_override_count(&mut style, &[], &[11]);
        self.doc.set_archive_for(id, &style).map_err(broken)
    }

    fn style(&mut self, p: Pos) -> Result<(), String> {
        let (from, to) = (look(self.was, p), look(self.now, p));
        let at = (p.row, p.col);
        let refused = Self::refused(p);
        let formula = matches!(self.now.entry(p), Entry::Formula(_)) || self.info()?.formula(p.row, p.col).is_some();
        if from.format != to.format {
            let value = self.now.value(p);
            match value {
                Value::Num(_) if formula => self.hidden(p, |e| e.write(p, &value))?,
                Value::Num(_) => self.write(p, &value)?,
                // У пустой ячейки и у текста числового формата в Numbers не бывает.
                _ => {}
            }
        }
        let mut t = self.doc.table_mut(self.table).map_err(&refused)?;
        if (from.fill, from.fill_alpha) != (to.fill, to.fill_alpha) {
            // На цветном листе снятие заливки должно снова показать фон листа.
            let fill = match to.fill {
                None if self.was.paper.is_some() || self.was.numbers_background.is_some_and(|bg| bg != WHITE) => Fill::None,
                other => Fill::Color(color(other.unwrap_or(WHITE)).with_alpha(f32::from(to.fill_alpha.unwrap_or(255)) / 255.0)),
            };
            t.fill(at, fill).map_err(&refused)?;
        }
        let mut text = TextLook::new();
        text.bold = (from.bold != to.bold).then_some(to.bold);
        text.italic = (from.italic != to.italic).then_some(to.italic);
        text.colour = (from.color != to.color).then(|| color(to.color.unwrap_or(BLACK)));
        if text != TextLook::new() {
            t.look(at, &text).map_err(&refused)?;
        }
        if from.align != to.align {
            let align = match to.align {
                None => Align::Automatic,
                Some(HAlign::Left) => Align::Left,
                Some(HAlign::Center) => Align::Centre,
                Some(HAlign::Right) => Align::Right,
            };
            t.align(at, align).map_err(&refused)?;
        }
        Ok(())
    }

    // --- Устройство файла ---------------------------------------------------------------------------

    /// Хранилище таблицы: списки, на которые ссылаются ячейки, и сами ячейки плитками.
    fn store(&self) -> Result<Message, String> {
        let model = self.doc.archive(self.info()?.model).map_err(broken)?;
        model.bytes(4).and_then(decode_nested).ok_or_else(|| broken("store"))
    }

    fn list(&self, field: u32) -> Result<u64, String> {
        self.store()?.bytes(field).and_then(reference).ok_or_else(|| broken("list"))
    }

    /// Правит запись существующей ячейки как она есть, без проверок крейта.
    fn record(&mut self, p: Pos, f: impl FnOnce(&mut CellRecord)) -> Result<(), String> {
        let tiles = self.store()?.bytes(3).and_then(decode_nested).ok_or_else(|| broken("tiles"))?;
        let size = tiles.varint(2).filter(|n| *n > 0).unwrap_or(256) as usize;
        let tile = tiles.all(1).filter_map(nested).find(|e| e.varint(1) == Some((p.row / size) as u64));
        let tile = tile.and_then(|e| e.bytes(2).and_then(reference)).ok_or_else(|| broken("tile"))?;
        let mut archive = self.doc.archive(tile).map_err(broken)?;
        let wide = archive.varint(8).unwrap_or(0) != 0;
        for field in archive.fields.iter_mut().filter(|f| f.number == 5) {
            let Some(mut row) = nested(&field.value).filter(|r| r.varint(1) == Some((p.row % size) as u64)) else { continue };
            let wide = wide || row.varint(8).unwrap_or(0) != 0;
            let (Some(buffer), Some(offsets)) = (row.bytes(6), row.bytes(7)) else { break };
            let mut records: Vec<Option<Vec<u8>>> = vec![None; offsets.len() / 2];
            for (at, bytes) in row_cells(buffer, offsets, wide).into_iter().flatten() {
                records[at] = Some(bytes.to_vec());
            }
            let Some(bytes) = records.get_mut(p.col).and_then(Option::as_mut) else { break };
            let mut record = decode_cell(bytes).map_err(broken)?;
            f(&mut record);
            *bytes = record.encode().map_err(broken)?;
            let (buffer, offsets) = encode_row(&records, wide).map_err(broken)?;
            row.set(6, Pb::Bytes(buffer));
            row.set(7, Pb::Bytes(offsets));
            field.value = Pb::Bytes(row.encode());
            return self.doc.set_archive_for(tile, &archive).map_err(broken);
        }
        Err(broken("cell"))
    }

    /// Заводит в таблице формат, которого в ней ещё не было, и отдаёт его ячейке `p`.
    fn seed(&mut self, p: Pos, value: &CellValue) -> Result<(), String> {
        let (slot, format) = match value {
            CellValue::Date(_) => (FormatSlot::Date, There::DateTime { pattern: "dd.MM.y".into() }),
            CellValue::Text(_) => (FormatSlot::Text, There::Automatic),
            CellValue::Bool(_) => (FormatSlot::Boolean, There::Automatic),
            _ => (FormatSlot::Number, There::Automatic),
        };
        if self.info()?.cell(p.row, p.col).is_none() {
            // Записи у пустой ячейки ещё нет. Её создаёт любая правка оформления.
            let mut t = self.doc.table_mut(self.table).map_err(Self::refused(p))?;
            t.align((p.row, p.col), Align::Automatic).map_err(Self::refused(p))?;
        }
        let list = self.list(22)?;
        let mut archive = self.doc.archive(list).map_err(broken)?;
        let last = archive.all(3).filter_map(nested).filter_map(|e| e.varint(1)).max().unwrap_or(0);
        let key = archive.varint(2).unwrap_or(0).max(last + 1);
        let mut entry = Message::default();
        entry.set_in_order(1, Pb::Varint(key));
        entry.set_in_order(2, Pb::Varint(1));
        entry.set_in_order(6, Pb::Bytes(format.archive().map_err(broken)?.encode()));
        archive.set_in_order(2, Pb::Varint(key + 1));
        archive.append_in_order(3, Pb::Bytes(entry.encode()));
        self.doc.set_archive_for(list, &archive).map_err(broken)?;
        self.record(p, |r| r.set_format_id_in(slot, u32::try_from(key).ok()))
    }

    /// Вынимает формулу: из ячейки, из списка формул и из графа, по которому Numbers пересчитывает.
    fn unhook(&mut self, p: Pos) -> Result<(), String> {
        let mut key = None;
        self.record(p, |r| {
            key = r.formula_id.take();
            r.formula_error_id = None;
        })?;
        let Some(key) = key else { return Ok(()) };
        let list = self.list(6)?;
        let mut archive = self.doc.archive(list).map_err(broken)?;
        let of = |f: &iwork::pb::Field| (f.number == 3).then(|| nested(&f.value)).flatten().filter(|e| e.varint(1) == Some(u64::from(key)));
        if let Some(at) = archive.fields.iter().position(|f| of(f).is_some())
            && let Some(mut entry) = of(&archive.fields[at])
        {
            match entry.varint(2).unwrap_or(1) {
                0 | 1 => drop(archive.fields.remove(at)),
                n => {
                    entry.set(2, Pb::Varint(n - 1));
                    archive.fields[at].value = Pb::Bytes(entry.encode());
                }
            }
            self.doc.set_archive_for(list, &archive).map_err(broken)?;
        }

        let uid = self.info()?.base_uid;
        let ours = |m: &Message| {
            m.bytes(1).and_then(decode_nested).is_some_and(|u| u.varint(1) == Some(uid.lower) && u.varint(2) == Some(uid.upper))
        };
        let of_type = |doc: &Document, kind: u32| -> Vec<u64> {
            doc.objects().filter(|(_, o)| o.message_type() == kind).map(|(_, o)| o.identifier).collect()
        };
        let mut found = false;
        for id in of_type(self.doc, TYPE_OWNER_DEPENDENCIES) {
            let mut owner = self.doc.archive(id).map_err(broken)?;
            if !ours(&owner) {
                continue;
            }
            if let Some(mut cells) = owner.bytes(4).and_then(decode_nested)
                && forget(&mut cells, p)
            {
                found = true;
                owner.set(4, Pb::Bytes(cells.encode()));
                self.doc.set_archive_for(id, &owner).map_err(broken)?;
            }
            let owner_id = owner.varint(2);
            for tile in of_type(self.doc, TYPE_CELL_RECORD_TILE) {
                let mut cells = self.doc.archive(tile).map_err(broken)?;
                if cells.varint(1) == owner_id && forget(&mut cells, p) {
                    found = true;
                    self.doc.set_archive_for(tile, &cells).map_err(broken)?;
                }
            }
        }
        if let Some(engine) = of_type(self.doc, TYPE_ENGINE).first().copied().filter(|_| found) {
            let mut archive = self.doc.archive(engine).map_err(broken)?;
            if let Some(mut tracker) = archive.bytes(2).and_then(decode_nested) {
                let count = tracker.varint(5).unwrap_or(0).saturating_sub(1);
                tracker.set_in_order(5, Pb::Varint(count));
                archive.set(2, Pb::Bytes(tracker.encode()));
                self.doc.set_archive_for(engine, &archive).map_err(broken)?;
            }
        }
        Ok(())
    }
}

fn nested(v: &Pb) -> Option<Message> {
    if let Pb::Bytes(b) = v { decode_nested(b) } else { None }
}

/// Убирает из списка зависимостей запись о ячейке `p`.
fn forget(cells: &mut Message, p: Pos) -> bool {
    let before = cells.fields.len();
    cells.fields.retain(|f| {
        let here = |m: Message| m.varint(1).unwrap_or(0) == p.col as u64 && m.varint(2).unwrap_or(0) == p.row as u64;
        f.number != 4 || !nested(&f.value).is_some_and(here)
    });
    cells.fields.len() < before
}

/// Есть ли в формуле столбец или строка целиком: так записывает их [`Opened::reference`].
fn whole(src: &str) -> bool {
    let (row, col) = (format!("${ROWS}"), format!(":${}", column_letters(COLS as i64 - 1)));
    src.match_indices(&row).any(|(i, _)| !src[i + row.len()..].starts_with(|c: char| c.is_ascii_digit())) || src.contains(&col)
}

fn failed(p: Pos) -> String {
    tr!("{}: a formula that gives an error can’t be saved to a Numbers file.", p)
}

fn result_of(p: Pos, value: &Value) -> Result<Value, String> {
    if matches!(value, Value::Err(_)) { Err(failed(p)) } else { Ok(value.clone()) }
}

fn color(c: u32) -> Color {
    Color::rgb8((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

/// Код валюты, по которому её узнаёт Numbers.
fn code(c: Currency) -> String {
    if c == Currency::Krone { "SEK".into() } else { c.id().to_uppercase() }
}

#[cfg(test)]
#[path = "numbers_tests.rs"]
mod tests;
