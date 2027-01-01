//! Чтение защищённой книги с паролем владельца. Ни пароль, ни содержимое
//! внутреннего Index.zip не передаются файловой системе.
mod write;
pub(crate) use write::rewrite;
use crate::tr;
use aws_lc_rs::{
    cipher::{AES_128, DecryptingKey, DecryptionContext, PaddedBlockDecryptingKey, UnboundCipherKey},
    constant_time::verify_slices_are_equal,
    digest::{SHA256, digest},
    iv::FixedLength, pbkdf2,
};
use std::{collections::HashSet, io::{Cursor, Read, Write}, num::NonZeroU32};
use zeroize::Zeroizing;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions, CompressionMethod};

const LIMIT: usize = 100 << 20;
const ITEMS: usize = 20_000;

pub(crate) fn protected(bytes: &[u8]) -> bool {
    ZipArchive::new(Cursor::new(bytes)).is_ok_and(|z| z.index_for_name(".iwpv2").is_some())
}

#[derive(Debug, PartialEq)]
pub(crate) enum Problem { Password, Format }

impl Problem {
    pub(crate) fn message(&self) -> String {
        match self {
            Self::Password => tr!("That password didn’t open this spreadsheet. Try again.").into(),
            Self::Format => tr!("This protected spreadsheet is incomplete, damaged or uses an unsupported format.").into(),
        }
    }
}

type Result<T> = std::result::Result<T, Problem>;
type Key = Zeroizing<[u8; 16]>;

fn iv(bytes: &[u8]) -> Result<DecryptionContext> {
    let v: [u8; 16] = bytes.try_into().map_err(|_| Problem::Format)?;
    Ok(DecryptionContext::Iv128(FixedLength::from(v)))
}

fn cipher(key: &Key) -> Result<UnboundCipherKey> {
    UnboundCipherKey::new(&AES_128, key.as_ref()).map_err(|_| Problem::Format)
}

// Формат .iwpv2 задаёт параметры совместимости. Ограничиваем работу
// по заголовку до обращения к системной криптографической библиотеке.
fn authorize(header: &mut [u8; 104], password: &str) -> Result<Key> {
    if header[..4] != [2, 0, 1, 0] { return Err(Problem::Format); }
    let n = u32::from_le_bytes(header[4..8].try_into().unwrap());
    let rounds = NonZeroU32::new(n).filter(|n| n.get() <= 2_000_000).ok_or(Problem::Format)?;
    let mut key = Zeroizing::new([0; 16]);
    pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA1, rounds, &header[8..24], password.as_bytes(), key.as_mut());
    let context = iv(&header[24..40])?;
    let verifier = DecryptingKey::cbc(cipher(&key)?).map_err(|_| Problem::Format)?;
    let check = verifier.decrypt(&mut header[40..], context).map_err(|_| Problem::Format)?;
    verify_slices_are_equal(digest(&SHA256, &check[..32]).as_ref(), &check[32..]).map_err(|_| Problem::Password)?;
    Ok(key)
}

fn part<'a>(data: &'a mut [u8], key: &Key) -> Result<&'a [u8]> {
    // Служебные поля контейнера iWork не входят в поток Snappy.
    if data.len() < 52 || !(data.len() - 36).is_multiple_of(16) { return Err(Problem::Format); }
    let end = data.len() - 20;
    let context = iv(&data[..16])?;
    let reader = PaddedBlockDecryptingKey::cbc_pkcs7(cipher(key)?).map_err(|_| Problem::Format)?;
    let raw = reader.decrypt(&mut data[16..end], context).map_err(|_| Problem::Format)?;
    raw.get(16..).filter(|x| !x.is_empty()).ok_or(Problem::Format)
}

struct Contents {
    out: ZipWriter<Cursor<Vec<u8>>>,
    remaining: usize,
    items: usize,
    paths: HashSet<String>,
}

