//! Детали окна, одинаковые во всех приложениях. Цвета продукта приходят из `Theme`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use rune::tok::TextStyle;
use rune::{Align, Color, Cx, El, Icon, KeyEvent, Side, TextEdit, Tx, col, el, icon, row, text, text_input};

use crate::dates;
use crate::icloud::{Spot, extension};
use crate::google::drive::{Drive, Item, ROOT};
use crate::google::{ApiError, Side as GoogleSide, Status, Wish};
use crate::icons as ic;
use crate::lang::{find, is_russian, t};
use crate::tr;
use crate::library::{Body, Doc, Kind, Library, Notice, Offer};
use crate::updates::State;
use crate::shell::Shell;

pub const TITLEBAR: f32 = 52.0;
pub const SIDEBAR: f32 = 247.0;
pub const SEARCH_FIELD: &str = "search-field";
pub const TITLE_FIELD: &str = "title-field";
pub const LINK_FIELD: &str = "link-field";
pub const EDIT_MARK: &str = "edit-mark";

/// Значки файлов: мельче знак в углу листа уже не разобрать.
const FILE: f32 = 16.0;

pub const CLEAR: Color = Color::TRANSPARENT;

#[macro_export]
macro_rules! palette {
    ($($(#[$about:meta])* $name:ident = $value:expr;)*) => {$(
        $(#[$about])*
        pub fn $name() -> Color {
            $value
        }
    )*};
}

// `Color::srgb` не const, поэтому палитра собрана из функций.
palette! {
    ink = Color::srgb(0x1D1D1F);
    icon_ink = Color::srgb(0x48484A);
    muted = Color::srgb(0x6E6E73);
    hairline = Color::srgb(0xE4E4E7);
    panel = Color::srgb(0xF4F4F6);
    white = Color::srgb(0xFFFFFF);
    red = Color::srgb(0xC9342B);
    hover = Color::srgba(0x0000000D);
    /// Место, которое изменил помощник.
    edited = Color::srgba(0xFFC83D47);
}

/// В окне документы разных видов. Тогда редакторы не красят каждый себя, а выглядят одинаково серыми.
static PLAIN: AtomicBool = AtomicBool::new(false);

pub(crate) fn go_plain() {
    PLAIN.store(true, Ordering::Relaxed);
}

/// Свой цвет редактора или серый, если он в окне не один.
pub fn tone(own: u32, plain: u32) -> Color {
    Color::srgb(if PLAIN.load(Ordering::Relaxed) { plain } else { own })
}

/// Акцент серой гаммы.
pub const GRAPHITE: u32 = 0x3A3A3C;

/// Цвет продукта: зелёный у таблиц, синий у текстов, фиолетовый у заметок.
#[derive(Clone, Copy)]
pub struct Theme {
    pub accent: Color,
    /// Открытый документ в списке и выбранный пункт меню.
    pub selected: Color,
    /// Нажатая кнопка панели и значок на ней.
    pub pressed: Color,
    pub pressed_ink: Color,
}

impl Theme {
    /// Одна гамма на все виды документов.
    pub fn plain() -> Self {
        Self {
            accent: Color::srgb(GRAPHITE),
            selected: Color::srgb(0xE1E1E5),
            pressed: Color::srgb(0xE7E7EA),
            pressed_ink: ink(),
        }
    }
}

pub fn font(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight)
}

/// Невидимая метка у места `at` в тексте: до неё прокручивают, чтобы показать правку помощника.
pub fn edit_mark(field: El, at: Option<usize>) -> El {
    match at {
        Some(at) => field.line_widget(at, 0.01, el().key(EDIT_MARK)),
        None => field,
    }
}

/// Полка, документ и панель приложения вместе не помещаются: полка уступает место.
fn is_tight<S: Shell>(s: &S, cx: &Cx<S>) -> bool {
    s.has_aside() && cx.window_size().0 < 1100.0
}

/// Доступное место между полкой и панелью приложения.
pub fn editor_width<S: Shell>(s: &S, cx: &Cx<S>) -> f32 {
    let left = if s.library().sidebar && !is_tight(s, cx) { SIDEBAR } else { 0.0 };
    cx.window_size().0 - left - s.aside_width()
}

/// Из ширины редактора вычитаем отступы, кнопки окна и возврат скрытой полки.
pub fn toolbar_width<S: Shell>(s: &S, cx: &Cx<S>) -> f32 {
    let (left, right, show) = toolbar_insets(s, cx);
    editor_width(s, cx) - left - right - if show { 30.0 } else { 0.0 }
}

fn toolbar_insets<S: Shell>(s: &S, cx: &Cx<S>) -> (f32, f32, bool) {
    let trailing = cx.chrome_insets().trailing;
    let tight = is_tight(s, cx);
    let hidden = !s.library().sidebar;
    // В macOS слева остаются кнопки окна. В Windows они справа, поверх последней панели.
    let left = if (hidden || tight) && trailing == 0.0 { 82.0 } else { 12.0 };
    let right = if s.has_aside() { 12.0 } else { 12.0 + trailing };
    (left, right, hidden && !tight)
}

/// Собирает окно: боковая панель слева, `main` справа, поверх меню и вопрос об удалении.
pub fn frame<S: Shell>(s: &S, cx: &mut Cx<S>, main: El, menu: Option<El>) -> El {
    frame_with_outline(s, cx, main, menu, None)
}

/// Вложенные строки открытого документа. Редактор управляет раскрытием,
/// полка размещает стрелку в строке самого файла с учётом глубины папки.
pub struct Outline {
    pub toggle: El,
    pub rows: Option<El>,
}

impl Outline {
    fn attach(self, line: El, title: &str, indent: f32, top: f32) -> El {
        let open = self.rows.is_some();
        let label = if open { tr!("{}, expanded", title) } else { tr!("{}, collapsed", title) };
        let toggle = self.toggle.absolute(indent, top).size(24.0, 24.0).center()
            .role("button").label(label).child(chevron(open));
        let line = line.child(toggle);
        match self.rows {
            Some(rows) => col().w_full().gap(2.0).child(line).child(rows.pl(indent + TREE_STEP)),
            None => line,
        }
    }
}

pub fn frame_with_outline<S: Shell>(s: &S, cx: &mut Cx<S>, main: El, menu: Option<El>, outline: Option<Outline>) -> El {
    // Без этого текст, которому не задан цвет, рисуется белым.
    cx.foreground(ink());
    cx.focus_ring(2.0, 1.0, S::theme().accent.alpha(0.6));
    let now = cx.unix_ms();
    cx.wake_at_unix(dates::next_midnight(now));
    let mut root = row().w_full().h_full().fill(white());
    if s.library().sidebar && !is_tight(s, cx) {
        root = root.child(sidebar(s, now, outline));
    }
    root.child(main.grow(1.0).min_w(0.0).h_full())
        .children(s.aside(cx.chrome_insets().trailing))
        .children(menu)
        .children(settings_dialog(s))
        .children(delete_dialog(s))
        .children(clash_dialog(s))
        .children(review_dialog(s))
        .children(google_dialog(s))
        .children(copy_dialog(s))
        .children(server_dialog(s))
        .children(protected_numbers(s, cx.window_size().0))
        .children(folder_dialog(s, cx.window_size().1))
        .children(cleanup_dialog(s))
        .children(export_dialog(s))
        .children(notice_dialog(s))
        .children(updates_dialog(s))
        .children(s.library().dropping.then(|| drop_frame(S::theme())))
        .accepts_extensions(&S::Body::extensions())
        .on_drop_files(S::open_paths)
        .on_drop_hover(|s: &mut S, over, _| s.library_mut().dropping = over)
        .on_drop_rejected(|s: &mut S, _, _| {
            s.library_mut().notice = Some(Notice {
                title: tr!("Can’t open this kind of file").into(),
                lines: vec![tr!("{} opens {} files.", S::title(), kinds::<S>())],
            });
        })
}

/// «.xlsx and .csv»: форматы, которые приложение создаёт само.
fn kinds<S: Shell>() -> String {
    let own = |k: &Kind| [k.ext].into_iter().chain(k.copies.iter().chain(k.old).map(|(ext, _)| *ext)).map(|e| format!(".{e}")).collect::<Vec<_>>();
    let mut all: Vec<_> = S::Body::KINDS.iter().flat_map(own).collect();
    let last = all.pop().unwrap_or_default();
    if all.is_empty() { last } else { format!("{}{}{last}", all.join(", "), tr!(" and ")) }
}

pub fn icon_button<S: 'static>(
    theme: Theme,
    key: &'static str,
    label: &'static str,
    i: &'static Icon,
    on: bool,
    f: fn(&mut S, &mut Tx),
) -> El {
    let label = t(label);
    el().key(key)
        .size(28.0, 28.0)
        .radius(6.0)
        .center()
        .fill(if on { theme.pressed } else { CLEAR })
        .hover(if on { theme.pressed } else { hover() })
        .role("button")
        .label(label)
        .help(label)
        .on_press(f)
        .child(icon(i, 16.0).color(if on { theme.pressed_ink } else { icon_ink() }))
}

/// Кнопка выбора цвета: под значком полоска с текущим цветом.
pub fn swatch_button<S: 'static>(
    key: &'static str,
    label: &'static str,
    i: &'static Icon,
    c: Color,
    f: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let label = t(label);
    el().key(key)
        .size(28.0, 28.0)
        .radius(6.0)
        .hover(hover())
        .role("button")
        .label(label)
        .help(label)
        .on_press(f)
        .child(icon(i, 14.0).color(icon_ink()).absolute(7.0, 4.0))
        .child(el().absolute(7.0, 21.0).size(14.0, 3.0).radius(1.5).fill(c))
}

/// Кнопка с названием и стрелкой, открывающая список. В тесной панели название обрезается.
pub fn dropdown<S: 'static>(
    key: &'static str,
    label: &'static str,
    value: &'static str,
    f: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    row()
        .key(key)
        .shrink()
        .h(28.0)
        .px(8.0)
        .gap(4.0)
        .items_center()
        .radius(6.0)
        .hover(hover())
        .role("button")
        .label(t(label))
        .on_press(f)
        .child(text(t(value)).font(font(13.0, 500.0)).color(muted()).min_w(0.0).truncate())
        .child(icon(&ic::CHEVRON_DOWN, 12.0).color(muted()))
}

pub fn gap() -> El {
    el().w(10.0)
}

