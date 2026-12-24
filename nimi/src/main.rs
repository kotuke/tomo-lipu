//! Nimi: тексты на Rust и Rune.

mod docs;
mod docx;
mod samples;
mod state;
mod text;
mod view;

#[cfg(test)]
mod ui_tests;

use state::App;

fn window() -> rune::App<App> {
    shelf::window(App::default, view::view, None)
}

fn main() {
    if rune::single_instance("app.nimi.Nimi") {
        shelf::lang::init();
        shelf::restore(window().init(App::open)).run();
    }
}
