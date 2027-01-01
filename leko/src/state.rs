//! Состояние редактора таблиц и все действия пользователя. Отрисовка живёт в `view.rs`.
//!
//! Редактор не знает, в каком окне он стоит: окно реализует [`Host`] и отдаёт ему состояние и
//! открытую таблицу.

use std::cell::Cell;
use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use rune::{Drag, Key, KeyEvent, Phase, ScrollPos, TextEdit, Tx};
use shelf::commands::{self, Lit};
use shelf::find::{Finder, Found, Memo, Query};
use shelf::{Notice, Shell, tr};

use crate::chart_view::Graphs;
use crate::format;
use crate::formula::{COLS, Pos, ROWS, Range};
use crate::lines::{Axis, Lines, Op, reline};
use crate::sheet::{HAlign, Page, PageId, Sheet, Style};

pub const GUTTER: f32 = 44.0;
pub const HEADER: f32 = 24.0;
use crate::layout::Geo;
pub use crate::layout::ROW;
pub const MIN_COL: f32 = 28.0;

pub const GRID: &str = "grid";
pub const CELL_FIELD: &str = "cell-field";
pub const BAR_FIELD: &str = "bar-field";
pub const NAME_FIELD: &str = "sheet-name";

/// Насколько полно эта версия читает файлы. Растёт, когда Леко начинает понимать в них то, что раньше
/// пропускал: документ прежней версии перечитывается, а его правки не стирают в файле незнакомое.
/// 1: столбцы за Z.
/// 2: высота, объединения, закрепление и оформление границ.
/// 3: формулы, порядковые номера дат Excel и время.
/// 4: собственная палитра XLSX.
pub const GRADE: u32 = 4;

/// Содержимое документа: книга со всеми листами.
pub struct Book {
    pub sheet: Sheet,
    /// Прочитаны все листы файла. Прежние версии открывали каждый лист отдельным документом.
    pub whole: bool,
    /// Высота листа, на которой книга прочитана. У старых документов она меньше [`ROWS`]:
    /// о строках ниже такая книга ничего не знает, и в файле они не удалены.
    pub rows: usize,
    /// Каким чтением собрана книга, см. [`GRADE`].
    pub grade: u32,
    /// Читала ли эта версия диаграммы: их отсутствие иначе нельзя считать удалением.
    pub charted: bool,
    /// Книга прочитана версией, которая знает не только доллары. У старых документов суммы в других
    /// валютах записаны обычными числами, а в файле знак есть.
    pub currencies: bool,
    /// Книгу только что прочитали из файла, где числовой формат бывает лишь у чисел. Нужно для сверки.
    pub loose: bool,
    /// Своя у каждой прочитанной книги: по ней видно, что под редактором уже другая.
    pub mark: u64,
    /// Цвета рядов из темы файла: новые диаграммы берут их же.
    pub accents: [u32; 6],
    /// Что изменил помощник.
    pub lit: Lit<(PageId, Pos)>,
}

impl Default for Book {
    fn default() -> Self {
        Self::new(Sheet::default())
    }
}

