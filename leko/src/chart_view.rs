//! Диаграммы поверх сетки: рисунок, подсказка у точки, выбор, перенос и размер.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use rune::shape::Shape;
use rune::{Align, Color, Cursor, Drag, El, Key, KeyEvent, Phase, PointerPress, PopupItem, PopupMenu, ScrollPos, Tx, canvas, col, el, row, text};
use shelf::ui::{font, ink, muted, white};
use shelf::{Notice, tr};

use crate::charts::scene::{self, Lean, Scene, Tip};
use crate::charts::spec::{Paint, Spec};
use crate::charts::{Cells, Chart, Data, LEAST, Place, Reads, USUAL, What, from_range, key_of};
use crate::sheet::PageId;
use crate::state::{Desk, GRID, GUTTER, HEADER, Host, ROW, Sight};
use crate::view::accent;

/// Насколько дальше видимого диаграммы готовятся заранее.
const SPARE: f32 = 500.0;
/// Размер точки, за которую тянут угол.
const GRIP: f32 = 9.0;

/// Что сейчас делают с диаграммами.
#[derive(Default)]
pub struct Graphs {
    /// Путь выбранной диаграммы.
    pub picked: Option<String>,
    /// Куда её тянут: в документ место попадёт, когда отпустят.
    pub held: Option<[f32; 4]>,
    /// Подсказка у точки под указателем и диаграмма, где она стоит.
    pub tip: Option<(String, Tip)>,
    /// Часть сетки, для которой диаграммы уже нарисованы: слева, сверху, справа, снизу.
    area: Option<[f32; 4]>,
    ready: RefCell<HashMap<String, Ready>>,
    sources: RefCell<(Version, Reads)>,
}

type Version = (u64, (u64, u64), PageId);

struct Ready {
    /// Книга, её значения и лист, для которых прочитаны данные.
    from: Version,
    spec: Rc<Spec>,
    size: [f32; 2],
    data: Rc<Data>,
    scene: Rc<Scene>,
}

impl Graphs {
    /// Выбор перешёл к ячейкам.
    pub fn leave(&mut self) {
        (self.picked, self.held, self.tip) = (None, None, None);
    }

    /// Рисунок диаграммы. Пока не изменились данные и размер, он тот же.
    fn scene(&self, s: Sight, c: &Chart, size: [f32; 2]) -> (Rc<Data>, Rc<Scene>) {
        /// Больше диаграмм на экране не бывает, а рисунки остальных только занимают память.
        const MANY: usize = 80;
        let from = (s.book.mark, s.sheet().pulse(), s.sheet().here_id());
        let mut ready = self.ready.borrow_mut();
        let old = ready.get(&c.key).filter(|r| Rc::ptr_eq(&r.spec, c.spec()));
        let data = match old {
            Some(r) if r.from == from => r.data.clone(),
            _ => {
                let mut sources = self.sources.borrow_mut();
                if sources.0 != from {
                    *sources = (from, Reads::default());
                }
                let new = Data::shared(c, s.sheet(), &mut sources.1);
                // Правка в стороне от диаграммы её данных не меняет, и рисунок годится прежний.
                old.filter(|r| *r.data == new).map_or_else(|| Rc::new(new), |r| r.data.clone())
            }
        };
        let scene = match old {
            Some(r) if r.size == size && Rc::ptr_eq(&r.data, &data) => r.scene.clone(),
            _ => Rc::new(scene::build(c.spec(), &data, &c.accents, size[0], size[1])),
        };
        if ready.len() > MANY {
            ready.clear();
        }
        ready.insert(c.key.clone(), Ready { from, spec: c.spec().clone(), size, data: data.clone(), scene: scene.clone() });
        (data, scene)
    }
}

/// Какой угол тянут: сдвигает левый край, сдвигает верхний.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Angle(bool, bool);

