//! Пакет Numbers на диске. Редактору отдаём обычный однофайловый Numbers (ZIP без сжатия).
//! Не распаковываем ZIP по его путям: менять можно лишь части, которые уже были в пакете.

use super::*;
use std::io::{Cursor, Read};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const MAX_BYTES: u64 = 100 << 20;
const MAX_ITEMS: usize = 20_000;
const MAX_DEPTH: usize = 8;

fn invalid() -> io::Error {
    io::Error::other(tr!("This Numbers package is incomplete or contains unsupported files. Download the whole document and try again."))
}

fn large() -> io::Error {
    io::Error::other(tr!("The Numbers package is too large. Open a smaller copy."))
}

fn check(m: &fs::Metadata) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        // SF_DATALESS: размер уже известен, но на диске содержимого ещё нет.
        if m.st_flags() & 0x4000_0000 != 0 {
            return Err(invalid());
        }
    }
    if !m.is_dir() && !m.is_file() {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(windows)]
mod windows;

fn metadata(path: &Path, _ancestor: bool) -> io::Result<fs::Metadata> {
    let m = fs::symlink_metadata(path)?;
    check(&m)?;
    #[cfg(windows)]
    windows::check(path, &m, _ancestor)?;
    Ok(m)
}

/// Временные папки системы на Mac доступны также через /tmp и /var. Не применяем
/// canonicalize ко всему пути: чужая ссылка в середине не должна стать допустимой.
fn physical(path: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    if path.starts_with("/tmp") || path.starts_with("/var") {
        return Path::new("/private").join(path.strip_prefix("/").unwrap());
    }
    path.to_owned()
}

pub(super) fn check_path(path: &Path) -> io::Result<()> {
    let path = physical(path);
    if path.components().any(|part| part == std::path::Component::ParentDir) {
        return Err(invalid());
    }
    for p in path.ancestors().filter(|p| !p.as_os_str().is_empty()).collect::<Vec<_>>().into_iter().rev() {
        metadata(p, p != path)?;
    }
    Ok(())
}

fn open(path: &Path, write: bool) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true).write(write);
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows::FLAGS);
    }
    let file = options.open(physical(path))?;
    let m = file.metadata()?;
    check(&m)?;
    #[cfg(windows)]
    windows::check_handle(&file, &m, false)?;
    #[cfg(unix)]
    if m.is_file() && std::os::unix::fs::MetadataExt::nlink(&m) != 1 {
        return Err(invalid());
    }
    Ok(file)
}

/// Сортируем по полному пути: при каждом обходе можно получить другой порядок.
fn files(root: &Path) -> io::Result<Vec<String>> {
    let mut stack = vec![(String::new(), 0)];
    let mut names = Vec::new();
    let mut count = 0;
    while let Some((folder, depth)) = stack.pop() {
        if depth > MAX_DEPTH {
            return Err(large());
        }
        for entry in fs::read_dir(root.join(&folder))? {
            count += 1;
            if count > MAX_ITEMS {
                return Err(large());
            }
            let entry = entry?;
            let name = entry.file_name().into_string().map_err(|_| invalid())?;
            if name.contains(['\\', ':']) || name.to_ascii_lowercase().ends_with(".icloud") {
                return Err(invalid());
            }
            let m = metadata(&entry.path(), false)?;
            let path = format!("{folder}{name}");
            if m.is_dir() {
                stack.push((format!("{path}/"), depth + 1));
            } else {
                names.push(path);
            }
        }
    }
    names.sort_unstable();
    // Защищённый пакет может держать все таблицы во вложенном Index.zip.
    // Проверяем состав индекса отдельно при открытии с паролем.
    let packed = names.iter().any(|n| n == ".iwpv2") && names.iter().any(|n| n == "Index.zip");
    let required: &[&str] = if packed {
        &["Metadata/Properties.plist"]
    } else {
        &["Index/Document.iwa", "Index/Metadata.iwa", "Metadata/Properties.plist"]
    };
    for &required in required {
        if !names.iter().any(|name| name == required) {
            return Err(invalid());
        }
    }
    Ok(names)
}

fn snapshot(root: &Path) -> io::Result<Vec<u8>> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored).last_modified_time(zip::DateTime::default());
    let mut remaining = MAX_BYTES;
    for name in files(root)? {
        let file = open(&root.join(&name), false)?;
        let len = file.metadata()?.len();
        if len > remaining {
            return Err(large());
        }
        if len == 0 && (name.ends_with(".iwa") || matches!(name.as_str(), "Metadata/Properties.plist" | "Index.zip" | ".iwpv2")) {
            return Err(invalid());
        }
        zip.start_file(name, options).map_err(io::Error::other)?;
        if io::copy(&mut file.take(len + 1), &mut zip)? != len {
            return Err(invalid());
        }
        remaining -= len;
    }
    Ok(zip.finish().map_err(io::Error::other)?.into_inner())
}

pub(super) fn read(path: &Path) -> io::Result<(Stamp, Vec<u8>)> {
    check_path(path)?;
    let mut file = open(path, false)?;
    let m = file.metadata()?;
    if m.is_dir() {
        let bytes = snapshot(path)?;
        let stamp = Stamp { modified: 0, len: bytes.len() as u64, hash: Stamp::hash(&bytes), package: true };
        return Ok((stamp, bytes));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok((Stamp::new(&m, &bytes), bytes))
}

#[cfg(not(target_os = "macos"))]
pub(super) fn replace(_: &Path, _: &Home, _: &[u8], _: &[u8], _: bool) -> Result<Stamp, Fail> {
    Err(Fail::Refused(tr!("This computer can’t safely replace a Numbers package. Export a copy instead.").into()))
}

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub(super) use mac::{rename, replace};