/// Панель инструментов с названием документа. Кнопки приложение добавляет само.
pub fn toolbar<S: Shell>(s: &S, cx: &Cx<S>) -> El {
    let (left, right, show) = toolbar_insets(s, cx);
    let lib = s.library();
    let mut bar = row()
        .w_full()
        .h(TITLEBAR)
        .pl(left)
        .pr(right)
        .gap(2.0)
        .items_center()
        .window_drag()
        .border_sides([0.0, 0.0, 1.0, 0.0], hairline());
    if show {
        bar = bar.child(icon_button(
            S::theme(),
            "show-sidebar",
            "Show Sidebar",
            &ic::LAYOUT_SIDEBAR,
            false,
            |s: &mut S, _| s.library_mut().sidebar = true,
        ));
    }
    let accent = S::theme().accent;
    let title = if lib.renaming {
        row().h(28.0).px(6.0).items_center().radius(6.0).border(1.0, accent).w_full().max_w(280.0).child(
            text_input(&lib.title, font(14.0, 600.0))
                .key(TITLE_FIELD)
                .single_line()
                .grow(1.0)
                .min_w(0.0)
                .label(tr!("Document Title"))
                .caret(accent, accent.alpha(0.25))
                .on_edit(|s: &mut S| &mut s.library_mut().title)
                .on_input_key(S::rename_key)
                .on_focus_change(|s: &mut S, on, tx| {
                    if !on {
                        s.library_mut().rename(tx.unix_ms());
                    }
                }),
        )
    } else if !lib.can_rename_google(lib.current) {
        let title = text(lib.doc().title.clone()).font(font(14.0, 600.0)).min_w(0.0).truncate();
        let mut line = row().key("title").px(7.0).gap(8.0).shrink().items_center().help(tr!("Rename this file in Google Drive."));
        if lib.google_read_only(lib.current) {
            line = line.child(text(tr!("Google Drive: read only")).font(font(12.0, 500.0)).color(muted()));
        }
        line.child(title)
    } else {
        row()
            .key("title")
            // Без сжатия длинное название налезает на кнопки справа.
            .shrink()
            .h(28.0)
            .px(7.0)
            .items_center()
            .radius(6.0)
            .hover(hover())
            .role("button")
            .label(tr!("Rename"))
            .help(tr!("Rename"))
            .on_press(S::start_rename)
            .child(text(lib.doc().title.clone()).font(font(14.0, 600.0)).min_w(0.0).truncate())
    };
    // Сначала уступает место название, и только у этого предела сжимается список стилей.
    bar.child(row().grow(1.0).flex_basis(0.0).min_w(48.0).child(title))
}

// --- Боковая панель -----------------------------------------------------------------------------

fn sidebar<S: Shell>(s: &S, now: i64, outline: Option<Outline>) -> El {
    let theme = S::theme();
    let lib = s.library();
    let head = row()
        .w_full()
        .h(TITLEBAR)
        .px(10.0)
        .gap(2.0)
        .items_center()
        .justify_end()
        .window_drag()
        .child(icon_button(theme, "hide-sidebar", "Hide Sidebar", &ic::LAYOUT_SIDEBAR, false, |s: &mut S, _| {
            s.library_mut().sidebar = false;
        }))
        .child(icon_button(theme, "settings", "Settings", &ic::SETTINGS, false, S::show_settings))
        .child(icon_button(theme, "new-doc", S::NEW_DOC, &ic::EDIT, false, S::new_doc));
    let search = row()
        .w_full()
        .h(28.0)
        .px(8.0)
        .gap(6.0)
        .items_center()
        .radius(7.0)
        .fill(Color::srgb(0xE7E7EA))
        .child(icon(&ic::SEARCH, 14.0).color(muted()))
        .child(
            text_input(&lib.search, font(13.0, 400.0))
                .key(SEARCH_FIELD)
                .single_line()
                .grow(1.0)
                .min_w(0.0)
                .label(tr!("Search"))
                .placeholder(tr!("Search"), muted())
                .caret(theme.accent, theme.accent.alpha(0.25))
                .on_edit(|s: &mut S| {
                    let lib = s.library_mut();
                    lib.more_results = 0;
                    &mut lib.search
                }),
        );
    let connected = lib.drive().is_some() || lib.icloud_tree().is_some() || lib.server_tree().is_some();
    let list = if connected && lib.search.text.trim().is_empty() { tree(s, outline) } else { found_list(s, now, outline) };
    let foot = row().w_full().h(36.0).px(16.0).gap(7.0).items_center();
    let foot = match &lib.problem {
        Some(p) => foot.key("problem").help(p.clone()).child(icon(&ic::ALERT_CIRCLE, 14.0).color(red())).child(
            text(p.clone()).font(font(12.0, 500.0)).color(red()).grow(1.0).min_w(0.0).truncate(),
        ),
        None => match lib.status() {
            Some(st) => {
                let place = lib.doc().file.as_ref().map(|l| l.spot()).or_else(|| lib.doc().upload.as_ref().map(|_| Spot::Server));
                let mark = match place {
                    Some(spot) => Mark::Symbol(cloud_mark(lib, spot)),
                    None if lib.doc().password_protected() && !lib.google.as_ref().is_some_and(|g| g.is_signing()) => Mark::Symbol(&ic::DEVICE_LAPTOP),
                    None => Mark::Drive,
                };
                cloud_status::<S>(st, mark, foot)
            },
            None => foot
                .child(icon(&ic::DEVICE_LAPTOP, 14.0).color(muted()))
                .child(text(tr!("On This Mac")).font(font(12.0, 400.0)).color(muted())),
        },
    };
    col()
        .w(SIDEBAR)
        .h_full()
        .fill(panel())
        .border_sides([0.0, 1.0, 0.0, 0.0], hairline())
        .child(head)
        .child(col().key("search").w_full().px(10.0).pb(10.0).child(search))
        .children(lib.partial_server_tree().then(|| {
            text(tr!("Open folders to load their contents. Search covers only loaded files."))
                .font(font(12.0, 400.0)).color(muted()).w_full().px(16.0).pb(8.0).wrap_anywhere()
        }))
        .child(col().key("documents").w_full().grow(1.0).min_h(0.0).scroll(rune::ScrollSpec::default()).child(list))
        .children(connect_buttons::<S>(lib))
        .children(update_button::<S>(lib))
        .child(col().key("foot").w_full().child(foot))
        .children(lib.drive().map(account_row::<S>))
}

/// Облачный диск, чьё дерево видно в панели.
struct Source<'a, S> {
    name: &'a str,
    drive: &'a Drive,
    /// Файлы, которые сейчас открываются.
    opening: &'a [String],
    mark: Mark,
    /// Документы на полке, разложенные по файлам. У книги с несколькими листами их несколько.
    shelved: HashMap<&'a str, Vec<usize>>,
    open: fn(&mut S, &str, &mut Tx),
    toggle: fn(&mut S, &str),
}

fn google<S: Shell>(s: &S) -> Option<Source<'_, S>> {
    let lib = s.library();
    let mut shelved: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, d) in lib.docs.iter().enumerate() {
        if let Some(l) = &d.link {
            shelved.entry(&l.file).or_default().push(i);
        }
    }
    Some(Source {
        name: tr!("Google Drive"),
        drive: lib.drive()?,
        opening: &lib.opening,
        mark: Mark::Drive,
        shelved,
        open: S::open_file,
        toggle: |s, id| s.library_mut().toggle(id),
    })
}

fn files<S: Shell>(s: &S, spot: Spot) -> Option<Source<'_, S>> {
    let lib = s.library();
    let mut shelved: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, d) in lib.docs.iter().enumerate() {
        if let Some(l) = d.file.as_ref().filter(|l| l.spot() == spot) {
            shelved.entry(&l.path).or_default().push(i);
        }
    }
    let (place, drive, mark) = match spot {
        Spot::Icloud => (&lib.icloud, lib.icloud_tree(), &ic::FILE_APPLE),
        Spot::Server => (&lib.server, lib.server_tree(), &ic::FILE_CLOUD),
    };
    let (place, drive) = (place.as_ref()?, drive?);
    Some(Source {
        name: place.name(),
        drive,
        opening: &place.opening,
        mark: Mark::Symbol(mark),
        shelved,
        open: S::open_placed_file,
        toggle: |s, id| s.library_mut().toggle_files(id),
    })
}

/// В отличие от обычных значков, фирменный знак не перекрашиваем при выделении.
#[derive(Clone, Copy)]
enum Mark {
    Drive,
    Symbol(&'static Icon),
}

impl Mark {
    fn draw(self, size: f32, ink: Color) -> El {
        match self {
            Self::Drive => ic::drive(size),
            Self::Symbol(i) => icon(i, size).color(ink),
        }
    }
}

/// Значок файла, которого ещё нет на полке. Когда виды документов разные, важнее вид, а не место:
/// где лежит файл, говорит заголовок раздела.
fn file_mark<B: Body>(f: &Item, place: Mark) -> (Mark, Color) {
    match f.kind.or_else(|| B::kind_of(&extension(&f.id))).and_then(|k| B::KINDS.get(k)?.icon) {
        Some((i, ink)) => (Mark::Symbol(i), Color::srgb(ink)),
        None => (place, muted()),
    }
}

/// Значок файла говорит и о том, где файл лежит: в Google, в iCloud, на сервере или только на этом Mac.
fn mark<B: Body>(d: &Doc<B>) -> Mark {
    if let Some((i, _)) = B::KINDS[d.kind()].icon {
        return Mark::Symbol(i);
    }
    match (&d.link, &d.file) {
        (Some(_), _) => Mark::Drive,
        (_, Some(l)) if l.spot() == Spot::Server => Mark::Symbol(&ic::FILE_CLOUD),
        (_, Some(_)) => Mark::Symbol(&ic::FILE_APPLE),
        _ => Mark::Symbol(&ic::FILE_TEXT),
    }
}

fn mark_icon((i, ink): (Mark, Color)) -> El {
    i.draw(FILE, ink)
}

/// Цвет вида документа, а если вид один, то `plain`.
fn kind_ink<B: Body>(d: &Doc<B>, plain: Color) -> Color {
    B::KINDS[d.kind()].icon.map_or(plain, |(_, ink)| Color::srgb(ink))
}

fn cloud_mark<B: Body>(lib: &Library<B>, spot: Spot) -> &'static Icon {
    match spot {
        Spot::Server => lib.service().map_or(&ic::CLOUD, |s| s.mark),
        Spot::Icloud => &ic::APPLE,
    }
}

