//! SmartVoice desktop entry. Tauri 2 windowing is wired in M0.

fn main() {
    if let Err(err) = smartvoice_desktop::run() {
        eprintln!("smartvoice-desktop: {err}");
        std::process::exit(1);
    }
}
