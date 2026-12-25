//! Редактор форматированных текстов: разбор и запись `.docx`, страница и команды помощника.
//!
//! Собственного окна здесь нет. Окно держит [`Editor`] и открытый [`Text`], реализует [`Host`] и рисует
//! [`view`].

pub mod commands;
mod docs;
mod docx;
pub mod samples;
pub mod state;
mod text;
mod view;

pub use state::{Desk, Editor, Host, Sight};
pub use text::Text;
pub use view::view;