/// Плоский список: всё подряд, пока облака не подключены, и результаты поиска.
fn found_list<S: Shell>(s: &S, now: i64, mut outline: Option<Outline>) -> El {
    /// Больше чужих строк за раз не просмотреть, а на диске могут быть тысячи файлов.
    const SHOWN: usize = 100;
    let lib = s.library();
    let mut list = col().w_full().gap(2.0).px(8.0);
    let mut none = true;
    // Пока облаков нет, все документы лежат здесь, и говорить об этом у каждого незачем.
    let sources = [google(s), files(s, Spot::Icloud), files(s, Spot::Server)];
    let marked = sources.iter().any(Option::is_some);
    for i in lib.found() {
        let d = &lib.docs[i];
        none = false;
        let on = i == lib.current;
        let line = doc_item::<S>(d, i, on, lib.menu_for.as_ref() == Some(&d.id), marked, now);
        list = list.child(if on && let Some(branch) = outline.take() {
            branch.attach(line.pl(28.0), &d.title, 0.0, 3.0)
        } else {
            line
        });
    }
    let q = lib.search.text.trim().to_lowercase();
    let mut more = false;
    for source in sources.into_iter().flatten() {
        let mut hits = source.drive.found(&q).filter(|f| !source.shelved.contains_key(f.id.as_str()));
        for f in hits.by_ref().take(SHOWN + lib.more_results) {
            none = false;
            list = list.child(remote_item(&source, f));
        }
        more |= hits.next().is_some();
    }
    if more {
        list = list.child(small_button::<S>("more-results", tr!("Show More"), |s, _| s.library_mut().more_results += SHOWN));
    }
    if none {
        let none = tr!("No {}s found", S::NOUN.to_lowercase());
        list = list.child(text(none).font(font(12.0, 400.0)).color(muted()).px(10.0).py(8.0));
    }
    list
}

/// Найденный файл, который ещё не открывали: вместо начала текста папка.
fn remote_item<S: Shell>(source: &Source<S>, f: &Item) -> El {
    let (id, open) = (f.id.clone(), source.open);
    let path = Some(source.drive.path(&id)).filter(|p| !p.is_empty()).unwrap_or(source.name.into());
    let opening = source.opening.contains(&id);
    col()
        .key(format!("file-{}", f.id))
        .w_full()
        .px(10.0)
        .py(7.0)
        .gap(3.0)
        .radius(8.0)
        .hover(hover())
        .role("button")
        .label(f.name.clone())
        .on_press(move |s: &mut S, tx: &mut Tx| open(s, &id, tx))
        .child(
            row()
                .w_full()
                .gap(6.0)
                .items_center()
                .child(text(f.name.clone()).font(font(13.0, 600.0)).grow(1.0).min_w(0.0).truncate())
                .child(mark_icon(file_mark::<S::Body>(f, source.mark))),
        )
        .child(
            text(if opening { tr!("Opening…").into() } else { path })
                .font(font(12.0, 400.0))
                .color(muted())
                .w_full()
                .min_w(0.0)
                .truncate(),
        )
}

// --- Дерево документов ----------------------------------------------------------------------------

fn tree<S: Shell>(s: &S, mut outline: Option<Outline>) -> El {
    let lib = s.library();
    let mut rows = Vec::new();
    let place = |spot, outline: &mut Option<Outline>| {
        let mut rows = Vec::new();
        let Some(source) = files(s, spot) else { return rows };
        rows.push(files_section::<S>(source.name, spot));
        if lib.is_locked(spot) {
            let again = tree_row("sign-in-again".into(), tr!("Sign In Again…"), 0, None, Mark::Symbol(&ic::ALERT_CIRCLE), red(), false);
            rows.push(again.role("button").on_press(S::connect_server));
        }
        if spot == Spot::Server && !lib.is_locked(spot) && let Some(why) = lib.files_trouble(spot) {
            rows.push(text(why).font(font(12.0, 400.0)).color(red()).w_full().px(10.0).py(6.0).wrap_anywhere());
        }
        roots(s, &source, lib.files_trouble(spot).is_some(), &mut rows, outline);
        rows
    };
    let local = |i: &usize| lib.docs[*i].link.is_none() && lib.docs[*i].file.is_none();
    let mut own: Vec<El> = (0..lib.docs.len()).filter(local).map(|i| shelf_row(s, i, lib.docs[i].title.clone(), 0, &mut outline)).collect();
    if !own.is_empty() {
        own.insert(0, section(tr!("On This Mac")));
    }
    let (cloud, server) = (place(Spot::Icloud, &mut outline), place(Spot::Server, &mut outline));
    // Сервер, ради которого сделано приложение, стоит первым.
    let parts = if lib.service().is_some() { [server, own, cloud] } else { [own, cloud, server] };
    rows.extend(parts.into_iter().flatten());
    if let Some(source) = google(s) {
        rows.push(section(source.name));
        roots(s, &source, source.drive.trouble.is_some(), &mut rows, &mut outline);
        if !source.drive.catalog {
            let pick = tree_row("pick-google".into(), tr!("Choose Files…"), 0, None, Mark::Symbol(&ic::PLUS), muted(), false)
                .help(tr!("Choose files in Google Drive"))
                .role("button");
            rows.push(pick.on_press(S::pick_google));
        }
        if lib.offer_catalog() {
            let connect = tree_row("connect-catalog".into(), tr!("Connect Catalog…"), 0, None, Mark::Symbol(&ic::FOLDER), muted(), false);
            rows.push(connect.role("button").on_press(S::connect_catalog));
        }
    }
    col().key("tree").role("tree").label(tr!("Documents")).w_full().gap(2.0).px(8.0).pb(8.0).children(rows)
}

/// Верхний уровень диска.
fn roots<S: Shell>(s: &S, source: &Source<S>, trouble: bool, rows: &mut Vec<El>, outline: &mut Option<Outline>) {
    let lib = s.library();
    let before = rows.len();
    branch(s, source, ROOT, 0, rows, outline);
    // Только что созданный файл в список ещё не попал, а удалённый в нём уже не появится.
    // Копия на этом Mac есть у обоих, поэтому терять их из виду нельзя.
    let mut lost: Vec<usize> =
        source.shelved.iter().filter(|(id, _)| !source.drive.has(id)).flat_map(|(_, docs)| docs.clone()).collect();
    lost.sort_unstable();
    rows.extend(lost.into_iter().map(|i| shelf_row(s, i, lib.docs[i].title.clone(), 0, outline)));
    if rows.len() == before {
        let empty = if trouble {
            tr!("Can’t list the files").to_owned()
        } else if source.drive.loaded {
            tr!("No {}s yet", S::NOUN.to_lowercase())
        } else {
            tr!("Loading…").to_owned()
        };
        rows.push(text(empty).font(font(12.0, 400.0)).color(muted()).px(10.0).py(6.0));
    }
}

fn branch<S: Shell>(s: &S, source: &Source<S>, folder: &str, level: usize, rows: &mut Vec<El>, outline: &mut Option<Outline>) {
    let lib = s.library();
    for f in source.drive.kids(folder) {
        let docs = source.shelved.get(f.id.as_str()).map_or(&[][..], Vec::as_slice);
        let open = source.drive.is_open(&f.id);
        match docs {
            _ if f.folder => {
                let mut line = fold_row(source, f, Mark::Symbol(&ic::FOLDER), S::theme().accent, open, level);
                if Spot::of(&f.id) == Spot::Server {
                    let id = f.id.clone();
                    line = line.on_secondary_press(move |s: &mut S, at, tx| s.folder_menu(&id, at, tx));
                }
                rows.push(line);
                if open {
                    if lib.deferred_folder(&f.id) {
                        let id = f.id.clone();
                        let label = if source.drive.busy { tr!("Loading…") } else { tr!("Refresh") };
                        let refresh = tree_row(format!("read-{id}"), label, level + 1, None, Mark::Symbol(&ic::REFRESH), muted(), false);
                        rows.push(refresh.role("button").on_press(move |s: &mut S, tx: &mut Tx| {
                            s.library_mut().reload_folder(&id);
                            tx.request_poll();
                        }));
                    }
                    branch(s, source, &f.id, level + 1, rows, outline);
                }
            }
            [] => {
                let (id, press) = (f.id.clone(), source.open);
                let (sign, ink) = file_mark::<S::Body>(f, source.mark);
                let mut line = tree_row(format!("file-{id}"), &f.name, level, None, sign, ink, false)
                    .on_press(move |s: &mut S, tx: &mut Tx| press(s, &id, tx));
                if source.opening.contains(&f.id) {
                    line = line.child(text(tr!("Opening…")).font(font(12.0, 400.0)).color(muted()));
                }
                rows.push(line);
            }
            [i] => rows.push(shelf_row(s, *i, lib.docs[*i].title.clone(), level, outline)),
            tabs => {
                let (sign, ink) = file_mark::<S::Body>(f, source.mark);
                rows.push(fold_row(source, f, sign, ink, open, level));
                if open {
                    for i in tabs {
                        // Имя файла уже стоит строкой выше.
                        let title = &lib.docs[*i].title;
                        let tab = title.strip_prefix(f.name.as_str()).and_then(|t| t.strip_prefix(" – "));
                        rows.push(shelf_row(s, *i, tab.unwrap_or(title).to_owned(), level + 1, outline));
                    }
                }
            }
        }
    }
}

/// У Google о входе говорит строка внизу, а у iCloud и сервера своего аккаунта в окне нет: меню у
/// заголовка.
fn files_section<S: Shell>(name: &str, spot: Spot) -> El {
    let (key, label, menu) = match spot {
        Spot::Icloud => ("icloud", tr!("iCloud options"), S::icloud_menu as Press<S>),
        Spot::Server => ("server", tr!("Server options"), S::server_menu as Press<S>),
    };
    section(name)
        .key(key)
        .items_center()
        .radius(6.0)
        .hover(hover())
        .role("button")
        .label(label)
        .on_press(menu)
        .child(el().grow(1.0))
        .child(icon(&ic::CHEVRON_DOWN, 12.0).color(muted()))
}

fn section(name: &str) -> El {
    row().w_full().px(10.0).pt(10.0).pb(3.0).child(text(name).font(font(11.0, 600.0)).color(muted()).min_w(0.0).truncate())
}

fn chevron(open: bool) -> El {
    icon(if open { &ic::CHEVRON_DOWN } else { &ic::CHEVRON_RIGHT }, 12.0).color(muted())
}

