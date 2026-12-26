//! Черновик документа: абзац за абзацем складывается из файла любого формата.

use std::collections::HashMap;
use std::hash::Hash;

use rune::{Block, Mark, MarkRange, TextEdit};
use shelf::Imported;
use shelf::ooxml::Losses;

use crate::text::Text;

pub const LEVELS: usize = rune::MAX_LIST_LEVEL as usize + 1;
const MONOSPACED: [&str; 8] =
    ["courier", "courier new", "consolas", "menlo", "monaco", "sf mono", "cascadia code", "cascadia mono"];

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
        }
    }

    pub fn marks(&self, link: Option<&str>) -> Vec<Mark> {
        let on = |f: Option<bool>| f == Some(true);
        let mut out = Vec::new();
        out.extend(on(self.bold).then_some(Mark::Bold));
        out.extend(on(self.italic).then_some(Mark::Italic));
        out.extend(on(self.strike).then_some(Mark::Strike));
        out.extend(on(self.code).then_some(Mark::Code));
        match link {
            // Подчёркивание и цвет ссылки рисует само приложение.
            Some(url) => out.push(Mark::Link(url.into())),
            None => {
                out.extend(on(self.underline).then_some(Mark::Underline));
                out.extend(self.color.flatten().map(|c| Mark::Color(format!("#{c:06x}"))));
            }
        }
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
    /// Наш счёт пунктов: после обычного абзаца он начинается с 1.
    pub ours: [u32; LEVELS],
}

impl Draft {
    pub fn push(&mut self, block: Block, pieces: Vec<Piece>) {
        if !self.blocks.is_empty() {
            self.text.push('\n');
        }
        self.blocks.push(block);
        for (text, marks) in pieces {
            for (i, line) in text.split('\n').enumerate() {
                if i > 0 {
                    self.text.push('\n');
                    self.soft.push(self.blocks.len() as u32);
                    self.blocks.push(block);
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
    pub fn paragraph(&mut self, block: Block, number: Option<u32>, mut pieces: Vec<Piece>) {
        // Начертание заголовков и цитат приложение задаёт само. Остаётся то, чем выделены отдельные слова.
        if matches!(block, Block::Heading(_) | Block::Quote | Block::Code) {
            let own = |m: &Mark| !matches!(m, Mark::Link(_));
            let common: Vec<Mark> = {
                let mut all = pieces.iter().filter(|(t, _)| !t.trim().is_empty()).map(|(_, m)| m);
                let first = all.next().cloned().unwrap_or_default();
                let rest: Vec<&Vec<Mark>> = all.collect();
                first.into_iter().filter(|m| own(m) && rest.iter().all(|r| r.contains(m))).collect()
            };
            for (_, marks) in &mut pieces {
                marks.retain(|m| !common.contains(m));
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
        self.push(block, pieces);
    }

    /// Строка таблицы становится абзацем, ячейки разделяет черта.
    pub fn row(&mut self, cells: Vec<Vec<Piece>>) {
        let mut out: Vec<Piece> = Vec::new();
        for (i, cell) in cells.into_iter().enumerate() {
            if i > 0 {
                out.push((" | ".into(), Vec::new()));
            }
            out.extend(cell.into_iter().map(|(t, m)| (t.replace('\n', " "), m)));
        }
        self.paragraph(Block::Paragraph, None, out);
    }

    pub fn table(&mut self) {
        self.lost.add("table became lines of text.", "tables became lines of text.", 1);
    }

    /// Пустой абзац в конце есть у каждого файла: на нём держится оформление последнего раздела.
    pub fn trimmed(mut self) -> Self {
        while self.blocks.len() > 1 && self.text.ends_with('\n') && self.blocks.last() == Some(&Block::Paragraph) {
            self.text.pop();
            self.blocks.pop();
            self.soft.retain(|l| (*l as usize) < self.blocks.len());
        }
        self
    }

    pub fn finish(self) -> Vec<Imported<Text>> {
        let mut edit = Text::new(TextEdit::new(self.text)).edit;
        edit.set_blocks(self.blocks);
        edit.set_marks(self.marks);
        edit.set_soft_breaks(self.soft);
        edit.clear_history();
        vec![Imported { name: None, place: String::new(), body: Text { edit, lit: Default::default() }, notes: self.lost }]
    }
}
