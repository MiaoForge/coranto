#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if let Err(err) = coranto_desktop::run() {
        eprintln!("coranto-desktop: {err}");
        std::process::exit(1);
    }
}
