//! The system's own window for choosing files.
//!
//! On the Mac it is opened through `osascript`: macOS shows it, in the user's language,
//! with Finder's sidebar, tags and Quick Look. On Windows it is the Explorer dialog,
//! opened through PowerShell, which every Windows has. Either way the window needs no
//! file dialog library of its own. It runs in a process of its own and takes as long as
//! the user does, so call [`choose_files`] from a thread that can wait.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Asks for files (as many as the user likes) and prints their paths, one per line.
/// Closing the window with "Cancelar" prints nothing.
#[cfg(not(windows))]
const SCRIPT: &[&str] = &[
    "tell me to activate",
    "try",
    "set chosen to choose file with prompt \"Escolha o que enviar\" with multiple selections allowed",
    "on error number -128",
    "return \"\"",
    "end try",
    "set paths to \"\"",
    "repeat with one in chosen",
    "set paths to paths & POSIX path of one & linefeed",
    "end repeat",
    "return paths",
];

/// Asks for one audio file, the sound of a sticker.
#[cfg(not(windows))]
const SOUND_SCRIPT: &[&str] = &[
    "tell me to activate",
    "try",
    "set chosen to choose file with prompt \"Escolha o som da figurinha (até 30 segundos)\" of type {\"public.audio\"}",
    "on error number -128",
    "return \"\"",
    "end try",
    "return POSIX path of chosen & linefeed",
];

/// Shows the window and waits for the user. An empty list means they changed their mind.
#[cfg(not(windows))]
pub fn choose_files() -> Result<Vec<PathBuf>, String> {
    choose(SCRIPT)
}

#[cfg(windows)]
pub fn choose_files() -> Result<Vec<PathBuf>, String> {
    windows::choose(&windows::script("Escolha o que enviar", None, true))
}

/// The same for one audio file. `None` means they changed their mind.
#[cfg(not(windows))]
pub fn choose_sound() -> Result<Option<PathBuf>, String> {
    choose(SOUND_SCRIPT).map(|mut paths| paths.pop())
}

#[cfg(windows)]
pub fn choose_sound() -> Result<Option<PathBuf>, String> {
    let script = windows::script("Escolha o som da figurinha (até 30 segundos)", Some(windows::SOUNDS), false);
    windows::choose(&script).map(|mut paths| paths.pop())
}

#[cfg(not(windows))]
fn choose(script: &[&str]) -> Result<Vec<PathBuf>, String> {
    let mut command = Command::new("osascript");
    for line in script {
        command.arg("-e").arg(line);
    }
    let output = command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|_| "Não consegui abrir a janela para escolher arquivos.".to_owned())?;
    if !output.status.success() {
        return Err("O macOS não abriu a janela para escolher arquivos.".to_owned());
    }
    Ok(parse(&String::from_utf8_lossy(&output.stdout)))
}

/// The paths in what the script printed. Anything that is not an absolute path is left out.
fn parse(output: &str) -> Vec<PathBuf> {
    output.lines().map(str::trim_end).filter(|line| Path::new(line).is_absolute()).map(PathBuf::from).collect()
}

/// The Explorer dialog, through PowerShell and Windows Forms.
#[cfg_attr(not(windows), allow(dead_code, reason = "only Windows opens it; its tests run everywhere"))]
mod windows {
    #[cfg(windows)]
    use super::*;

    /// What the sound of a sticker can be.
    pub const SOUNDS: &str = "Áudio|*.mp3;*.m4a;*.aac;*.wav;*.ogg;*.opus;*.flac;*.aif;*.aiff|Todos os arquivos|*.*";

    /// The script that shows the dialog and prints the chosen paths, one per line, in
    /// UTF-8. The dialog belongs to an invisible window kept on top, so that it opens in
    /// front of ZapSpace and not behind it. The texts are ours and hold no `'`.
    pub fn script(title: &str, filter: Option<&str>, many: bool) -> String {
        let filter = filter.map(|filter| format!("$dialog.Filter = '{filter}'\n")).unwrap_or_default();
        format!(
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8\n\
             Add-Type -AssemblyName System.Windows.Forms\n\
             $owner = New-Object System.Windows.Forms.Form -Property @{{ TopMost = $true; ShowInTaskbar = $false }}\n\
             $dialog = New-Object System.Windows.Forms.OpenFileDialog\n\
             $dialog.Title = '{title}'\n\
             $dialog.Multiselect = ${many}\n\
             {filter}\
             if ($dialog.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK) {{\n\
             \x20   foreach ($name in $dialog.FileNames) {{ [Console]::Out.WriteLine($name) }}\n\
             }}\n\
             $owner.Dispose()\n"
        )
    }