const TREE_STEP: f32 = 14.0;

fn tree_indent(level: usize) -> f32 {
    // Дальше отступ не растёт: названию нужно место.
    TREE_STEP * level.min(6) as f32
}

/// Строка дерева. `fold` это стрелка у того, что раскрывается.
fn tree_row(key: String, name: &str, level: usize, fold: Option<bool>, i: Mark, ink: Color, on: bool) -> El {
    let label = match fold {
        Some(true) => tr!("{}, expanded", name),
        Some(false) => tr!("{}, collapsed", name),
        None => name.to_owned(),
    };
    row()
        .key(key)
        .w_full()
        .h(28.0)
        .pl(6.0 + tree_indent(level))
        .pr(8.0)
        .gap(6.0)
        .items_center()
        .radius(7.0)
        .hover(hover())
        .role("treeitem")
        .label(label)
        .help(name)
        .child(el().size(12.0, 12.0).children(fold.map(chevron)))
        .child(i.draw(FILE, ink))
        .child(text(name).font(font(13.0, if on { 600.0 } else { 400.0 })).grow(1.0).min_w(0.0).truncate())
}

fn fold_row<S: Shell>(source: &Source<S>, f: &Item, i: Mark, ink: Color, open: bool, level: usize) -> El {
    let (id, toggle) = (f.id.clone(), source.toggle);
    tree_row(format!("fold-{id}"), &f.name, level, Some(open), i, ink, false)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            toggle(s, &id);
            tx.request_poll();
        })
}

/// Документ, который уже лежит на этом Mac.
fn shelf_row<S: Shell>(s: &S, i: usize, title: String, level: usize, outline: &mut Option<Outline>) -> El {
    let lib = s.library();
    let theme = S::theme();
    let d = &lib.docs[i];
    let id = d.id.clone();
    let on = i == lib.current;
    let under_menu = lib.menu_for.as_ref() == Some(&d.id);
    let line = tree_row(format!("doc-{id}"), &title, level, None, mark(d), kind_ink(d, if on { ink() } else { muted() }), on)
        .border(1.5, if under_menu { theme.accent } else { CLEAR })
        .on_press(move |s: &mut S, tx: &mut Tx| s.open_doc(i, tx))
        .on_secondary_press(move |s: &mut S, at, tx| s.doc_menu(&id, at, tx));
    if !on { return line; }
    let line = line.fill(theme.selected).hover(theme.selected);
    match outline.take() {
        Some(branch) => branch.attach(line, &title, tree_indent(level), 2.0),
        None => line,
    }
}

/// Предложения подключить облака. Каждое можно убрать крестиком, тогда остаётся пункт в меню File.
fn connect_buttons<S: Shell>(lib: &Library<S::Body>) -> Option<El> {
    let sign_in = lib.service().filter(|_| lib.server_tree().is_none()).map(|service| {
        let name = if lib.is_signing() { tr!("Waiting for the browser…").to_owned() } else { tr!("Sign in to {}", t(service.name)) };
        row()
            .key("sign-in-service")
            .w_full()
            .h(38.0)
            .px(12.0)
            .gap(9.0)
            .items_center()
            .radius(9.0)
            .fill(S::theme().accent)
            .role("button")
            .label(name.clone())
            .on_press(S::connect_server)
            .child(icon(service.mark, 17.0).color(white()))
            .child(text(name).font(font(13.0, 600.0)).color(white()).grow(1.0).min_w(0.0).truncate())
    });
    let button = |key: &'static str, name: &'static str, mark: Mark, offer: Offer, f: Press<S>| {
        let name = t(name);
        let hide = format!("hide-{key}");
        row()
            .key(format!("offer-{key}"))
            .w_full()
            .h(38.0)
            .pr(8.0)
            .items_center()
            .radius(9.0)
            .fill(white())
            .border(1.0, hairline())
            .shadow(1.0, 3.0, Color::srgba(0x00000014))
            .child(
                row()
                    .key(key)
                    .grow(1.0)
                    .h(36.0)
                    .pl(12.0)
                    .gap(9.0)
                    .items_center()
                    .radius(8.0)
                    .role("button")
                    .label(name)
                    .help(name)
                    .on_press(f)
                    .child(mark.draw(17.0, icon_ink()))
                    .child(text(name).font(font(13.0, 500.0))),
            )
            .child(
                el().key(hide)
                    .size(22.0, 22.0)
                    .radius(5.0)
                    .center()
                    .hover(hover())
                    .role("button")
                    .label(tr!("Hide {}", name))
                    .help(tr!("Hide. You can still connect in Settings."))
                    .on_press(move |s: &mut S, _: &mut Tx| s.library_mut().hide_offer(offer))
                    .child(icon(&ic::X, 13.0).color(muted())),
            )
    };
    let list: Vec<_> = [
        (lib.has_icloud() && lib.icloud_tree().is_none(), "connect-icloud", "Connect iCloud", Mark::Symbol(&ic::APPLE), Offer::Icloud, S::connect_icloud as Press<S>),
        (lib.can_connect(), "connect-google", "Connect Google Drive", Mark::Drive, Offer::Google, S::pick_google),
    ]
    .into_iter()
    .filter(|(can, .., offer, _)| *can && !lib.is_offer_hidden(*offer))
    .map(|(_, key, name, mark, offer, f)| button(key, name, mark, offer, f))
    .collect();
    let list: Vec<_> = sign_in.into_iter().chain(list).collect();
    (!list.is_empty()).then(|| col().key("connect").w_full().px(10.0).pt(8.0).pb(2.0).gap(6.0).children(list))
}

/// Подключённый аккаунт. Если с ним что-то не так, строка говорит об этом и помогает исправить.
fn account_row<S: Shell>(d: &Drive) -> El {
    let line = row()
        .key("account")
        .w_full()
        .h(42.0)
        .px(15.0)
        .gap(8.0)
        .items_center()
        .border_sides([1.0, 0.0, 0.0, 0.0], hairline())
        .hover(hover())
        .role("button")
        .child(ic::drive(16.0));
    let says = |t: &str, ink: Color| text(t).font(font(12.0, 500.0)).color(ink).grow(1.0).min_w(0.0).truncate();
    match &d.trouble {
        Some(ApiError::SignIn) => line
            .label(tr!("Sign in to Google again"))
            .help(tr!("Sign in to Google again"))
            .on_press(S::sign_in_google)
            .child(says(tr!("Sign in to Google again"), red())),
        Some(ApiError::Missing | ApiError::CopyRestricted | ApiError::Denied(_) | ApiError::Refused(_)) => line
            .label(tr!("Can’t list the files"))
            .help(tr!("Can’t list the files"))
            .on_press(|s: &mut S, tx: &mut Tx| {
                s.library_mut().drive_trouble();
                tx.request_poll();
            })
            .child(says(tr!("Can’t list the files"), red())),
        // Без сети дерево остаётся на месте, а о самом документе говорит строка выше.
        None | Some(ApiError::Offline | ApiError::Busy) => {
            let name = if d.account.is_empty() { tr!("Google Drive") } else { &d.account };
            line.label(tr!("Google account {}", name))
                .help(tr!("Open Google Drive account menu"))
                .on_press(S::account_menu)
                .child(says(name, ink()))
                .child(icon(&ic::CHEVRON_DOWN, 12.0).color(muted()))
        }
    }
}

/// Что с документом в облаке. Нажатие рассказывает подробнее или чинит связь.
fn cloud_status<S: Shell>(st: Status, mark: Mark, foot: El) -> El {
    let ink = if st.bad { red() } else { muted() };
    let foot = foot
        .key("cloud-status")
        .help(st.text.clone())
        .child(if st.bad { icon(&ic::ALERT_CIRCLE, 14.0).color(ink) } else { mark.draw(14.0, ink) })
        .child(text(st.text.clone()).font(font(12.0, 400.0)).color(ink).grow(1.0).min_w(0.0).truncate());
    if !st.more {
        return foot;
    }
    foot.hover(hover()).role("button").label(st.text).on_press(|s: &mut S, tx: &mut Tx| {
        s.library_mut().status_press();
        tx.request_poll();
    })
}

/// `under_menu`: рамка показывает, к какому документу относится открытое контекстное меню.
fn doc_item<S: Shell>(d: &Doc<S::Body>, i: usize, on: bool, under_menu: bool, marked: bool, now: i64) -> El {
    let id = d.id.clone();
    let theme = S::theme();
    let preview = d.preview();
    let preview = if preview.is_empty() { tr!("Empty {}", S::NOUN.to_lowercase()) } else { preview };
    col()
        .key(format!("doc-{}", d.id))
        .w_full()
        .px(10.0)
        .py(7.0)
        .gap(3.0)
        .radius(8.0)
        .fill(if on { theme.selected } else { CLEAR })
        .hover(if on { theme.selected } else { hover() })
        .border(1.5, if under_menu { theme.accent } else { CLEAR })
        .role("button")
        .label(d.title.clone())
        .on_press(move |s: &mut S, tx: &mut Tx| s.open_doc(i, tx))
        .on_secondary_press(move |s: &mut S, at, tx| s.doc_menu(&id, at, tx))
        .child(
            row()
                .w_full()
                .gap(6.0)
                .items_center()
                .child(text(d.title.clone()).font(font(13.0, 600.0)).grow(1.0).min_w(0.0).truncate())
                .children((marked || S::Body::KINDS.len() > 1).then(|| mark_icon((mark(d), kind_ink(d, muted()))))),
        )
        .child(
            row()
                .w_full()
                .gap(6.0)
                // У пустого документа, который ещё не правили, даты нет.
                .children((d.modified > 0).then(|| text(dates::label(d.modified, now)).font(font(12.0, 400.0))))
                .child(text(preview).font(font(12.0, 400.0)).color(muted()).grow(1.0).min_w(0.0).truncate()),
        )
}

// --- Меню, вопрос и плашка --------------------------------------------------------------------------

/// Черта между группами пунктов.
pub fn menu_line() -> El {
    el().w_full().h(1.0).my(4.0).fill(hairline())
}

/// Всплывающий список под кнопкой `anchor`.
pub fn menu<S: 'static>(list: El, anchor: &'static str, dismiss: fn(&mut S)) -> El {
    list.key("menu")
        // Русские названия длиннее.
        .w(if is_russian() { 216.0 } else { 168.0 })
        .padding(5.0)
        .radius(9.0)
        .fill(white())
        .border(1.0, hairline())
        .shadow(6.0, 24.0, Color::srgba(0x0000002E))
        .role("menu")
        .modal(true, dismiss)
        .anchored(anchor, Side::Bottom, Align::Start, 5.0)
}

