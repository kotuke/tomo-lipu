//! Черновик документа: абзац за абзацем складывается из файла любого формата.

use std::collections::HashMap;
use std::hash::Hash;

use rune::{Block, Mark, MarkRange, TextEdit};
use shelf::Imported;
use shelf::ooxml::Losses;

use crate::face::{Align, Face, with_face};
use crate::table::{ANCHOR, Cell, Table, Tables, anchor};
use crate::text::{Styles, Text, Type};

pub const LEVELS: usize = rune::MAX_LIST_LEVEL as usize + 1;
const MONOSPACED: [&str; 8] = ["courier", "courier new", "consolas", "menlo", "monaco", "sf mono", "cascadia code", "cascadia mono"];

pub fn is_monospaced(font: &str) -> bool {
    MONOSPACED.contains(&font.trim_matches(['\'', '"', ' ']).to_lowercase().as_str())
}

/// Кусок текста с одним оформлением. Перевод строки внутри означает мягкий перенос.
pub type Piece = (String, Vec<Mark>);

/// Начертание. `None` значит, что его задаёт стиль уровнем выше.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Look {
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strike: Option<bool>,
    pub code: Option<bool>,
    pub hidden: Option<bool>,
    /// Внутренний `None` это цвет «авто».
    pub color: Option<Option<u32>>,
    pub font: Option<String>,
    /// В половинах пункта.
    pub size: Option<u16>,
}

impl Look {
    /// Дополняет незаданное из `under`.
    pub fn over(self, under: &Self) -> Self {
        Self {
            bold: self.bold.or(under.bold),
            italic: self.italic.or(under.italic),
            underline: self.underline.or(under.underline),
            strike: self.strike.or(under.strike),
            code: self.code.or(under.code),
            hidden: self.hidden.or(under.hidden),
            color: self.color.or(under.color),
            font: self.font.or_else(|| under.font.clone()),
            size: self.size.or(under.size),
        }
    }

    /// Чем шрифт и размер отличаются от обычных для абзаца такого вида.
    pub fn face(&self, block: Block, styles: &Styles) -> Face {
        let base = styles.of(block);
        let is_mono = self.is_code(base);
        let usual = if is_mono { &styles.of(Block::Code).font } else { &base.font };
        Face {
            color: self.color.flatten(),
            font: self.font.clone().filter(|f| !f.eq_ignore_ascii_case(usual)),
            size: self.size.filter(|s| *s != base.size),
            align: Align::Start,
        }
    }

    /// Моноширинный шрифт посреди обычного текста выделяет код.
    fn is_code(&self, base: &Type) -> bool {
        let other = |f: &String| is_monospaced(f) && !f.eq_ignore_ascii_case(&base.font);
        self.code.unwrap_or_else(|| self.font.as_ref().is_some_and(other))
    }

    pub fn marks(&self, link: Option<&str>, block: Block, styles: &Styles) -> Vec<Mark> {
        let on = |f: Option<bool>| f == Some(true);
        let mut face = self.face(block, styles);
        let mut out = Vec::new();
        out.extend(on(self.bold).then_some(Mark::Bold));
        out.extend(on(self.italic).then_some(Mark::Italic));
        out.extend(on(self.strike).then_some(Mark::Strike));
        out.extend(self.is_code(styles.of(block)).then_some(Mark::Code));
        match link {
            // Подчёркивание и цвет ссылки рисует само приложение.
            Some(url) => {
                out.push(Mark::Link(url.into()));
                face.color = None;
            }
            None => out.extend(on(self.underline).then_some(Mark::Underline)),
        }
        out.extend(face.mark());
        out
    }
}

/// Цвет букв, который имеет смысл показать. Чёрный это обычный текст, а почти белый стоял на тёмной
/// заливке: её у нас нет, и на странице он бы пропал.
pub fn text_color(c: u32) -> Option<u32> {
    Some(c).filter(|c| *c != 0 && ![16, 8, 0].iter().all(|s| c >> s & 0xFF > 0xE0))
}

/// Открываем только обычные адреса: `file:` и подобные из чужого файла опасны.
pub fn safe_url(url: &str) -> Option<String> {
    let lower = url.trim().to_lowercase();
    ["https://", "http://", "mailto:"].iter().any(|p| lower.starts_with(p)).then(|| url.trim().to_owned())
}

