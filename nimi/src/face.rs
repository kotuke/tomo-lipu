//! Шрифт, размер и выравнивание. У Rune таких пометок нет, а пометка цвета держит только цвет, зато
//! редактор сам переносит её при правке, отмене и вставке. Поэтому сочетание цвета, шрифта, размера и
//! выравнивания получает свой код и хранится в пометке цвета. Код похож на сам цвет: в чужой программе
//! вставленный текст выглядит как надо.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{LazyLock, Mutex, MutexGuard};

use rune::{Mark, MarkRange, TextEdit};

/// Выравнивание абзаца.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
    Justify,
}

impl Align {
    pub const ALL: [Self; 4] = [Self::Start, Self::Center, Self::End, Self::Justify];

    pub fn name(self) -> &'static str {
        match self {
            Self::Start => "left",
            Self::Center => "center",
            Self::End => "right",
            Self::Justify => "justify",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.name() == name)
    }
}

/// Вид знака помимо начертаний. `None` значит «как задаёт стиль абзаца».
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Face {
    pub color: Option<u32>,
    pub font: Option<String>,
    /// В половинах пункта, как в Word: 21 это 10,5.
    pub size: Option<u16>,
    /// Важно только у последнего знака абзаца: выравнивание хранит он, как знак абзаца в Word.
    pub align: Align,
}

#[derive(Default)]
struct Codes {
    faces: HashMap<u32, Face>,
    codes: HashMap<Face, u32>,
}

static CODES: LazyLock<Mutex<Codes>> = LazyLock::new(Mutex::default);

fn codes() -> MutexGuard<'static, Codes> {
    CODES.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Face {
    pub fn of_color(color: Option<u32>) -> Self {
        Self { color, ..Self::default() }
    }

    fn is_plain(&self) -> bool {
        *self == Self::of_color(self.color)
    }

    /// Пометка с этим видом. `None`, если вид обычный.
    pub fn mark(&self) -> Option<Mark> {
        if *self == Self::default() {
            return None;
        }
        let mut c = codes();
        if let Some(code) = c.codes.get(self) {
            return Some(Mark::Color(format!("#{code:06x}")));
        }
        let near = self.color.unwrap_or(0x1D_1D1F);
        let taken = |c: &Codes, code: u32| c.faces.contains_key(&code);
        if self.is_plain() && !taken(&c, near) {
            c.faces.insert(near, self.clone());
            c.codes.insert(self.clone(), near);
            return Some(Mark::Color(format!("#{near:06x}")));
        }
        // Сначала меняем младшие биты всех трёх цветов, чтобы разницы не было видно.
        let close = (1..4096_u32).map(|n| near ^ (n & 0xF | (n >> 4 & 0xF) << 8 | (n >> 8) << 16));
        let code = close.chain(0..0x100_0000).find(|code| !taken(&c, *code))?;
        c.faces.insert(code, self.clone());
        c.codes.insert(self.clone(), code);
        Some(Mark::Color(format!("#{code:06x}")))
    }

    /// Вид, который хранит пометка. У остальных пометок его нет.
    pub fn of_mark(m: &Mark) -> Option<Self> {
        let code = u32::from_str_radix(m.color_hex()?.trim_start_matches('#'), 16).ok()?;
        Some(codes().faces.get(&code).cloned().unwrap_or_else(|| Self::of_color(Some(code))))
    }

    pub fn of_marks(marks: &[Mark]) -> Self {
        marks.iter().find_map(Self::of_mark).unwrap_or_default()
    }
}

/// Пометки с другим видом: цвет в них заменён.
pub fn with_face(marks: &[Mark], face: &Face) -> Vec<Mark> {
    let mut out: Vec<Mark> = marks.iter().filter(|m| m.color_hex().is_none()).cloned().collect();
    out.extend(face.mark());
    out
}