impl Desk<'_> {
    fn rect_of(&self, key: &str) -> Option<[f32; 4]> {
        let page = &self.sheet().pages()[self.sheet().here()];
        Some(page.charts.iter().find(|c| c.key == key)?.place.rect(Cells::screen(page, &self.sight().geo())))
    }

    /// Прокрутили или изменили размер окна. `true`, если пора рисовать другие диаграммы.
    pub fn look_at_charts(&mut self, at: ScrollPos) -> bool {
        let ([x, y], [w, h]) = (at.offset, at.viewport);
        let holds = |[a, b, c, d]: [f32; 4]| a <= x.max(0.0) && b <= y.max(0.0) && c >= x + w && d >= y + h;
        if self.sheet().charts().is_empty() || self.graphs.area.is_some_and(holds) {
            return false;
        }
        self.graphs.area = Some([x - SPARE, y - SPARE, x + w + SPARE, y + h + SPARE]);
        true
    }

    /// Клавиши, пока выбрана диаграмма.
    pub fn chart_key(&mut self, ev: &KeyEvent) -> bool {
        if self.graphs.picked.is_none() {
            return false;
        }
        match ev.key {
            Key::Backspace | Key::Delete => self.drop_chart(),
            Key::Escape => self.graphs.leave(),
            // Ячейки под диаграммой никто вырезать не собирался.
            Key::Command('x' | 'c') => {}
            _ => return false,
        }
        true
    }

    pub fn drop_chart(&mut self) {
        let Some(key) = self.graphs.picked.take() else { return };
        if self.sheet().charts().iter().any(|c| c.key == key && (c.fixed || key.starts_with("google:"))) {
            return;
        }
        self.graphs.leave();
        let left: Vec<Chart> = self.sheet().charts().iter().filter(|c| c.key != key).cloned().collect();
        self.sheet_mut().set_charts(left);
    }

    fn pick(&mut self, key: &str, tx: &mut Tx) {
        self.commit(tx);
        tx.blur();
        self.graphs.tip = None;
        self.graphs.picked = Some(key.to_owned());
    }

    /// Ставит диаграмму на новое место одной отменяемой правкой.
    fn place(&mut self, key: &str, rect: [f32; 4]) {
        let page = &self.sheet().pages()[self.sheet().here()];
        let mut charts = page.charts.clone();
        if let Some(c) = charts.iter_mut().find(|c| c.key == key && !c.fixed) {
            c.place = c.place.at(rect, Cells::screen(page, &self.sight().geo()));
        }
        self.sheet_mut().set_charts(charts);
    }

    fn drag_chart(&mut self, key: &str, angle: Option<Angle>, d: &Drag, tx: &mut Tx) {
        if d.phase == Phase::Down {
            return self.pick(key, tx);
        }
        let Some([x, y, w, h]) = self.rect_of(key) else { return };
        let fixed = self.sheet().charts().iter().any(|c| c.key == key && c.fixed);
        if d.cancelled() || fixed {
            self.graphs.held = None;
            return;
        }
        let rect = match angle {
            None => [(x + d.dx).max(0.0), (y + d.dy).max(0.0), w, h],
            Some(Angle(left, top)) => {
                let along = |from: f32, size: f32, by: f32, first: bool, least: f32| {
                    let end = from + size;
                    if first {
                        let from = (from + by).clamp(0.0, (end - least).max(0.0));
                        (from, end - from)
                    } else {
                        (from, (size + by).max(least))
                    }
                };
                let ((x, w), (y, h)) = (along(x, w, d.dx, left, LEAST[0]), along(y, h, d.dy, top, LEAST[1]));
                [x, y, w, h]
            }
        };
        if d.phase == Phase::Move {
            // Дрожание руки при щелчке диаграмму не двигает.
            if self.graphs.held.is_some() || d.dx.abs().max(d.dy.abs()) > 3.0 {
                self.graphs.held = Some(rect.map(f32::round));
                self.graphs.tip = None;
            }
        } else if self.graphs.held.take().is_some() {
            self.place(key, rect.map(f32::round));
        }
    }

    /// Указатель над диаграммой. `true`, если подсказка сменилась.
    fn hover_chart(&mut self, key: &str, at: Option<[f32; 2]>) -> bool {
        let found = at.filter(|_| self.graphs.held.is_none()).and_then(|[x, y]| {
            let ready = self.graphs.ready.borrow();
            let r = ready.get(key)?;
            let mark = r.scene.probe(x, y)?;
            if let Some((k, t)) = &self.graphs.tip
                && k == key
                && t.mark == mark
            {
                return Some((key.to_owned(), t.clone()));
            }
            let c = self.sheet().charts().iter().find(|c| c.key == key)?;
            Some((key.to_owned(), scene::tip(c.spec(), &r.data, &c.accents, mark)?))
        });
        let changed = found != self.graphs.tip;
        self.graphs.tip = found;
        changed
    }

    /// Место для новой диаграммы: рядом с данными, если его видно, иначе посреди окна.
    fn room(&self) -> [f32; 4] {
        let ScrollPos { offset: [ox, oy], viewport: [vw, vh], .. } = self.scroll.get();
        let (vw, vh) = (if vw > 0.0 { vw - GUTTER } else { 900.0 }, if vh > 0.0 { vh - HEADER } else { 600.0 });
        let sel = self.sheet().used(self.selection());
        let [w, h] = [USUAL[0].min(vw - 40.0).max(LEAST[0]), USUAL[1].min(vh - 40.0).max(LEAST[1])];
        let geo = self.sight().geo();
        let (left, right) = (geo.col_x(sel.lo.col), geo.col_x(sel.hi.col + 1));
        let (top, bottom) = (geo.row_y(sel.lo.row), geo.row_y(sel.hi.row + 1));
        let seen = |x: f32, y: f32| x >= ox && y >= oy && x + w <= ox + vw && y + h <= oy + vh;
        let mut at = [(right + 24.0, top.max(oy + 12.0)), (left, bottom + ROW)].into_iter().find(|(x, y)| seen(*x, *y));
        let page = &self.sheet().pages()[self.sheet().here()];
        let taken: Vec<[f32; 4]> = page.charts.iter().map(|c| c.place.rect(Cells::screen(page, &geo))).collect();
        let (mut x, mut y) = *at.get_or_insert((ox + (vw - w) / 2.0, oy + (vh - h) / 2.0));
        // Вторая диаграмма не должна встать ровно на первую.
        while taken.iter().any(|t| (t[0] - x).abs() < 8.0 && (t[1] - y).abs() < 8.0) {
            (x, y) = (x + ROW, y + ROW);
        }
        [x.round(), y.round(), w, h]
    }

    /// Вставляет диаграмму по выделению. `false`, если чисел в нём нет.
    pub fn add_chart(&mut self, what: What, tx: &mut Tx) -> bool {
        self.commit(tx);
        self.menu = None;
        let page = &self.sheet().pages()[self.sheet().here()];
        let Some(xml) = from_range(page, self.sheet().used(self.selection()), what).and_then(|s| s.xml()) else { return false };
        let key = key_of(self.sheet().chart_id());
        let accents = self.book.accents;
        let Ok(mut chart) = Chart::new(key.clone(), xml, accents, Place::new(self.room(), Cells::screen(page, &self.sight().geo()))) else {
            return false;
        };
        chart.name = tr!("Chart {}", page.charts.len() + 1);
        let charts: Vec<Chart> = page.charts.iter().cloned().chain([chart]).collect();
        self.sheet_mut().set_charts(charts);
        self.graphs.leave();
        self.graphs.picked = Some(key.clone());
        if let Some([x, y, w, h]) = self.rect_of(&key) {
            let ScrollPos { offset: [ox, oy], viewport: [vw, vh], .. } = self.scroll.get();
            if vw > 0.0 && (x < ox || x + w > ox + vw - GUTTER) {
                tx.scroll_to_x(GRID, (x - 20.0).max(0.0));
            }
            if vh > 0.0 && (y < oy || y + h > oy + vh - HEADER) {
                tx.scroll_to_y(GRID, (y - 20.0).max(0.0));
            }
        }
        true
    }
}

