//! Pona: заметки в Markdown на Rust и Rune.

mod edit;
mod note;
mod samples;
mod scan;
mod state;
mod view;

#[cfg(test)]
mod ui_tests;

use state::App;

fn window() -> rune::App<App> {
    shelf::window(App::default, view::view, None)
}

fn main() {
    if rune::single_instance("app.pona.Pona") {
        shelf::lang::init();
        shelf::restore(window().init(App::open)).run();
    }
}
