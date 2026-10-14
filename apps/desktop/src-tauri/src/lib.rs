use smartvoice_core::{HotkeyAction, Session, APP_NAME, APP_VERSION};

pub fn run() -> Result<(), String> {
    println!("{APP_NAME} {APP_VERSION} (Tauri 2 shell placeholder)");
    let mut session = Session::new();
    session.begin_dictation().map_err(|e| e.to_string())?;
    let _text = session
        .finish_dictation(HotkeyAction::Dictation)
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholder_run_succeeds() {
        run().unwrap();
    }
}
