//! Контейнер файлов Office до 2007 года (`.doc`, `.xls`): маленькая файловая система внутри файла.
//! Нужны только потоки верхнего уровня, вложенные папки держат чужие объекты.

use crate::ooxml::damaged;

const END: u32 = 0xFFFF_FFFA;
const NONE: u32 = u32::MAX;

pub fn is(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1])
}

/// Число из `N` байтов по адресу. За краем файла ноль: испорченный файл не должен ронять программу.
pub fn u16_at(b: &[u8], at: usize) -> u16 {
    at.checked_add(2).and_then(|to| b.get(at..to)).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

pub fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from(u16_at(b, at)) | u32::from(u16_at(b, at.saturating_add(2))) << 16
}

struct Entry {
    name: String,
    left: u32,
    right: u32,
    start: u32,
    size: u64,
}

pub struct Cfb<'a> {
    data: &'a [u8],
    /// Размер сектора и маленького сектора.
    size: usize,
    small: usize,
    /// Потоки короче этого лежат в маленьких секторах.
    cutoff: u64,
    fat: Vec<u32>,
    mini_fat: Vec<u32>,
    mini: Vec<u8>,
    entries: Vec<Entry>,
    first: u32,
}

impl<'a> Cfb<'a> {
    pub fn open(data: &'a [u8]) -> Result<Self, String> {
        let (shift, small) = (u16_at(data, 30), u16_at(data, 32));
        if !is(data) || !matches!(shift, 9 | 12) || small > 12 {
            return Err(damaged());
        }
        let mut out = Self {
            data,
            size: 1 << shift,
            small: 1 << small,
            cutoff: u64::from(u32_at(data, 56)),
            fat: Vec::new(),
            mini_fat: Vec::new(),
            mini: Vec::new(),
            entries: Vec::new(),
            first: NONE,
        };
        // Первые 109 секторов таблицы перечислены в заголовке, остальные в отдельной цепочке.
        let mut tables: Vec<u32> = (0..109).map(|i| u32_at(data, 76 + 4 * i)).collect();
        let mut next = u32_at(data, 68);
        for _ in 0..data.len() / out.size {
            let Some(s) = out.sector(next) else { break };
            tables.extend((0..out.size / 4 - 1).map(|i| u32_at(s, 4 * i)));
            next = u32_at(s, out.size - 4);
        }
        for t in tables {
            if let Some(s) = out.sector(t) {
                let entries: Vec<u32> = (0..out.size / 4).map(|i| u32_at(s, 4 * i)).collect();
                out.fat.extend(entries);
            } else if t < END {
                // Место в таблице сохраняем: номера секторов считаются от её начала.
                out.fat.extend(std::iter::repeat_n(NONE, out.size / 4));
            }
        }
        let folder = out.chain(u32_at(data, 48), u64::MAX);
        for e in folder.as_chunks::<128>().0 {
            let len = usize::from(u16_at(e, 64)).saturating_sub(2).min(64);
            let name: Vec<u16> = (0..len / 2).map(|i| u16_at(e, 2 * i)).collect();
            // У старых файлов старшая половина размера бывает мусором.
            let high = if shift == 12 { u64::from(u32_at(e, 124)) << 32 } else { 0 };
            out.entries.push(Entry {
                name: String::from_utf16_lossy(&name).to_lowercase(),
                left: u32_at(e, 68),
                right: u32_at(e, 72),
                start: u32_at(e, 116),
                size: u64::from(u32_at(e, 120)) | high,
            });
        }
        let root = out.entries.first().ok_or_else(damaged)?;
        let (start, size) = (root.start, root.size);
        out.first = u32_at(&folder, 76);
        out.mini = out.chain(start, size);
        let table = out.chain(u32_at(data, 60), u64::MAX);
        out.mini_fat = (0..table.len() / 4).map(|i| u32_at(&table, 4 * i)).collect();
        Ok(out)
    }