/// Кнопка на панели: диаграмма по выделенным ячейкам.
pub fn insert<H: Host>(s: &mut H, what: What, tx: &mut Tx) {
    if !s.desk().add_chart(what, tx) {
        let lines = vec![tr!("Select cells with numbers first. Names above and to the left of them become labels.").to_owned()];
        s.library_mut().notice = Some(Notice { title: tr!("Nothing to chart").into(), lines });
    }
}

/// Меню правой кнопки.
fn chart_menu<H: Host>(s: &mut H, key: &str, at: PointerPress, tx: &mut Tx) {
    s.desk().pick(key, tx);
    if s.sight().sheet().charts().iter().any(|c| c.key == key && (c.fixed || key.starts_with("google:"))) {
        return;
    }
    let menu = PopupMenu::new().item(PopupItem::new("remove", tr!("Delete Chart")));
    tx.popup_menu(menu, at, |s: &mut H, picked, _| {
        if picked.is_some() {
            s.desk().drop_chart();
        }
    });
}

/// Слой над ячейками. Дальние диаграммы не строятся.
pub fn layer<H: Host>(s: Sight) -> Vec<El> {
    let page = &s.sheet().pages()[s.sheet().here()];
    if page.charts.is_empty() {
        return Vec::new();
    }
    let geo = s.geo();
    let area = s.graphs.area.unwrap_or([0.0, 0.0, 2600.0, 1800.0]);
    let mut out = Vec::new();
    for c in &page.charts {
        let picked = s.graphs.picked.as_deref() == Some(c.key.as_str());
        let rect = s.graphs.held.filter(|_| picked).unwrap_or_else(|| c.place.rect(Cells::screen(page, &geo)));
        let [x, y, w, h] = rect;
        if picked || x < area[2] && y < area[3] && x + w > area[0] && y + h > area[1] {
            out.push(chart::<H>(s, c, rect, picked));
        }
    }
    out
}

