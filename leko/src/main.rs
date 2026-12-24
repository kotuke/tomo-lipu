//! Leko: таблицы на Rust и Rune.

mod csv;
mod currency;
mod format;
mod formula;
mod samples;
mod sheet;
mod sheets;
mod state;
mod store;
mod view;
mod xlsx;

#[cfg(test)]
mod ui_tests;

use state::App;

fn window() -> rune::App<App> {
    shelf::window(App::default, view::view, Some(App::key))
}

fn main() {
    if rune::single_instance("app.leko.Leko") {
        shelf::lang::init();
        shelf::restore(window().init(App::open)).run();
    }
}
