//! Редактор форматированных текстов: разбор и запись `.docx`, страница и команды помощника.
//!
//! Собственного окна здесь нет. Окно держит [`Editor`] и открытый [`Text`], реализует [`Host`] и рисует
//! [`view`].

pub mod commands;
mod doc;
mod docs;
mod docx;
mod draft;
pub mod face;
mod odt;
mod old;
mod rtf;
pub mod samples;
mod search;
mod settle;
pub mod state;
pub mod table;
mod text;
mod view;

pub use state::{Desk, Editor, Host, Sight, finder};
pub use text::{Styles, Text, Type};
pub use view::view;
