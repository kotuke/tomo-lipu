//! Разбор Markdown для окна: что как выглядит и какие знаки разметки можно спрятать.
//!
//! Сам текст разбор не меняет. Документ это всегда исходный Markdown, поэтому файл уходит
//! из приложения ровно таким, каким его написали.

use std::ops::Range;

use rune_markdown::{Alignment, CodeBlockKind, Event, Options, Parser, Tag};

use crate::table::{Side, Table};

/// Как выглядит кусок исходного текста.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Heading(u8),
    Bold,
    Italic,
    Strike,
    Code,
    CodeBlock,
    Table,
    Html,
    Quote,
    Link,
    /// Отступ вложенного списка.
    Indent,
    /// Знак списка.
    Sign,
    /// Выполненная задача.
    Done,
    /// Служебные знаки, которые остаются на виду.
    Marker,
}

/// Начертание, которое ставят парой знаков.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Bold,
    Italic,
    Strike,
    Code,
    Link,
}

impl Style {
    pub fn sign(self) -> &'static str {
        match self {
            Style::Bold => "**",
            Style::Italic => "*",
            Style::Strike => "~~",
            Style::Code => "`",
            Style::Link => "",
        }
    }

    fn look(self) -> Look {
        match self {
            Style::Bold => Look::Bold,
            Style::Italic => Look::Italic,
            Style::Strike => Look::Strike,
            Style::Code => Look::Code,
            Style::Link => Look::Link,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Inline {
    pub style: Style,
    pub open: Range<usize>,
    pub close: Range<usize>,
    /// Куда ведёт ссылка.
    pub url: String,
}

impl Inline {
    pub fn range(&self) -> Range<usize> {
        self.open.start..self.close.end
    }
}

/// Знаки, которые видны, только пока курсор стоит внутри `node`.
#[derive(Clone, Debug, PartialEq)]
pub struct Veil {
    pub node: Range<usize>,
    /// Что рисовать вместо каждого куска. Пустая строка прячет его.
    pub parts: Vec<(Range<usize>, &'static str)>,
}

#[derive(Default)]
pub struct Scan {
    /// Внешние раньше вложенных: последний побеждает.
    pub looks: Vec<(Range<usize>, Look)>,
    pub veils: Vec<Veil>,
    pub inlines: Vec<Inline>,
    pub code: Vec<Range<usize>>,
    pub quotes: Vec<Range<usize>>,
    /// Таблицы верхнего уровня. Вложенные в цитаты и списки остаются исходным текстом.
    pub tables: Vec<Table>,
    /// Текст без разметки: по нему считаются слова.
    pub plain: String,
    /// Первая строка, которая не заголовок.
    pub first: String,
}

pub fn options() -> Options {
    [Options::ENABLE_TABLES, Options::ENABLE_STRIKETHROUGH, Options::ENABLE_TASKLISTS, Options::ENABLE_AUTOLINKS]
        .into_iter()
        .fold(Options::ENABLE_FOOTNOTES, Options::union)
}

/// Где кончается шапка с метаданными (`---` в первой строке и ещё раз ниже). Без неё это 0.
pub fn front_matter(src: &str) -> usize {
    if !src.starts_with("---\n") {
        return 0;
    }
    let mut at = 4;
    for line in src[4..].split_inclusive('\n') {
        at += line.len();
        if matches!(line.trim_end(), "---" | "...") {
            return at;
        }
    }
    0
}

/// Диапазон без пустого хвоста: у блоков в него входит перенос строки.
fn trimmed(src: &str, r: Range<usize>) -> Range<usize> {
    r.start..r.start + src[r].trim_end().len()
}

struct Open<'a> {
    tag: Tag<'a>,
    range: Range<usize>,
    inside: Option<Range<usize>>,
}

impl Scan {
    pub fn new(src: &str) -> Self {
        let mut scan = Self::default();
        let skip = front_matter(src);
        if skip > 0 {
            let r = trimmed(src, 0..skip);
            scan.looks.push((r.clone(), Look::Html));
            scan.code.push(r);
        }
        let mut stack: Vec<Open> = Vec::new();
        for (event, r) in Parser::new_ext(&src[skip..], options()).into_offset_iter() {
            let r = r.start + skip..r.end + skip;
            if !matches!(event, Event::End(_))
                && let Some(top) = stack.last_mut()
            {
                let i = top.inside.get_or_insert(r.clone());
                *i = i.start.min(r.start)..i.end.max(r.end);
            }
            match event {
                Event::Start(tag) => {
                    scan.start(src, &tag, &r, &stack);
                    scan.table(src, &tag, &r, &stack);
                    stack.push(Open { tag, range: r, inside: None });
                }
                Event::End(_) => {
                    if let Some(open) = stack.pop() {
                        scan.end(src, open);
                    }
                }
                Event::Text(t) => scan.say(&t, &stack),
                Event::Code(t) => {
                    scan.say(&t, &stack);
                    let n = src[r.clone()].bytes().take_while(|b| *b == b'`').count();
                    scan.inline(Style::Code, r.start..r.start + n, r.end - n..r.end, String::new());
                }
                Event::SoftBreak | Event::HardBreak => scan.say("\n", &stack),
                Event::Rule => scan.looks.push((trimmed(src, r), Look::Marker)),
                Event::TaskListMarker(done) => scan.task(src, r, done, &stack),
                Event::FootnoteReference(_) => scan.looks.push((r, Look::Link)),
                Event::Html(_) | Event::InlineHtml(_) => scan.looks.push((trimmed(src, r), Look::Html)),
                Event::InlineMath(_) | Event::DisplayMath(_) => scan.looks.push((r, Look::Code)),
            }
        }
        scan.plain.truncate(scan.plain.trim_end().len());
        if scan.first.trim().is_empty() {
            scan.first = scan.plain.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().into();
        }
        scan
    }

    fn say(&mut self, t: &str, stack: &[Open]) {
        self.plain.push_str(t);
        let heading = stack.iter().any(|o| matches!(o.tag, Tag::Heading { .. }));
        // Перенос закрывает первую строку: дальше её не дополняем.
        if !heading && !(self.first.ends_with('\n') && !self.first.trim().is_empty()) {
            self.first.push_str(t);
        }
    }

    fn new_line(&mut self) {
        if !self.plain.is_empty() && !self.plain.ends_with('\n') {
            self.plain.push('\n');
        }
        if !self.first.is_empty() && !self.first.ends_with('\n') {
            self.first.push('\n');
        }
    }

    fn inline(&mut self, style: Style, open: Range<usize>, close: Range<usize>, url: String) {
        self.looks.push((open.start..close.end, style.look()));
        if open.end < close.start {
            self.veils.push(Veil {
                node: open.start..close.end,
                parts: vec![(open.clone(), ""), (close.clone(), "")],
            });
        }
        self.looks.push((open.clone(), Look::Marker));
        self.looks.push((close.clone(), Look::Marker));
        self.inlines.push(Inline { style, open, close, url });
    }

    fn start(&mut self, src: &str, tag: &Tag, r: &Range<usize>, stack: &[Open]) {
        self.break_before(tag);
        let r = trimmed(src, r.clone());
        match tag {
            Tag::Heading { level, .. } => self.looks.push((r, Look::Heading(*level as u8))),
            Tag::CodeBlock(kind) => {
                self.looks.push((r.clone(), Look::CodeBlock));
                if let CodeBlockKind::Fenced(_) = kind {
                    let text = &src[r.clone()];
                    let first = text.find('\n').unwrap_or(text.len());
                    self.looks.push((r.start..r.start + first, Look::Marker));
                    let last = text.rfind('\n').map_or(text.len(), |i| i + 1);
                    if text[last..].trim_start_matches([' ', '>']).starts_with(['`', '~']) {
                        self.looks.push((r.start + last..r.end, Look::Marker));
                    }
                }
                self.code.push(r);
            }
            Tag::BlockQuote(_) if !stack.iter().any(|o| matches!(o.tag, Tag::BlockQuote(_))) => {
                self.looks.push((r.clone(), Look::Quote));
                let mut at = r.start;
                for line in src[r.clone()].split_inclusive('\n') {
                    let n = quote_signs(line);
                    if n > 0 {
                        self.looks.push((at..at + n, Look::Marker));
                        self.veils.push(Veil { node: at..at + line.trim_end().len(), parts: vec![(at..at + n, "")] });
                    }
                    at += line.len();
                }
                self.quotes.push(r);
            }
            Tag::Item => {
                let at = r.start + src[r.clone()].len() - src[r.clone()].trim_start().len();
                let digits = src[at..r.end].bytes().take_while(u8::is_ascii_digit).count();
                let sign = at..(at + digits + 1).min(r.end);
                let line = src[..at].rfind('\n').map_or(0, |i| i + 1);
                if line < at && src[line..at].bytes().all(|b| b == b' ') {
                    self.looks.push((line..at, Look::Indent));
                }
                self.looks.push((sign.clone(), Look::Sign));
                if digits == 0 && sign.end < r.end {
                    self.veils.push(Veil { node: sign.clone(), parts: vec![(sign, "•")] });
                }
            }
            Tag::Table(_) => self.looks.push((r, Look::Table)),
            Tag::HtmlBlock => self.looks.push((r, Look::Html)),
            _ => {}
        }
    }

    fn table(&mut self, src: &str, tag: &Tag, r: &Range<usize>, stack: &[Open]) {
        match tag {
            Tag::Table(sides) if stack.is_empty() => {
                let side = |a: &Alignment| match a {
                    Alignment::None => Side::None,
                    Alignment::Left => Side::Left,
                    Alignment::Center => Side::Center,
                    Alignment::Right => Side::Right,
                };
                self.tables.push(Table { range: trimmed(src, r.clone()), sides: sides.iter().map(side).collect(), rows: Vec::new() });
            }
            Tag::TableHead | Tag::TableRow if stack.len() == 1 => {
                if let Some(t) = self.tables.last_mut() {
                    t.rows.push(Vec::new());
                }
            }
            Tag::TableCell if stack.len() == 2 => {
                if let Some(row) = self.tables.last_mut().and_then(|t| t.rows.last_mut()) {
                    row.push(r.clone());
                }
            }
            _ => {}
        }
    }

    fn break_before(&mut self, tag: &Tag) {
        match tag {
            Tag::TableCell => {
                if !self.plain.is_empty() && !self.plain.ends_with('\n') {
                    self.plain.push(' ');
                }
            }
            Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::Link { .. } | Tag::Image { .. } => {}
            _ => self.new_line(),
        }
    }

    fn end(&mut self, src: &str, o: Open) {
        let r = o.range;
        let pair = |n: usize| (r.start..r.start + n, r.end - n..r.end);
        match o.tag {
            Tag::Strong => {
                let (open, close) = pair(2);
                self.inline(Style::Bold, open, close, String::new());
            }
            Tag::Emphasis => {
                let (open, close) = pair(1);
                self.inline(Style::Italic, open, close, String::new());
            }
            Tag::Strikethrough => {
                let (open, close) = pair(if src[r.clone()].starts_with("~~") { 2 } else { 1 });
                self.inline(Style::Strike, open, close, String::new());
            }
            Tag::Link { dest_url, .. } => {
                let text = &src[r.clone()];
                let (open, close) = if text.starts_with('<') {
                    pair(1)
                } else if text.starts_with('[') {
                    let end = o.inside.map_or(r.start + 1, |i| i.end);
                    let end = end + src[end..r.end].find(']').unwrap_or(0);
                    (r.start..r.start + 1, end..r.end)
                } else {
                    pair(0)
                };
                self.inline(Style::Link, open, close, dest_url.into_owned());
            }
            Tag::Image { .. } => self.looks.push((r, Look::Link)),
            // Без знаков столбцы разъехались бы.
            Tag::Table(_) => self.veils.retain(|v| v.node.start < r.start),
            Tag::Heading { .. } => self.heading(src, r, o.inside),
            _ => {}
        }
    }

    fn heading(&mut self, src: &str, r: Range<usize>, inside: Option<Range<usize>>) {
        let r = trimmed(src, r);
        let Some(inside) = inside else { return self.looks.push((r, Look::Marker)) };
        let tail = inside.end.min(r.end)..r.end;
        if src[r.clone()].starts_with('#') {
            let open = r.start..inside.start;
            self.looks.push((open.clone(), Look::Marker));
            self.looks.push((tail.clone(), Look::Marker));
            self.veils.push(Veil { node: r, parts: vec![(open, ""), (tail, "")] });
        } else {
            self.looks.push((tail, Look::Marker));
        }
    }

    fn task(&mut self, src: &str, r: Range<usize>, done: bool, stack: &[Open]) {
        self.looks.push((r.clone(), Look::Sign));
        let Some(item) = stack.iter().rev().find(|o| matches!(o.tag, Tag::Item)) else { return };
        let start = item.range.start + src[item.range.clone()].len() - src[item.range.clone()].trim_start().len();
        // Общий знак задачи вместо точки и скобок.
        if matches!(self.veils.last(), Some(v) if v.node.start == start) {
            self.veils.pop();
        }
        self.veils.push(Veil {
            node: start..r.end,
            parts: vec![(start..r.start, ""), (r.clone(), if done { "☑" } else { "☐" })],
        });
        if done {
            let line = src[r.end..].find('\n').map_or(src.len(), |i| r.end + i);
            self.looks.push((r.end..line, Look::Done));
        }
    }

    /// Начертание, внутри которого лежит всё выделение или стоит курсор.
    pub fn around(&self, style: Style, a: usize, b: usize) -> Option<&Inline> {
        self.inlines.iter().rev().find(|i| {
            i.style == style
                && if a == b { i.open.end <= a && a <= i.close.start } else { i.open.start <= a && b <= i.close.end }
        })
    }

    pub fn in_code(&self, at: usize) -> bool {
        self.code.iter().any(|c| c.start <= at && at <= c.end)
    }
}

/// Сколько байт в начале строки занимают знаки цитаты вместе с пробелами вокруг.
pub fn quote_signs(line: &str) -> usize {
    let mut n = 0;
    loop {
        let rest = &line[n..];
        let inner = rest.trim_start_matches(' ');
        if rest.len() - inner.len() > 3 || !inner.starts_with('>') {
            return n;
        }
        n = line.len() - inner.len() + 1;
        n += usize::from(line[n..].starts_with(' '));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Текст, который видно, когда курсор далеко.
    fn shown(src: &str) -> String {
        let scan = Scan::new(src);
        let mut parts: Vec<_> = scan.veils.iter().flat_map(|v| v.parts.clone()).collect();
        parts.sort_by_key(|p| (p.0.start, p.0.end));
        let (mut out, mut at) = (String::new(), 0);
        for (r, with) in parts {
            assert!(r.start >= at, "знаки не должны перекрываться: {src:?} {r:?}");
            out.push_str(&src[at..r.start]);
            out.push_str(with);
            at = r.end;
        }
        out + &src[at..]
    }

    #[test]
    fn signs_hide_and_words_stay() {
        for (src, want) in [
            ("# Заголовок", "Заголовок"),
            ("## Two ##", "Two"),
            ("a **жир *и* б** `код` ~~нет~~", "a жир и б код нет"),
            ("***both***", "both"),
            ("``a ` b``", "a ` b"),
            ("[текст](https://a.example/x \"t\") дальше", "текст дальше"),
            ("[**b** `c`](u) [ref][1]\n\n[1]: /x", "b c ref\n\n[1]: /x"),
            ("<https://a.example> https://b.example", "https://a.example https://b.example"),
            ("- раз\n  - два\n1. три", "• раз\n  • два\n1. три"),
            ("- [ ] a\n- [x] b", "☐ a\n☑ b"),
            ("> цитата\n> > глубже\nлениво", "цитата\nглубже\nлениво"),
            ("Setext\n===", "Setext\n==="),
            ("*a*\n\n|`b`|\n|-|\n|**c**|", "a\n\n|`b`|\n|-|\n|**c**|"),
            ("```rust\nlet a = **b**;\n```", "```rust\nlet a = **b**;\n```"),
            ("---\ntitle: x\n---\n# H", "---\ntitle: x\n---\nH"),
            ("2 * 3 * 4 и snake_case_name \\*нет\\*", "2 * 3 * 4 и snake_case_name \\*нет\\*"),
        ] {
            assert_eq!(shown(src), want, "{src:?}");
        }
    }

    #[test]
    fn plain_text_has_no_markup() {
        let s = Scan::new("# T\n\nFirst **bold**\nline\n\n- one\n- two\n\n| a | b |\n|---|---|\n| c | d |\n");
        assert_eq!(s.plain, "T\nFirst bold\nline\none\ntwo\na b\nc d");
        assert_eq!(s.first.trim(), "First bold");
        assert_eq!(Scan::new("# Only title").first, "Only title");
        assert_eq!(Scan::new("").first, "");
    }

    #[test]
    fn nothing_breaks_the_scan() {
        let bits = ["#", "**", "*", "`", "```\n", "~~", "[", "](", ")", "> ", "- ", "- [x] ", "1. ", "\n", " ", "я", "|", "---\n", "<b>", "\\", "\t", "![", "[^1]"];
        // Псевдослучайные сочетания: диапазоны обязаны резать текст по границам символов.
        let mut seed = 7_u64;
        for _ in 0..4000 {
            let mut src = String::new();
            for _ in 0..12 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                src.push_str(bits[(seed >> 33) as usize % bits.len()]);
            }
            let scan = Scan::new(&src);
            let looks = scan.looks.iter().map(|l| l.0.clone());
            for r in looks.chain(scan.veils.iter().flat_map(|v| v.parts.iter().map(|p| p.0.clone()))) {
                assert!(src.get(r.clone()).is_some(), "{src:?} {r:?}");
            }
        }
    }
}
