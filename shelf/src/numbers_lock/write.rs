//! Запись в прежний контейнер с паролем владельца. Все части, кроме
//! изменённых потоков IWA, берём из исходника, включая подсказку и вложения.

use super::*;
use aws_lc_rs::cipher::PaddedBlockEncryptingKey;

type Archive<'a> = ZipArchive<Cursor<&'a [u8]>>;

fn archive(bytes: &[u8]) -> Result<Archive<'_>> {
    let mut zip = ZipArchive::new(Cursor::new(bytes)).map_err(|_| Problem::Format)?;
    if zip.len() > ITEMS || zip.has_duplicate_names() || zip.has_overlapping_entries().map_err(|_| Problem::Format)? {
        return Err(Problem::Format);
    }
    Ok(zip)
}

fn take(zip: &mut Archive<'_>, i: usize, remaining: &mut usize) -> Result<(String, Zeroizing<Vec<u8>>)> {
    let file = zip.by_index(i).map_err(|_| Problem::Format)?;
    // iWork ссылается на имена по точным байтам UTF-8, даже без отметки
    // кодировки в ZIP. Составные знаки в названиях Data нормализовать нельзя.
    let name = std::str::from_utf8(file.name_raw()).map_err(|_| Problem::Format)?.to_owned();
    let path = name.strip_suffix('/').unwrap_or(&name);
    if file.is_symlink() || file.enclosed_name().is_none() || name.contains(['\\', ':', '\0'])
        || file.is_dir() != name.ends_with('/') || file.is_dir() && file.size() != 0
        || path.split('/').any(|s| matches!(s, "" | "." | "..")) || path.split('/').count() > 9
    {
        return Err(Problem::Format);
    }
    let size = usize::try_from(file.size()).map_err(|_| Problem::Format)?;
    *remaining = remaining.checked_sub(size).ok_or(Problem::Format)?;
    let mut bytes = Zeroizing::new(Vec::with_capacity(size));
    file.take(size as u64 + 1).read_to_end(&mut bytes).map_err(|_| Problem::Format)?;
    if bytes.len() != size { return Err(Problem::Format); }
    Ok((name, bytes))
}

// Формат записи соответствует IWorkCrypto.encrypt_iwa в numbers-parser 4.23.2.
// Служебное окончание в этом формате случайное, не контрольная сумма.
fn seal(raw: &[u8], key: &Key) -> Result<Vec<u8>> {
    if raw.is_empty() { return Err(Problem::Format); }
    let mut body = Zeroizing::new(Vec::with_capacity(raw.len() + 32));
    body.resize(16, 0);
    rune_rand::fill_os_random(&mut body).map_err(|_| Problem::Format)?;
    body.extend_from_slice(raw);
    let writer = PaddedBlockEncryptingKey::cbc_pkcs7(cipher(key)?).map_err(|_| Problem::Format)?;
    let context = writer.encrypt(&mut *body).map_err(|_| Problem::Format)?;
    let iv: &[u8] = (&context).try_into().map_err(|_| Problem::Format)?;
    let mut bytes = Vec::with_capacity(body.len() + 36);
    bytes.extend_from_slice(iv);
    bytes.extend_from_slice(&body);
    let mut tail = [0; 20];
    rune_rand::fill_os_random(&mut tail).map_err(|_| Problem::Format)?;
    bytes.extend_from_slice(&tail);
    if part(&mut Zeroizing::new(bytes.clone()), key)? != raw { return Err(Problem::Format); }
    Ok(bytes)
}

struct Rewrite<'a> {
    key: Key,
    edited: Archive<'a>,
    used: HashSet<usize>,
    input: usize,
    output: usize,
    plain: usize,
    items: usize,
    changed: bool,
}

