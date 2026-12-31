#[cfg(target_os = "linux")]
mod app;
#[cfg(target_os = "linux")]
mod jitter;
#[cfg(target_os = "linux")]
mod playout;
#[cfg(target_os = "linux")]
mod rate;
#[cfg(target_os = "linux")]
mod source;

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    app::run()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("MicDeck receiver requires Linux");
    std::process::exit(1);
}
