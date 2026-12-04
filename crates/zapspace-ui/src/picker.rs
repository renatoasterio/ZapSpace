//! The system's own window for choosing files, opened through `osascript`.
//!
//! macOS shows it, in the user's language, with Finder's sidebar, tags and
//! Quick Look, and the window needs no file dialog library of its own. It runs
//! in a process of its own and takes as long as the user does, so call
//! [`choose_files`] from a thread that can wait.

use std::path::PathBuf;
use std::process::{Command, Stdio};

/// Asks for files (as many as the user likes) and prints their paths, one per line.
/// Closing the window with "Cancelar" prints nothing.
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
pub fn choose_files() -> Result<Vec<PathBuf>, String> {
    choose(SCRIPT)
}

/// The same for one audio file. `None` means they changed their mind.
pub fn choose_sound() -> Result<Option<PathBuf>, String> {
    choose(SOUND_SCRIPT).map(|mut paths| paths.pop())
}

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
    output.lines().map(str::trim_end).filter(|line| line.starts_with('/')).map(PathBuf::from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_path_per_line_and_nothing_else() {
        let printed = "/Users/ana/Fotos/IMG 1.jpg\n/Users/ana/Docs/contrato (final).pdf\n\n";
        assert_eq!(
            parse(printed),
            [PathBuf::from("/Users/ana/Fotos/IMG 1.jpg"), PathBuf::from("/Users/ana/Docs/contrato (final).pdf")]
        );
        assert!(parse("").is_empty(), "cancelled");
        assert!(parse("\n\n").is_empty());
        assert_eq!(parse("erro: algo\n/a/b\n"), [PathBuf::from("/a/b")], "only absolute paths");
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