impl Book {
    pub fn new(sheet: Sheet) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mark = NEXT.fetch_add(1, Ordering::Relaxed);
        Self { mark, sheet, whole: true, rows: ROWS, grade: GRADE, charted: true, currencies: true, loose: false, accents: crate::charts::spec::ACCENTS, lit: Lit::default() }
    }

    /// Ширина столбцов открытого листа.
    pub fn widths(&self) -> &[f32; COLS] {
        self.sheet.widths()
    }

    pub fn widths_mut(&mut self) -> &mut [f32; COLS] {
        self.sheet.widths_mut()
    }

    /// Левый край столбца в координатах области ячеек, без полосы с номерами строк.
    pub fn col_x(&self, col: usize) -> f32 {
        self.widths()[..col].iter().sum()
    }

    pub fn col_at(&self, x: f32) -> usize {
        let mut right = 0.0;
        self.widths()
            .iter()
            .position(|w| {
                right += w;
                x < right
            })
            .unwrap_or(COLS - 1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Cell,
    Bar,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Editing {
    pub pos: Pos,
    /// Лист ячейки. Пока формулу набирают, на экране может быть и другой: на нём выбирают ссылку.
    pub page: PageId,
    pub place: Place,
    /// Правка началась с набора текста: стрелки завершают её, а не двигают курсор.
    pub quick: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    Format,
    Color,
    Fill,
    Lines,
    Cells,
    Data,
    Chart,
    Numbers,
    More,
}

struct Copied {
    from: Range,
    /// Показанный текст: так узнаём, что в системном буфере всё ещё наша копия.
    text: String,
    cells: Vec<Vec<(String, Style)>>,
    /// Видимые строки исходника нужны для сдвига относительных ссылок после фильтрации.
    rows: Vec<usize>,
    merges: Vec<Range>,
    /// Вырезанные формулы переезжают как есть, скопированные сдвигают ссылки.
    cut: bool,
    /// Имя листа, с которого скопировали.
    page: (PageId, String),
    /// Строки и столбцы в тот момент: после вставки новых формулы копии сдвигаются вслед за листом.
    shape: Shape,
}

/// Какими были строки и столбцы на листах книги.
#[derive(Clone, Default)]
struct Shape {
    book: u64,
    pages: Vec<(PageId, [Lines; 2])>,
}

impl Shape {
    fn of(book: &Book) -> Self {
        Self { book: book.mark, pages: book.sheet.pages().iter().map(|p| (p.id, p.lines().0.clone())).collect() }
    }

    /// Что с тех пор вставили и удалили. У другой книги сравнивать нечего.
    fn ops(&self, book: &Book) -> Vec<(PageId, String, Op)> {
        let mut out = Vec::new();
        for p in book.sheet.pages().iter().filter(|_| self.book == book.mark) {
            let Some((_, [rows, cols])) = self.pages.iter().find(|(id, _)| *id == p.id) else { continue };
            let [now_rows, now_cols] = p.lines().0;
            let ops = rows.ops(now_rows, Axis::Rows).into_iter().chain(cols.ops(now_cols, Axis::Cols));
            out.extend(ops.map(|op| (p.id, p.name.to_lowercase(), op)));
        }
        out
    }
}

/// Новое место ячейки. Удалённую заменяет та, что встала на её место.
fn follow(op: Op, p: Pos) -> Pos {
    let p = op.pos(p).unwrap_or_else(|| op.axis.with(p, op.at));
    Pos::new(p.row.min(ROWS - 1), p.col.min(COLS - 1))
}

/// Где стоит курсор и что сейчас правят. Сама таблица лежит у окна.
pub struct Editor {
    /// Активная ячейка: с неё началось выделение.
    pub anchor: Pos,
    /// Противоположный угол выделения.
    pub head: Pos,
    pub editing: Option<Editing>,
    /// Текст строки формул. Вне правки совпадает с содержимым активной ячейки.
    pub field: TextEdit,
    pub(crate) hint: (String, usize),
    pub menu: Option<Menu>,
    /// Область, на которую сейчас тянут маркер заполнения.
    pub filling: Option<Range>,
    /// Положение прокрутки: пишет сам Rune в момент кадра, читают обработчики.
    pub scroll: Rc<Cell<ScrollPos>>,
    /// Столбцы, которые сейчас нарисованы: видимые и немного по бокам.
    pub window: std::ops::Range<usize>,
    /// Выбранная диаграмма и готовые рисунки видимых.
    pub graphs: Graphs,
    /// Что скопировано изнутри приложения: по нему вставка сдвигает формулы.
    copied: Option<Copied>,
    /// Лист, к которому относятся выделение и прокрутка.
    shown: PageId,
    /// Где остановились на других листах.
    spots: HashMap<PageId, Spot>,
    /// В Numbers для каждого листа запоминаем последнюю открытую таблицу.
    pub(crate) last_table: HashMap<u64, PageId>,
    pub(crate) sheets_folded: bool,
    /// Строки и столбцы, по которым расставлены выделение и правка.
    shape: Shape,
    /// Ссылка, которую только что вписали мышью.
    pub pointed: Option<Pointed>,
    /// Лист, который сейчас переименовывают, и поле с именем.
    pub naming: Option<PageId>,
    pub name: TextEdit,
    /// Что нашлось по запросу, по порядку листов и строк.
    found: Memo<Vec<(PageId, Pos)>>,
    geo: Memo<Geo>,
    /// Пока тянут мышью, высота видна, но ещё не попала в историю отмены.
    sizing: Option<(usize, u32)>,
}

impl Default for Editor {
    fn default() -> Self {
        Self {
            anchor: Pos::default(),
            head: Pos::default(),
            editing: None,
            field: TextEdit::default(),
            hint: Default::default(),
            menu: None,
            filling: None,
            scroll: Rc::default(),
            // Пока окно не сказало свою ширину: столько хватит самому широкому.
            window: 0..40,
            graphs: Graphs::default(),
            copied: None,
            shown: 0,
            spots: HashMap::new(),
            last_table: HashMap::new(),
            sheets_folded: false,
            shape: Shape::default(),
            pointed: None,
            naming: None,
            name: TextEdit::default(),
            found: Memo::default(),
            geo: Memo::default(),
            sizing: None,
        }
    }
}

/// Ссылка, вписанная в формулу мышью.
#[derive(Clone)]
pub struct Pointed {
    /// Где она в тексте.
    span: std::ops::Range<usize>,
    /// Ячейка, с которой начали выделять.
    from: Pos,
    pub page: PageId,
    pub range: Range,
}

#[derive(Clone, Copy, Default)]
struct Spot {
    anchor: Pos,
    head: Pos,
    offset: [f32; 2],
}

// --- Поиск ----------------------------------------------------------------------------------------

/// Есть ли запрос в ячейке. Ищем то, что видно, и то, что набрано. Формулу видно только по её
/// результату, а в ней самой ищет запрос, который начинается со знака `=`.
fn holds(page: &Page, p: Pos, input: &str, q: &Query) -> bool {
    let formula = input.starts_with('=');
    if formula && q.starts_with('=') {
        return q.has(input);
    }
    !input.is_empty() && (q.has(&page.display(p)) || !formula && q.has(&format::shown(input)))
}

/// Ячейки, где встретился запрос.
pub fn places<H: Host>(s: &H) -> Rc<Vec<(PageId, Pos)>> {
    let Some(q) = s.library().find.query() else { return Rc::default() };
    let sight = s.sight();
    sight.editor.found.get((sight.book.mark, sight.sheet().revision(), q.key()), || {
        let on = |p: &'_ Page| {
            p.cells()
                .filter(|(at, input, _)| !p.layout.hidden.contains(&at.row) && !p.layout.is_covered(*at) && holds(p, *at, input, &q))
                .map(|(at, ..)| (p.id, at))
                .collect::<Vec<_>>()
        };
        sight.sheet().pages().iter().flat_map(on).collect()
    })
}

/// Порядок найденного: место листа, потом место ячейки.
fn rank(s: Sight, (page, p): (PageId, Pos)) -> (usize, Pos) {
    (s.sheet().place_of(page).unwrap_or(usize::MAX), p)
}

fn here(s: Sight, all: &[(PageId, Pos)]) -> Option<usize> {
    let now = rank(s, (s.sheet().here_id(), s.anchor));
    all.binary_search_by_key(&now, |at| rank(s, *at)).ok()
}

/// Нашёлся ли запрос в ячейке открытого листа.
pub fn is_found(s: Sight, all: &[(PageId, Pos)], p: Pos) -> bool {
    all.binary_search_by_key(&rank(s, (s.sheet().here_id(), p)), |at| rank(s, *at)).is_ok()
}

pub fn finder<H: Host>() -> Finder<H> {
    Finder {
        found: |s| {
            let all = places(s);
            Found { count: all.len(), at: here(s.sight(), &all) }
        },
        seek: |s, to, tx| {
            let all = places(s);
            let sight = s.sight();
            let now = rank(sight, (sight.sheet().here_id(), sight.anchor));
            let after = all.partition_point(|at| rank(sight, *at) < now);
            if let Some(i) = to.pick(all.len(), here(sight, &all), after) {
                s.desk().show(all[i], tx);
            }
        },
        swap: |s, all, tx| {
            s.desk().commit(tx);
            let places = places(s);
            let Some(q) = s.library().find.query() else { return 0 };
            let with = s.library().find.with.text.clone();
            let picked = if all { places.to_vec() } else { here(s.sight(), &places).map(|i| places[i]).into_iter().collect() };
            s.desk().swap(&q, &with, picked)
        },
        // Ячейка выделена всегда, и это не значит, что ищут именно её.
        seed: |_| String::new(),
        leave: |_, tx| tx.blur(),
    }
}

/// Окно, в котором открыта таблица.
pub trait Host: Shell {
    fn parts(&self) -> (&Editor, &Book);
    fn parts_mut(&mut self) -> (&mut Editor, &mut Book);

    fn sight(&self) -> Sight<'_> {
        let (editor, book) = self.parts();
        Sight { editor, book }
    }

    fn desk(&mut self) -> Desk<'_> {
        let (editor, book) = self.parts_mut();
        Desk { editor, book }
    }
}

/// Редактор вместе с открытой таблицей, только для чтения.
#[derive(Clone, Copy)]
pub struct Sight<'a> {
    pub editor: &'a Editor,
    pub book: &'a Book,
}

impl Deref for Sight<'_> {
    type Target = Editor;
    fn deref(&self) -> &Editor {
        self.editor
    }
}

impl<'a> Sight<'a> {
    pub fn selection(&self) -> Range {
        self.sheet().layout().cover(self.editor.selection())
    }

