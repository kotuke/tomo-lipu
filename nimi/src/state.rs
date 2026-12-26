//! Состояние редактора текстов и действия пользователя. Отрисовка живёт в `view.rs`.
//!
//! Редактор не знает, в каком окне он стоит: окно реализует [`Host`] и отдаёт ему состояние и
//! открытый документ.

use std::ops::{Deref, DerefMut, Range};
use std::rc::Rc;

use rune::{Block, Key, KeyEvent, Mark, TextEdit, Tx};
use shelf::find::{self, FOUND_MARK, Finder, Found, Memo};
use shelf::ui::{EDIT_MARK, LINK_FIELD};
use shelf::{Shell, commands};
use shelf::words::link_url;

use crate::text::Text;

pub const EDITOR: &str = "editor";
pub const PAGE: &str = "page";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    Style,
    Color,
    Link,
    More,
}

/// Стили абзаца в меню, как в текстовых редакторах.
pub const STYLES: [(&str, Block); 6] = [
    ("Title", Block::Heading(1)),
    ("Heading", Block::Heading(2)),
    ("Subheading", Block::Heading(3)),
    ("Body", Block::Paragraph),
    ("Quote", Block::Quote),
    ("Code", Block::Code),
];

/// Открытое меню и ввод ссылки. Сам документ лежит у окна.
#[derive(Default)]
pub struct Editor {
    pub menu: Option<Menu>,
    /// Адрес в окошке ссылки.
    pub link: TextEdit,
    /// Введённый адрес не похож на адрес.
    pub bad_link: bool,
    /// Что нашлось по запросу.
    found: Memo<Vec<Range<usize>>>,
}

/// Окно, в котором открыт документ.
pub trait Host: Shell {
    fn parts(&self) -> (&Editor, &Text);
    fn parts_mut(&mut self) -> (&mut Editor, &mut Text);

    fn sight(&self) -> Sight<'_> {
        let (editor, text) = self.parts();
        Sight { editor, text }
    }

    fn desk(&mut self) -> Desk<'_> {
        let (editor, text) = self.parts_mut();
        Desk { editor, text }
    }
}

// --- Поиск ----------------------------------------------------------------------------------------

/// Места, где встретился запрос.
pub fn places<H: Host>(s: &H) -> Rc<Vec<Range<usize>>> {
    let Some(q) = s.library().find.query() else { return Rc::default() };
    let sight = s.sight();
    let text = &sight.edit().text;
    sight.editor.found.get((text, q.key()), || q.places(text))
}

pub fn finder<H: Host>() -> Finder<H> {
    Finder {
        found: |s| {
            let all = places(s);
            Found { count: all.len(), at: find::at(s.sight().edit(), &all) }
        },
        seek: |s, to, tx| {
            let all = places(s);
            if find::seek(s.desk().edit_mut(), &all, to) {
                tx.scroll_center_unless_visible_in(PAGE, FOUND_MARK);
            }
        },
        swap: |s, all, _| {
            let places = places(s);
            let with = s.library().find.with.text.clone();
            find::swap(s.desk().edit_mut(), &places, all, |_| with.clone())
        },
        seed: |s| s.sight().edit().selected().to_owned(),
        leave: |_, tx| tx.focus(EDITOR, false),
    }
}

/// Редактор вместе с открытым документом, только для чтения.
#[derive(Clone, Copy)]
pub struct Sight<'a> {
    pub editor: &'a Editor,
    pub text: &'a Text,
}

impl Deref for Sight<'_> {
    type Target = Editor;
    fn deref(&self) -> &Editor {
        self.editor
    }
}

/// Редактор вместе с открытым документом: через него идут все правки человека.
pub struct Desk<'a> {
    pub editor: &'a mut Editor,
    pub text: &'a mut Text,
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

impl<'a> Sight<'a> {
    pub fn edit(&self) -> &'a TextEdit {
        &self.text.edit
    }

    pub fn style_name(&self) -> &'static str {
        match self.edit().current_block() {
            Block::Bullet(_) => "Bulleted List",
            Block::Numbered(_) => "Numbered List",
            Block::Rule => "Divider",
            b => STYLES.iter().find(|(_, s)| s.same_kind(b)).map_or("Heading", |(name, _)| name),
        }
    }
}

impl Desk<'_> {
    pub fn edit(&self) -> &TextEdit {
        &self.text.edit
    }

    pub fn edit_mut(&mut self) -> &mut TextEdit {
        &mut self.text.edit
    }

    /// Окно сейчас покажет другой документ или закроется.
    pub fn leave(&mut self) {
        self.menu = None;
        // Незаконченный ввод иероглифов иначе пропал бы при смене документа.
        self.edit_mut().finish_composition();
    }

    /// Прокручивает документ к последней правке помощника.
    pub fn follow(&mut self, tx: &mut Tx) {
        if commands::here(&*self.text).is_some() {
            tx.scroll_center_unless_visible_in(PAGE, EDIT_MARK);
        }
    }

    /// Открыт другой документ.
    pub fn enter(&mut self, tx: &mut Tx) {
        tx.scroll_to_y(PAGE, 0.0);
        tx.focus(EDITOR, false);
    }

    /// Меняет текст кнопкой или пунктом меню и возвращает курсор в документ.
    pub fn change(&mut self, tx: &mut Tx, f: impl FnOnce(&mut TextEdit)) {
        self.menu = None;
        f(self.edit_mut());
        tx.focus(EDITOR, false);
    }

    pub fn mark(&mut self, m: Mark, tx: &mut Tx) {
        self.change(tx, |e| e.toggle_mark(m));
    }

    pub fn block(&mut self, b: Block, tx: &mut Tx) {
        self.change(tx, |e| e.toggle_block(b));
    }

    /// Убирает начертания, цвет, ссылки и стиль абзаца у выделения.
    pub fn clear_formatting(&mut self, tx: &mut Tx) {
        self.change(tx, |e| {
            e.undo_group(|e| {
                e.set_block(Block::Paragraph);
                for m in [Mark::Bold, Mark::Italic, Mark::Underline, Mark::Strike, Mark::Code] {
                    e.remove_mark(&m);
                }
                e.set_color(None);
                e.set_link(None);
            });
        });
    }

    pub fn open_link(&mut self, tx: &mut Tx) {
        let url = self.edit().active_link().unwrap_or_default().to_owned();
        self.link.replace_text(url);
        let end = self.link.text.len();
        self.link.set_selection(0, end);
        self.bad_link = false;
        self.menu = Some(Menu::Link);
        tx.focus_when_shown(LINK_FIELD, false);
    }

    pub fn link_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        self.bad_link = false;
        if ev.key == Key::Enter {
            self.apply_link(tx);
            return true;
        }
        false
    }

    /// Пустой адрес снимает ссылку. Без выделения адрес вставляется сам и становится ссылкой.
    pub fn apply_link(&mut self, tx: &mut Tx) {
        let typed = self.link.text.trim().to_owned();
        if typed.is_empty() {
            return self.change(tx, |e| e.set_link(None));
        }
        let Some(url) = link_url(&typed) else {
            self.bad_link = true;
            return;
        };
        self.change(tx, |e| {
            e.undo_group(|e| {
                let (a, b) = e.range();
                if a == b && e.active_link().is_none() {
                    e.insert(&typed);
                    e.set_selection(a, a + typed.len());
                    e.set_link(Some(&url));
                    e.set_caret(a + typed.len());
                } else {
                    e.set_link(Some(&url));
                }
            });
        });
    }
}
