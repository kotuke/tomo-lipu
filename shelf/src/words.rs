//! Счётчики слов и адреса ссылок: общее для Nimi и Pona.

/// Слова, знаки и время чтения в минутах при 230 словах в минуту.
pub fn counts(text: &str) -> (usize, usize, usize) {
    let words = text.split_whitespace().filter(|w| w.chars().any(char::is_alphanumeric)).count();
    let chars = text.chars().filter(|c| *c != '\n').count();
    (words, chars, words.div_ceil(230).max(1))
}

/// Адрес для ссылки. Без схемы считаем его сайтом, небезопасные схемы не принимаем.
pub fn link_url(typed: &str) -> Option<String> {
    let s = typed.trim();
    if s.is_empty() || s.chars().any(char::is_whitespace) {
        return None;
    }
    let lower = s.to_lowercase();
    if ["https://", "http://", "mailto:"].iter().any(|p| lower.starts_with(p) && s.len() > p.len()) {
        return Some(s.into());
    }
    if s.contains("://") || !s.contains('.') || lower.starts_with("javascript:") || lower.starts_with("data:") {
        return None;
    }
    Some(if s.contains('@') && !s.contains('/') { format!("mailto:{s}") } else { format!("https://{s}") })
}

/// Целое с разделёнными тысячами: `1,234`, по-русски `1 234`.
pub fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(if crate::lang::is_russian() { '\u{A0}' } else { ',' });
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counting_ignores_bare_punctuation() {
        assert_eq!(counts("Hello, world — it’s 3.5\nok"), (5, 25, 1));
        assert_eq!(counts(&"w ".repeat(231)).2, 2);
    }

    #[test]
    fn typed_addresses_become_safe_links() {
        assert_eq!(link_url(" example.com/a ").as_deref(), Some("https://example.com/a"));
        assert_eq!(link_url("a@b.co").as_deref(), Some("mailto:a@b.co"));
        assert_eq!(link_url("http://x").as_deref(), Some("http://x"));
        for bad in ["", "two words", "word", "javascript:alert(1).x", "file:///etc/hosts", "https://"] {
            assert_eq!(link_url(bad), None, "{bad}");
        }
    }
}
