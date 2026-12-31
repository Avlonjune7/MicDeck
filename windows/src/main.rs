#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

#[cfg(windows)]
mod app;
#[cfg(windows)]
mod bundle;
#[cfg(windows)]
mod capture;
#[cfg(windows)]
mod desktop;
#[cfg(windows)]
mod glyph;
#[cfg(windows)]
mod link;
#[cfg(windows)]
mod pair;
#[cfg(windows)]
mod panel;
#[cfg(windows)]
mod priority;
#[cfg(windows)]
mod settings;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod worker;

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    app::run()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("MicDeck sender requires Windows");
    std::process::exit(1);
}

#[cfg(all(windows, test))]
mod checks;