pub fn menu_item<S: 'static>(
    theme: Theme,
    name: &str,
    on: bool,
    dot: Option<Color>,
    f: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    // Ключ одинаков на всех языках: по нему пункт находят тесты и снимки.
    let shown = if is_russian() { find(name).unwrap_or(name) } else { name };
    debug_assert!(!is_russian() || find(name).is_some() || shown.chars().any(|c| matches!(c, 'А'..='я')), "нет перевода: {name}");
    let dot = dot.map(|c| el().size(14.0, 14.0).radius(7.0).fill(c).border(1.0, Color::srgba(0x00000026)));
    row()
        .key(format!("item-{name}"))
        .w_full()
        .h(28.0)
        .px(9.0)
        .gap(8.0)
        .items_center()
        .radius(5.0)
        .fill(if on { theme.selected } else { CLEAR })
        .hover(if on { theme.selected } else { hover() })
        .role("menuitem")
        .label(shown.to_owned())
        .on_press(f)
        .children(dot)
        .child(text(shown).font(font(13.0, 400.0)))
}

pub type Press<S> = fn(&mut S, &mut Tx);

pub fn dialog_button<S: 'static>(key: &'static str, label: &'static str, fill: Color, ink: Color, f: Press<S>) -> El {
    let label = t(label);
    el().key(key)
        .h(30.0)
        .px(14.0)
        .center()
        .radius(7.0)
        .fill(fill)
        .focusable(true)
        .press_on_return()
        .role("button")
        .label(label)
        .on_press(f)
        .child(text(label).font(font(13.0, 500.0)).color(ink))
}

/// Окошко поверх затемнённого окна: заголовок, пояснения и кнопки.
fn dialog<S: 'static>(
    key: &'static str,
    title: String,
    lines: Vec<String>,
    dismiss: fn(&mut S),
    buttons: Vec<El>,
) -> El {
    dialog_with(key, title, lines, None, dismiss, buttons)
}

/// `extra` стоит между пояснениями и кнопками.
fn dialog_with<S: 'static>(
    key: &'static str,
    title: String,
    lines: Vec<String>,
    extra: Option<El>,
    dismiss: fn(&mut S),
    buttons: Vec<El>,
) -> El {
    let line = |t: String| text(t).font(font(13.0, 400.0)).color(muted()).w_full().wrap_anywhere();
    // Самое низкое окно всё равно вмещает окошко целиком, длинный список прокручивается.
    let lines = col().w_full().gap(8.0).max_h(240.0).scroll(rune::ScrollSpec::default()).children(lines.into_iter().map(line));
    // Под русские пояснения OAuth и три действия с несохранённой копией.
    let width = if matches!(key, "google-dialog" | "google-cleanup") { 410.0 } else { 340.0 };
    modal(key, width, title, dismiss, std::iter::once(lines).chain(extra).collect(), buttons)
}

/// Каркас окошка: заголовок, содержимое и кнопки справа внизу.
fn modal<S: 'static>(key: &'static str, width: f32, title: String, dismiss: fn(&mut S), body: Vec<El>, buttons: Vec<El>) -> El {
    let panel = col()
        .key(key)
        .w(width)
        .padding(20.0)
        .gap(8.0)
        .radius(12.0)
        .fill(white())
        .shadow(12.0, 40.0, Color::srgba(0x00000040))
        .role("alertdialog")
        .label(title.clone())
        .modal(true, dismiss)
        .child(text(title).font(font(14.0, 600.0)).w_full().wrap_anywhere())
        .children(body)
        .child(row().key("buttons").w_full().pt(8.0).gap(8.0).justify_end().children(buttons));
    el().key(format!("scrim-{key}"))
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .center()
        .fill(Color::srgba(0x00000033))
        .child(panel)
}

fn delete_dialog<S: Shell>(s: &S) -> Option<El> {
    let lib = s.library();
    let doc = &lib.docs[lib.position(lib.confirm_delete.as_ref()?)?];
    let line = if doc.link.is_some() {
        tr!("Only the copy on this Mac is removed, together with any changes that haven’t reached Google. The file in Google stays.").to_owned()
    } else if let Some(l) = &doc.file {
        match l.spot() {
            Spot::Icloud => tr!("Only {}’s own copy is removed. The file in iCloud stays.", S::title()),
            Spot::Server => tr!("Only {}’s own copy is removed. The file on the server stays.", S::title()),
        }
    } else {
        tr!("The {} file stays there until you empty it.", S::NOUN.to_lowercase())
    };
    Some(dialog(
        "delete-dialog",
        tr!("Move “{}” to the Trash?", doc.title),
        vec![line],
        |s: &mut S| s.library_mut().confirm_delete = None,
        vec![
            dialog_button::<S>("cancel-delete", "Cancel", Color::srgb(0xEDEDF0), ink(), |s, _| {
                s.library_mut().confirm_delete = None;
            }),
            dialog_button::<S>("confirm-delete", "Move to Trash", red(), white(), S::delete_doc),
        ],
    ))
}

/// Закрытие вопроса ничего не решает: можно сначала прочитать правки,
/// а потом вернуться к выбору через строку состояния.
fn review_dialog<S: Shell>(s: &S) -> Option<El> {
    let d = s.library().doc();
    if !d.reviewing() { return None; }
    let line = |t: String| text(t).font(font(13.0, 400.0)).color(muted()).w_full().wrap_anywhere();
    let detail = if d.file.is_some() || d.link.is_some() || d.upload.is_some() {
        tr!("Sync is paused. Accept to resume with these changes. Restoring the previous version also undoes your edits since the reply began.")
    } else {
        tr!("Restoring the previous version also undoes your edits since the reply began.")
    };
    let body = col().w_full().gap(8.0).max_h(210.0).scroll(rune::ScrollSpec::default())
        .child(line(tr!("“{}” has unfinished changes. They’re only on this computer.", d.title)))
        .child(line(detail.into()))
        .child(line(tr!("To decide later, choose Review unfinished changes at the bottom of the sidebar.").into()));
    Some(modal(
        "review", 430.0, tr!("The assistant didn’t finish").into(),
        |s: &mut S| s.library_mut().doc_mut().show_review(false), vec![body],
        vec![
            dialog_button::<S>("review-later", "Later", Color::srgb(0xEDEDF0), ink(), |s, _| {
                s.library_mut().doc_mut().show_review(false);
            }),
            dialog_button::<S>("review-restore", "Restore Previous", Color::srgb(0xEDEDF0), ink(), |s, tx| {
                s.settle(tx);
                s.library_mut().decide(false);
                s.enter(tx);
                tx.request_poll();
            }),
            dialog_button::<S>("review-accept", "Accept Changes", S::theme().accent, white(), |s, tx| {
                s.settle(tx);
                s.library_mut().decide(true);
                tx.request_poll();
            }),
        ],
    ))
}

/// Документ поправили и здесь, и в облаке.
fn clash_dialog<S: Shell>(s: &S) -> Option<El> {
    let lib = s.library();
    let in_file = lib.has_file_clash();
    let on_server = lib.doc().file.as_ref().is_some_and(|l| l.spot() == Spot::Server);
    let mut lines = vec![if on_server {
        tr!("The document was changed here and on the server. Which version should stay?").to_owned()
    } else if in_file {
        tr!("The document was changed here and in iCloud. Which version should stay?").to_owned()
    } else {
        tr!("The same place was changed here and in Google. Which version should stay?").to_owned()
    }];
    let clashes = if in_file { &[] } else { lib.clash()? };
    lines.extend(clashes.iter().take(20).cloned());
    if clashes.len() > 20 {
        lines.push(tr!("And {} more.", clashes.len() - 20));
    }
    Some(dialog(
        "clash",
        tr!("Changes to “{}” clash", lib.doc().title),
        lines,
        |s: &mut S| s.library_mut().postpone(),
        vec![
            dialog_button::<S>("use-theirs", if on_server { "Use the Server’s" } else if in_file { "Use iCloud’s" } else { "Use Google’s" }, Color::srgb(0xEDEDF0), ink(), |s, tx| {
                s.answer(GoogleSide::Google, tx);
            }),
            dialog_button::<S>("keep-mine", "Keep Mine", S::theme().accent, white(), |s, tx| {
                s.answer(GoogleSide::Mine, tx);
            }),
        ],
    ))
}

fn export_dialog<S: Shell>(s: &S) -> Option<El> {
    let lib = s.library();
    let id = lib.controls.ask_export.as_ref()?;
    let title = &lib.docs[lib.position(id)?].title;
    Some(dialog("google-export", tr!("Export this local copy?").into(), vec![
        title.clone(),
        tr!("This copy is disconnected. Google Drive can’t check permissions. Export only if you have permission to keep a separate file.").into(),
    ], |s: &mut S| s.library_mut().controls.ask_export = None, vec![
        dialog_button::<S>("cancel-export", "Cancel", Color::srgb(0xEDEDF0), ink(), |s, _| s.library_mut().controls.ask_export = None),
        dialog_button::<S>("allow-export", "I have permission", S::theme().accent, white(), |s, tx| {
            if let Some(id) = s.library_mut().controls.ask_export.take() {
                s.choose_export(id, tx);
            }
        }),
    ]))
}

fn copy_dialog<S: Shell>(s: &S) -> Option<El> {
    let (_, title) = s.library().controls.ask_copy.as_ref()?;
    let cancel = |s: &mut S| s.library_mut().controls.ask_copy = None;
    Some(dialog("google-offline", tr!("Keep an offline copy?").into(), vec![
        title.clone(),
        tr!("This shared file will be stored on this computer. Continue only if the owner has allowed offline storage.").into(),
    ], cancel, vec![
        dialog_button::<S>("cancel-copy", "Cancel", Color::srgb(0xEDEDF0), ink(), |s, _| s.library_mut().controls.ask_copy = None),
        dialog_button::<S>("allow-copy", "I have permission", S::theme().accent, white(), |s, tx| {
            s.library_mut().confirm_copy();
            tx.request_poll();
        }),
    ]))
}