/// Меняет вид у знаков `range`.
pub fn recolor(marks: &mut Vec<MarkRange>, range: Range<usize>, change: impl Fn(&mut Face)) {
    if range.is_empty() {
        return;
    }
    let mut rest = Vec::with_capacity(marks.len() + 2);
    let mut found: Vec<(Range<usize>, Face)> = Vec::new();
    for m in marks.drain(..) {
        let (a, b) = (m.start.max(range.start), m.end.min(range.end));
        let Some(face) = Face::of_mark(&m.mark).filter(|_| a < b) else {
            rest.push(m);
            continue;
        };
        if m.start < a {
            rest.push(MarkRange::new(m.start..a, m.mark.clone()));
        }
        if m.end > b {
            rest.push(MarkRange::new(b..m.end, m.mark));
        }
        found.push((a..b, face));
    }
    found.sort_by_key(|(r, _)| r.start);
    let mut put = |r: Range<usize>, mut face: Face| {
        change(&mut face);
        if let Some(mark) = face.mark().filter(|_| !r.is_empty()) {
            rest.push(MarkRange::new(r, mark));
        }
    };
    let mut at = range.start;
    for (r, face) in found {
        put(at..r.start, Face::default());
        at = r.end;
        put(r, face);
    }
    put(at..range.end, Face::default());
    *marks = rest;
}

/// Вид знаков `range` по кускам, без пропусков.
pub fn faces(edit: &TextEdit, range: Range<usize>) -> Vec<(Range<usize>, Face)> {
    let mut out: Vec<(Range<usize>, Face)> = Vec::new();
    let mut at = range.start;
    let marked = edit.marks().iter().filter(|m| m.start < range.end && m.end > range.start);
    for (m, face) in marked.filter_map(|m| Some((m, Face::of_mark(&m.mark)?))) {
        let (a, b) = (m.start.max(at), m.end.min(range.end));
        if at < a {
            out.push((at..a, Face::default()));
        }
        out.push((a..b, face));
        at = b;
    }
    if at < range.end {
        out.push((at..range.end, Face::default()));
    }
    out
}

pub fn face_at(edit: &TextEdit, at: usize) -> Face {
    let m = edit.marks().iter().filter(|m| m.start <= at && at < m.end);
    m.filter_map(|m| Face::of_mark(&m.mark)).next().unwrap_or_default()
}

/// Вид, с которым ляжет следующий набранный знак.
pub fn typing(edit: &TextEdit) -> Face {
    Face::of_marks(&edit.active_marks())
}

/// Меняет вид выделения, а без него вид будущего текста.
pub fn change(edit: &mut TextEdit, change: impl Fn(&mut Face)) {
    let (a, b) = edit.range();
    if a == b {
        let mut face = typing(edit);
        change(&mut face);
        match face.mark() {
            Some(m) => edit.set_mark(m),
            None => edit.set_color(None),
        }
        return;
    }
    edit.undo_group(|e| {
        let mut marks = e.marks().to_vec();
        recolor(&mut marks, a..b, change);
        e.set_marks(marks);
    });
}

/// Абзац: строки, соединённые мягкими переносами. Конец вместе с переводом строки, если он есть.
#[derive(Clone, Debug, PartialEq)]
pub struct Paragraph {
    pub lines: Range<usize>,
    pub range: Range<usize>,
    pub align: Align,
}

pub fn paragraphs(edit: &TextEdit) -> Vec<Paragraph> {
    let mut out: Vec<Paragraph> = Vec::new();
    let soft = edit.soft_breaks();
    let mut start = 0;
    for (i, line) in edit.text.split_inclusive('\n').chain(edit.text.ends_with('\n').then_some("")).enumerate() {
        let end = start + line.len();
        match out.last_mut() {
            Some(p) if soft.binary_search(&(i as u32)).is_ok() => {
                p.lines.end = i + 1;
                p.range.end = end;
            }
            _ => out.push(Paragraph { lines: i..i + 1, range: start..end, align: Align::Start }),
        }
        start = end;
    }
    if out.is_empty() {
        out.push(Paragraph { lines: 0..1, range: 0..0, align: Align::Start });
    }
    let aligned: Vec<_> = edit.marks().iter().filter_map(|m| Some((m, Face::of_mark(&m.mark)?.align))).collect();
    let mut from = 0;
    for p in out.iter_mut().filter(|p| !p.range.is_empty()) {
        // Пометки цвета не пересекаются и стоят по порядку.
        from += aligned[from..].partition_point(|(m, _)| m.end < p.range.end);
        let last = p.range.end - 1;
        p.align = aligned.get(from).filter(|(m, _)| m.start <= last && last < m.end).map_or(Align::Start, |(_, a)| *a);
    }
    out
}