fn chart<H: Host>(s: Sight, c: &Chart, [x, y, w, h]: [f32; 4], picked: bool) -> El {
    let spec = c.spec();
    let (data, scene) = s.graphs.scene(s, c, [w, h]);
    let solid = |p: Paint, auto: Color| match p {
        Paint::Auto => auto,
        Paint::None => Color::TRANSPARENT,
        Paint::Solid(c, a) => Color::srgb(c).alpha(a),
    };
    let kind = shelf::lang::t(c.kind());
    let title = data.title.clone().or_else(|| Some(c.name.clone()).filter(|n| !n.is_empty())).unwrap_or_default().replace('\n', " ");
    let names: Vec<&str> = data.plots.iter().flatten().take(8).map(|l| l.name.as_str()).collect();
    let mut label = if title.is_empty() { kind.to_owned() } else { format!("{title}, {kind}") };
    if !names.is_empty() && names != [title.as_str()] {
        label += &format!(": {}", names.join(", "));
    }
    if !c.about.is_empty() {
        label += &format!(". {}", c.about);
    }
    let [moved, menu_key, hovered, left] = [(); 4].map(|()| c.key.clone());
    let mut out = el()
        .key(format!("chart-{}", c.key))
        .absolute(x, y)
        .size(w, h)
        .radius(6.0)
        .fill(solid(spec.look.fill, white()))
        .border(1.0, solid(spec.look.line, Color::srgb(0xDCDCE0)))
        .cursor(if c.fixed { Cursor::Default } else { Cursor::Move })
        .role("image")
        .label(label)
        .on_drag(move |s: &mut H, d, tx| s.desk().drag_chart(&moved, None, d, tx))
        .on_secondary_press(move |s: &mut H, at, tx| chart_menu(s, &menu_key, at, tx))
        .on_pointer_move_local(move |s: &mut H, e, tx| {
            if !s.desk().hover_chart(&hovered, Some([e.x, e.y])) {
                tx.live_only();
            }
        })
        .on_hover_change(move |s: &mut H, on, _| {
            if !on {
                s.desk().hover_chart(&left, None);
            }
        });
    let mut inside = el().absolute(-1.0, -1.0).size(w, h).clip_rounded(6.0).a11y_hidden();
    let empty = scene.marks.is_empty() && scene.slices.is_empty();
    if spec.other.is_some() || empty {
        let note =
            if spec.other.is_some() { tr!("This kind of chart can’t be shown here yet. The file still has it.") } else { tr!("No data to show") };
        let line =
            |t: String, size: f32, weight: f32, color: Color| text(t).font(font(size, weight)).color(color).align(Align::Center).wrap().w_full();
        let name = if spec.other.is_some() { Some(line(kind.to_owned(), 13.0, 600.0, ink())) } else { None };
        let head = data.title.clone().filter(|_| spec.other.is_some()).map(|t| line(t, 13.0, 600.0, ink()));
        inside = inside.child(col().size(w, h).px(18.0).gap(4.0).center().children(head.or(name)).child(line(note.to_owned(), 12.0, 400.0, muted())));
    }
    if !(spec.other.is_some() || scene.shape.is_empty() && scene.labels.is_empty()) {
        inside = inside.child(canvas(scene.shape.clone()).absolute(0.0, 0.0).size(w, h)).children(scene.labels.iter().map(words));
    }
    out = out.child(inside);
    if let Some((_, tip)) = s.graphs.tip.as_ref().filter(|(k, _)| *k == c.key) {
        out = out.paint_order(1).child(bubble(tip, w, h));
    }
    if picked {
        out = out.paint_order(2).child(el().absolute(-2.0, -2.0).size(w + 2.0, h + 2.0).radius(6.0).border(2.0, accent()));
        if !c.fixed {
            for angle in [Angle(true, true), Angle(false, true), Angle(false, false), Angle(true, false)] {
                out = out.child(grip::<H>(&c.key, angle, w, h));
            }
        }
    }
    out
}

