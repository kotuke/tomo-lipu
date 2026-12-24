//! Правки Markdown: кнопки панели и клавиши меняют сами знаки разметки.

use std::ops::Range;

use rune::TextEdit;

use crate::scan::{Scan, Style, quote_signs};

/// Чем строка становится благодаря знаку в начале.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Body,
    Heading(u8),
    Bullet,
    Number,
    Task,
}

/// Начало строки: цитаты, отступ и знак.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lead {
    pub kind: Kind,
    /// Конец знаков цитаты.
    quote: usize,
    /// Начало знака, после отступа.
    sign: usize,
    /// Ширина самого знака с пробелом: на столько сдвигается вложенный список.
    width: usize,
    /// Начало текста.
    pub text: usize,
}

impl Lead {
    pub fn of(line: &str) -> Self {
        let quote = quote_signs(line);
        let sign = line.len() - line[quote..].trim_start_matches([' ', '\t']).len();
        let rest = &line[sign..];
        let spaced = |n: usize| (rest.len() == n || rest[n..].starts_with(' ')).then(|| (n + 1).min(rest.len()));
        let count = |f: fn(&u8) -> bool| rest.bytes().take_while(f).count();
        let hashes = count(|b| *b == b'#');
        let digits = count(u8::is_ascii_digit);
        let mut lead = Self { kind: Kind::Body, quote, sign, width: 0, text: sign };
        if (1..=6).contains(&hashes)
            && let Some(n) = spaced(hashes)
        {
            (lead.kind, lead.width) = (Kind::Heading(hashes as u8), n);
        } else if (1..=9).contains(&digits)
            && rest[digits..].starts_with(['.', ')'])
            && let Some(n) = spaced(digits + 1)
        {
            (lead.kind, lead.width) = (Kind::Number, n);
        } else if rest.starts_with(['-', '*', '+'])
            && let Some(n) = spaced(1)
        {
            (lead.kind, lead.width) = (Kind::Bullet, n);
        }
        lead.text = sign + lead.width;
        if lead.kind == Kind::Bullet && ["[ ]", "[x]", "[X]"].iter().any(|t| line[lead.text..].starts_with(t)) {
            let after = &line[lead.text + 3..];
            if after.is_empty() || after.starts_with(' ') {
                lead.kind = Kind::Task;
                lead.text += 3 + usize::from(!after.is_empty());
            }
        }
        lead
    }

    fn is_list(self) -> bool {
        matches!(self.kind, Kind::Bullet | Kind::Number | Kind::Task)
    }
}

fn line_at(text: &str, at: usize) -> Range<usize> {
    let start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    start..text[at..].find('\n').map_or(text.len(), |i| at + i)
}

/// Строки, которых касается выделение. Строка, перед которой оно кончилось, не считается.
fn picked(e: &TextEdit) -> Range<usize> {
    let (a, b) = e.range();
    let b = if b > a && e.text[..b].ends_with('\n') { b - 1 } else { b };
    line_at(&e.text, a).start..line_at(&e.text, b).end
}

fn replace(e: &mut TextEdit, r: Range<usize>, with: &str) {
    e.set_selection(r.start, r.end);
    e.insert(with);
}

/// Переписывает затронутые строки. Курсор остаётся у своего текста, выделение охватывает все строки.
fn rewrite(e: &mut TextEdit, mut f: impl FnMut(&str) -> String) {
    let r = picked(e);
    let (a, b) = e.range();
    let new: Vec<String> = e.text[r.clone()].split('\n').map(&mut f).collect();
    let new = new.join("\n");
    if new == e.text[r.clone()] {
        return;
    }
    e.undo_group(|e| {
        replace(e, r.clone(), &new);
        let end = r.start + new.len();
        if a == b {
            e.set_caret(end.saturating_sub(r.end - a).max(r.start));
        } else {
            e.set_selection(r.start, end);
        }
    });
}

pub fn kind(e: &TextEdit) -> Kind {
    let line = line_at(&e.text, e.range().0);
    Lead::of(&e.text[line]).kind
}

pub fn is_quote(e: &TextEdit) -> bool {
    let line = line_at(&e.text, e.range().0);
    quote_signs(&e.text[line]) > 0
}

