//! Puts a small property list inside the window's executable on the Mac.
//!
//! It carries the sentence the system shows when it asks the user for the microphone
//! (voice notes). Without it the system closes a program that reaches for the microphone
//! instead of asking; a bundled `.app` would carry it in its `Info.plist`, and this is the
//! same thing for a bare executable.

use std::path::PathBuf;

const PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>ZapSpace</string>
    <key>NSMicrophoneUsageDescription</key>
    <string>O ZapSpace usa o microfone só enquanto você grava uma nota de voz.</string>
</dict>
</plist>
"#;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let Some(out) = std::env::var_os("OUT_DIR").map(PathBuf::from) else {
        return;
    };
    let path = out.join("Info.plist");
    if std::fs::write(&path, PLIST).is_ok() {
        println!("cargo:rustc-link-arg-bins=-Wl,-sectcreate,__TEXT,__info_plist,{}", path.display());
    }
}
