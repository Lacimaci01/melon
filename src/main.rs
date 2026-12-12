//! melon.exe

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    let code = match melon::app::Options::parse(std::env::args().skip(1)) {
        Ok(opts) => melon::app::run(opts),
        Err(e) => {
            melon::app::message_box(&format!("{e}\n\nUsage: melon [--private] [url...]"));
            2
        }
    };
    std::process::exit(code);
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Melon runs on Windows 10 and 11 only.");
    std::process::exit(1);
}
