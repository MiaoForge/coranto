#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    coranto_desktop::logging::init_desktop_tracing();
    if let Err(err) = coranto_desktop::run() {
        tracing::error!(component = "coranto-desktop", error = %err, "desktop shell failed");
        std::process::exit(1);
    }
}