/// Адрес из команды поля `HYPERLINK "https://…"`.
pub fn field_link(command: &str) -> Option<String> {
    let rest = command.trim().strip_prefix("HYPERLINK")?.trim_start();
    safe_url(rest.strip_prefix('"')?.split('"').next()?)
}

pub fn plain_name(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_lowercase).collect()
}

/// Вид абзаца по названию стиля. Word и другие программы называют встроенные стили по-английски, а
/// старые русские версии иногда и по-русски.
pub fn block_of_style(name: &str) -> Option<Block> {
    let name = plain_name(name);
    let heading = name.strip_prefix("heading").or(name.strip_prefix("заголовок")).and_then(|n| n.parse::<u8>().ok());
    Some(match name.as_str() {
        _ if heading.is_some_and(|l| l > 0) => Block::Heading(heading?).normalize(),
        "title" | "название" => Block::Heading(1),
        "code" | "sourcecode" | "htmlpreformatted" | "preformattedtext" | "стандартныйhtml" => Block::Code,
        "quote" | "intensequote" | "blocktext" | "quotations" | "цитата" | "выделеннаяцитата" => Block::Quote,
        _ => return None,
    })
}

/// Номера пунктов, какими их считает программа, создавшая файл. `K` это номер списка.
pub struct Numbers<K>(HashMap<K, [Option<u32>; 9]>);

impl<K> Default for Numbers<K> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<K: Eq + Hash> Numbers<K> {
    pub fn next(&mut self, list: K, level: u8, start: u32) -> u32 {
        let counts = self.0.entry(list).or_default();
        let level = usize::from(level.min(8));
        counts[level + 1..].fill(None);
        let n = counts[level].map_or(start, |n| n.saturating_add(1));
        counts[level] = Some(n);
        n
    }

    /// Счёт на этом уровне начинается заново.
    pub fn restart(&mut self, list: K, level: u8, start: u32) -> u32 {
        let counts = self.0.entry(list).or_default();
        let level = usize::from(level.min(8));
        counts[level..].fill(None);
        counts[level] = Some(start);
        start
    }
}

#[derive(Default)]
pub struct Draft {
    pub lost: Losses,
    pub text: String,
    pub blocks: Vec<Block>,
    pub soft: Vec<u32>,
    pub marks: Vec<MarkRange>,
    pub tables: Tables,
    pub styles: Styles,
    /// Вид знака, которым кончается последний абзац.
    pub(crate) end: Face,
    /// Последняя строка занята таблицей.
    pub(crate) after_table: bool,
    /// Наш счёт пунктов: после обычного абзаца он начинается с 1.
    pub ours: [u32; LEVELS],
}

impl Draft {
    /// Новая строка. Прежний абзац кончается переводом строки, и вид абзаца держит он.
    fn line(&mut self, block: Block) {
        if !self.blocks.is_empty() {
            let at = self.text.len();
            self.text.push('\n');
            let code = self.blocks.last() == Some(&Block::Code);
            if let Some(m) = self.end.mark().filter(|_| !code && !self.after_table) {
                self.marks.push(MarkRange::new(at..at + 1, m));
            }
        }
        self.after_table = false;
        self.blocks.push(block);
    }

    /// Абзац. `end` это вид его последнего знака: от него выравнивание всего абзаца.
    pub fn push(&mut self, block: Block, end: Face, pieces: Vec<Piece>) {
        self.line(block);
        self.end = Face { color: None, ..end };
        let align = self.end.align;
        for (text, marks) in pieces {
            let marks = match align {
                Align::Start => marks,
                _ => with_face(&marks, &Face { align, ..Face::of_marks(&marks) }),
            };
            for (i, line) in text.split('\n').enumerate() {
                if i > 0 {
                    self.line(block);
                    self.soft.push(self.blocks.len() as u32 - 1);
                }
                let from = self.text.len();
                self.text += line;
                if !line.is_empty() && block != Block::Code {
                    let to = self.text.len();
                    self.marks.extend(marks.iter().map(|m| MarkRange::new(from..to, m.clone())));
                }
            }
        }
    }