/// Ставит вид строк. Если все они уже такие, возвращает их к обычному тексту.
pub fn set_kind(e: &mut TextEdit, to: Kind) {
    let r = picked(e);
    let blank = |l: &str| l[quote_signs(l)..].trim().is_empty();
    let lone = !e.text[r.clone()].contains('\n');
    let same = e.text[r].split('\n').filter(|l| lone || !blank(l)).all(|l| Lead::of(l).kind == to);
    let to = if same { Kind::Body } else { to };
    let mut n = 0;
    rewrite(e, |line| {
        if !lone && blank(line) {
            return line.into();
        }
        let lead = Lead::of(line);
        n += 1;
        let sign = match to {
            Kind::Body => String::new(),
            Kind::Heading(l) => format!("{} ", "#".repeat(l.into())),
            Kind::Bullet => "- ".into(),
            Kind::Number => format!("{n}. "),
            Kind::Task => "- [ ] ".into(),
        };
        // Отступ нужен вложенным спискам. Обычную строку и заголовок он превратил бы в код.
        let keep = if matches!(to, Kind::Body | Kind::Heading(_)) { lead.quote } else { lead.sign };
        format!("{}{sign}{}", &line[..keep], &line[lead.text..])
    });
}

pub fn toggle_quote(e: &mut TextEdit) {
    let all = e.text[picked(e)].split('\n').all(|l| quote_signs(l) > 0);
    rewrite(e, |line| {
        if !all {
            return if line.is_empty() { ">".into() } else { format!("> {line}") };
        }
        let rest = &line[line.find('>').map_or(0, |i| i + 1)..];
        rest.strip_prefix(' ').unwrap_or(rest).into()
    });
}

/// Enter: продолжает список или цитату, а на пустом пункте заканчивает их. `false`, если строка обычная.
pub fn enter(e: &mut TextEdit, scan: &Scan) -> bool {
    let (at, end) = e.range();
    if at != end || scan.in_code(at) {
        return false;
    }
    let r = line_at(&e.text, at);
    let line = &e.text[r.clone()];
    let lead = Lead::of(line);
    if !lead.is_list() && lead.quote == 0 || at < r.start + lead.text {
        return false;
    }
    if line[lead.text..].trim().is_empty() {
        // Из списка в цитате выходим в цитату, а уже из неё в обычный текст.
        let keep = if lead.is_list() { line[..lead.quote].to_owned() } else { String::new() };
        e.undo_group(|e| replace(e, r, &keep));
        return true;
    }
    let sign = &line[lead.sign..lead.text];
    let next = match lead.kind {
        Kind::Number => {
            let digits = sign.bytes().take_while(u8::is_ascii_digit).count();
            let n: u64 = sign[..digits].parse().unwrap_or(0);
            format!("{}{} ", n + 1, &sign[digits..=digits])
        }
        Kind::Task => format!("{} [ ] ", &sign[..1]),
        Kind::Bullet => format!("{} ", &sign[..1]),
        _ => String::new(),
    };
    let quote = &line[..lead.quote];
    let gap = if quote.ends_with('>') { " " } else { "" };
    let next = format!("\n{quote}{gap}{}{next}", &line[lead.quote..lead.sign]);
    e.insert(&next);
    true
}

/// Tab сдвигает пункты списка, а в остальном тексте ставит пробелы.
pub fn tab(e: &mut TextEdit, back: bool) {
    let r = picked(e);
    let list = e.text[r].split('\n').any(|l| Lead::of(l).is_list());
    if !list && !back && e.range().0 == e.range().1 {
        return e.insert("    ");
    }
    rewrite(e, |line| {
        let lead = Lead::of(line);
        let step = if lead.kind == Kind::Number { lead.width } else { 2 };
        let (quote, rest) = line.split_at(lead.quote);
        if back {
            let spaces = rest.bytes().take_while(|b| *b == b' ').count();
            return format!("{quote}{}", &rest[spaces.min(step)..]);
        }
        if line.trim().is_empty() {
            return line.into();
        }
        format!("{quote}{}{rest}", " ".repeat(step))
    });
}

