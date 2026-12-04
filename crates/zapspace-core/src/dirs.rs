//! Where an installation keeps its files.

use std::path::PathBuf;

/// The data folder of a real installation, shared by every ZapSpace program
/// (the command line and the window), so they always see the same accounts.
pub fn default_data_dir() -> PathBuf {
    if cfg!(windows) {
        // `%APPDATA%\ZapSpace`, beside every other program's settings.
        let base = std::env::var_os("APPDATA").map_or_else(|| PathBuf::from("."), PathBuf::from);
        return base.join("ZapSpace");
    }
    let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from);
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/ZapSpace")
    } else {
        home.join(".local/share/zapspace")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_is_named_after_the_app() {
        let dir = default_data_dir();
        let name = dir.file_name().and_then(|name| name.to_str()).unwrap_or_default().to_lowercase();
        assert_eq!(name, "zapspace");
    }
}
