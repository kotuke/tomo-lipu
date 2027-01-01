//! Общий каркас Leko, Nimi и Pona: полка документов с автосохранением и детали окна.

pub mod browser;
pub mod cfb;
pub mod commands;
pub mod dates;
pub mod diff;
pub mod encoding;
pub mod find;
pub mod google;
mod icloud;
pub mod icons;
pub mod lang;
mod library;
mod numbers_lock;
mod privacy;
pub mod ooxml;
mod server;
mod shell;
mod storage;
mod sync;
pub mod ui;
mod updates;
pub mod words;

pub use icloud::read_numbers_package;
pub use storage::LibraryStorage;
pub use library::{Body, Doc, Foreign, Imported, Kind, Library, Notice, library_folder};
pub use shell::{OPEN_FILE, Shell, restore, window};
pub use updates::Feed;

/// Сейчас, в миллисекундах от начала эпохи Unix.
pub fn now() -> i64 {
    rune::time::system_now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}