impl Contents {
    fn append(&mut self, mut z: ZipArchive<Cursor<&[u8]>>, nested: bool, key: &Key) -> Result<()> {
        self.items = self.items.checked_sub(z.len()).ok_or(Problem::Format)?;
        for i in 0..z.len() {
            let mut f = z.by_index(i).map_err(|_| Problem::Format)?;
            if f.is_dir() { continue; }
            let path = std::str::from_utf8(f.name_raw()).map_err(|_| Problem::Format)?.to_owned();
            if !f.is_file() || f.enclosed_name().is_none() || path.contains(['\\', ':'])
                || path.split('/').any(|p| matches!(p, "" | "." | "..")) || path.split('/').count() > 9
                || (nested && !path.starts_with("Index/"))
            { return Err(Problem::Format); }
            if matches!(path.as_str(), ".iwpv2" | ".iwph") { continue; }
            if f.size() > self.remaining as u64 { return Err(Problem::Format); }
            let mut bytes = Zeroizing::new(Vec::new());
            (&mut f).take(self.remaining as u64 + 1).read_to_end(&mut bytes).map_err(|_| Problem::Format)?;
            if bytes.len() as u64 != f.size() { return Err(Problem::Format); }
            self.remaining = self.remaining.checked_sub(bytes.len()).ok_or(Problem::Format)?;
            if path == "Index.zip" {
                let index = ZipArchive::new(Cursor::new(bytes.as_slice())).map_err(|_| Problem::Format)?;
                self.append(index, true, key)?;
                continue;
            }
            if !self.paths.insert(path.clone()) { return Err(Problem::Format); }
            let body = if path.starts_with("Index/") && path.ends_with(".iwa") {
                part(&mut bytes, key)?
            } else { bytes.as_slice() };
            let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            self.out.start_file(path, options).map_err(|_| Problem::Format)?;
            self.out.write_all(body).map_err(|_| Problem::Format)?;
        }
        Ok(())
    }
}

pub(crate) fn read(bytes: &[u8], password: &str) -> Result<Vec<u8>> {
    let mut z = ZipArchive::new(Cursor::new(bytes)).map_err(|_| Problem::Format)?;
    let mut header = Zeroizing::new([0; 104]);
    {
        let mut entry = z.by_name(".iwpv2").map_err(|_| Problem::Format)?;
        if entry.size() != 104 { return Err(Problem::Format); }
        entry.read_exact(header.as_mut()).map_err(|_| Problem::Format)?;
    }
    let key = authorize(&mut header, password)?;
    let mut result = Contents { out: ZipWriter::new(Cursor::new(Vec::new())), remaining: LIMIT, items: ITEMS, paths: HashSet::new() };
    result.append(z, false, &key)?;
    if !result.paths.contains("Index/Document.iwa") || !result.paths.contains("Index/Metadata.iwa") {
        return Err(Problem::Format);
    }
    Ok(result.out.finish().map_err(|_| Problem::Format)?.into_inner())
}

use crate::{Body, Shell, Notice};
use rune::{TextEdit, Tx, rune_json::Value};
use std::sync::{Arc, mpsc::{Receiver, TryRecvError, channel}};
use zeroize::Zeroize;

use crate::icloud::locked::Source;

struct Opened {
    book: Value,
    notes: Vec<String>,
}

type Unlock = Result<(Opened, Zeroizing<String>)>;

pub(crate) struct Prompt {
    pub title: String,
    data: Arc<Vec<u8>>,
    source: Source,
    pub input: TextEdit,
    pub error: Option<String>,
    pending: Option<Receiver<Unlock>>,
    focus: bool,
}

impl Drop for Prompt {
    fn drop(&mut self) {
        self.input.text.zeroize();
    }
}

impl Prompt {
    pub fn new(title: String, bytes: Vec<u8>, source: Source) -> Self {
        Self { title, source, data: Arc::new(bytes), input: Default::default(), error: None, pending: None, focus: true }
    }

    pub fn busy(&self) -> bool { self.pending.is_some() }
}

pub(crate) fn cancel<S: Shell>(s: &mut S) {
    s.library_mut().protected.pop_front();
}

