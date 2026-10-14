fn main() {
    // tauri_build::build(); — enable with the tauri-build crate in M0.
    println!("cargo:rerun-if-changed=tauri.conf.json");
}