/// Объяснение перед входом в Google: что откроется, к чему приложение получит доступ и где это хранится.
/// Правила Google требуют показать его в самом приложении и до согласия.
fn google_dialog<S: Shell>(s: &S) -> Option<El> {
    let lib = s.library();
    let (app, noun) = (S::title(), S::NOUN.to_lowercase());
    let title_of = |id: &str| lib.position(id).map_or("", |i| &lib.docs[i].title);
    let access = tr!("{} can open, change and rename only the files you choose and the ones it creates. It can’t see the rest of your Drive.", app);
    let wish = lib.asking.as_ref()?;
    let catalog = lib.catalog() || *wish == Wish::Catalog;
    let (access, copies) = if catalog {
        (
            tr!("Google will let {} see the names and metadata of all files in your Drive and read and edit all your Google Docs and Sheets.", app),
            S::catalog_copies().to_owned(),
        )
    } else {
        (access, S::google_copies().to_owned())
    };
    let (title, lines) = match wish {
        Wish::Catalog => (
            tr!("Connect Google Drive Catalog").to_owned(),
            vec![access, copies, tr!("Sign out of Google to return to choosing individual files.").to_owned()],
        ),
        Wish::Pick => (
            tr!("Connect Google Drive").to_owned(),
            vec![tr!("Your browser will open. Sign in to Google, allow access and choose the {}s to edit here.", noun), access, copies],
        ),
        Wish::Upload(id) => (
            tr!("Save “{}” to Google Drive", title_of(id.as_str())),
            vec![tr!("Your browser will open. Sign in to Google and allow access. {} then creates the file in your Drive.", app), access, copies],
        ),
        Wish::SignIn => (
            tr!("Sign in to Google again").to_owned(),
            vec![tr!("Google asks for this from time to time. Your browser will open. Changes made here in the meantime are sent afterwards.").to_owned(), access, copies],
        ),
        Wish::Again(file) => {
            let of = |d: &&Doc<S::Body>| d.link.as_ref().is_some_and(|l| l.file == *file);
            let title = lib.docs.iter().find(of).map_or("", |d| &d.title);
            (
                tr!("Choose “{}” again", title),
                vec![
                    tr!("Google doesn’t let {} open this file. It may have been deleted, or access to it ended.", app),
                    tr!("If it’s still in your Drive, choose it in the browser window that opens. The copy on this Mac stays either way.").to_owned(),
                    access,
                    copies,
                ],
            )
        }
    };
    let mut extra = col().w_full().gap(8.0).child(privacy_link::<S>());
    if *wish == Wish::Pick && lib.offer_catalog() {
        extra = extra.child(small_button::<S>("catalog-instead", tr!("Connect Catalog…"), S::connect_catalog));
    } else if *wish == Wish::Catalog && lib.drive().is_none() {
        extra = extra.child(small_button::<S>("picker-instead", tr!("Choose Files…"), S::pick_google));
    }
    Some(dialog_with(
        "google-dialog",
        title,
        lines,
        Some(extra),
        |s: &mut S| s.library_mut().asking = None,
        vec![
            dialog_button::<S>("cancel-google", "Cancel", Color::srgb(0xEDEDF0), ink(), |s, _| s.library_mut().asking = None),
            dialog_button::<S>("open-google", "Open Browser", S::theme().accent, white(), S::proceed_google),
        ],
    ))
}

fn privacy_link<S: Shell>() -> El {
    let name = tr!("Privacy policy");
    let shown = text(name).font(font(13.0, 500.0)).color(S::theme().accent);
    row().key("privacy").items_center().role("link").label(name).on_press(S::show_privacy).child(shown)
}

fn cleanup_dialog<S: Shell>(s: &S) -> Option<El> {
    let lib = s.library();
    if !lib.controls.reviewing || lib.controls.check_later { return None; }
    if let Some(warning) = &lib.controls.sign_out_warning {
        return Some(dialog("google-cleanup", tr!("Check Google access").into(), vec![
            warning.clone(),
            tr!("After checking Google and removing the saved sign-in, confirm below. You can keep working locally and return to Google in Settings.").into(),
        ], |s: &mut S| s.library_mut().controls.check_later = true, vec![
            dialog_button::<S>("check-later", "Later", Color::srgb(0xEDEDF0), ink(), |s, _| s.library_mut().controls.check_later = true),
            dialog_button::<S>("confirm-google-check", "I checked access", S::theme().accent, white(), |s, tx| {
                s.library_mut().acknowledge_sign_out(tx.unix_ms());
                tx.request_poll();
            }),
        ]));
    }
    let cancel = |s: &mut S| s.library_mut().cancel_cleanup();
    let mut buttons = Vec::new();
    if !lib.controls.expired && !lib.controls.committed {
        buttons.push(dialog_button::<S>("cancel-sign-out", "Cancel", Color::srgb(0xEDEDF0), ink(), |s, _| s.library_mut().cancel_cleanup()));
    }
    let (title, lines) = if let Some(d) = lib.next_copy() {
        buttons.push(dialog_button::<S>("skip-copy", "Skip", Color::srgb(0xEDEDF0), ink(), |s, _| {
            let lib = s.library_mut();
            if let Some(id) = lib.next_copy().map(|d| d.id.clone()) {
                lib.decide_copy(&id, false);
            }
        }));
        buttons.push(dialog_button::<S>("export-copy", "Export…", S::theme().accent, white(), |s, tx| {
            if let Some(id) = s.library().next_copy().map(|d| d.id.clone()) {
                s.export_doc(id, tx);
            }
        }));
        (tr!("Save your changes?").to_owned(), vec![
            d.title.clone(),
            tr!("This copy may contain changes that aren’t in Google. Export it before removal. If you skip it, those changes will be lost when you confirm removal.").into(),
        ])
    } else {
        let expired = lib.controls.expired;
        if (expired || lib.controls.committed) && lib.skipped() > 0 {
            buttons.push(dialog_button::<S>("review-copies", "Review", Color::srgb(0xEDEDF0), ink(), |s, _| s.library_mut().cancel_cleanup()));
        }
        let mut lines = vec![tr!("Copies to delete permanently from this library, including disconnected copies: {}. Originals in Google and exported files stay where they are.", lib.docs.iter().filter(|d| d.google_origin()).count())];
        if lib.skipped() > 0 {
            lines.push(tr!("Skipped without exporting: {}. Any local changes in them will be lost.", lib.skipped()));
        }
        if !expired {
            lines.push(tr!("Revoking access may sign you out of this app on other devices too.").into());
        }
        buttons.push(dialog_button::<S>("confirm-sign-out", "Delete Copies", red(), white(), |s, tx| s.remove_google_copies(true, tx)));
        let title = if expired { tr!("Delete the remaining copies?") } else { tr!("Sign out of Google?") };
        (title.to_owned(), lines)
    };
    Some(dialog("google-cleanup", title, lines, cancel, buttons))
}

fn protected_numbers<S: Shell>(s: &S, width: f32) -> Option<El> {
    use crate::numbers_lock::{cancel, submit};
    if let Some((i, error)) = s.library().book_error() {
        fn later<S: Shell>(s: &mut S) {
            if let Some((i, _)) = s.library().book_error() {
                s.library_mut().docs[i].locked.as_mut().unwrap().show = false;
            }
        }
        let line = |value: String| text(value).font(font(13.0, 400.0)).w_full().wrap_anywhere();
        let body = vec![
            line(s.library().docs[i].title.clone()), line(error.to_owned()),
            line(tr!("Discarding edits closes the spreadsheet and loses unsaved changes.").into()),
            dialog_button("numbers-discard", "Discard Edits", white(), red(), |s: &mut S, tx| {
                if let Some((i, _)) = s.library().book_error() {
                    let id = s.library().docs[i].id.clone();
                    s.library_mut().docs[i].locked = None;
                    s.forget(&id, tx);
                }
            }),
        ];
        return Some(modal("numbers-failed", (width - 28.0).clamp(260.0, 384.0), tr!("Can’t save").into(),
            later::<S>, body, vec![
                dialog_button("numbers-later", "Cancel", Color::srgb(0xEDEDF0), ink(), |s: &mut S, _| later(s)),
                dialog_button("numbers-retry", "Try Again", S::theme().accent, white(), |s: &mut S, tx| {
                    if let Some((i, _)) = s.library().book_error() {
                        s.library_mut().docs[i].locked.as_mut().unwrap().retry();
                        tx.request_poll();
                    }
                }),
            ]));
    }
    let prompt = s.library().protected.front()?;
    let accent = S::theme().accent;
    let mut body = vec![
        text(prompt.title.clone()).font(font(13.0, 500.0)).w_full().truncate().help(prompt.title.clone()),
        text(tr!("Edits are saved in the original with the same password. Enter it again after restarting the app."))
            .font(font(13.0, 400.0)).w_full().wrap_anywhere(),
    ];
    let mut buttons = vec![dialog_button("numbers-cancel", "Cancel", Color::srgb(0xEDEDF0), ink(), |s: &mut S, tx| {
        cancel(s);
        tx.blur();
    })];
    if prompt.busy() {
        body.push(text(tr!("Opening spreadsheet…")).font(font(13.0, 400.0)).color(muted()));
    } else {
        let field = text_input(&prompt.input, font(14.0, 400.0))
            .key("numbers-password").secure().single_line().grow(1.0).min_w(0.0)
            .label(tr!("Password")).placeholder(tr!("Password"), muted())
            .caret(accent, accent.alpha(0.25))
            .on_edit(|s: &mut S| &mut s.library_mut().protected.front_mut().unwrap().input)
            .on_input_key(|s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
                match ev.key {
                    rune::Key::Enter => submit(s, tx),
                    rune::Key::Escape => { cancel(s); tx.blur(); }
                    _ => return false,
                }
                true
            });
        body.push(row().w_full().h(34.0).px(9.0).items_center().radius(7.0).fill(white()).border(1.0, hairline()).child(field));
        if let Some(error) = &prompt.error {
            body.push(text(error.clone()).key("numbers-error").font(font(13.0, 400.0)).color(red()).w_full().wrap_anywhere());
        }
        buttons.push(dialog_button("numbers-open", "Unlock", accent, white(), submit::<S>));
    }
    Some(modal("numbers-unlock", (width - 28.0).clamp(260.0, 384.0),
        tr!("Password for Numbers spreadsheet").into(), cancel::<S>, body, buttons))
}