impl Rewrite<'_> {
    fn write(&mut self, mut source: Archive<'_>, nested: bool) -> Result<Vec<u8>> {
        self.items = self.items.checked_sub(source.len()).ok_or(Problem::Format)?;
        let packed = source.index_for_name_raw(b"Index.zip").is_some();
        let mut out = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for i in 0..source.len() {
            let (name, original) = take(&mut source, i, &mut self.input)?;
            let index = name.starts_with("Index/");
            if nested && !index || packed && index { return Err(Problem::Format); }
            if name.ends_with('/') {
                out.add_directory(name, options).map_err(|_| Problem::Format)?;
                continue;
            }
            let mut data = original;
            match name.as_str() {
                ".iwpv2" | ".iwph" => {}
                "Index.zip" => {
                    let index = self.write(archive(&data)?, true)?;
                    // Даже перепаковка без изменений могла бы заменить метаданные ZIP.
                    if self.changed { data = Zeroizing::new(index); }
                }
                _ => {
                    let at = self.edited.index_for_name_raw(name.as_bytes()).ok_or(Problem::Format)?;
                    if !self.used.insert(at) { return Err(Problem::Format); }
                    let (_, edited) = take(&mut self.edited, at, &mut self.plain)?;
                    if index && name.ends_with(".iwa") {
                        let mut copy = data.clone();
                        if part(&mut copy, &self.key)? != edited.as_slice() {
                            data = Zeroizing::new(seal(&edited, &self.key)?);
                            self.changed = true;
                        }
                    } else if edited != data {
                        // Нельзя положить открытую часть в защищённый документ
                        // или незаметно отбрасывать изменения вложений.
                        return Err(Problem::Format);
                    }
                }
            }
            self.output = self.output.checked_sub(data.len()).ok_or(Problem::Format)?;
            out.start_file(name, options).map_err(|_| Problem::Format)?;
            out.write_all(&data).map_err(|_| Problem::Format)?;
        }
        Ok(out.finish().map_err(|_| Problem::Format)?.into_inner())
    }
}

