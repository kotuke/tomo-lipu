//! Pona: заметки в Markdown на Rust и Rune.

mod edit;
mod note;
mod samples;
mod scan;
mod state;
mod view;

#[cfg(test)]
mod ui_tests;

use rune::MenuItem;
use state::App;

fn window() -> rune::App<App> {
    shelf::window(App::default, view::view, None).menu_item(
        MenuItem::new("Reading View", App::toggle_reading)
            .id("reading")
            .menu("View")
            .key_equivalent("cmd+e".parse().expect("сочетание задано верно")),
    )
}

fn main() {
    if rune::single_instance("app.pona.Pona") {
        shelf::restore(window().init(App::open)).run();
    }
}