fn notice_dialog<S: Shell>(s: &S) -> Option<El> {
    /// Столько строк ещё прочтут, а у книги на сотню листов их может быть сколько угодно.
    const SHOWN: usize = 60;
    let notice = s.library().notice.as_ref()?;
    let mut lines: Vec<String> = notice.lines.iter().take(SHOWN).cloned().collect();
    if notice.lines.len() > SHOWN {
        lines.push(tr!("And {} more.", notice.lines.len() - SHOWN));
    }
    let close = dialog_button::<S>("close-notice", "OK", S::theme().accent, white(), |s, _| {
        s.library_mut().notice = None;
    });
    let dismiss = |s: &mut S| s.library_mut().notice = None;
    Some(dialog("notice", notice.title.clone(), lines, dismiss, vec![close]))
}

/// Готовое обновление. Крестика нет: кто не нажмёт, получит его при следующем запуске.
fn update_button<S: Shell>(lib: &Library<S::Body>) -> Option<El> {
    let version = lib.updates.as_ref()?.ready()?;
    let label = tr!("Restart to update to {}", version);
    let button = row()
        .key("restart-update")
        .w_full()
        .h(38.0)
        .px(12.0)
        .gap(9.0)
        .items_center()
        .radius(9.0)
        .fill(S::theme().accent)
        .role("button")
        .label(label.clone())
        .help(tr!("{} saves your work, closes and opens again. If you just quit, it updates then.", S::title()))
        .on_press(S::restart_to_update)
        .child(icon(&ic::REFRESH, 16.0).color(white()))
        .child(text(label).font(font(13.0, 500.0)).color(white()).grow(1.0).min_w(0.0).truncate());
    Some(col().key("update").w_full().px(10.0).pt(8.0).pb(2.0).child(button))
}

/// Настройки: откуда берутся документы и как ведёт себя само приложение. То, что делают с открытым
/// документом, живёт в меню «More».
fn settings_dialog<S: Shell>(s: &S) -> Option<El> {
    let lib = s.library();
    if !lib.settings {
        return None;
    }
    let head = |name: &'static str| text(name).font(font(11.0, 600.0)).color(muted()).pt(6.0);
    let mut body = col().w_full().gap(2.0).max_h(300.0).scroll(rune::ScrollSpec::default());
    body = body.child(head(tr!("Documents"))).child(settings_row(Some(icon(&ic::DEVICE_LAPTOP, 16.0)), tr!("Files on this Mac"), None).child(
        small_button::<S>("settings-import", tr!("Import…"), |s, tx| {
            s.library_mut().settings = false;
            s.import(tx);
        }),
    ));
    let cloud = lib.has_icloud().then(|| {
        let on = lib.icloud_tree().is_some();
        let row = settings_row(Some(icon(&ic::APPLE, 16.0)), "iCloud", on.then(|| (tr!("Connected"), muted())));
        row.child(if on {
            small_button::<S>("settings-icloud", tr!("Disconnect"), |s, _| s.library_mut().disconnect(Spot::Icloud))
        } else {
            small_button::<S>("settings-icloud", tr!("Connect"), S::connect_icloud)
        })
    });
    let server = lib.server.as_ref().map(|server| {
        let on = lib.server_tree().is_some();
        let trouble = on && lib.files_trouble(Spot::Server).is_some();
        let named = lib.service();
        let user = server.user();
        let about = match named {
            _ if lib.is_locked(Spot::Server) => (tr!("Sign In Again…"), red()),
            _ if trouble => (tr!("Can’t open the server"), red()),
            Some(_) => (user.as_str(), muted()),
            None => (server.name(), muted()),
        };
        let name = named.map_or(tr!("WebDAV server"), |s| t(s.name));
        let row = settings_row(Some(icon(cloud_mark(lib, Spot::Server), 16.0)), name, on.then_some(about));
        let first = match (named, on) {
            (Some(_), _) => tr!("Sign In"),
            (None, true) => tr!("Change…"),
            (None, false) => tr!("Connect…"),
        };
        let ask = named.is_none() || !on || lib.is_locked(Spot::Server);
        let row = row.children(ask.then(|| small_button::<S>("settings-server", first, S::connect_server)));
        let off = || small_button::<S>("settings-server-off", if named.is_some() { tr!("Sign Out") } else { tr!("Disconnect") }, |s, _| s.library_mut().disconnect(Spot::Server));
        row.children(on.then(off))
    });
    // Сервер, ради которого сделано приложение, стоит первым и здесь.
    let places = if lib.service().is_some() { [server, cloud] } else { [cloud, server] };
    body = body.children(places.into_iter().flatten());
    if lib.has_google() {
        let again = lib.drive().is_some_and(|d| d.trouble == Some(ApiError::SignIn));
        let about = lib.drive().map(|d| match d.account.as_str() {
            _ if again => (tr!("Sign in to Google again"), red()),
            "" => (tr!("Connected"), muted()),
            account => (account, muted()),
        });
        let row = settings_row(Some(ic::drive(16.0)), tr!("Google Drive"), about);
        // Дальше Google спросит о своём в отдельном окошке, поэтому это закрывается.
        let first = if again { tr!("Sign In") } else if lib.catalog() { tr!("Refresh") } else if lib.drive().is_some() { tr!("Choose Files…") } else { tr!("Connect") };
        let row = row.child(small_button::<S>("settings-google", first, |s, tx| {
            s.library_mut().settings = false;
            if s.library().drive().is_some_and(|d| d.trouble == Some(ApiError::SignIn)) { s.sign_in_google(tx) } else { s.pick_google(tx) }
        }));
        let out = lib.drive().map(|_| small_button::<S>("settings-sign-out", tr!("Sign Out"), S::sign_out));
        body = body.child(row.children(out));
    }
    body = body.child(head(tr!("App"))).child(settings_row(None, tr!("Language"), None).child(language_switch::<S>()));
    if let Some(u) = &lib.updates {
        if u.state != State::Local {
            body = body.child(settings_row(None, tr!("Update automatically"), None).child(switch::<S>(u.automatic)));
        }
        let version = u.current.map_or_else(|| tr!("Updates").to_owned(), |v| tr!("Version {}", v));
        body = body.child(settings_row(None, &version, None).child(small_button::<S>("settings-updates", tr!("Check for Updates"), |s, tx| {
            s.library_mut().settings = false;
            s.check_updates(tx);
        })));
    }
    if !S::version().is_empty() && lib.updates.is_none() {
        body = body.child(settings_row(None, &tr!("Version {}", S::version()), None));
    }
    let close = |s: &mut S| s.library_mut().settings = false;
    let done = dialog_button::<S>("close-settings", "Done", S::theme().accent, white(), |s, _| s.library_mut().settings = false);
    let policy = lib.has_google().then(privacy_link::<S>);
    let foot = policy.into_iter().chain([el().grow(1.0), done]).collect();
    Some(modal("settings-dialog", 440.0, tr!("Settings").to_owned(), close, vec![body], foot))
}

/// Адрес и пароль сервера. Остаётся на экране, пока сервер не ответит: ошибку проще исправить на месте.
fn server_dialog<S: Shell>(s: &S) -> Option<El> {
    let f = &s.library().joining;
    if !f.shown {
        return None;
    }
    type Pick<S> = fn(&mut S) -> &mut rune::TextEdit;
    let accent = S::theme().accent;
    let field = |key: &'static str, name: &'static str, hint: &'static str, edit: &rune::TextEdit, pick: Pick<S>| {
        let input = text_input(edit, font(13.0, 400.0)).key(key).single_line().grow(1.0).min_w(0.0).label(name);
        let input = input
            .placeholder(hint, muted())
            .caret(accent, accent.alpha(0.25))
            .on_edit(pick)
            .on_input_key(|s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
                let enter = ev.key == rune::Key::Enter;
                if enter {
                    S::join_server(s, tx);
                }
                enter
            });
        let input = if key == "server-password" { input.secure() } else { input };
        let line = row().w_full().h(30.0).px(9.0).items_center().radius(7.0).fill(white()).border(1.0, hairline()).child(input);
        col().w_full().pt(4.0).gap(4.0).child(text(name).font(font(12.0, 500.0)).color(muted())).child(line)
    };
    let about = tr!("Works with any WebDAV server, for example Nextcloud. If the server offers app passwords, use one here.");
    let mut body = vec![
        text(about).font(font(13.0, 400.0)).color(muted()).w_full().wrap_anywhere(),
        field(crate::shell::SERVER_FIELD, tr!("Server address"), "https://cloud.example.com/dav/", &f.address, |s| &mut s.library_mut().joining.address),
        field("server-user", tr!("Name"), "", &f.user, |s| &mut s.library_mut().joining.user),
        field("server-password", tr!("Password"), "", &f.password, |s| &mut s.library_mut().joining.password),
    ];
    let said = match &f.error {
        Some(why) => Some((why.as_str(), red())),
        None => f.busy.then_some((tr!("Connecting…"), muted())),
    };
    body.extend(said.map(|(t, ink)| text(t).key("server-said").font(font(12.0, 500.0)).color(ink).w_full().wrap_anywhere()));
    let close = |s: &mut S| s.library_mut().leave_server();
    Some(modal(
        "server-dialog",
        380.0,
        tr!("Connect to a Server").to_owned(),
        close,
        body,
        vec![
            dialog_button::<S>("cancel-server", "Cancel", Color::srgb(0xEDEDF0), ink(), |s, _| s.library_mut().leave_server()),
            dialog_button::<S>("join-server", "Connect", accent, white(), S::join_server),
        ],
    ))
}

