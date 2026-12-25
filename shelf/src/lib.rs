//! Общий каркас Leko, Nimi и Pona: полка документов с автосохранением и детали окна.

pub mod dates;
pub mod diff;
pub mod google;
mod icloud;
pub mod icons;
pub mod lang;
mod library;
pub mod ooxml;
mod server;
mod shell;
mod sync;
pub mod ui;
mod updates;
pub mod words;

pub use library::{Body, Doc, Foreign, Imported, Library, Notice, library_folder};
pub use shell::{Shell, restore, window};
