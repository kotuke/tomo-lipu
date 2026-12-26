//! Кодировки простого текста: какая у файла, как её прочитать и как записать текст обратно.
//!
//! Новое пишем в UTF-8, а старый файл остаётся в своей кодировке: им пользуются и другие программы.

use std::collections::HashMap;

/// Кодировка файла. `Utf8Mark` это UTF-8 с меткой в начале.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Encoding {
    #[default]
    Utf8,
    Utf8Mark,
    Utf16Le,
    Utf16Be,
    Cyrillic,
    Dos,
    Koi8,
    Western,
}

impl Encoding {
    /// Однобайтные: ни одна не узнаётся наверняка, поэтому человек может выбрать другую.
    pub const OLD: [Self; 4] = [Self::Cyrillic, Self::Dos, Self::Koi8, Self::Western];
    const ALL: [Self; 8] =
        [Self::Utf8, Self::Utf8Mark, Self::Utf16Le, Self::Utf16Be, Self::Cyrillic, Self::Dos, Self::Koi8, Self::Western];

    pub fn name(self) -> &'static str {
        match self {
            Self::Utf8 | Self::Utf8Mark => "UTF-8",
            Self::Utf16Le | Self::Utf16Be => "UTF-16",
            Self::Cyrillic => "Windows-1251",
            Self::Dos => "DOS (CP866)",
            Self::Koi8 => "KOI8-R",
            Self::Western => "Windows-1252",
        }
    }

    /// Имя для записи на диск: `name` у двух пар одинаковое.
    pub fn id(self) -> &'static str {
        match self {
            Self::Utf8 => "utf-8",
            Self::Utf8Mark => "utf-8-bom",
            Self::Utf16Le => "utf-16le",
            Self::Utf16Be => "utf-16be",
            Self::Cyrillic => "windows-1251",
            Self::Dos => "cp866",
            Self::Koi8 => "koi8-r",
            Self::Western => "windows-1252",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|e| e.id() == id)
    }

    pub fn is_old(self) -> bool {
        self.table().is_some()
    }

    fn table(self) -> Option<&'static str> {
        match self {
            Self::Cyrillic => Some(CYRILLIC),
            Self::Dos => Some(DOS),
            Self::Koi8 => Some(KOI8),
            Self::Western => Some(WESTERN),
            _ => None,
        }
    }

    /// Кодировка файла. `None`, если это не текст.
    pub fn of(bytes: &[u8]) -> Option<Self> {
        match bytes {
            [0xEF, 0xBB, 0xBF, ..] => return Some(Self::Utf8Mark),
            [0xFF, 0xFE, ..] => return Some(Self::Utf16Le),
            [0xFE, 0xFF, ..] => return Some(Self::Utf16Be),
            _ if bytes.contains(&0) => return None,
            _ if std::str::from_utf8(bytes).is_ok() => return Some(Self::Utf8),
            _ => {}
        }
        // Первая при равенстве: Windows-1251 встречается намного чаще остальных.
        let best = [(Self::Cyrillic, 0.1), (Self::Dos, 0.05), (Self::Koi8, 0.0)].map(|(e, luck)| (e, russian(bytes, e) + luck));
        let best = best.into_iter().reduce(|a, b| if b.1 > a.1 { b } else { a })?;
        Some(if best.1 > 0.4 { best.0 } else { Self::Western })
    }

    /// `None`, если такого текста в этой кодировке быть не может.
    pub fn decode(self, bytes: &[u8]) -> Option<String> {
        let wide = |unit: fn([u8; 2]) -> u16| {
            let (units, rest) = bytes.get(2..)?.as_chunks();
            let units: Vec<u16> = units.iter().map(|b| unit(*b)).collect();
            String::from_utf16(&units).ok().filter(|_| rest.is_empty())
        };
        match self {
            Self::Utf8 => String::from_utf8(bytes.to_vec()).ok(),
            Self::Utf8Mark => String::from_utf8(bytes.get(3..)?.to_vec()).ok(),
            Self::Utf16Le => wide(u16::from_le_bytes),
            Self::Utf16Be => wide(u16::from_be_bytes),
            _ => {
                let high: Vec<char> = self.table()?.chars().collect();
                Some(bytes.iter().map(|b| if b.is_ascii() { char::from(*b) } else { high[usize::from(*b) - 0x80] }).collect())
            }
        }
    }

    /// Ошибка называет первый знак, которого в кодировке нет.
    pub fn encode(self, text: &str) -> Result<Vec<u8>, char> {
        let wide = |mark: [u8; 2], unit: fn(u16) -> [u8; 2]| mark.into_iter().chain(text.encode_utf16().flat_map(unit)).collect();
        Ok(match self {
            Self::Utf8 => text.as_bytes().to_vec(),
            Self::Utf8Mark => [&[0xEF, 0xBB, 0xBF], text.as_bytes()].concat(),
            Self::Utf16Le => wide([0xFF, 0xFE], u16::to_le_bytes),
            Self::Utf16Be => wide([0xFE, 0xFF], u16::to_be_bytes),
            _ => {
                let high = self.table().unwrap_or_default();
                let codes: HashMap<char, u8> = high.chars().zip(0x80..=0xFF).collect();
                let code = |c: char| if c.is_ascii() { Ok(c as u8) } else { codes.get(&c).copied().ok_or(c) };
                text.chars().map(code).collect::<Result<_, _>>()?
            }
        })
    }
}

