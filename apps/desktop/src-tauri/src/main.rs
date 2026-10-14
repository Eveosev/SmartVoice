//! SmartVoice desktop entry.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    smartvoice_desktop_lib::run();
}