    pub fn geo(&self) -> Rc<Geo> {
        use std::hash::{Hash, Hasher};
        let mut hash = std::hash::DefaultHasher::new();
        let sheet = self.sheet();
        (self.book.mark, sheet.here_id(), sheet.revision(), self.sizing).hash(&mut hash);
        for w in self.book.widths() {
            w.to_bits().hash(&mut hash);
        }
        let mark = hash.finish();
        self.editor.geo.get(mark, || {
            let mut layout = sheet.layout().clone();
            if let Some((r, h)) = self.sizing {
                layout.resize(r, Some(h as f32));
            }
            let mut auto = std::collections::BTreeMap::new();
            for (p, _, st) in sheet.cells().filter(|(_, _, st)| st.wrap) {
                if layout.heights.contains_key(&p.row) || layout.hidden.contains(&p.row) {
                    continue;
                }
                let end = match layout.merge_at(p) {
                    Some(m) if m.lo != p || m.hi.row != p.row => continue,
                    Some(m) => m.hi.col,
                    None => p.col,
                };
                let width = self.book.widths()[p.col..=end].iter().sum::<f32>() - 16.0;
                let font = crate::view::cell_font(st.bold, st.italic);
                let (_, h) = rune::text::measure(&sheet.display(p), &[], font, Some(width.max(1.0)));
                let height = auto.entry(p.row).or_insert(ROW);
                *height = height.max((h + 8.0).ceil().min(crate::layout::MAX_ROW));
            }
            Geo::new(mark, self.book.widths(), &layout, &auto)
        })
    }

    /// Если закреплённая часть не помещается в окне, не перекрываем ею весь лист.
    pub fn pinned(&self, g: &Geo) -> (usize, usize) {
        let [w, h] = self.scroll.get().viewport;
        let (r, c) = self.sheet().layout().frozen;
        (
            if g.row_y(r) < (h - HEADER - ROW).max(ROW * 5.0) { r } else { 0 },
            if g.col_x(c) < (w - GUTTER - MIN_COL).max(300.0) { c } else { 0 },
        )
    }

    pub fn hit(&self, x: f32, y: f32) -> Pos {
        let g = self.geo();
        let (r, c) = self.pinned(&g);
        let [ox, oy] = self.scroll.get().offset;
        let unpin = |p: f32, offset: f32, size: f32| if p - offset < size { p - offset } else { p };
        let p = Pos::new(g.row_at(unpin(y, oy, g.row_y(r))), g.col_at(unpin(x, ox, g.col_x(c))));
        self.sheet().layout().home(p)
    }

    pub fn sheet(&self) -> &'a Sheet {
        &self.book.sheet
    }
}

/// Редактор вместе с открытой таблицей: через него идут все правки человека.
pub struct Desk<'a> {
    pub editor: &'a mut Editor,
    pub book: &'a mut Book,
}

impl Deref for Desk<'_> {
    type Target = Editor;
    fn deref(&self) -> &Editor {
        self.editor
    }
}

impl DerefMut for Desk<'_> {
    fn deref_mut(&mut self) -> &mut Editor {
        self.editor
    }
}

impl Editor {
    pub fn selection(&self) -> Range {
        Range::new(self.anchor, self.head)
    }
}

/// К месту ли в формуле ссылка: курсор стоит после знака действия или сразу за вписанной ссылкой.
pub fn points(e: &Editor) -> bool {
    let (a, b) = e.field.range();
    if e.editing.is_none() || !e.field.text.starts_with('=') {
        return false;
    }
    if e.pointed.as_ref().is_some_and(|p| p.span.end == b && a == b) {
        return true;
    }
    e.field.text[..a].trim_end().ends_with(['=', '+', '-', '*', '/', '^', '&', '<', '>', '(', ',', ';', ':'])
}

/// Клавиши окна, когда ни одно текстовое поле их не забрало.
pub fn key<H: Host>(s: &mut H, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.sight().menu.is_some() || tx.text_focused() || s.library().has_dialog() {
        return false;
    }
    if ev.key == Key::Command('v') {
        paste(s, tx);
        return true;
    }
    // Как в Numbers: ⌥ со стрелкой добавляет строку или столбец с этой стороны.
    let side = match ev.key {
        Key::Up => Some((Axis::Rows, false)),
        Key::Down => Some((Axis::Rows, true)),
        Key::Left => Some((Axis::Cols, false)),
        Key::Right => Some((Axis::Cols, true)),
        _ => None,
    };
    if let Some((axis, after)) = side.filter(|_| ev.mods.alt && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.shift) {
        add_lines(s, axis, after, tx);
        return true;
    }
    s.desk().key(ev, tx)
}

pub fn paste<H: Host>(_: &mut H, tx: &mut Tx) {
    tx.read_clipboard(|s: &mut H, c, tx| {
        if !s.desk().paste(c.text(), tx) {
            s.library_mut().notice = Some(Notice {
                title: tr!("Paste").into(),
                lines: vec![tr!("Unmerge the destination cells or paste into a different area.").into()],
            });
        }
    });
}

/// Добавляет строки или столбцы. Если места нет, об этом говорит окошко.
pub fn add_lines<H: Host>(s: &mut H, axis: Axis, after: bool, tx: &mut Tx) {
    if let Err(why) = s.desk().add_lines(axis, after, tx) {
        s.library_mut().notice = Some(Notice { title: tr!("Can’t add rows or columns").into(), lines: vec![why] });
    }
}

