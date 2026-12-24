//! Поддельный Google для ручной проверки приложений.
//!
//! `cargo run -p fake-google -- 8099`, затем приложение с `SHELF_GOOGLE_PORT=8099`.

fn main() {
    let port = std::env::args().nth(1).and_then(|p| p.parse().ok()).unwrap_or(8099);
    let google = fake_google::start(port);
    google.lock(fake_google::Google::fill_drive);
    println!("http://127.0.0.1:{}", google.port);
    loop {
        std::thread::park();
    }
}
