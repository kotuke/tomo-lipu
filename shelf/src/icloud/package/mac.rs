//! Подмена всего пакета одним действием. В обычном режиме старый каталог сам становится резервной копией.

use super::*;
use std::ffi::CString;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use zip::ZipArchive;

/// Нельзя заменять соседний пакет, даже если он появился уже после проверки имени.
pub(in crate::icloud) fn rename(path: &Path, new_name: &str) -> io::Result<()> {
    let folder = open(path.parent().ok_or_else(invalid)?, false)?;
    let fd = folder.as_raw_fd();
    let a = CString::new(path.file_name().ok_or_else(invalid)?.as_bytes())?;
    let b = CString::new(new_name)?;
    // SAFETY: дескриптор и оба имени без разделителей действительны до возврата.
    if unsafe { libc::renameatx_np(fd, a.as_ptr(), fd, b.as_ptr(), libc::RENAME_EXCL) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn disk(e: io::Error) -> Fail {
    Fail::Disk(trouble(&e))
}

fn refused() -> Fail {
    Fail::Refused(tr!("This computer can’t safely replace a Numbers package. Export a copy instead.").into())
}

/// Меняем только содержимое уже имеющихся файлов, причём только в частной копии.
/// Никакое имя из архива не становится путём на диске. При несовпадении состава
/// не угадываем, что удалить: там могут быть, например, пользовательские вложения.
fn update(root: &Path, bytes: &[u8]) -> io::Result<()> {
    let names = files(root)?;
    let mut zip = ZipArchive::new(Cursor::new(bytes)).map_err(|_| invalid())?;
    if zip.len() != names.len() {
        return Err(invalid());
    }
    let protected = names.iter().any(|n| n == ".iwpv2");
    let mut remaining = MAX_BYTES;
    for name in names {
        let part = zip.get_by_raw_name(name.as_bytes()).map_err(|_| invalid())?;
        if part.is_symlink() || part.compression() != CompressionMethod::Stored || part.size() != part.compressed_size() {
            return Err(invalid());
        }
        let len = part.size();
        remaining = remaining.checked_sub(len).ok_or_else(large)?;
        let mut data = Vec::new();
        if part.take(len + 1).read_to_end(&mut data)? as u64 != len {
            return Err(invalid());
        }
        let path = root.join(&name);
        let mut current = Vec::new();
        open(&path, false)?.take(len + 1).read_to_end(&mut current)?;
        if data != current {
            if !(name.starts_with("Index/") && name.ends_with(".iwa") || protected && name == "Index.zip") {
                return Err(invalid());
            }
            let mut file = open(&path, true)?;
            file.set_len(0)?;
            file.write_all(&data)?;
            file.sync_all()?;
        }
    }
    Ok(())
}

/// Даже при совпадении байтов не удаляем подменённый каталог. Открытый
/// дескриптор не даёт системе переиспользовать его inode до конца уборки.
fn same_directory(path: &Path, expected: &fs::File) -> bool {
    let Ok(a) = expected.metadata() else { return false };
    let Ok(b) = open(path, false).and_then(|f| f.metadata()) else { return false };
    a.is_dir() && (a.dev(), a.ino()) == (b.dev(), b.ino())
}

pub(in crate::icloud) fn replace(path: &Path, home: &Home, old: &[u8], new: &[u8], kept: bool) -> Result<Stamp, Fail> {
    check_path(path).map_err(disk)?;
    let staging = Staging::beside(path, home).map_err(disk)?;
    let folder = if let Some(dir) = &staging {
        dir.0.clone()
    } else {
        if let Some(parent) = home.ancestors().find(|p| p.symlink_metadata().is_ok()) {
            check_path(parent).map_err(disk)?;
        }
        let folder = home.join(ORIGINALS);
        fs::create_dir_all(&folder).map_err(disk)?;
        folder
    };
    check_path(&folder).map_err(disk)?;
    let original = open(path, false).map_err(disk)?;
    let from = open(path.parent().ok_or_else(refused)?, false).map_err(disk)?;
    let to = open(&folder, false).map_err(disk)?;
    let mut nonce = [0_u8; 12];
    rune_rand::fill_os_random(&mut nonce).map_err(|_| refused())?;
    let suffix = rune_base64::URL_SAFE_NO_PAD.encode(nonce);
    let stem = path.file_stem().ok_or_else(refused)?.to_string_lossy();
    let copy = folder.join(format!("{stem} {suffix}.numbers"));
    let name = |p: &Path| CString::new(p.file_name().ok_or_else(refused)?.as_bytes()).map_err(|_| refused());
    let (a, b) = (name(path)?, name(&copy)?);
    let (src, dst) = (from.as_raw_fd(), to.as_raw_fd());
    const CLONE_NOFOLLOW: u32 = 1;
    const CLONE_ACL: u32 = 4;
    // SAFETY: дескрипторы родительских каталогов и оба одиночных имени живут до конца
    // операции. clonefileat создаёт новый объект и никогда не заменяет существующий.
    if unsafe { libc::clonefileat(src, a.as_ptr(), dst, b.as_ptr(), CLONE_NOFOLLOW | CLONE_ACL) } != 0 {
        return Err(refused());
    }
    let cloned = open(&copy, false).map_err(disk)?;
    let exchange = || {
        // SAFETY: те же дескрипторы и имена. Без поддержки обмена не делаем два rename.
        unsafe { libc::renameatx_np(src, a.as_ptr(), dst, b.as_ptr(), libc::RENAME_SWAP) == 0 }
    };
    let unchanged = |p: &Path| -> Result<bool, Fail> {
        let (stamp, bytes) = read(p).map_err(disk)?;
        Ok(stamp.package && bytes == old)
    };
    let prepare = || {
        if !unchanged(&copy)? {
            return Err(Fail::Changed);
        }
        update(&copy, new).map_err(|_| refused())?;
        if !kept && let Some(storage) = &home.storage {
            let filename = path.file_name().and_then(|n| n.to_str()).ok_or_else(refused)?;
            storage.backup(filename, old).map_err(backup_error)?;
        }
        let (stamp, _) = read(&copy).map_err(disk)?;
        // Время папки не меняется при записи внутри Index/Tables.
        if !unchanged(path)? || !same_directory(path, &original) || !same_directory(&copy, &cloned) {
            return Err(Fail::Changed);
        }
        if !exchange() {
            return Err(refused());
        }
        Ok(stamp)
    };
    let result = prepare();
    if let Ok(stamp) = &result {
        // Кто-то успел записать между сверкой и обменом. Чужую версию не удаляем
        // даже при неудаче отката: сообщаем, где она осталась.
        if !matches!(unchanged(&copy), Ok(true)) || !same_directory(&copy, &original) {
            if matches!(read(path), Ok((s, _)) if s == *stamp) && same_directory(path, &cloned) && exchange() {
                return Err(Fail::Changed);
            }
            if staging.is_some() {
                return Err(Fail::Refused(tr!("The file changed during saving. Check the other version here: {}", copy.display())));
            }
            return Err(Fail::Refused(tr!("The file changed during saving. Check the version in Originals before continuing.").into()));
        }
        if !kept && staging.is_none() {
            return result;
        }
    }
    let expected = if result.is_ok() { &original } else { &cloned };
    if check_path(&copy).is_ok() && same_directory(&copy, expected) {
        let _ = fs::remove_dir_all(copy);
    }
    result
}
