//! Поддельный Google для ручной проверки приложений.
//!
//! `cargo run -p fake-google -- 8099`, затем приложение с `SHELF_GOOGLE_PORT=8099`.

fn main() {
    let port = std::env::args().nth(1).and_then(|p| p.parse().ok()).unwrap_or(8099);
    let google = fake_google::start(port);
    google.lock(|g| {
        g.fill_drive();
        // Человек уже выбрал часть файлов, а в окне Google выберет остальные.
        if !std::env::args().any(|a| a == "--catalog") {
            g.picked = Some(["hours", "lisbon", "schedule", "fund"].map(str::to_owned).into());
        }
        g.picks = ["night", "club", "costs"].map(str::to_owned).into();
    });
    println!("http://127.0.0.1:{}", google.port);
    loop {
        std::thread::park();
    }
}