/// Абзацы, которых касается выделение.
pub fn touched(all: &[Paragraph], (a, b): (usize, usize)) -> Range<usize> {
    let of = |at: usize| all.partition_point(|p| p.range.start <= at).saturating_sub(1);
    let first = of(a);
    // Выделение, которое кончается в начале абзаца, его не касается.
    let last = if a < b && all.get(of(b)).is_some_and(|p| p.range.start == b) { of(b - 1) } else { of(b) };
    first..last.max(first) + 1
}

/// Выравнивает абзацы выделения. У пустого последнего абзаца знаков нет: вид запомнит курсор.
pub fn set_align(edit: &mut TextEdit, align: Align) {
    let all = paragraphs(edit);
    let picked = &all[touched(&all, edit.range())];
    let (start, end) = (picked[0].range.start, picked[picked.len() - 1].range.end);
    let (a, b) = edit.range();
    let armed = typing(edit);
    if start < end {
        edit.undo_group(|e| {
            let mut marks = e.marks().to_vec();
            recolor(&mut marks, start..end, |f| f.align = align);
            e.set_marks(marks);
        });
    }
    if a == b {
        let face = Face { align, ..armed };
        if typing(edit) != face {
            match face.mark() {
                Some(m) => edit.set_mark(m),
                None => edit.set_color(None),
            }
        }
    }
}

pub fn is_pure_align(face: &Face) -> bool {
    *face == Face { align: face.align, ..Face::default() }
}

/// Пометки без выравнивания: его сравнивают у абзаца целиком.
pub fn unaligned(m: &Mark) -> Option<Mark> {
    match Face::of_mark(m) {
        Some(f) if f.align != Align::Start => Face { align: Align::Start, ..f }.mark(),
        _ => Some(m.clone()),
    }
}

/// Rune читает из CSS цвет, но не семейство и кегль. На время разбора подменяем
/// стиль скопированного фрагмента цветом, которого в исходном тексте не было.
pub(crate) fn import_html(html: &str) -> TextEdit {
    let mut edit = TextEdit::from_html_with_color(html);
    let color = |m: &Mark| shelf::ooxml::hex_color(m.color_hex()?.trim_start_matches('#'));
    let real: std::collections::HashSet<_> = edit.marks().iter().filter_map(|m| color(&m.mark)).collect();
    let mut free = (0..0x100_0000).filter(|n| !real.contains(n));
    let mut styles = std::collections::HashMap::new();
    let mut rest = html;
    let mut out = String::new();
    const OPEN: &str = r#"<span style=""#;
    while let Some((before, after)) = rest.split_once(OPEN) {
        let Some((css, tail)) = after.split_once('"') else { break };
        let mut face = Face::default();
        for (k, v) in css.split(';').filter_map(|s| s.split_once(':')) {
            let v = v.trim();
            match k.trim() {
                "font-family" => {
                    face.font = v
                        .split(',')
                        .next()
                        .map(|s| s.trim().trim_matches(['\'', '"']))
                        .filter(|s| !s.is_empty() && s.len() < 256)
                        .map(|s| s.replace("&amp;", "&"))
                }
                "font-size" => {
                    face.size = v
                        .strip_suffix("pt")
                        .and_then(|v| v.trim().parse::<f32>().ok())
                        .filter(|n| (1.0..=1638.0).contains(n))
                        .map(|n| (n * 2.).round() as u16)
                }
                "text-align" => face.align = Align::parse(v).unwrap_or_default(),
                "color" => face.color = crate::table::css_color(v),
                _ => {}
            }
        }
        out += before;
        out += OPEN;
        out += css;
        if !face.is_plain()
            && let Some(n) = free.next()
        {
            styles.insert(n, face);
            out += &format!(";color:#{n:06x}");
        }
        rest = &after[after.len() - tail.len() - 1..];
    }
    if !styles.is_empty() {
        out += rest;
        edit = TextEdit::from_html_with_color(&out);
    }
    let mut marks = edit.marks().to_vec();
    for m in &mut marks {
        if let Some(c) = color(&m.mark) {
            let f = styles.get(&c).cloned().unwrap_or_else(|| Face::of_color(Some(c)));
            if let Some(mark) = f.mark() {
                m.mark = mark;
            }
        }
    }
    edit.set_marks(marks);
    edit
}

