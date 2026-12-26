//! Форматы прежних программ. Файл открывается копией, поэтому сохранять в них незачем.
//!
//! Расширению верить нельзя: под именем `.doc` часто лежит RTF, веб-страница или новый `.docx`.

use rune::TextEdit;
use shelf::encoding::Encoding;
use shelf::ooxml::{Losses, Package};
use shelf::{Imported, cfb, tr};

use crate::text::Text;
use crate::{doc, docx, odt, rtf};

pub fn read(bytes: Vec<u8>) -> Result<Vec<Imported<Text>>, String> {
    if rtf::is(&bytes) {
        return rtf::read(&bytes);
    }
    if cfb::is(&bytes) {
        return doc::read(&bytes);
    }
    if bytes.starts_with(b"PK") {
        let pkg = Package::open(bytes.clone())?;
        return if pkg.has("content.xml") { odt::read(pkg) } else { docx::read(bytes) };
    }
    page(&bytes).ok_or_else(|| tr!("The file isn’t a Word document.").into())
}

/// Веб-страница под именем документа: так сохраняют отчёты многие сайты.
fn page(bytes: &[u8]) -> Option<Vec<Imported<Text>>> {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]).to_lowercase();
    if !head.contains("<html") && !head.contains("<!doctype html") {
        return None;
    }
    let named = head.split_once("charset=").map(|(_, n)| n.trim_start_matches(['"', '\'']));
    let page = named.and_then(|n| match n.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).next()? {
        "windows-1251" => Some(1251),
        "windows-1252" | "iso-8859-1" => Some(1252),
        "koi8-r" => Some(20_866),
        _ => None,
    });
    let html = match page {
        Some(p) => cfb::decode(p, bytes),
        None => Encoding::of(bytes)?.decode(bytes)?,
    };
    let mut body = Text::new(TextEdit::from_html_with_color(&html));
    body.edit.clear_history();
    Some(vec![Imported { name: None, place: String::new(), body, notes: Losses::default() }])
}

#[cfg(test)]
#[path = "old_tests.rs"]
mod tests;