impl Desk<'_> {
    pub(crate) fn sight(&self) -> Sight<'_> {
        Sight { editor: self.editor, book: self.book }
    }

    pub fn selection(&self) -> Range {
        self.sight().selection()
    }

    pub fn sheet(&self) -> &Sheet {
        &self.book.sheet
    }

    pub fn sheet_mut(&mut self) -> &mut Sheet {
        &mut self.book.sheet
    }

    /// Показывает в строке формул содержимое активной ячейки.
    pub fn sync_field(&mut self) {
        if self.shown == 0 {
            self.shown = self.sheet().here_id();
            self.editor.shape = Shape::of(self.book);
        }
        if self.anchor == self.head {
            let mut p = self.anchor;
            if self.sheet().layout().hidden.contains(&p.row) {
                p.row = self.sight().geo().visible(p.row, true);
            }
            self.anchor = self.sheet().layout().home(p);
            self.head = self.anchor;
        }
        let text = format::shown(self.sheet().input(self.anchor));
        self.field.replace_text(text);
    }

    pub fn select(&mut self, anchor: Pos, head: Pos, tx: &mut Tx) {
        self.graphs.leave();
        self.commit(tx);
        self.anchor = anchor;
        self.head = head;
        self.sync_field();
        self.reveal(self.head, tx);
    }

    /// Прокручивает сетку ровно настолько, чтобы ячейка вышла из-под закреплённых заголовков.
    fn reveal(&self, p: Pos, tx: &mut Tx) {
        self.reveal_along(Axis::Rows, p, tx);
        self.reveal_along(Axis::Cols, p, tx);
    }

    fn reveal_along(&self, axis: Axis, p: Pos, tx: &mut Tx) {
        let ScrollPos { offset: [ox, oy], viewport: [vw, vh], .. } = self.scroll.get();
        if vw <= 0.0 || vh <= 0.0 {
            return;
        }
        let shift = |start: f32, size: f32, offset: f32, room: f32| {
            if start < offset || size > room {
                Some(start)
            } else if start + size > offset + room {
                Some(start + size - room)
            } else {
                None
            }
        };
        let g = self.sight().geo();
        let (r, c) = self.sight().pinned(&g);
        let area = self.sheet().layout().merge_at(p).unwrap_or(Range::new(p, p));
        let (w, h) = g.size(area);
        match axis {
            Axis::Cols if area.lo.col >= c => {
                let pin = g.col_x(c);
                if let Some(x) = shift(g.col_x(area.lo.col) - pin, w, ox, vw - GUTTER - pin) {
                    tx.scroll_to_x(GRID, x);
                }
            }
            Axis::Rows if area.lo.row >= r => {
                let pin = g.row_y(r);
                if let Some(y) = shift(g.row_y(area.lo.row) - pin, h, oy, vh - HEADER - pin) {
                    tx.scroll_to_y(GRID, y);
                }
            }
            _ => {}
        }
    }

    /// Открывает лист и выделяет на нём ячейку.
    fn show(&mut self, (page, p): (PageId, Pos), tx: &mut Tx) {
        self.commit(tx);
        if let Some(at) = self.sheet().place_of(page).filter(|at| *at != self.sheet().here()) {
            self.open_page(at, tx);
        }
        self.select(p, p, tx);
    }

    /// Заменяет текст в ячейках одним шагом отмены. Там, где искомое видно только в результате формулы или
    /// в знаках формата, менять нечего.
    fn swap(&mut self, q: &Query, with: &str, places: Vec<(PageId, Pos)>) -> usize {
        let sheet = self.sheet_mut();
        let mut count = 0;
        let depth = sheet.depth();
        for at in 0..sheet.pages().len() {
            let page = &sheet.pages()[at];
            let mut edits = Vec::new();
            for (_, p) in places.iter().filter(|(id, _)| *id == page.id) {
                let input = page.input(*p);
                if input.starts_with('=') {
                    let (new, n) = if q.starts_with('=') { q.swap(input, with) } else { continue };
                    edits.push((*p, new, n));
                } else {
                    let (new, n) = q.swap(&format::shown(input), with);
                    edits.push((*p, format::typed(&new), n));
                }
            }
            edits.retain(|(_, _, n)| *n > 0);
            count += edits.len();
            if !edits.is_empty() {
                sheet.on(at, |s| s.set_many(edits.into_iter().map(|(p, new, _)| (p, new))));
            }
        }
        sheet.join(depth);
        self.sync_field();
        count
    }

    /// Показывает ячейку, которую помощник поправил последней.
    pub fn follow(&mut self, tx: &mut Tx) {
        if let Some((page, p)) = commands::here(&*self.book).copied() {
            if let Some(at) = self.sheet().place_of(page).filter(|at| *at != self.sheet().here()) {
                self.open_page(at, tx);
            }
            self.reveal(p, tx);
        }
    }

    /// Сетку прокрутили или изменили её размер. `true`, если пора нарисовать другие столбцы.
    pub fn look(&mut self, at: ScrollPos) -> bool {
        /// Запас по бокам, чтобы рисовать заново не на каждый шаг прокрутки.
        const SPARE: f32 = 600.0;
        let (from, to) = (at.offset[0], at.offset[0] + at.viewport[0]);
        if at.viewport[0] <= 0.0 {
            return false;
        }
        let (a, b) = (self.book.col_at(from), self.book.col_at(to));
        if self.window.start <= a && b < self.window.end {
            return false;
        }
        self.window = self.book.col_at(from - SPARE)..self.book.col_at(to + SPARE) + 1;
        true
    }

    // --- События окна -------------------------------------------------------------------------

    /// Окно сейчас покажет другую таблицу или закроется.
    pub fn leave(&mut self, tx: &mut Tx) {
        self.menu = None;
        self.commit(tx);
        // Негодное имя при уходе просто не записывается.
        let _ = self.finish_naming();
    }

    /// Открыта другая таблица.
    pub fn enter(&mut self, tx: &mut Tx) {
        self.spots.clear();
        self.last_table.clear();
        self.sheets_folded = false;
        self.naming = None;
        self.editor.shape = Shape::of(self.book);
        self.arrive(tx);
    }

    // --- Листы ----------------------------------------------------------------------------------

    /// Показывает другой лист. У каждого своё место: где остановились, туда и вернёмся.
    pub fn open_page(&mut self, at: usize, tx: &mut Tx) {
        // Посреди формулы другой лист открывают, чтобы взять с него ссылку.
        let picking = self.points();
        if !picking {
            self.commit(tx);
        }
        if at != self.sheet().here() {
            if picking && let Some(e) = &mut self.editing {
                // Ячейки с формулой на этом листе нет, поэтому правка продолжается в строке формул.
                e.place = Place::Bar;
                tx.focus_when_shown(BAR_FIELD, false);
            }
            self.remember();
            self.book.sheet.open(at);
            self.arrive(tx);
        }
    }

    fn remember(&mut self) {
        let id = self.sheet().here_id();
        let spot = Spot { anchor: self.anchor, head: self.head, offset: self.scroll.get().offset };
        self.spots.insert(id, spot);
    }

    /// Открыт другой лист: выделение и прокрутка с прошлого раза.
    fn arrive(&mut self, tx: &mut Tx) {
        let id = self.sheet().here_id();
        self.shown = id;
        if let Some(table) = &self.book.sheet.pages()[self.book.sheet.here()].numbers {
            self.editor.last_table.insert(table.sheet_id, id);
            tx.scroll_into_view_in("documents", format!("numbers-sheet-{}", table.sheet_id));
            tx.scroll_into_view_in("sheet-tabs", format!("sheet-{id}"));
        }
        self.graphs.leave();
        let spot = self.spots.get(&id).copied().unwrap_or_default();
        (self.anchor, self.head) = (spot.anchor, spot.head);
        self.filling = None;
        if self.editing.is_none() {
            self.sync_field();
        }
        tx.scroll_to_instant(GRID, spot.offset[0], spot.offset[1]);
    }

    pub fn add_page(&mut self, tx: &mut Tx) {
        self.commit(tx);
        self.remember();
        let name = self.sheet().free_name();
        self.sheet_mut().add_page(name);
        self.arrive(tx);
    }

    /// Сдвигает открытый лист вправо или влево.
    pub fn shift_page(&mut self, at: usize, by: isize, tx: &mut Tx) {
        self.commit(tx);
        let to = at.saturating_add_signed(by).min(self.sheet().pages().len() - 1);
        self.sheet_mut().move_page(at, to);
    }

    pub fn remove_page(&mut self, at: usize, tx: &mut Tx) {
        self.commit(tx);
        self.remember();
        let was = self.sheet().here_id();
        self.sheet_mut().remove_page(at);
        if self.sheet().here_id() != was {
            self.arrive(tx);
        }
    }

    pub fn start_naming(&mut self, at: usize, tx: &mut Tx) {
        self.open_page(at, tx);
        let name = self.sheet().pages()[at].name.clone();
        let end = name.len();
        self.name.replace_text(name);
        self.name.set_selection(0, end);
        self.naming = Some(self.sheet().here_id());
        tx.focus_when_shown(NAME_FIELD, false);
    }

    /// Записывает новое имя листа. Ошибка это текст для пользователя.
    pub fn finish_naming(&mut self) -> Result<(), String> {
        let Some(id) = self.naming.take() else { return Ok(()) };
        let name = self.name.text.clone();
        let Some(at) = self.sheet().place_of(id) else { return Ok(()) };
        let done = self.sheet_mut().rename_page(at, &name);
        self.sync_field();
        done
    }

    /// Таблицу изменили не здесь.
    pub fn refreshed(&mut self) {
        // Лист, на который смотрели, могли удалить.
        if self.shown != self.sheet().here_id() {
            self.shown = self.sheet().here_id();
            (self.anchor, self.head, self.editing) = (Pos::default(), Pos::default(), None);
        }
        self.resettle();
        if self.editing.is_none() {
            self.sync_field();
        }
    }

    // --- Строки и столбцы -------------------------------------------------------------------------

    /// Строки сдвинулись: выделение и начатая правка идут за своими ячейками.
    fn resettle(&mut self) {
        let ops = self.shape.ops(self.book);
        self.editor.shape = Shape::of(self.book);
        let e = &mut *self.editor;
        for (page, _, op) in ops {
            if page == e.shown {
                (e.anchor, e.head) = (follow(op, e.anchor), follow(op, e.head));
            }
            if let Some(s) = e.spots.get_mut(&page) {
                (s.anchor, s.head) = (follow(op, s.anchor), follow(op, s.head));
            }
            if let Some(ed) = e.editing.as_mut().filter(|ed| ed.page == page) {
                match op.pos(ed.pos) {
                    Some(p) => ed.pos = p,
                    None => e.editing = None,
                }
            }
            (e.pointed, e.filling) = (None, None);
        }
    }

    /// Вставляет перед выделением или после него столько же строк или столбцов и выделяет новые.
    pub fn add_lines(&mut self, axis: Axis, after: bool, tx: &mut Tx) -> Result<(), String> {
        self.commit(tx);
        self.menu = None;
        let Some(count) = self.selection().picked(axis) else { return Ok(()) };
        let r = self.selection();
        let at = if after { axis.of(r.hi) + 1 } else { axis.of(r.lo) };
        self.sheet_mut().insert(axis, at, count, Some(Sheet::like(at)))?;
        self.resettle();
        self.stand(axis, axis.with(r.lo, at), axis.with(r.hi, at + count - 1), tx);
        Ok(())
    }

    /// Удаляет выделенные строки или столбцы. Выделение остаётся на том же месте.
    pub fn drop_lines(&mut self, axis: Axis, tx: &mut Tx) {
        self.commit(tx);
        self.menu = None;
        let Some(count) = self.selection().picked(axis) else { return };
        let (anchor, head) = (self.anchor, self.head);
        let at = axis.of(self.selection().lo);
        self.sheet_mut().delete(axis, at, count);
        self.resettle();
        self.stand(axis, anchor, head, tx);
    }

    /// Выделяет строки и прокручивает к ним, а поперёк сетка остаётся на месте: у строки, выделенной
    /// целиком, край далеко справа.
    fn stand(&mut self, axis: Axis, anchor: Pos, head: Pos, tx: &mut Tx) {
        (self.anchor, self.head) = (anchor, head);
        self.sync_field();
        self.reveal_along(axis, head, tx);
    }

    /// Правая кнопка: щелчок мимо выделения сначала переносит его.
    pub fn aim(&mut self, lo: Pos, hi: Pos, tx: &mut Tx) {
        self.graphs.leave();
        let r = self.selection();
        if r.contains(lo) && r.contains(hi) {
            self.commit(tx);
        } else {
            self.commit(tx);
            (self.anchor, self.head) = (lo, hi);
            self.sync_field();
        }
    }

    // --- Правка -----------------------------------------------------------------------------

    /// Открывает редактор в ячейке. `typed` заменяет содержимое, `None` правит то, что есть.
    pub fn edit_cell(&mut self, typed: Option<&str>, tx: &mut Tx) {
        self.head = self.anchor;
        self.editing = Some(Editing { pos: self.anchor, page: self.sheet().here_id(), place: Place::Cell, quick: typed.is_some() });
        self.sync_field();
        if let Some(t) = typed {
            self.field.replace_text(t);
        }
        let end = self.field.text.len();
        self.field.set_caret(end);
        self.reveal(self.anchor, tx);
        tx.focus(CELL_FIELD, false);
    }

    /// Поле строки формул получило фокус.
    pub fn edit_bar(&mut self) {
        if self.editing.is_none() {
            self.editing = Some(Editing { pos: self.anchor, page: self.sheet().here_id(), place: Place::Bar, quick: false });
        }
    }

    pub fn commit(&mut self, tx: &mut Tx) {
        if let Some(e) = self.editing {
            self.store();
            tx.blur();
            self.come_back(e, tx);
        }
    }

    /// Возвращается к листу, на котором набирали формулу.
    fn come_back(&mut self, e: Editing, tx: &mut Tx) {
        if let Some(at) = self.sheet().place_of(e.page).filter(|at| *at != self.sheet().here()) {
            self.book.sheet.open(at);
            self.arrive(tx);
        }
    }

    /// Поле `from` потеряло фокус. Правку, которая перешла в другое поле, это не заканчивает.
    pub fn left(&mut self, from: Place) {
        if self.editing.is_some_and(|e| e.place == from) {
            self.store();
        }
    }

    /// Записывает правку, не трогая фокус: нужно, когда его уже забрало другое поле.
    pub fn store(&mut self) {
        let Some(e) = self.editing.take() else { return };
        self.hint = Default::default();
        self.pointed = None;
        let Some(at) = self.sheet().place_of(e.page) else { return };
        let text = self.field.text.trim_end().to_owned();
        if text != format::shown(self.sheet().pages()[at].input(e.pos)) {
            let input = format::typed(&text);
            self.sheet_mut().on(at, |s| s.set(e.pos, input));
        }
        self.sync_field();
    }

    fn cancel(&mut self, tx: &mut Tx) {
        let was = self.editing.take();
        self.hint = Default::default();
        self.pointed = None;
        if let Some(e) = was {
            self.come_back(e, tx);
        }
        self.sync_field();
        tx.blur();
    }

    // --- Ссылки мышью -----------------------------------------------------------------------------

    /// Набирают формулу, и сейчас в ней к месту ссылка: щелчок по ячейке впишет её адрес.
    pub fn points(&self) -> bool {
        points(self.editor)
    }

    /// Вписывает в формулу адрес ячейки или диапазона, а если его только что вписали, заменяет.
    fn point(&mut self, from: Pos, to: Pos) {
        let Some(e) = self.editing else { return };
        let page = &self.sheet().pages()[self.sheet().here()];
        let name = if page.id == e.page { String::new() } else { crate::formula::sheet_ref(&page.name) + "!" };
        let (page, range) = (page.id, Range::new(from, to));
        let text = format!("{name}{range}");
        let span = self.pointed.take().map_or_else(|| self.field.range(), |p| (p.span.start, p.span.end));
        self.field.set_selection(span.0, span.1);
        self.field.insert(&text);
        self.pointed = Some(Pointed { span: span.0..span.0 + text.len(), from, page, range });
        if let Some(e) = &mut self.editing {
            // Стрелки теперь двигают курсор в тексте, а не заканчивают правку.
            e.quick = false;
        }
    }

    /// Клавиши внутри поля ввода. `true` значит, что поле эту клавишу не получит.
    pub fn field_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(e) = self.editing else { return false };
        if crate::hints::key(self.editor, ev) {
            return true;
        }
        let (dr, dc) = match ev.key {
            Key::Escape => {
                self.cancel(tx);
                return true;
            }
            Key::Enter => (if ev.mods.shift { -1 } else { 1 }, 0),
            Key::Tab => (0, if ev.mods.shift { -1 } else { 1 }),
            Key::Up if e.quick => (-1, 0),
            Key::Down if e.quick => (1, 0),
            Key::Left if e.quick => (0, -1),
            Key::Right if e.quick => (0, 1),
            _ => return false,
        };
        self.commit(tx);
        self.step(dr, dc, false, tx);
        true
    }

    // --- Клавиатура ---------------------------------------------------------------------------

    fn step(&mut self, dr: isize, dc: isize, extend: bool, tx: &mut Tx) {
        let mut from = if extend { self.head } else { self.anchor };
        if let Some(m) = self.sheet().layout().merge_at(from) {
            if dr > 0 {
                from.row = m.hi.row;
            }
            if dc > 0 {
                from.col = m.hi.col;
            }
        }
        let mut to = Pos::new(from.row.saturating_add_signed(dr).min(ROWS - 1), from.col.saturating_add_signed(dc).min(COLS - 1));
        if dr != 0 {
            to.row = self.sight().geo().visible(to.row, dr > 0);
        }
        to = self.sheet().layout().home(to);
        self.select(if extend { self.anchor } else { to }, to, tx);
    }

    /// Край блока данных в заданном направлении, как ⌘+стрелка в других таблицах.
    fn edge(&self, from: Pos, dr: isize, dc: isize) -> Pos {
        let next = |p: Pos| {
            let q = Pos::new(p.row.checked_add_signed(dr)?, p.col.checked_add_signed(dc)?);
            (q.row < ROWS && q.col < COLS).then_some(q)
        };
        let full = |p: Pos| !self.sheet().input(p).is_empty();
        let Some(mut p) = next(from) else { return from };
        let inside = full(from) && full(p);
        while let Some(q) = next(p) {
            if inside && !full(q) || !inside && full(p) {
                break;
            }
            p = q;
        }
        p
    }

    fn key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let shift = ev.mods.shift;
        let page = ((self.scroll.get().viewport[1] - HEADER) / ROW).max(2.0) as isize - 1;
        if self.chart_key(ev) {
            return true;
        }
        match &ev.key {
            Key::Command('z') if shift => return self.travel(Sheet::redo, tx),
            Key::Command('z') => return self.travel(Sheet::undo, tx),
            Key::Command('c') => self.copy(tx),
            Key::Command('x') => self.cut(tx),
            // Удаляются только выделенные целиком: за одной ячейкой строку никто удалять не собирался.
            Key::Command('-') if self.selection().picked(Axis::Cols).is_none() => self.drop_lines(Axis::Rows, tx),
            Key::Command('-') if self.selection().picked(Axis::Rows).is_none() => self.drop_lines(Axis::Cols, tx),
            Key::Command('a') => {
                self.anchor = Pos::default();
                self.head = Pos::new(ROWS - 1, COLS - 1);
                self.sync_field();
            }
            Key::Command('b') => self.toggle(|st| &mut st.bold),
            Key::Command('i') => self.toggle(|st| &mut st.italic),
            Key::Backspace | Key::Delete => self.clear(),
            Key::Enter if shift => self.step(-1, 0, false, tx),
            Key::Enter => self.edit_cell(None, tx),
            Key::Tab => self.step(0, if shift { -1 } else { 1 }, false, tx),
            Key::Escape => self.head = self.anchor,
            Key::Home => {
                let p = Pos::new(self.anchor.row, 0);
                self.select(p, p, tx);
            }
            // Соседний лист, как в Excel.
            Key::PageUp | Key::PageDown if ev.mods.ctrl => {
                let at = self.sheet().here().saturating_add_signed(if ev.key == Key::PageUp { -1 } else { 1 });
                self.open_page(at.min(self.sheet().pages().len() - 1), tx);
            }
            Key::PageUp => self.step(-page, 0, shift, tx),
            Key::PageDown => self.step(page, 0, shift, tx),
            Key::Up => self.arrow(-1, 0, ev, tx),
            Key::Down => self.arrow(1, 0, ev, tx),
            Key::Left => self.arrow(0, -1, ev, tx),
            Key::Right => self.arrow(0, 1, ev, tx),
            Key::Text(t) if !ev.mods.cmd && !ev.mods.ctrl && !t.chars().any(char::is_control) => {
                self.edit_cell(Some(t), tx);
            }
            _ => return false,
        }
        true
    }

    fn arrow(&mut self, dr: isize, dc: isize, ev: &KeyEvent, tx: &mut Tx) {
        let extend = ev.mods.shift;
        if ev.mods.cmd {
            let to = self.edge(if extend { self.head } else { self.anchor }, dr, dc);
            self.select(if extend { self.anchor } else { to }, to, tx);
        } else {
            self.step(dr, dc, extend, tx);
        }
    }

    // --- Мышь ---------------------------------------------------------------------------------

    fn pos_at(&self, d: &Drag) -> Pos {
        self.sight().hit(d.x, d.y)
    }

    pub fn drag_cells(&mut self, d: &Drag, tx: &mut Tx) {
        let p = self.pos_at(d);
        match (d.phase, self.pointed.clone()) {
            (Phase::Down, _) if self.points() => return self.point(p, p),
            (Phase::Move, Some(was)) if self.editing.is_some() => return self.point(was.from, p),
            (Phase::Up, Some(_)) if self.editing.is_some() => return,
            _ => {}
        }
        match d.phase {
            Phase::Down if d.clicks >= 2 => {
                self.select(p, p, tx);
                self.edit_cell(None, tx);
            }
            Phase::Down if d.press_mods().shift => self.select(self.anchor, p, tx),
            Phase::Down => self.select(p, p, tx),
            // Второй щелчок уже открыл редактор: дрожание мыши не должно его закрыть.
            Phase::Move if self.editing.is_none() && p != self.head => self.select(self.anchor, p, tx),
            _ => {}
        }
    }

    pub fn drag_rows(&mut self, row: usize, d: &Drag, tx: &mut Tx) {
        let g = self.sight().geo();
        let to = g.row_at(g.row_y(row) + d.y);
        if d.phase == Phase::Down {
            self.commit(tx);
            self.graphs.leave();
            let from = if d.press_mods().shift { self.anchor.row } else { row };
            self.anchor = Pos::new(from, 0);
        }
        if d.phase != Phase::Up {
            self.head = Pos::new(to, COLS - 1);
            self.sync_field();
        }
    }

    pub fn drag_cols(&mut self, col: usize, d: &Drag, tx: &mut Tx) {
        let to = self.book.col_at(self.book.col_x(col) + d.x);
        if d.phase == Phase::Down {
            self.commit(tx);
            self.graphs.leave();
            let from = if d.press_mods().shift { self.anchor.col } else { col };
            self.anchor = Pos::new(0, from);
        }
        if d.phase != Phase::Up {
            self.head = Pos::new(ROWS - 1, to);
            self.sync_field();
        }
    }

    pub fn resize_row(&mut self, row: usize, d: &mut Drag) {
        if d.phase == Phase::Down {
            d.data = self.sight().geo().row_h(row);
        }
        if d.phase == Phase::Up {
            self.sizing = None;
            if !d.cancelled() && (d.dy.abs() >= 1.0 || d.clicks >= 2) {
                let height = (d.clicks < 2).then_some(d.data + d.dy);
                self.sheet_mut().lay(|l| l.resize(row, height));
            }
        } else {
            self.sizing = Some((row, (d.data + d.dy).round() as u32));
        }
    }

    pub fn resize_col(&mut self, col: usize, d: &mut Drag) {
        if d.phase == Phase::Down {
            d.data = self.book.widths()[col];
        }
        // `dx` считается от точки нажатия в координатах окна, поэтому сам сдвиг края его не меняет.
        let width = if d.cancelled() { d.data } else { d.data + d.dx };
        self.book.widths_mut()[col] = width.max(MIN_COL).round();
    }

    /// Маркер заполнения тянет выделение вдоль одной оси, той, где указатель ушёл дальше.
    pub fn drag_fill(&mut self, d: &Drag, tx: &mut Tx) {
        let sel = self.selection();
        if d.phase == Phase::Up {
            if let Some(to) = self.filling.take().filter(|_| !d.cancelled()) {
                self.sheet_mut().fill(sel, to);
                self.anchor = to.lo;
                self.head = to.hi;
                self.sync_field();
            }
            return;
        }
        let right = self.book.col_x(sel.hi.col) + self.book.widths()[sel.hi.col];
        let g = self.sight().geo();
        let row = g.row_at(g.row_y(sel.hi.row + 1) + d.dy);
        let p = Pos::new(row, self.book.col_at(right + d.dx));
        let beyond = |v: usize, lo: usize, hi: usize| v.saturating_sub(hi).max(lo.saturating_sub(v));
        let (rows, cols) = (beyond(p.row, sel.lo.row, sel.hi.row), beyond(p.col, sel.lo.col, sel.hi.col));
        self.filling = (rows + cols > 0).then(|| {
            let (a, b) = if rows >= cols {
                (Pos::new(p.row.min(sel.lo.row), sel.lo.col), Pos::new(p.row.max(sel.hi.row), sel.hi.col))
            } else {
                (Pos::new(sel.lo.row, p.col.min(sel.lo.col)), Pos::new(sel.hi.row, p.col.max(sel.hi.col)))
            };
            Range::new(a, b)
        });
        if self.filling.is_some() {
            self.reveal(p, tx);
        }
    }

    // --- Команды ------------------------------------------------------------------------------

    fn travel(&mut self, f: fn(&mut Sheet) -> bool, tx: &mut Tx) -> bool {
        self.remember();
        let was = self.sheet().here_id();
        f(self.sheet_mut());
        self.resettle();
        // Отмена открывает тот лист, где что-то изменилось.
        if self.sheet().here_id() == was {
            self.sync_field()
        } else {
            self.arrive(tx)
        }
        true
    }

    pub fn undo(&mut self, tx: &mut Tx) {
        self.commit(tx);
        self.travel(Sheet::undo, tx);
    }

    pub fn redo(&mut self, tx: &mut Tx) {
        self.commit(tx);
        self.travel(Sheet::redo, tx);
    }

    pub fn clear(&mut self) {
        let r = self.selection();
        if self.sheet().layout().hidden.range(r.lo.row..=r.hi.row).next().is_some() {
            let sheet = self.sheet();
            let cells: Vec<_> = sheet
                .cells()
                .filter(|(p, v, _)| r.contains(*p) && !v.is_empty() && !sheet.layout().hidden.contains(&p.row))
                .map(|(p, ..)| (p, String::new()))
                .collect();
            if !cells.is_empty() {
                self.sheet_mut().set_many(cells);
            }
        } else {
            self.sheet_mut().clear(r);
        }
        self.sync_field();
    }

    /// Меняет оформление выделения. Незаконченная правка сначала записывается.
    pub fn restyle(&mut self, tx: &mut Tx, f: impl Fn(&mut Style)) {
        self.commit(tx);
        self.menu = None;
        let r = self.sheet().used(self.selection());
        self.sheet_mut().restyle(r, f);
    }

    fn toggle(&mut self, field: fn(&mut Style) -> &mut bool) {
        let mut st = self.sheet().style(self.anchor);
        let on = !*field(&mut st);
        let r = self.sheet().used(self.selection());
        self.sheet_mut().restyle(r, |st| *field(st) = on);
    }

    pub fn toggle_bold(&mut self, tx: &mut Tx) {
        self.commit(tx);
        self.toggle(|st| &mut st.bold);
    }

    pub fn toggle_italic(&mut self, tx: &mut Tx) {
        self.commit(tx);
        self.toggle(|st| &mut st.italic);
    }

    pub fn set_align(&mut self, a: HAlign, tx: &mut Tx) {
        self.restyle(tx, |st| st.align = Some(a));
    }

    /// Σ. Под выделенным столбцом чисел появляется `SUM`; из одной ячейки сумма берёт числа над ней.
    pub fn auto_sum(&mut self, tx: &mut Tx) {
        self.commit(tx);
        let sel = self.selection();
        let is_num = |p: Pos| matches!(self.sheet().value(p), crate::formula::Value::Num(_));
        if !sel.is_single() {
            if sel.hi.row + 1 >= ROWS {
                return;
            }
            let row = sel.hi.row + 1;
            let sums: Vec<_> = (sel.lo.col..=sel.hi.col)
                .filter(|c| (sel.lo.row..=sel.hi.row).any(|r| is_num(Pos::new(r, *c))))
                .map(|c| {
                    let r = Range::new(Pos::new(sel.lo.row, c), Pos::new(sel.hi.row, c));
                    (Pos::new(row, c), format!("=SUM({r})"), self.sheet().style(r.lo).format)
                })
                .collect();
            let Some((first, _, _)) = sums.first() else { return };
            let first = *first;
            // Не затираем чужие данные под выделением: просто переходим к уже занятой ячейке.
            if sums.iter().all(|(p, _, _)| self.sheet().input(*p).is_empty()) {
                self.sheet_mut().set_formulas(sums);
            }
            self.select(first, first, tx);
            return;
        }
        let p = sel.lo;
        let above = (0..p.row).rev().take_while(|r| is_num(Pos::new(*r, p.col))).last();
        let text = match above {
            Some(top) => format!("=SUM({})", Range::new(Pos::new(top, p.col), Pos::new(p.row - 1, p.col))),
            None => "=SUM()".into(),
        };
        self.edit_cell(Some(&text), tx);
        // Без чисел сверху диапазон впишет пользователь: курсор ждёт его внутри скобок.
        if above.is_none() {
            self.field.set_caret(text.len() - 1);
        }
        if let Some(e) = &mut self.editing {
            e.quick = false;
        }
    }

    // --- Буфер обмена -------------------------------------------------------------------------

    pub fn cut(&mut self, tx: &mut Tx) {
        self.copy(tx);
        if let Some(c) = &mut self.copied {
            c.cut = true;
        }
        self.clear();
    }

    pub fn copy(&mut self, tx: &mut Tx) {
        let r = self.sheet().used(self.selection());
        let sheet = self.sheet();
        let rows: Vec<_> = (r.lo.row..=r.hi.row).filter(|row| !sheet.layout().hidden.contains(row)).collect();
        let text = rows
            .iter()
            .map(|&row| (r.lo.col..=r.hi.col).map(|c| quote_tsv(&sheet.display(Pos::new(row, c)))).collect::<Vec<_>>().join("\t"))
            .collect::<Vec<_>>()
            .join("\n");
        let merges = sheet.layout().merges.iter().copied().filter(|m| r.contains(m.lo) && r.contains(m.hi)).collect();
        let cells = rows
            .iter()
            .copied()
            .map(|row| (r.lo.col..=r.hi.col).map(|c| Pos::new(row, c)).map(|p| (sheet.input(p).to_owned(), sheet.style(p))).collect())
            .collect();
        let page = &self.sheet().pages()[self.sheet().here()];
        let page = (page.id, page.name.clone());
        self.copied = Some(Copied { from: r, text: text.clone(), cells, rows, merges, cut: false, page, shape: Shape::of(self.book) });
        tx.copy(text);
    }

    fn paste(&mut self, text: &str, tx: &mut Tx) -> bool {
        let o = self.selection().lo;
        let g = self.sight().geo();
        let start = g.before(o.row);
        let dest = |p: Pos| Some(Pos::new(*g.shown.get(start + p.row - o.row)? as usize, p.col));
        let inside = |p: &Pos| p.row < ROWS && p.col < COLS;
        let mut merges = Vec::new();
        // Если в буфере всё ещё наша копия, вставляем формулы и оформление, а не показанный текст.
        let own = self.copied.as_ref().filter(|c| c.text == text);
        let ops = own.map(|c| c.shape.ops(self.book)).unwrap_or_default();
        let cells: Vec<(Pos, String, Option<Style>)> = if let Some(Copied { from, cells, cut, page, rows, merges: source, .. }) = own {
            for m in source {
                let place = |p: Pos| {
                    let row = rows.binary_search(&p.row).ok()?;
                    dest(Pos::new(o.row + row, o.col + p.col - from.lo.col)).filter(inside)
                };
                let (Some(a), Some(b)) = (place(m.lo), place(m.hi)) else { return false };
                let r = Range::new(a, b);
                if b.row - a.row != m.hi.row - m.lo.row || r.crosses(self.sheet().layout().frozen) {
                    return false;
                }
                merges.push(r);
            }
            let moved = *cut && page.0 != self.sheet().here_id();
            let origin = |i: usize| {
                ops.iter().filter(|(id, _, _)| *id == page.0).fold(Pos::new(rows[i], from.lo.col), |p, (_, _, op)| follow(*op, p))
            };
            let most = Pos::new(ROWS - 1, COLS - 1);
            grid(o, cells.iter().map(|r| r.iter().cloned()))
                .filter_map(|(p, (mut input, style))| {
                    let from = origin(p.row - o.row);
                    let p = dest(p)?;
                    let (dr, dc) = (p.row as isize - from.row as isize, o.col as isize - from.col as isize);
                    for (id, name, op) in &ops {
                        if input.starts_with('=') {
                            input = reline(&input, name, *id == page.0, *op, most);
                        }
                    }
                    let input = match input.starts_with('=') {
                        true if moved => crate::formula::qualify(&input, &page.1),
                        true if !cut => crate::formula::shift(&input, dr, dc),
                        _ => input,
                    };
                    Some((p, input, Some(style)))
                })
                .collect()
        } else {
            grid(o, parse_tsv(text).into_iter().map(Vec::into_iter))
                .filter_map(|(p, t)| Some((dest(p)?, format::typed(&t), None)))
                .collect()
        };
        let cells: Vec<_> = cells.into_iter().filter(|(p, _, _)| inside(p)).collect();
        let Some(hi) = cells.iter().map(|(p, _, _)| *p).reduce(|a, b| Range::new(a, b).hi) else { return true };
        let target = Range::new(o, hi);
        if !target.is_single() && self.sheet().layout().merges.iter().any(|m| m.meets(target) && !merges.contains(m)) {
            return false;
        }
        let depth = self.sheet().depth();
        self.sheet_mut().paste(cells);
        if !merges.is_empty() {
            self.sheet_mut().lay(|l| merges.into_iter().for_each(|m| l.merge(m)));
            self.sheet_mut().join(depth);
        }
        self.select(o, hi, tx);
        true
    }
}

/// Раскладывает строки по ячейкам, начиная с `o`.
fn grid<T>(o: Pos, rows: impl Iterator<Item = impl Iterator<Item = T>>) -> impl Iterator<Item = (Pos, T)> {
    rows.enumerate().flat_map(move |(r, row)| row.enumerate().map(move |(c, v)| (Pos::new(o.row + r, o.col + c), v)))
}

fn quote_tsv(s: &str) -> String {
    if s.contains(['\t', '\n', '"']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.into() }
}

/// Таблица из буфера: поля через табуляцию.
fn parse_tsv(text: &str) -> Vec<Vec<String>> {
    crate::csv::records(text, '\t', usize::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tsv_round_trips_awkward_cells() {
        let cells = ["plain", "two\nlines", "tab\there", "say \"hi\"", ""];
        let text = cells.map(quote_tsv).join("\t") + "\r\nnext";
        assert_eq!(parse_tsv(&text), vec![cells.map(String::from).to_vec(), vec!["next".into()]]);
        // Кавычка в середине поля (дюймы) не открывает цитату.
        assert_eq!(parse_tsv("5\" pipe\tx"), vec![vec!["5\" pipe".to_owned(), "x".into()]]);
    }
}