pub fn html(edit: &TextEdit) -> String {
    html_range(edit, 0..edit.text.len())
}

pub fn html_range(edit: &TextEdit, range: Range<usize>) -> String {
    let mut out = edit.selected_html_range(range.clone());
    for m in edit.marks().iter().filter(|m| m.start < range.end && m.end > range.start) {
        let Some(f) = Face::of_mark(&m.mark) else { continue };
        let hex = m.mark.color_hex().unwrap();
        let mut styles = Vec::new();
        if let Some(c) = f.color {
            styles.push(format!("color:#{c:06x}"));
        }
        if let Some(name) = f.font {
            styles.push(format!("font-family:'{}'", shelf::ooxml::esc(&name.replace([';', '\''], ""))));
        }
        if let Some(size) = f.size {
            styles.push(format!("font-size:{}pt", f32::from(size) / 2.));
        }
        if f.align != Align::Start {
            styles.push(format!("text-align:{}", f.align.name()));
        }
        out = out.replace(&format!(r#"<span style="color:{hex}">"#), &format!(r#"<span style="{}">"#, styles.join(";")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::Text;

    fn rich(text: &str) -> TextEdit {
        Text::new(TextEdit::new(text)).edit
    }

    #[test]
    fn a_face_survives_as_a_colour_close_to_its_own() {
        let red = Face { color: Some(0xC9_342B), font: Some("Georgia".into()), size: Some(28), align: Align::Center };
        let mark = red.mark().unwrap();
        assert_eq!(Face::of_mark(&mark), Some(red.clone()));
        assert_eq!(red.mark(), Some(mark.clone()));
        let code = u32::from_str_radix(&mark.color_hex().unwrap()[1..], 16).unwrap();
        for s in [16, 8, 0] {
            assert!((code >> s & 0xFF).abs_diff(0xC9_342B >> s & 0xFF) < 16);
        }
        // Настоящий цвет, совпавший с занятым кодом, не становится чужим шрифтом.
        let clash = Face::of_color(Some(code));
        assert_eq!(Face::of_mark(&clash.mark().unwrap()), Some(clash));
        assert_eq!(Face::default().mark(), None);
    }

    #[test]
    fn a_change_keeps_everything_else() {
        let mut e = rich("one two three");
        e.set_selection(4, 7);
        e.set_color(Some("#c9342b"));
        e.set_selection(2, 9);
        change(&mut e, |f| f.size = Some(40));
        let seen: Vec<_> = faces(&e, 0..13).into_iter().map(|(r, f)| (r, f.color, f.size)).collect();
        assert_eq!(
            seen,
            [(0..2, None, None), (2..4, None, Some(40)), (4..7, Some(0xC9_342B), Some(40)), (7..9, None, Some(40)), (9..13, None, None),]
        );
        e.undo();
        assert_eq!(faces(&e, 0..13).len(), 3);
        e.redo();
        assert_eq!(faces(&e, 0..13).len(), 5);
        e.set_caret(5);
        assert_eq!(typing(&e).size, Some(40));
    }

    #[test]
    fn a_paragraph_is_aligned_with_its_soft_lines_and_empty_ones_too() {
        let mut e = rich("one\nsoft\n\nlast");
        e.set_soft_breaks(vec![1]);
        e.set_caret(1);
        set_align(&mut e, Align::Center);
        e.set_caret(9);
        set_align(&mut e, Align::End);
        let seen: Vec<_> = paragraphs(&e).into_iter().map(|p| (p.lines, p.align)).collect();
        assert_eq!(seen, [(0..2, Align::Center), (2..3, Align::End), (3..4, Align::Start)]);
        e.set_selection(0, e.text.len());
        set_align(&mut e, Align::Start);
        assert!(e.marks().is_empty());
        e.undo();
        assert_eq!(paragraphs(&e)[0].align, Align::Center);
        // Выделение до начала следующего абзаца его не трогает.
        let all = paragraphs(&e);
        assert_eq!(touched(&all, (0, 9)), 0..1);
        assert_eq!(touched(&all, (0, 10)), 0..2);
    }
}