fn parse<B: Body>(bytes: &[u8], password: &str) -> Result<Opened> {
    let raw = read(bytes, password)?;
    let mut sheets = B::import_file("numbers", raw).map_err(|_| Problem::Format)?;
    if sheets.len() != 1 { return Err(Problem::Format); }
    let sheet = sheets.pop().unwrap();
    Ok(Opened { book: sheet.body.save(), notes: sheet.notes.into_notes() })
}

pub(crate) fn submit<S: Shell>(s: &mut S, tx: &mut Tx) {
    let Some(p) = s.library_mut().protected.front_mut() else { return };
    if p.busy() || p.input.text.is_empty() { return; }
    let password = Zeroizing::new(std::mem::take(&mut p.input.text));
    p.input = TextEdit::default();
    p.error = None;
    let bytes = p.data.clone();
    let (send, recv) = channel();
    p.pending = Some(recv);
    let ru = crate::lang::is_russian();
    std::thread::spawn(move || {
        let open = || parse::<S::Body>(&bytes, &password);
        let result = if ru { crate::lang::in_russian(open) } else { open() };
        let _ = send.send(result.map(|r| (r, password)));
        crate::google::wake();
    });
    tx.blur();
    tx.request_poll();
}

pub(crate) fn poll<S: Shell>(s: &mut S, tx: &mut Tx) -> bool {
    let Some(p) = s.library_mut().protected.front_mut() else { return false };
    if std::mem::take(&mut p.focus) {
        tx.focus_when_shown("numbers-password", false);
        return true;
    }
    let Some(pending) = p.pending.as_ref() else { return false };
    let result = match pending.try_recv() {
        Ok(r) => r,
        Err(TryRecvError::Disconnected) => Err(Problem::Format),
        Err(TryRecvError::Empty) => {
            tx.wake_after(std::time::Duration::from_millis(50));
            return false;
        }
    };
    p.pending = None;
    let opened = result.and_then(|(r, password)| S::Body::load(&r.book).map(|book| (book, r.notes, password)).ok_or(Problem::Format));
    match opened {
        Ok((book, lines, password)) => {
            let name = p.title.clone();
            let source = p.source.clone();
            cancel(s);
            s.settle(tx);
            tx.blur();
            let lib = s.library_mut();
            lib.insert(name, book, tx.unix_ms());
            lib.doc_mut().unlock(source, password);
            if !lines.is_empty() {
                lib.notice = Some(Notice { title: tr!("Some things didn’t carry over").into(), lines });
            }
            s.enter(tx);
        }
        Err(error) => {
            p.error = Some(error.message());
            tx.focus_when_shown("numbers-password", false);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_headers_and_incomplete_indexes_are_rejected() {
        let mut header = [0; 104];
        assert!(authorize(&mut header, "").is_err());
        header[..4].copy_from_slice(&[2,0,1,0]);
        assert!(authorize(&mut header, "").is_err());
        header[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(authorize(&mut header, "").is_err());
        let key = Zeroizing::new([0;16]);
        for n in 0..52 {
            assert_eq!(part(&mut vec![0;n], &key), Err(Problem::Format));
        }
        assert!(!protected(b"unrelated .iwpv2"));
    }

    /// На входе пароль демонстрационной книги до первого нулевого байта,
    /// далее сама книга. Не передаём пароль в имени теста или параметрах процесса.
    #[test]
    #[ignore]
    fn protected_numbers_from_stdin() {
        let mut data = Zeroizing::new(Vec::new());
        std::io::stdin().read_to_end(&mut data).unwrap();
        let at = data.iter().position(|b| *b == 0).unwrap();
        let password = std::str::from_utf8(&data[..at]).unwrap();
        let file = &data[at+1..];
        assert!(protected(file));
        assert!(matches!(read(file, ""), Err(Problem::Password)));
        let bytes = read(file, password).unwrap();
        assert!(!protected(&bytes));
        let mut book = ZipArchive::new(Cursor::new(&bytes)).unwrap();
        assert!(book.by_name("Index/Document.iwa").unwrap().size()>0);
    }
}