pub(crate) fn rewrite(original: &[u8], edited: &[u8], password: &str) -> Result<Vec<u8>> {
    let mut source = archive(original)?;
    let at = source.index_for_name_raw(b".iwpv2").ok_or(Problem::Format)?;
    let mut size = 104;
    let (_, mut header) = take(&mut source, at, &mut size)?;
    let key = authorize(header.as_mut_slice().try_into().map_err(|_| Problem::Format)?, password)?;
    let edited = archive(edited)?;
    for required in ["Index/Document.iwa", "Index/Metadata.iwa"] {
        if edited.index_for_name_raw(required.as_bytes()).is_none() { return Err(Problem::Format); }
    }
    let mut parts = Rewrite { key, edited, used: HashSet::new(), input: LIMIT, output: LIMIT, plain: LIMIT, items: ITEMS, changed: false };
    let result = parts.write(source, false)?;
    if parts.used.len() != parts.edited.len() { return Err(Problem::Format); }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::cipher::EncryptingKey;

    const DEMO: &str = "Учебная книга";
    const MEDIA: &str = "Data/Mu\u{308}nchen.png";
    const DOC: &str = "Index/Document.iwa";
    const META: &str = "Index/Metadata.iwa";
    const TILE: &str = "Index/Tables/Tile-1.iwa";
    const CHANGED: &[u8] = b"new spreadsheet value";

    fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let mut out = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, body) in files {
            out.start_file(*name, options).unwrap();
            out.write_all(body).unwrap();
        }
        out.finish().unwrap().into_inner()
    }

    fn entry(bytes: &[u8], name: &str) -> Vec<u8> {
        let mut z = archive(bytes).unwrap();
        let mut f = z.get_by_raw_name(name.as_bytes()).unwrap();
        assert_eq!(f.compression(), CompressionMethod::Stored);
        let mut out = Vec::new();
        f.read_to_end(&mut out).unwrap();
        out
    }

    // Демонстрационный заголовок строится один раз на каждую книгу.
    fn fixture(packed: bool) -> Vec<u8> {
        let mut header = [0u8; 104];
        header[..4].copy_from_slice(&[2, 0, 1, 0]);
        let n = NonZeroU32::new(4096).unwrap();
        header[4..8].copy_from_slice(&n.get().to_le_bytes());
        rune_rand::fill_os_random(&mut header[8..24]).unwrap();
        let mut key = Zeroizing::new([0u8; 16]);
        pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA1, n, &header[8..24], DEMO.as_bytes(), key.as_mut());
        let (random, hash) = header[40..].split_at_mut(32);
        rune_rand::fill_os_random(random).unwrap();
        hash.copy_from_slice(digest(&SHA256, random).as_ref());
        let writer = EncryptingKey::cbc(cipher(&key).unwrap()).unwrap();
        let context = writer.encrypt(&mut header[40..]).unwrap();
        header[24..40].copy_from_slice((&context).try_into().unwrap());

        let streams = [(DOC, seal(b"root", &key).unwrap()), (META, seal(b"metadata", &key).unwrap()), (TILE, seal(b"before", &key).unwrap())];
        let entries: Vec<_> = streams.iter().map(|(name, bytes)| (*name, bytes.as_slice())).collect();
        let mut files: Vec<(&str, &[u8])> = vec![
            (".iwpv2", &header), (".iwph", b"demo hint"), (MEDIA, b"original attachment"), ("Metadata/Properties.plist", b"props"),
        ];
        let index;
        if packed {
            index = zip(&entries);
            files.push(("Index.zip", &index));
        } else {
            files.extend(entries);
        }
        zip(&files)
    }

    fn edited() -> Vec<(&'static str, &'static [u8])> {
        vec![(TILE, CHANGED), (META, b"metadata"), (DOC, b"root"), (MEDIA, b"original attachment"), ("Metadata/Properties.plist", b"props")]
    }

    #[test]
    fn preserves_protection_structure_and_untouched_entries() {
        for packed in [false, true] {
            let original = fixture(packed);
            let plain = zip(&edited());
            assert_eq!(rewrite(&original, &plain, "wrong"), Err(Problem::Password));
            let out = rewrite(&original, &plain, DEMO).unwrap();
            assert!(protected(&out));
            assert!(!out.windows(CHANGED.len()).any(|bytes| bytes == CHANGED));
            assert_eq!(read(&out, "wrong"), Err(Problem::Password));
            let back = read(&out, DEMO).unwrap();
            for (name, bytes) in edited() {
                assert_eq!(entry(&back, name), bytes);
            }
            for name in [".iwpv2", ".iwph", MEDIA, "Metadata/Properties.plist"] {
                assert_eq!(entry(&original, name), entry(&out, name));
            }
            let index = |z: &[u8]| if packed { entry(z, "Index.zip") } else { z.to_vec() };
            let (old, new) = (index(&original), index(&out));
            for name in [DOC, META] {
                assert_eq!(entry(&old, name), entry(&new, name));
            }
            assert_ne!(entry(&old, TILE), entry(&new, TILE));
            let again = rewrite(&out, &back, DEMO).unwrap();
            assert_eq!(entry(&new, TILE), entry(&index(&again), TILE));
            if packed { assert_eq!(new, index(&again)); }
        }
    }

    #[test]
    fn refuses_missing_new_renamed_or_unprotected_entries() {
        let original = fixture(true);
        for case in ["missing", "extra", "empty", "name", "data", "metadata", "unsafe", "password"] {
            let mut files = edited();
            match case {
                "missing" => { files.remove(1); }
                "extra" => files.push(("Index/Added.iwa", b"extra")),
                "empty" => files[0].1 = b"",
                "name" => files[3].0 = "Data/München.png",
                "data" => files[3].1 = b"changed",
                "metadata" => files[4].1 = b"changed",
                "unsafe" => files[0].0 = "Index/../Tile-1.iwa",
                _ => files.push((".iwpv2", b"replacement")),
            }
            assert_eq!(rewrite(&original, &zip(&files), DEMO), Err(Problem::Format), "{case}");
        }
        assert_eq!(rewrite(&zip(&edited()), &zip(&edited()), DEMO), Err(Problem::Format));
    }
}