    /// Runs the script and waits for the user.
    #[cfg(windows)]
    pub fn choose(script: &str) -> Result<Vec<PathBuf>, String> {
        use std::os::windows::process::CommandExt as _;
        /// `CREATE_NO_WINDOW`: PowerShell is a console program, and ours has no console.
        const NO_WINDOW: u32 = 0x0800_0000;
        let output = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-STA", "-WindowStyle", "Hidden", "-EncodedCommand"])
            .arg(encoded(script))
            .creation_flags(NO_WINDOW)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(|_| "Não consegui abrir a janela para escolher arquivos.".to_owned())?;
        if !output.status.success() {
            return Err("O Windows não abriu a janela para escolher arquivos.".to_owned());
        }
        Ok(parse(&String::from_utf8_lossy(&output.stdout)))
    }

    /// The script as `-EncodedCommand` wants it: UTF-16 (little-endian) in Base64. Nothing
    /// in it has to be quoted for the command line this way.
    pub fn encoded(script: &str) -> String {
        let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
        base64(&bytes)
    }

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
        fn the_script_asks_for_what_it_was_told() {
            let one = script("Som", Some(SOUNDS), false);
            assert!(one.contains("$dialog.Title = 'Som'"));
            assert!(one.contains("$dialog.Multiselect = $false"));
            assert!(one.contains("$dialog.Filter = 'Áudio|"));
            let many = script("Arquivos", None, true);
            assert!(many.contains("$dialog.Multiselect = $true"));
            assert!(!many.contains("Filter"));
        }

        /// The script has to be valid PowerShell: parsed, never run (nothing is shown).
        #[cfg(windows)]
        #[test]
        fn the_scripts_parse() {
            let check = "$errors = $null; \
                [void][System.Management.Automation.Language.Parser]::ParseInput($env:ZAPSPACE_SCRIPT, [ref]$null, [ref]$errors); \
                if ($errors.Count) { $errors | ForEach-Object { $_.Message }; exit 1 }";
            for script in [script("Escolha o que enviar", None, true), script("Som", Some(SOUNDS), false)] {
                let result = Command::new("powershell.exe")
                    .args(["-NoProfile", "-NonInteractive", "-Command", check])
                    .env("ZAPSPACE_SCRIPT", &script)
                    .output()
                    .unwrap();
                assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stdout));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An absolute path on the system the tests run on.
    fn absolute(path: &str) -> PathBuf {
        if cfg!(windows) { PathBuf::from(format!("C:{}", path.replace('/', "\\"))) } else { PathBuf::from(path) }
    }

    #[test]
    fn one_path_per_line_and_nothing_else() {
        let (photo, contract) =
            (absolute("/Users/ana/Fotos/IMG 1.jpg"), absolute("/Users/ana/Docs/contrato (final).pdf"));
        let printed = format!("{}\n{}\r\n\n", photo.display(), contract.display());
        assert_eq!(parse(&printed), [photo, contract]);
        assert!(parse("").is_empty(), "cancelled");
        assert!(parse("\n\n").is_empty());
        let other = absolute("/a/b");
        assert_eq!(parse(&format!("erro: algo\n{}\n", other.display())), [other], "only absolute paths");
    }

    /// The script has to be valid AppleScript: the system compiles it without running (and showing) anything.
    #[test]
    #[cfg(target_os = "macos")]
    fn the_scripts_compile() {
        let out = tempfile::tempdir().unwrap();
        for script in [SCRIPT, SOUND_SCRIPT] {
            let mut command = Command::new("osacompile");
            for line in script {
                command.arg("-e").arg(line);
            }
            let result = command.arg("-o").arg(out.path().join("picker.scpt")).output();
            let Ok(result) = result else {
                eprintln!("no osacompile on this machine; skipping");
                return;
            };
            assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
        }
    }
}