    /// Абзац вместе с номером, который был у него в файле.
    pub fn paragraph(&mut self, block: Block, number: Option<u32>, end: Face, mut pieces: Vec<Piece>) {
        // Начертание и цвет заголовков и цитат приложение задаёт само. Остаётся то, чем выделены отдельные слова.
        if matches!(block, Block::Heading(_) | Block::Quote | Block::Code) {
            let plain = |marks: &[Mark]| {
                let face = Face::of_marks(marks);
                let own = marks.iter().filter(|m| !matches!(m, Mark::Link(_)) && m.color_hex().is_none()).cloned();
                (own.collect::<Vec<_>>(), face.color)
            };
            let mut all = pieces.iter().filter(|(t, _)| !t.trim().is_empty()).map(|(_, m)| plain(m));
            let (mut common, mut color) = all.next().unwrap_or_default();
            for (marks, other) in all {
                common.retain(|m| marks.contains(m));
                color = color.filter(|c| other == Some(*c));
            }
            for (_, marks) in &mut pieces {
                marks.retain(|m| !common.contains(m));
                if color.is_some() {
                    *marks = with_face(marks, &Face { color: None, ..Face::of_marks(marks) });
                }
            }
        }
        if let Some(at) = block.list_level().map(usize::from) {
            self.ours[at + 1..].fill(0);
            self.ours[at] = if matches!(block, Block::Numbered(_)) { self.ours[at] + 1 } else { 0 };
            if number.is_some_and(|n| n != self.ours[at]) {
                self.lost.add("list number changed.", "list numbers changed.", 1);
            }
        } else {
            self.ours = [0; LEVELS];
        }
        self.push(block, end, pieces);
    }

    pub fn table(&mut self, t: Table) {
        self.line(Block::Paragraph);
        self.ours = [0; LEVELS];
        let id = self.tables.add(t);
        self.marks.push(anchor(self.text.len(), id));
        self.text += ANCHOR;
        self.end = Face::default();
        self.after_table = true;
    }

    /// Таблица внутри ячейки: строка становится абзацем, ячейки разделяет черта.
    pub fn nested(&mut self, t: &Table) -> Vec<String> {
        self.lost.add("table inside a table became lines of text.", "tables inside tables became lines of text.", 1);
        let cells = |row: &Vec<Cell>| {
            let cells = row.iter().filter(|c| !c.is_covered()).map(|c| c.edit.text.replace('\n', " "));
            cells.collect::<Vec<_>>().join(" | ")
        };
        let lines: Vec<String> = t.rows.iter().map(cells).collect();
        for line in &lines {
            self.push(Block::Paragraph, Face::default(), vec![(line.clone(), Vec::new())]);
        }
        lines
    }

    /// Начинает ячейку: её абзацы собираются отдельно, а замечания остаются общими.
    pub fn cell(&mut self) -> Self {
        let inner = Self { lost: std::mem::take(&mut self.lost), styles: self.styles.clone(), ..Self::default() };
        std::mem::replace(self, inner)
    }

    /// Заканчивает ячейку и возвращается к `outer`.
    pub fn end_cell(&mut self, mut outer: Self) -> Cell {
        outer.lost = std::mem::take(&mut self.lost);
        let inner = std::mem::replace(self, outer);
        let face = inner.end.clone();
        Cell { face, ..Cell::new(inner.edit()) }
    }

    /// Пустой абзац в конце есть у каждого файла: на нём держится оформление последнего раздела.
    pub fn trimmed(mut self) -> Self {
        let blank = |d: &Self| d.text.ends_with('\n') && d.blocks.last() == Some(&Block::Paragraph);
        // За таблицей он нужен: без него писать дальше было бы негде.
        while self.blocks.len() > 1 && blank(&self) && !self.text.ends_with(&format!("{ANCHOR}\n")) {
            self.text.pop();
            self.blocks.pop();
            self.soft.retain(|l| (*l as usize) < self.blocks.len());
        }
        self
    }

    pub fn edit(self) -> TextEdit {
        let mut edit = Text::new(TextEdit::new(self.text)).edit;
        edit.set_blocks(self.blocks);
        edit.set_marks(self.marks);
        edit.set_soft_breaks(self.soft);
        edit.clear_history();
        edit
    }

    pub fn body(mut self) -> Text {
        if self.after_table {
            self.push(Block::Paragraph, Face::default(), Vec::new());
        }
        let (tables, styles) = (std::mem::take(&mut self.tables), std::mem::take(&mut self.styles));
        Text { tables, styles, ..Text::new(self.edit()) }
    }

    pub fn finish(mut self) -> Vec<Imported<Text>> {
        let notes = std::mem::take(&mut self.lost);
        vec![Imported { name: None, place: String::new(), body: self.body(), notes }]
    }
}
