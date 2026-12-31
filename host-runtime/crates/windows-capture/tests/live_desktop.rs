//! Explicit, interactive hardware test. No desktop content is saved or logged.
#[cfg(all(windows, target_arch = "x86_64"))]
#[path = "live/interactive.rs"]
mod interactive;
fn main() {
    #[cfg(all(windows, target_arch = "x86_64"))]
    if let Err(error) = interactive::run() {
        eprintln!("Desktop qualification failed: {error}");
        std::process::exit(1);
    }
}
