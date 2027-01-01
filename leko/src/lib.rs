//! Редактор таблиц: разбор и запись `.xlsx` и `.csv`, формулы, сетка и команды помощника.
//!
//! Собственного окна здесь нет. Окно держит [`Editor`] и открытую [`Book`], реализует [`Host`],
//! рисует [`view`] и передаёт клавиши в [`key`].

mod calc;
mod chart_view;
pub mod charts;
pub mod commands;
mod csv;
mod currency;
mod data;
pub mod format;
pub mod formula;
mod hints;
mod html;
pub mod layout;
mod lines;
mod paper;
pub mod samples;
pub mod sheet;
mod sheets;
pub mod state;
mod store;
mod view;
mod xlsx;

pub use state::{Book, Desk, Editor, Host, Sight, finder, key};
pub use view::view;
