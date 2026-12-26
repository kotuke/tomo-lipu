//! Редактор Markdown: исходный текст с живым оформлением, страница для чтения и команды помощника.
//!
//! Собственного окна здесь нет. Окно держит [`Editor`] и открытую [`Note`], реализует [`Host`] и рисует
//! [`view`].

pub mod commands;
mod edit;
mod note;
pub mod samples;
mod scan;
pub mod state;
pub mod table;
mod view;

pub use note::{Note, PLAIN, Plain};
pub use state::{Desk, Editor, Host, Sight, finder};
pub use view::view;
