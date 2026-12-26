//! Книги, закрытые от изменений. Excel шифрует такую книгу паролем, который сам же и знает, и открывает
//! её без вопросов. Файл с настоящим паролем этим ключом не открывается.

use shelf::cfb::{u16_at, u32_at};

const KNOWN: &str = "VelvetSweatshop";
/// Ключ меняется каждые столько байтов потока.
const BLOCK: usize = 1024;

/// Расшифрованный поток книги. `None`, если пароль у неё свой. `pass` это запись о шифре.
pub fn open(stream: &[u8], pass: &[u8]) -> Option<Vec<u8>> {
    let password: Vec<u8> = KNOWN.encode_utf16().flat_map(u16::to_le_bytes).collect();
    if u16_at(pass, 0) != 1 {
        return None;
    }
    let key: Box<dyn Fn(u32) -> Vec<u8>> = match (u16_at(pass, 2), u16_at(pass, 4)) {
        (1, 1) => {
            let salt = pass.get(6..22)?;
            let part = md5(&password);
            let repeated = [&part[..5], salt].concat().repeat(16);
            let base = md5(&repeated);
            let key = move |n: u32| md5(&[&base[..5], &n.to_le_bytes()].concat()).to_vec();
            check(&key(0), pass.get(22..38)?, pass.get(38..54)?, |v| md5(v).to_vec())?;
            Box::new(key)
        }
        (2..=4, 2) => {
            let head = u32_at(pass, 10) as usize;
            let bits = u32_at(pass, 14 + 16);
            let v = pass.get(14 + head..)?;
            let base = sha1(&[v.get(4..20)?, &password].concat());
            let size = if bits == 0 { 5 } else { (bits / 8).clamp(5, 16) as usize };
            let key = move |n: u32| {
                let mut key = sha1(&[&base[..], &n.to_le_bytes()].concat())[..size].to_vec();
                // Короткий ключ дополняют нулями.
                key.resize(if size == 5 { 16 } else { size }, 0);
                key
            };
            check(&key(0), v.get(20..36)?, v.get(40..60)?, |v| sha1(v).to_vec())?;
            Box::new(key)
        }
        _ => return None,
    };
    let mut out = stream.to_vec();
    let mut mask = Vec::with_capacity(stream.len());
    for n in 0..stream.len().div_ceil(BLOCK) {
        let mut rc4 = Rc4::new(&key(n as u32));
        mask.extend((0..BLOCK).map(|_| rc4.next()));
    }
    // Заголовки записей и сведения, нужные до расшифровки, не зашифрованы, но место в ключе занимают.
    let mut at = 0;
    while at + 4 <= out.len() {
        let kind = u16_at(stream, at);
        let end = (at + 4 + usize::from(u16_at(stream, at + 2))).min(out.len());
        let from = match kind {
            0x0809 | 0x002F | 0x00E1 | 0x0138 | 0x0194 | 0x0195 | 0x0196 => end,
            0x0085 => at + 8,
            _ => at + 4,
        };
        for i in from..end {
            out[i] ^= mask[i];
        }
        at = end;
    }
    Some(out)
}

/// Подходит ли ключ: файл хранит зашифрованными случайные байты и их хеш.
fn check(key: &[u8], verifier: &[u8], hash: &[u8], sum: impl Fn(&[u8]) -> Vec<u8>) -> Option<()> {
    let mut rc4 = Rc4::new(key);
    let mut plain = |b: &[u8]| b.iter().map(|b| b ^ rc4.next()).collect::<Vec<u8>>();
    let (verifier, hash) = (plain(verifier), plain(hash));
    (sum(&verifier) == hash).then_some(())
}

struct Rc4 {
    s: [u8; 256],
    i: u8,
    j: u8,
}

impl Rc4 {
    fn new(key: &[u8]) -> Self {
        let mut s: [u8; 256] = std::array::from_fn(|i| i as u8);
        let mut j = 0_u8;
        for i in 0..256 {
            j = j.wrapping_add(s[i]).wrapping_add(key[i % key.len()]);
            s.swap(i, usize::from(j));
        }
        Self { s, i: 0, j: 0 }
    }

    fn next(&mut self) -> u8 {
        self.i = self.i.wrapping_add(1);
        self.j = self.j.wrapping_add(self.s[usize::from(self.i)]);
        self.s.swap(usize::from(self.i), usize::from(self.j));
        self.s[usize::from(self.s[usize::from(self.i)].wrapping_add(self.s[usize::from(self.j)]))]
    }
}

/// Дополняет сообщение до целого числа блоков по 64 байта.
fn padded(b: &[u8], length: [u8; 8]) -> Vec<u8> {
    let mut out = b.to_vec();
    out.push(0x80);
    out.resize((b.len() + 9).div_ceil(64) * 64 - 8, 0);
    out.extend(length);
    out
}

fn md5(b: &[u8]) -> [u8; 16] {
    const SHIFTS: [[u32; 4]; 4] = [[7, 12, 17, 22], [5, 9, 14, 20], [4, 11, 16, 23], [6, 10, 15, 21]];
    let mut h = [0x6745_2301_u32, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476];
    for block in padded(b, (b.len() as u64 * 8).to_le_bytes()).as_chunks::<64>().0 {
        let w: Vec<u32> = (0..16).map(|i| u32_at(block, 4 * i)).collect();
        let [mut a, mut b, mut c, mut d] = h;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => (b & c | !b & d, i),
                1 => (d & b | !d & c, (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), 7 * i % 16),
            };
            let k = ((i as f64 + 1.0).sin().abs() * 4_294_967_296.0) as u32;
            let sum = a.wrapping_add(f).wrapping_add(k).wrapping_add(w[g]);
            (a, d, c) = (d, c, b);
            b = b.wrapping_add(sum.rotate_left(SHIFTS[i / 16][i % 4]));
        }
        for (h, v) in h.iter_mut().zip([a, b, c, d]) {
            *h = h.wrapping_add(v);
        }
    }
    std::array::from_fn(|i| h[i / 4].to_le_bytes()[i % 4])
}

fn sha1(b: &[u8]) -> [u8; 20] {
    let mut h = [0x6745_2301_u32, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
    for block in padded(b, (b.len() as u64 * 8).to_be_bytes()).as_chunks::<64>().0 {
        let mut w: Vec<u32> = (0..16).map(|i| u32_at(block, 4 * i).swap_bytes()).collect();
        for i in 16..80 {
            w.push((w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1));
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, w) in w.iter().enumerate() {
            let (f, k) = match i / 20 {
                0 => (b & c | !b & d, 0x5A82_7999),
                1 => (b ^ c ^ d, 0x6ED9_EBA1),
                2 => (b & c | b & d | c & d, 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6_u32),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*w);
            (e, d, c, b, a) = (d, c, b.rotate_left(30), a, t);
        }
        for (h, v) in h.iter_mut().zip([a, b, c, d, e]) {
            *h = h.wrapping_add(v);
        }
    }
    std::array::from_fn(|i| h[i / 4].to_be_bytes()[i % 4])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_match_the_published_ones() {
        let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(hex(&md5(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(hex(&md5(&[b'a'; 60])), "cc7ed669cf88f201c3297c6a91e1d18d");
        assert_eq!(hex(&sha1(b"abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
        let mut rc4 = Rc4::new(b"Key");
        assert_eq!(b"Plaintext".map(|b| b ^ rc4.next()), [0xBB, 0xF3, 0x16, 0xE8, 0xD9, 0x40, 0xAF, 0x0A, 0xD3]);
    }
}