/// Насколько байты в этой кодировке похожи на русский текст. Около единицы у настоящего.
fn russian(bytes: &[u8], e: Encoding) -> f32 {
    let Some(high) = e.table() else { return 0.0 };
    let high: Vec<char> = high.chars().collect();
    let (mut sum, mut count) = (0.0, 0.0);
    let mut last = ' ';
    // Начала хватает: длинный журнал незачем читать дважды.
    for b in bytes.iter().take(200_000) {
        let c = if b.is_ascii() { char::from(*b) } else { high[usize::from(*b) - 0x80] };
        if !b.is_ascii() {
            count += 1.0;
            let small = c.to_lowercase().next().unwrap_or(c);
            sum += match small {
                // Регистр посреди слова меняется, только если кодировка чужая.
                'а'..='я' | 'ё' if c != small && matches!(last, 'а'..='я' | 'ё') => -1.5,
                // Русская буква рядом с латинской: так выглядит западный текст.
                'а'..='я' | 'ё' if last.is_ascii_alphabetic() => -1.0,
                'о' | 'е' | 'а' | 'и' | 'н' | 'т' | 'с' | 'р' | 'в' | 'л' => 1.0,
                'к' | 'м' | 'д' | 'п' | 'у' | 'я' | 'ы' | 'ь' | 'г' | 'з' => 0.6,
                'а'..='я' | 'ё' => 0.2,
                '«' | '»' | '№' | '–' | '—' | '“' | '”' | '„' | '…' | '°' | '\u{A0}' => 0.5,
                '\u{2500}'..='\u{259F}' => 0.4,
                _ => -0.7,
            };
        }
        last = c;
    }
    if count == 0.0 { 0.0 } else { sum / count }
}

// Верхние половины таблиц. Место, где знака нет, занимает управляющий код с тем же номером: иначе
// байт пропал бы при записи.

/// Windows-1251.
const CYRILLIC: &str = "ЂЃ‚ѓ„…†‡€‰Љ‹ЊЌЋЏђ‘’“”•–—\u{98}™љ›њќћџ\u{A0}ЎўЈ¤Ґ¦§Ё©Є«¬\u{AD}®Ї°±Ііґµ¶·ё№є»јЅѕїАБВГДЕЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯабвгдежзийклмнопрстуфхцчшщъыьэюя";
/// CP866, кодировка DOS.
const DOS: &str = "АБВГДЕЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯабвгдежзийклмноп░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀рстуфхцчшщъыьэюяЁёЄєЇїЎў°∙·√№¤■\u{A0}";
/// KOI8-R.
const KOI8: &str = "─│┌┐└┘├┤┬┴┼▀▄█▌▐░▒▓⌠■∙√≈≤≥\u{A0}⌡°²·÷═║╒ё╓╔╕╖╗╘╙╚╛╜╝╞╟╠╡Ё╢╣╤╥╦╧╨╩╪╫╬©юабцдефгхийклмнопярстужвьызшэщчъЮАБЦДЕФГХИЙКЛМНОПЯРСТУЖВЬЫЗШЭЩЧЪ";
/// Windows-1252.
const WESTERN: &str = "€\u{81}‚ƒ„…†‡ˆ‰Š‹Œ\u{8D}Ž\u{8F}\u{90}‘’“”•–—˜™š›œ\u{9D}žŸ\u{A0}¡¢£¤¥¦§¨©ª«¬\u{AD}®¯°±²³´µ¶·¸¹º»¼½¾¿ÀÁÂÃÄÅÆÇÈÉÊËÌÍÎÏÐÑÒÓÔÕÖ×ØÙÚÛÜÝÞßàáâãäåæçèéêëìíîïðñòóôõö÷øùúûüýþÿ";

#[cfg(test)]
mod tests {
    use super::*;

    const LETTER: &str = "Добрый день! Высылаю смету № 7: «Кирпич» — 45 руб.\r\nOK, ждём.";

    #[test]
    fn old_files_are_recognized_and_written_back_byte_for_byte() {
        let texts = [LETTER, "ОТЧЁТ ЗА АПРЕЛЬ", "Процедура ПриОткрытии(Отказ)\n\tЕсли Истина Тогда", "2027-04-10 12:00 ERROR Ошибка записи файла c:\\temp"];
        for text in texts {
            for e in [Encoding::Cyrillic, Encoding::Dos, Encoding::Koi8] {
                let text = if e == Encoding::Cyrillic { text.to_owned() } else { text.replace(['«', '»', '—', '№'], "") };
                let bytes = e.encode(&text).unwrap();
                assert_eq!(Encoding::of(&bytes), Some(e), "{text}");
                assert_eq!(e.decode(&bytes).unwrap(), text);
            }
        }
        for text in ["café, naïve, Ünïcode", "Größe: 5 €", "señor, mañana"] {
            assert_eq!(Encoding::of(&Encoding::Western.encode(text).unwrap()), Some(Encoding::Western), "{text}");
        }
        let every: Vec<u8> = (1..=255).collect();
        for e in Encoding::OLD {
            assert_eq!(e.encode(&e.decode(&every).unwrap()).unwrap(), every);
        }
    }

    #[test]
    fn marks_and_missing_letters() {
        for e in [Encoding::Utf8, Encoding::Utf8Mark, Encoding::Utf16Le, Encoding::Utf16Be] {
            let bytes = e.encode(LETTER).unwrap();
            assert_eq!((Encoding::of(&bytes), e.decode(&bytes).as_deref()), (Some(e), Some(LETTER)));
        }
        assert_eq!(Encoding::Cyrillic.encode("да 😀"), Err('😀'));
        assert_eq!(Encoding::of(b"PK\x03\x04\0"), None);
        assert!(Encoding::ALL.iter().all(|e| Encoding::parse(e.id()) == Some(*e)));
    }
}