fn unwrap(e: &mut TextEdit, open: &Range<usize>, close: &Range<usize>) {
    let (a, b) = e.range();
    let shift = |at: usize| {
        let at = if at >= close.end { at - close.len() } else { at.min(close.start) };
        if at >= open.end { at - open.len() } else { at.min(open.start) }
    };
    let inner = e.text[open.end..close.start].to_owned();
    replace(e, open.start..close.end, &inner);
    e.set_selection(shift(a), shift(b));
}

/// Ставит или снимает начертание у выделения, слова под курсором или следующего ввода.
pub fn toggle(e: &mut TextEdit, scan: &Scan, style: Style) {
    let sign = style.sign();
    let (a, b) = e.range();
    if let Some(i) = scan.around(style, a, b).cloned() {
        if a == b && a == i.close.start {
            return e.set_caret(i.close.end);
        }
        return e.undo_group(|e| unwrap(e, &i.open, &i.close));
    }
    let empty = a >= sign.len() && e.text[..a].ends_with(sign) && e.text[a..].starts_with(sign);
    if a == b && empty && !(style == Style::Italic && e.text[..a].ends_with("**")) {
        return e.undo_group(|e| replace(e, a - sign.len()..a + sign.len(), ""));
    }
    if a == b {
        let word = |c: char| c.is_alphanumeric() || c == '\'' || c == '’';
        let start = e.text[..a].rfind(|c| !word(c)).map_or(0, |i| i + e.text[i..].chars().next().map_or(1, char::len_utf8));
        let end = e.text[a..].find(|c| !word(c)).map_or(e.text.len(), |i| a + i);
        return e.undo_group(|e| {
            if start < a && a < end {
                let text = format!("{sign}{}{sign}", &e.text[start..end]);
                replace(e, start..end, &text);
            } else {
                e.insert(&format!("{sign}{sign}"));
            }
            e.set_caret(a + sign.len());
        });
    }
    // Одинаковые знаки внутри выделения порвали бы новую пару.
    let mut inner: Vec<Range<usize>> = scan
        .inlines
        .iter()
        .filter(|i| i.style == style && a <= i.open.start && i.close.end <= b)
        .flat_map(|i| [i.open.clone(), i.close.clone()])
        .collect();
    inner.sort_by_key(|r| r.start);
    let mut out = String::new();
    let mut from = a;
    // Начертание не переходит через границу абзаца, поэтому каждая строка получает свою пару.
    for (i, line) in e.text[a..b].split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let lead = if from == line_at(&e.text, from).start { Lead::of(line).text } else { 0 };
        let mut body = String::new();
        let mut at = from + lead;
        let whole = at..from + line.len();
        for r in inner.iter().filter(|r| whole.start <= r.start && r.end <= whole.end) {
            body.push_str(&e.text[at..r.start]);
            at = r.end;
        }
        body.push_str(&e.text[at..whole.end]);
        let core = body.trim();
        out.push_str(&line[..lead]);
        if core.is_empty() {
            out.push_str(&body);
        } else {
            let head = body.len() - body.trim_start().len();
            out.push_str(&format!("{}{sign}{core}{sign}{}", &body[..head], &body[head + core.len()..]));
        }
        from += line.len() + 1;
    }
    e.undo_group(|e| {
        replace(e, a..b, &out);
        e.set_selection(a, a + out.len());
    });
}

/// Ставит, меняет или снимает ссылку. `typed` вставляется, когда ничего не выделено.
pub fn set_link(e: &mut TextEdit, scan: &Scan, typed: &str, url: Option<&str>) {
    let (a, b) = e.range();
    // Скобки и пробелы в адресе закончили бы ссылку раньше времени.
    let dest = url.map(|u| if u.contains(['(', ')', ' ']) { format!("<{u}>") } else { u.to_owned() });
    let now = scan.around(Style::Link, a, b).cloned();
    e.undo_group(|e| match (now, dest) {
        (Some(i), None) => unwrap(e, &i.open, &i.close),
        (Some(i), Some(dest)) => {
            let text = e.text[i.open.end..i.close.start].to_owned();
            let new = format!("[{text}]({dest})");
            replace(e, i.range(), &new);
        }
        (None, Some(dest)) => {
            let text = if a == b { typed.to_owned() } else { e.text[a..b].to_owned() };
            e.insert(&format!("[{text}]({dest})"));
        }
        (None, None) => {}
    });
}