    fn sector(&self, n: u32) -> Option<&'a [u8]> {
        let from = (n as usize).checked_add(1)?.checked_mul(self.size)?;
        // Последний сектор бывает обрезан.
        let to = (from + self.size).min(self.data.len());
        (n < END && from < to).then(|| &self.data[from..to])
    }

    fn chain(&self, mut n: u32, size: u64) -> Vec<u8> {
        let mut out = Vec::new();
        // Предел спасает от цепочки, замкнутой в кольцо.
        for _ in 0..=self.fat.len() {
            let Some(s) = self.sector(n).filter(|_| (out.len() as u64) < size) else { break };
            out.extend_from_slice(s);
            n = self.fat.get(n as usize).copied().unwrap_or(NONE);
        }
        out.truncate(usize::try_from(size).unwrap_or(usize::MAX));
        out
    }

    /// Содержимое потока верхнего уровня.
    pub fn stream(&self, name: &str) -> Option<Vec<u8>> {
        let name = name.to_lowercase();
        let mut queue = vec![self.first];
        let mut left = self.entries.len();
        while let Some(at) = queue.pop() {
            let Some(e) = self.entries.get(at as usize) else { continue };
            left = left.checked_sub(1)?;
            if e.name == name {
                return Some(if e.size < self.cutoff { self.small(e) } else { self.chain(e.start, e.size) });
            }
            queue.extend([e.left, e.right]);
        }
        None
    }

    fn small(&self, e: &Entry) -> Vec<u8> {
        let mut out = Vec::new();
        let mut n = e.start;
        for _ in 0..=self.mini_fat.len() {
            let from = (n as usize).saturating_mul(self.small);
            let to = from.saturating_add(self.small).min(self.mini.len());
            if n >= END || from >= to || out.len() as u64 >= e.size {
                break;
            }
            out.extend_from_slice(&self.mini[from..to]);
            n = self.mini_fat.get(n as usize).copied().unwrap_or(NONE);
        }
        out.truncate(e.size as usize);
        out
    }
}

/// Текст в кодовой странице Windows. Неизвестную страницу читаем как западноевропейскую.
pub fn decode(page: u16, bytes: &[u8]) -> String {
    use encoding_rs as e;
    let table = match page {
        // Кириллица Mac и DOS попадаются в файлах старых программ.
        10_007 => e::X_MAC_CYRILLIC,
        10_000 => e::MACINTOSH,
        866 => e::IBM866,
        20_866 => e::KOI8_R,
        21_866 => e::KOI8_U,
        65_001 => e::UTF_8,
        874 => e::WINDOWS_874,
        932 => e::SHIFT_JIS,
        936 => e::GBK,
        949 => e::EUC_KR,
        950 => e::BIG5,
        1250 => e::WINDOWS_1250,
        1251 => e::WINDOWS_1251,
        1253 => e::WINDOWS_1253,
        1254 => e::WINDOWS_1254,
        1255 => e::WINDOWS_1255,
        1256 => e::WINDOWS_1256,
        1257 => e::WINDOWS_1257,
        1258 => e::WINDOWS_1258,
        _ => e::WINDOWS_1252,
    };
    table.decode_without_bom_handling(bytes).0.into_owned()
}

/// Кодовая страница языка Windows: старые файлы называют язык, а не кодировку.
pub fn page_of_language(id: u16) -> u16 {
    match id & 0x3FF {
        // Русский, украинский, белорусский, болгарский, македонский, казахский, киргизский, татарский, монгольский.
        0x19 | 0x22 | 0x23 | 0x02 | 0x2F | 0x3F | 0x40 | 0x44 | 0x50 => 1251,
        // Сербский бывает и латиницей, кириллицу называет вторая часть номера.
        0x1A if matches!(id, 0x0C1A | 0x1C1A | 0x201A | 0x281A | 0x301A) => 1251,
        0x05 | 0x0E | 0x15 | 0x18 | 0x1A | 0x1B | 0x1C | 0x24 => 1250,
        0x08 => 1253,
        0x1F | 0x2C => 1254,
        0x0D => 1255,
        0x01 | 0x20 | 0x29 => 1256,
        0x25..=0x27 => 1257,
        0x2A => 1258,
        0x1E => 874,
        0x11 => 932,
        0x12 => 949,
        0x04 if matches!(id, 0x0404 | 0x0C04 | 0x1404) => 950,
        0x04 => 936,
        _ => 1252,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broken_containers_do_no_harm() {
        let head = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
        assert!(Cfb::open(&head).is_err());
        let mut seed = 5_u32;
        let mut file = head.to_vec();
        file.resize(8 * 512, 0);
        for b in &mut file[8..] {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            *b = if seed >> 16 & 3 == 0 { (seed >> 20) as u8 } else { 0 };
        }
        (file[30], file[31], file[32], file[33]) = (9, 0, 6, 0);
        // Цепочки сами на себя.
        for at in [48, 60, 68, 76] {
            file[at..at + 4].copy_from_slice(&[0, 0, 0, 0]);
        }
        if let Ok(c) = Cfb::open(&file) {
            assert_eq!(c.stream("нет"), None);
        }
    }

    #[test]
    fn code_pages_read_russian() {
        assert_eq!(decode(1251, &[0xCF, 0xF0, 0xE8, 0xE2, 0xE5, 0xF2]), "Привет");
        assert_eq!((page_of_language(0x0419), page_of_language(0x0409), page_of_language(0x0415)), (1251, 1252, 1250));
    }
}