/// Куда сохранить документ на сервере. Папка выбирается одним нажатием.
fn folder_dialog<S: Shell>(s: &S, height: f32) -> Option<El> {
    /// Длинный список показываем порциями. Поиск охватывает их все.
    const SHOWN: usize = 200;
    let lib = s.library();
    let p = &lib.putting;
    let doc = &lib.docs[lib.position(p.doc.as_ref()?)?];
    let accent = S::theme().accent;
    let search = text_input(&p.search, font(13.0, 400.0))
        .key(crate::shell::FOLDER_FIELD)
        .single_line()
        .grow(1.0)
        .min_w(0.0)
        .label(tr!("Find a folder"))
        .placeholder(tr!("Find a folder"), muted())
        .caret(accent, accent.alpha(0.25))
        .on_edit(|s: &mut S| &mut s.library_mut().putting.search);
    let search = row().w_full().h(30.0).px(9.0).items_center().radius(7.0).fill(white()).border(1.0, hairline()).child(search);
    let q = p.search.text.trim().to_lowercase();
    let says = |t: &str, ink: Color| vec![text(t).key("folders-said").font(font(12.0, 400.0)).color(ink).px(8.0).py(6.0).w_full().wrap_anywhere()];
    let rows = match &p.folders {
        None => says(tr!("Loading…"), muted()),
        Some(Err(why)) => says(why, red()),
        Some(Ok(all)) => {
            let mut matches = all.iter().filter(|f| q.is_empty() || f.label.to_lowercase().contains(&q));
            let mut hits: Vec<_> = matches.by_ref().take(SHOWN + p.more).map(|f| {
                let path = f.path.clone();
                let folder = f.clone();
                let open = tr!("Show subfolders of “{}”", f.label);
                let save = row().key(format!("save-{path}")).grow(1.0).min_w(0.0).h(30.0).px(8.0).gap(7.0).items_center().radius(7.0).hover(hover())
                    .focusable(true).press_on_return().role("button").label(tr!("Save in “{}”", f.label)).help(f.label.clone())
                    .on_press(move |s: &mut S, tx: &mut Tx| s.put_doc(&path, tx))
                    .child(icon(&ic::FOLDER, FILE).color(accent))
                    .child(text(f.label.clone()).font(font(13.0, 400.0)).grow(1.0).min_w(0.0).truncate());
                let enter = el().key(format!("browse-{}", f.path)).size(30.0, 30.0).center().radius(7.0).hover(hover())
                    .focusable(true).press_on_return().role("button").label(open.clone()).help(open)
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        s.library_mut().browse_folder(Some(folder.clone()));
                        tx.request_poll();
                    }).child(chevron(false));
                row().key(format!("put-{}", f.path)).w_full().child(save).child(enter)
            }).collect();
            if matches.next().is_some() {
                hits.push(small_button::<S>("more-folders", tr!("Show More"), |s, _| s.library_mut().putting.more += SHOWN));
            }
            if hits.is_empty() { says(tr!("No folders found"), muted()) } else { hits }
        }
    };
    // В минимальном окне (420 пт) оставляем место для длинного заголовка, подсказки и кнопок.
    let room = height - 240.0 - if p.parents.is_empty() { 0.0 } else { 34.0 };
    let list = col().key("folders").w_full().h(room.clamp(90.0, 260.0)).gap(1.0).scroll(rune::ScrollSpec::default()).children(rows);
    let title = tr!("Where to save “{}”", doc.title);
    let close = |s: &mut S| s.library_mut().putting = Default::default();
    let cancel = dialog_button::<S>("cancel-put", "Cancel", Color::srgb(0xEDEDF0), ink(), |s, _| s.library_mut().putting = Default::default());
    let mut body = vec![search];
    if let Some(parent) = p.parents.last() {
        let back = small_button::<S>("back-folder", tr!("Back"), |s, tx| {
            s.library_mut().browse_folder(None);
            tx.request_poll();
        });
        let path = p.parents.iter().map(|f| f.label.as_str()).collect::<Vec<_>>().join(" / ");
        body.push(row().w_full().items_center().gap(8.0).child(back)
            .child(text(parent.label.clone()).help(path).font(font(13.0, 500.0)).min_w(0.0).truncate()));
    }
    body.push(text(tr!("Select a folder name to save, or use the arrow to see subfolders."))
        .font(font(12.0, 400.0)).color(muted()).w_full().wrap_anywhere());
    body.push(list);
    Some(modal("folder-dialog", 420.0, title, close, body, vec![cancel]))
}

/// Высота строки настроек.
const ROW: f32 = 36.0;

/// Название слева, под ним состояние. Кнопки добавляются справа.
fn settings_row(mark: Option<El>, name: &str, about: Option<(&str, Color)>) -> El {
    let about = about.map(|(t, ink)| text(t).font(font(11.0, 400.0)).color(ink).w_full().min_w(0.0).truncate());
    row()
        .w_full()
        .min_h(ROW)
        .gap(8.0)
        .items_center()
        .children(mark)
        .child(
            col().grow(1.0).flex_basis(0.0).min_w(0.0).child(text(name).font(font(13.0, 400.0)).w_full().min_w(0.0).truncate()).children(about),
        )
}

pub fn small_button<S: 'static>(key: &'static str, label: &'static str, f: Press<S>) -> El {
    el().key(key)
        .h(26.0)
        .px(10.0)
        .center()
        .radius(6.0)
        .fill(Color::srgb(0xEDEDF0))
        .focusable(true)
        .press_on_return()
        .role("button")
        .label(label)
        .on_press(f)
        .child(text(label).font(font(12.0, 500.0)))
}

/// Языки названы каждый по-своему: найти свой можно, не понимая остальных надписей.
fn language_switch<S: Shell>() -> El {
    let part = |key: &'static str, name: &'static str, russian: bool| {
        let on = is_russian() == russian;
        let part = el()
            .key(key)
            .h(22.0)
            .px(10.0)
            .center()
            .radius(5.0)
            .fill(if on { white() } else { CLEAR })
            .focusable(true)
            .press_on_return()
            .role("radio")
            .label(name)
            .checked(on)
            .on_press(move |s: &mut S, tx: &mut Tx| {
                if is_russian() != russian {
                    s.switch_language(tx);
                }
            })
            .child(text(name).font(font(12.0, 500.0)).color(if on { ink() } else { muted() }));
        if on { part.shadow(1.0, 2.0, Color::srgba(0x0000001F)) } else { part }
    };
    row()
        .h(26.0)
        .px(2.0)
        .items_center()
        .radius(7.0)
        .fill(Color::srgb(0xE7E7EA))
        .role("radiogroup")
        .label(tr!("Language"))
        .child(part("language-en", "English", false))
        .child(part("language-ru", "Русский", true))
}

fn switch<S: Shell>(on: bool) -> El {
    el().key("automatic-updates")
        .size(34.0, 20.0)
        .radius(10.0)
        .fill(if on { S::theme().accent } else { Color::srgb(0xC9C9CE) })
        .focusable(true)
        .press_on_return()
        .role("switch")
        .label(tr!("Update automatically"))
        .checked(on)
        .on_press(S::toggle_automatic_updates)
        .child(el().absolute(if on { 16.0 } else { 2.0 }, 2.0).size(16.0, 16.0).radius(8.0).fill(white()))
}

fn updates_dialog<S: Shell>(s: &S) -> Option<El> {
    let u = s.library().updates.as_ref().filter(|u| u.shown)?;
    let name = S::title();
    let line = match &u.state {
        State::Idle | State::Checking => tr!("Checking for updates…").to_owned(),
        State::Latest => tr!("This is the latest version.").into(),
        State::Loading(v) => tr!("Downloading version {}…", v),
        State::Ready(v, ..) => tr!("Version {} is ready. {} saves your work, closes and opens again. If you just quit, it updates then.", v, name),
        State::Installed => tr!("Updated. Open {} again to use the new version.", name),
        State::Local => tr!("This copy can’t update itself. Download the app again to get updates.").into(),
        State::Failed(why) => why.clone(),
    };
    let dismiss = |s: &mut S| {
        if let Some(u) = &mut s.library_mut().updates {
            u.shown = false;
        }
    };
    let ready = u.ready().is_some();
    let (fill, ink) = if ready { (Color::srgb(0xEDEDF0), ink()) } else { (S::theme().accent, white()) };
    let mut buttons = vec![dialog_button::<S>("close-updates", if ready { "Later" } else { "OK" }, fill, ink, |s, _| {
        if let Some(u) = &mut s.library_mut().updates {
            u.shown = false;
        }
    })];
    if ready {
        buttons.push(dialog_button::<S>("restart-now", "Restart Now", S::theme().accent, white(), S::restart_to_update));
    }
    let title = u.current.map_or_else(|| name.to_owned(), |v| format!("{name} {v}"));
    Some(dialog("updates", title, vec![line], dismiss, buttons))
}

/// Окошко с адресом ссылки под кнопкой `menu-link`.
pub fn link_popover<S: 'static>(
    theme: Theme,
    typed: &TextEdit,
    bad: bool,
    edit: fn(&mut S) -> &mut TextEdit,
    key: fn(&mut S, &KeyEvent, &mut Tx) -> bool,
    apply: Press<S>,
    dismiss: fn(&mut S),
) -> El {
    let edge = if bad { red() } else { hairline() };
    let field = row().h(28.0).px(8.0).items_center().radius(6.0).border(1.0, edge).grow(1.0).min_w(0.0).child(
        text_input(typed, font(13.0, 400.0))
            .key(LINK_FIELD)
            .single_line()
            .grow(1.0)
            .min_w(0.0)
            .label(tr!("Link address"))
            .placeholder("example.com", muted())
            .caret(theme.accent, theme.accent.alpha(0.22))
            .on_edit(edit)
            .on_input_key(key),
    );
    let button = el()
        .key("apply-link")
        .h(28.0)
        .px(12.0)
        .center()
        .radius(6.0)
        .fill(theme.accent)
        .role("button")
        .label(tr!("Apply"))
        .on_press(apply)
        .child(text(tr!("Apply")).font(font(13.0, 500.0)).color(white()));
    let mut body = col().gap(6.0).child(row().w_full().gap(6.0).child(field).child(button));
    if bad {
        body = body.child(text(tr!("Enter a web or email address")).font(font(12.0, 400.0)).color(red()).px(2.0));
    }
    menu(body, "menu-link", dismiss).role("dialog").label(tr!("Link")).w(if is_russian() { 330.0 } else { 300.0 })
}

/// Рамка вокруг окна, пока над ним держат подходящий файл.
fn drop_frame(theme: Theme) -> El {
    el().key("drop-frame")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .border(3.0, theme.accent)
        .fill(theme.accent.alpha(0.08))
}

/// Плашка со счётчиками в правом нижнем углу.
pub fn pill(items: impl IntoIterator<Item = (&'static str, String)>) -> El {
    let item = |(name, value): (&'static str, String)| {
        row()
            .gap(5.0)
            .child(text(t(name)).font(font(12.0, 400.0)).color(muted()))
            .child(text(value).font(font(12.0, 600.0).features("'tnum' 1")))
    };
    row()
        .key("stats")
        .pin(None, None, Some(18.0), Some(18.0))
        .h(30.0)
        .px(14.0)
        .gap(14.0)
        .items_center()
        .radius(15.0)
        .fill(white())
        .border(1.0, hairline())
        .shadow(3.0, 12.0, Color::srgba(0x0000001F))
        .children(items.into_iter().map(item))
}