/// Вставляет блок отдельно от соседнего текста. `pick` это то, что в нём сразу выделить.
pub fn insert_block(e: &mut TextEdit, block: &str, pick: Range<usize>) {
    let line = line_at(&e.text, e.range().1);
    let blank = e.text[line.clone()].trim().is_empty();
    let at = if blank { line.start } else { line.end };
    let before = &e.text[..at];
    let head = match () {
        () if before.is_empty() || before.ends_with("\n\n") => "",
        () if before.ends_with('\n') => "\n",
        () => "\n\n",
    };
    let after = &e.text[line.end..];
    let tail = if after.starts_with("\n\n") || after == "\n" { "" } else { "\n" };
    let start = at + head.len();
    let text = format!("{head}{block}{tail}");
    e.undo_group(|e| {
        replace(e, at..line.end, &text);
        e.set_selection(start + pick.start, start + pick.end);
    });
}

/// Оборачивает затронутые строки в блок кода или убирает его ограду.
pub fn toggle_code_block(e: &mut TextEdit, scan: &Scan) {
    let at = e.range().0;
    let fenced = scan.code.iter().find(|c| c.start <= at && at <= c.end && e.text[(*c).clone()].starts_with(['`', '~']));
    if let Some(c) = fenced.cloned() {
        let body: Vec<&str> = e.text[c.clone()].split('\n').skip(1).collect();
        let shut = body.last().is_some_and(|l| l.trim_start().starts_with(['`', '~']));
        let body = body[..body.len() - usize::from(shut)].join("\n");
        return e.undo_group(|e| {
            replace(e, c.clone(), &body);
            e.set_selection(c.start, c.start + body.len());
        });
    }
    let r = picked(e);
    let body = e.text[r.clone()].to_owned();
    if body.trim().is_empty() {
        return insert_block(e, "```\n\n```", 4..4);
    }
    // Ограда длиннее любой, что уже есть внутри.
    let ticks = body.split(|c| c != '`').map(str::len).max().unwrap_or(0).max(2) + 1;
    let fence = "`".repeat(ticks);
    e.undo_group(|e| {
        replace(e, r.clone(), &format!("{fence}\n{body}\n{fence}"));
        let start = r.start + ticks + 1;
        e.set_selection(start, start + body.len());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `‹` и `›` отмечают края выделения, `|` курсор.
    fn parse(s: &str) -> TextEdit {
        let (a, b) = match s.find('|') {
            Some(i) => (i, i),
            None => (s.find('‹').unwrap(), s.find('›').unwrap() - '‹'.len_utf8()),
        };
        let mut e = TextEdit::new(s.replace(['|', '‹', '›'], ""));
        e.set_selection(a, b);
        e
    }

    fn print(e: &TextEdit) -> String {
        let (a, b) = e.range();
        let t = &e.text;
        if a == b { format!("{}|{}", &t[..a], &t[a..]) } else { format!("{}‹{}›{}", &t[..a], &t[a..b], &t[b..]) }
    }

    /// Проверяет правку и то, что одна отмена возвращает прежний текст.
    #[track_caller]
    fn check(from: &str, to: &str, f: impl FnOnce(&mut TextEdit, &Scan)) {
        let mut e = parse(from);
        let was = e.text.clone();
        let scan = Scan::new(&was);
        f(&mut e, &scan);
        assert_eq!(print(&e), to, "{from}");
        if e.text != was {
            e.undo();
            assert_eq!(e.text, was, "отмена: {from}");
        }
    }

    #[test]
    fn line_kinds_switch_and_toggle() {
        for (from, kind, to) in [
            ("сло|во", Kind::Heading(2), "## сло|во"),
            ("## сло|во", Kind::Heading(2), "сло|во"),
            ("# a|", Kind::Bullet, "- a|"),
            ("|", Kind::Task, "- [ ] |"),
            ("- [x] a|", Kind::Number, "1. a|"),
            ("> a|", Kind::Bullet, "> - a|"),
            ("  - a|", Kind::Body, "a|"),
            ("‹a\n\nb›", Kind::Number, "‹1. a\n\n2. b›"),
            ("‹- a\nb\n›c", Kind::Bullet, "‹- a\n- b›\nc"),
            ("‹- a\n- b›", Kind::Bullet, "‹a\nb›"),
        ] {
            check(from, to, |e, _| set_kind(e, kind));
        }
        assert_eq!(kind(&parse("-|нет")), Kind::Body);
        assert_eq!(kind(&parse("#hash|")), Kind::Body);
        assert_eq!(kind(&parse("12) да|")), Kind::Number);
    }

    #[test]
    fn enter_continues_lists_and_leaves_them() {
        for (from, to) in [
            ("- a|", "- a\n- |"),
            ("- a|b", "- a\n- |b"),
            ("  * [x] a|", "  * [x] a\n  * [ ] |"),
            ("9. a|", "9. a\n10. |"),
            ("3) a|", "3) a\n4) |"),
            ("> a|", "> a\n> |"),
            ("> - a|", "> - a\n> - |"),
            ("> - |", "> |"),
            ("- a\n- |", "- a\n|"),
            ("> |", "|"),
        ] {
            check(from, to, |e, s| assert!(enter(e, s), "{from}"));
        }
        for plain in ["a|", "# a|", "|- a", "```\n- a|\n```", "‹- a›"] {
            check(plain, plain, |e, s| assert!(!enter(e, s), "{plain}"));
        }
    }

    #[test]
    fn tab_nests_list_items() {
        check("- a|", "  - a|", |e, _| tab(e, false));
        check("1. a|", "   1. a|", |e, _| tab(e, false));
        check("  - a|", "- a|", |e, _| tab(e, true));
        check("- a|", "- a|", |e, _| tab(e, true));
        check("‹- a\n- b›", "‹  - a\n  - b›", |e, _| tab(e, false));
        check("a|", "a    |", |e, _| tab(e, false));
    }

    #[test]
    fn styles_wrap_and_unwrap() {
        for (from, style, to) in [
            ("a ‹слово› b", Style::Bold, "a ‹**слово**› b"),
            ("a ‹**слово**› b", Style::Bold, "a ‹слово› b"),
            ("a **‹слово›** b", Style::Bold, "a ‹слово› b"),
            ("a ‹ b › c", Style::Italic, "a ‹ *b* › c"),
            ("‹a **b** c›", Style::Bold, "‹**a b c**›"),
            ("‹- a\n\n- b›", Style::Strike, "‹- ~~a~~\n\n- ~~b~~›"),
            ("‹**a**›", Style::Italic, "‹***a***›"),
            ("сл|ово", Style::Code, "`сл|ово`"),
            ("a |", Style::Bold, "a **|**"),
            ("a **|**", Style::Bold, "a |"),
            ("**a|** b", Style::Bold, "**a**| b"),
            ("**a|b** c", Style::Bold, "a|b c"),
        ] {
            check(from, to, |e, s| toggle(e, s, style));
        }
    }

    #[test]
    fn links_are_set_changed_and_removed() {
        let set = |url: &'static str| move |e: &mut TextEdit, s: &Scan| set_link(e, s, "a.example", Some(url));
        check("see ‹docs›", "see [docs](https://a.example)|", set("https://a.example"));
        check("|", "[a.example](https://a.example)|", set("https://a.example"));
        check("[do|cs](x \"t\") b", "[docs](https://a.example)| b", set("https://a.example"));
        check("‹w›", "[w](<https://a.example/x_(y)>)|", set("https://a.example/x_(y)"));
        check("[do|cs](x) b", "do|cs b", |e, s| set_link(e, s, "", None));
        check("‹a›", "‹a›", |e, s| set_link(e, s, "", None));
    }

    #[test]
    fn blocks_keep_blank_lines_around() {
        check("a|", "a\n\n---\n|", |e, _| insert_block(e, "---", 4..4));
        check("a\n|\nb", "a\n\n‹---›\n\nb", |e, _| insert_block(e, "---", 0..3));
        check("‹a\nb›", "```\n‹a\nb›\n```", toggle_code_block);
        check("```rs\na|\n```", "‹a›", toggle_code_block);
        check("‹x ``` y›", "````\n‹x ``` y›\n````", toggle_code_block);
        check("|", "```\n|\n```\n", toggle_code_block);
        check("‹a\n\nb›", "‹> a\n>\n> b›", |e, _| toggle_quote(e));
        check("‹> a\n>\n> b›", "‹a\n\nb›", |e, _| toggle_quote(e));
    }
}