fn grip<H: Host>(key: &str, angle: Angle, w: f32, h: f32) -> El {
    /// Хватать удобнее поле больше самой точки.
    const FIELD: f32 = 17.0;
    let Angle(left, top) = angle;
    let key = key.to_owned();
    el().key(format!("grip-{}{}", if top { "top" } else { "bottom" }, if left { "-left" } else { "-right" }))
        .absolute(if left { 0.0 } else { w - 2.0 } - FIELD / 2.0, if top { 0.0 } else { h - 2.0 } - FIELD / 2.0)
        .size(FIELD, FIELD)
        .center()
        .cursor(if left == top { Cursor::ResizeNwse } else { Cursor::ResizeNesw })
        .on_drag(move |s: &mut H, d, tx| s.desk().drag_chart(&key, Some(angle), d, tx))
        .child(el().size(GRIP, GRIP).radius(GRIP / 2.0).fill(accent()).border(1.0, white()))
}

/// Надпись диаграммы. Длинная обрывается многоточием, а не лезет на соседей.
fn words(l: &scene::Label) -> El {
    let [x, y, w, h] = l.rect;
    let lines = (h / (l.size * 1.3)).round().max(1.0) as usize;
    let align = match l.lean {
        Lean::Start => Align::Start,
        Lean::Center => Align::Center,
        Lean::End => Align::End,
    };
    let t = text(l.text.clone()).font(font(l.size, l.weight).features("'tnum' 1")).color(l.color).align(align).w_full();
    let t = if lines > 1 { t.wrap().max_lines(lines) } else { t.truncate() };
    let out = col().absolute(x, y).size(w, h).justify_center().child(t);
    if l.turn == 0.0 { out } else { out.rotate(l.turn) }
}

/// Подсказка: подпись точки, ряд и значение.
fn bubble(tip: &Tip, w: f32, h: f32) -> El {
    let wide =
        scene::width(&tip.title, 11.0, 400.0).max(scene::width(&tip.name, 12.0, 400.0) + scene::width(&tip.value, 12.0, 600.0) + 24.0).min(320.0)
            + 22.0;
    let high = if tip.title.is_empty() { 30.0 } else { 46.0 };
    let [x, y] = tip.at;
    let left = (x - wide / 2.0).clamp(4.0_f32.min(w - wide - 4.0), (w - wide - 4.0).max(4.0));
    let above = y - high - 10.0;
    let top = if above >= -high / 2.0 { above } else { (y + 14.0).min(h - high / 2.0) };
    let head = (!tip.title.is_empty()).then(|| text(tip.title.clone()).font(font(11.0, 400.0)).color(muted()).truncate());
    col()
        .absolute(left, top)
        .size(wide, high)
        .px(10.0)
        .gap(2.0)
        .justify_center()
        .radius(7.0)
        .fill(white())
        .border(1.0, Color::srgb(0xE4E4E7))
        .shadow(3.0, 12.0, Color::srgba(0x00000026))
        .children(head)
        .child(
            row()
                .w_full()
                .gap(7.0)
                .items_center()
                .child(canvas(Shape::new().rounded_rect([0.0, 0.0, 8.0, 8.0], 2.5, tip.color)).size(8.0, 8.0))
                .child(text(tip.name.clone()).font(font(12.0, 400.0)).color(ink()).grow(1.0).min_w(0.0).truncate())
                .child(text(tip.value.clone()).font(font(12.0, 600.0).features("'tnum' 1")).color(ink())),
        )
}
