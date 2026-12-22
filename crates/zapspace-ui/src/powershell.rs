//! Running a small PowerShell script on Windows: the file dialog and the notifications.
//!
//! Windows has PowerShell everywhere, and through it Windows Forms and the notification
//! API, so the window needs no library and no unsafe code of its own for either. The
//! script travels as `-EncodedCommand` (UTF-16 in Base64), so nothing in it has to be
//! quoted for the command line.

/// `CREATE_NO_WINDOW`: PowerShell is a console program, and the window has no console.
#[cfg(windows)]
const NO_WINDOW: u32 = 0x0800_0000;

/// Like [`command`], for a script that gives way to the window and to every other program.
/// Not for one that starts a program the user goes on using, which would be left behind too.
#[cfg(windows)]
pub fn command_behind(script: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt as _;
    /// `BELOW_NORMAL_PRIORITY_CLASS`.
    const BEHIND: u32 = 0x0000_4000;
    let mut command = command(script, false);
    command.creation_flags(NO_WINDOW | BEHIND);
    command
}

/// A PowerShell that runs `script` with no profile, no window and no console.
#[cfg(windows)]
pub fn command(script: &str, dialog: bool) -> std::process::Command {
    use std::os::windows::process::CommandExt as _;
    let mut command = std::process::Command::new("powershell.exe");
    command.args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden"]);
    if dialog {
        // Windows Forms dialogs want a single-threaded apartment.
        command.arg("-STA");
    }
    command.arg("-EncodedCommand").arg(encoded(script)).creation_flags(NO_WINDOW);
    command
}

/// A text inside single quotes in a script: a quote is written twice.
#[cfg_attr(not(windows), allow(dead_code, reason = "Windows only; tested everywhere"))]
pub fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// The script as `-EncodedCommand` wants it: UTF-16 (little-endian) in Base64.
#[cfg_attr(not(windows), allow(dead_code, reason = "Windows only; tested everywhere"))]
pub fn encoded(script: &str) -> String {
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    base64(&bytes)
}

#[cfg_attr(not(windows), allow(dead_code, reason = "Windows only; tested everywhere"))]
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let group =
            chunk.iter().enumerate().fold(0_u32, |group, (at, &byte)| group | (u32::from(byte) << (16 - 8 * at)));
        for at in 0..4 {
            if at <= chunk.len() {
                out.push(char::from(ALPHABET[((group >> (18 - 6 * at)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(all(test, windows))]
pub use tests::assert_parses;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_is_the_standard_one() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"M"), "TQ==");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"any carnal pleasure."), "YW55IGNhcm5hbCBwbGVhc3VyZS4=");
    }

    #[test]
    fn the_command_is_utf16_in_base64() {
        // "é" is U+00E9: E9 00 in UTF-16 little-endian.
        assert_eq!(encoded("é"), "6QA=");
    }

    #[test]
    fn a_quote_inside_a_text_is_doubled() {
        assert_eq!(quoted("Café d'Ana"), "'Café d''Ana'");
        assert_eq!(quoted(""), "''");
    }

    /// The script has to be valid PowerShell: parsed, never run (nothing is shown).
    #[cfg(windows)]
    pub fn assert_parses(script: &str) {
        let check = "$errors = $null; \
            [void][System.Management.Automation.Language.Parser]::ParseInput($env:ZAPSPACE_SCRIPT, [ref]$null, [ref]$errors); \
            if ($errors.Count) { $errors | ForEach-Object { $_.Message }; exit 1 }";
        let result = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", check])
            .env("ZAPSPACE_SCRIPT", script)
            .output()
            .unwrap();
        assert!(result.status.success(), "{}\n{script}", String::from_utf8_lossy(&result.stdout));
    }
}
