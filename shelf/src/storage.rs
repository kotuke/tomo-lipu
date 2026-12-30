//! С папкой всегда передаём и способ записи: в том числе в фоновые операции с оригиналами.

use std::fs;
use std::io::{self, Write};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Хранилище приложения для документов и состояния подключений. Пути абсолютные.
/// Файлы остаются на своих местах: полка сама перечисляет их и отправляет в корзину.
pub trait LibraryStorage: Send + Sync {
    /// `NotFound` означает, что самого файла нет. Ошибки доступа и декодирования отличаем от него.
    fn read(&self, path: &Path) -> io::Result<Vec<u8>>;
    /// Создаёт недостающие каталоги и атомарно заменяет файл.
    fn write(&self, path: &Path, data: &[u8]) -> io::Result<()>;
    /// До удаления рабочих копий проверить остатки незавершённых записей хранилища.
    /// Если нельзя исключить потерю единственной версии, остановить очистку.
    fn prepare_google_cleanup(&self, _root: &Path) -> io::Result<()> { Ok(()) }
    /// Сохраняет версию в Originals под защищённым именем. `name` — исходное имя, не путь.
    /// Пакет Numbers представлен архивом ZIP. Может вызываться из фонового потока.
    fn backup(&self, name: &str, data: &[u8]) -> io::Result<()>;
}

#[derive(Clone)]
pub(crate) struct Home {
    pub path: PathBuf,
    pub storage: Option<Arc<dyn LibraryStorage>>,
}

impl Deref for Home {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl Home {
    pub fn plain(path: PathBuf) -> Self {
        Self { path, storage: None }
    }

    pub fn write(&self, name: &str, text: &str) -> io::Result<()> {
        match &self.storage {
            Some(storage) => storage.write(&self.join(name), text.as_bytes()),
            None => write_as(self, name, text),
        }
    }
}

fn write_as(folder: &Path, name: &str, text: &str) -> io::Result<()> {
    fs::create_dir_all(folder)?;
    let stem = name.strip_suffix(".json").unwrap_or(name);
    let temp = folder.join(format!(".{stem}.tmp"));
    let mut f = fs::File::create(&temp)?;
    f.write_all(text.as_bytes())?;
    // Без этого переименование может попасть на диск раньше содержимого.
    f.sync_all()?;
    drop(f);
    fs::rename(&temp, folder.join(name))
}

/// Состояние подключения необязательно, но ошибку чтения нельзя принимать за выход из аккаунта.
pub(crate) fn optional<T>(storage: &dyn LibraryStorage, path: &Path, parse: impl FnOnce(&str) -> Option<T>) -> io::Result<Option<T>> {
    match storage.read(path) {
        Ok(bytes) if bytes.is_empty() => Ok(None),
        Ok(bytes) => std::str::from_utf8(&bytes).ok().and_then(parse).map(Some).ok_or(io::ErrorKind::InvalidData.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
#[path = "storage_tests.rs"]
pub(crate) mod tests;
