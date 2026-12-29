//! iCloud для Windows оставляет reparse point даже у полностью скачанного файла.

use super::*;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::SystemServices::{IO_REPARSE_TAG_CLOUD, IO_REPARSE_TAG_CLOUD_MASK};

/// Каталоги открываем так же, как файлы, но не следуем по ссылкам.
pub(super) const FLAGS: u32 = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
const MISSING: u32 = FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;

pub(super) fn check(path: &Path, m: &fs::Metadata, ancestor: bool) -> io::Result<()> {
    // Неполная папка выше документа может содержать другие, не скачанные файлы.
    if !ancestor && m.file_attributes() & MISSING != 0 {
        return Err(invalid());
    }
    if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        let file = fs::OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES).custom_flags(FLAGS).open(path)?;
        check_handle(&file, m, ancestor)?;
    }
    Ok(())
}

pub(super) fn check_handle(file: &fs::File, m: &fs::Metadata, ancestor: bool) -> io::Result<()> {
    if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
        return Ok(());
    }
    let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
    // SAFETY: дескриптор действителен, тип буфера и его размер заданы для FileAttributeTagInfo.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(), FileAttributeTagInfo, (&raw mut info).cast(), size_of_val(&info) as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // Только CLOUD и его варианты CLOUD_1…CLOUD_F, не junction и не чужой провайдер ссылок.
    if (!ancestor && info.FileAttributes & MISSING != 0) || info.ReparseTag & !IO_REPARSE_TAG_CLOUD_MASK != IO_REPARSE_TAG_CLOUD {
        return Err(invalid());
    }
    Ok(())
}
