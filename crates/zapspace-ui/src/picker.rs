//! The system's own window for choosing files.
//!
//! On the Mac it is opened through `osascript`: macOS shows it, in the user's language,
//! with Finder's sidebar, tags and Quick Look. On Windows it is the Explorer dialog,
//! opened through PowerShell, which every Windows has. On Linux it is `zenity` (or
//! `kdialog` on KDE), see [`crate::xdg`]. Either way the window needs no
//! file dialog library of its own. It runs in a process of its own and takes as long as
//! the user does, so call [`choose_files`] from a thread that can wait.

use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::process::Command;
#[cfg(not(target_os = "linux"))]
use std::process::Stdio;

/// Asks for files (as many as the user likes) and prints their paths, one per line.
/// Closing the window with "Cancelar" prints nothing.
#[cfg(target_os = "macos")]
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
#[cfg(target_os = "macos")]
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
#[cfg(target_os = "macos")]
pub fn choose_files() -> Result<Vec<PathBuf>, String> {
    choose(SCRIPT)
}

#[cfg(windows)]
pub fn choose_files() -> Result<Vec<PathBuf>, String> {
    windows::choose(&windows::script("Escolha o que enviar", None, true))
}

#[cfg(target_os = "linux")]
pub fn choose_files() -> Result<Vec<PathBuf>, String> {
    crate::xdg::choose(&crate::xdg::Ask { title: "Escolha o que enviar", filter: None, many: true })
}

/// The same for one audio file. `None` means they changed their mind.
#[cfg(target_os = "macos")]
pub fn choose_sound() -> Result<Option<PathBuf>, String> {
    choose(SOUND_SCRIPT).map(|mut paths| paths.pop())
}

#[cfg(windows)]
pub fn choose_sound() -> Result<Option<PathBuf>, String> {
    let script = windows::script("Escolha o som da figurinha (até 30 segundos)", Some(windows::SOUNDS), false);
    windows::choose(&script).map(|mut paths| paths.pop())
}

#[cfg(target_os = "linux")]
pub fn choose_sound() -> Result<Option<PathBuf>, String> {
    const SOUNDS: crate::xdg::Filter = crate::xdg::Filter {
        name: "Áudio",
        endings: &["mp3", "m4a", "aac", "wav", "ogg", "opus", "flac", "aif", "aiff"],
    };
    let ask =
        crate::xdg::Ask { title: "Escolha o som da figurinha (até 30 segundos)", filter: Some(&SOUNDS), many: false };
    crate::xdg::choose(&ask).map(|mut paths| paths.pop())
}

#[cfg(target_os = "macos")]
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
#[cfg_attr(target_os = "linux", allow(dead_code, reason = "the Mac's and Windows'; tested everywhere"))]
fn parse(output: &str) -> Vec<PathBuf> {
    output.lines().map(str::trim_end).filter(|line| Path::new(line).is_absolute()).map(PathBuf::from).collect()
}

/// The Explorer dialog, through PowerShell and Windows Forms.
#[cfg_attr(not(windows), allow(dead_code, reason = "only Windows opens it; its tests run everywhere"))]
mod windows {
    #[cfg(windows)]
    use super::*;
    use crate::powershell;

    /// What the sound of a sticker can be.
    pub const SOUNDS: &str = "Áudio|*.mp3;*.m4a;*.aac;*.wav;*.ogg;*.opus;*.flac;*.aif;*.aiff|Todos os arquivos|*.*";

    /// The script that shows the dialog and prints the chosen paths, one per line, in
    /// UTF-8. The dialog belongs to an invisible window kept on top, so that it opens in
    /// front of ZapSpace and not behind it.
    pub fn script(title: &str, filter: Option<&str>, many: bool) -> String {
        let filter =
            filter.map(|filter| format!("$dialog.Filter = {}\n", powershell::quoted(filter))).unwrap_or_default();
        format!(
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8\n\
             Add-Type -AssemblyName System.Windows.Forms\n\
             $owner = New-Object System.Windows.Forms.Form -Property @{{ TopMost = $true; ShowInTaskbar = $false }}\n\
             $dialog = New-Object System.Windows.Forms.OpenFileDialog\n\
             $dialog.Title = {title}\n\
             $dialog.Multiselect = ${many}\n\
             {filter}\
             if ($dialog.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK) {{\n\
             \x20   foreach ($name in $dialog.FileNames) {{ [Console]::Out.WriteLine($name) }}\n\
             }}\n\
             $owner.Dispose()\n",
            title = powershell::quoted(title),
        )
    }

    /// Runs the script and waits for the user.
    #[cfg(windows)]
    pub fn choose(script: &str) -> Result<Vec<PathBuf>, String> {
        let output = powershell::command(script, true)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(|_| "Não consegui abrir a janela para escolher arquivos.".to_owned())?;
        if !output.status.success() {
            return Err("O Windows não abriu a janela para escolher arquivos.".to_owned());
        }
        Ok(parse(&String::from_utf8_lossy(&output.stdout)))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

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

        #[cfg(windows)]
        #[test]
        fn the_scripts_parse() {
            powershell::assert_parses(&script("Escolha o que enviar", None, true));
            powershell::assert_parses(&script("Som", Some(SOUNDS), false));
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
