//! The system's own window for choosing files, the one for saving a file and the one for
//! choosing the folder several files are saved in.
//!
//! On the Mac it is opened through `osascript`: macOS shows it, in the user's language,
//! with Finder's sidebar, tags and Quick Look. On Windows it is the Explorer dialog,
//! opened through PowerShell, which every Windows has. On Linux it is `zenity` (or
//! `kdialog` on KDE), see [`crate::xdg`]. Either way the window needs no
//! file dialog library of its own. It runs in a process of its own and takes as long as
//! the user does, so call [`choose_files`], [`choose_save`] and
//! [`choose_folder`] from a thread that can wait.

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

/// Asks where a file is to be saved and under what name, and prints the path. The name
/// to start from comes as the first argument and the folder to open in, when there is
/// one, as the second. A name that is taken is asked about by the window itself.
#[cfg(target_os = "macos")]
const SAVE_SCRIPT: &[&str] = &[
    "on run argv",
    "tell me to activate",
    "try",
    "if (count of argv) > 1 then",
    "set chosen to choose file name with prompt \"Salvar como\" default name (item 1 of argv) default location (POSIX file (item 2 of argv))",
    "else",
    "set chosen to choose file name with prompt \"Salvar como\" default name (item 1 of argv)",
    "end if",
    "on error number -128",
    "return \"\"",
    "end try",
    "return POSIX path of chosen & linefeed",
    "end run",
];

/// Asks for a folder, to save several files in, and prints its path. The folder to start
/// from, when there is one, comes as the first argument.
#[cfg(target_os = "macos")]
const FOLDER_SCRIPT: &[&str] = &[
    "on run argv",
    "tell me to activate",
    "try",
    "if (count of argv) > 0 then",
    "set chosen to choose folder with prompt \"Escolha a pasta onde salvar os arquivos\" default location (POSIX file (item 1 of argv))",
    "else",
    "set chosen to choose folder with prompt \"Escolha a pasta onde salvar os arquivos\"",
    "end if",
    "on error number -128",
    "return \"\"",
    "end try",
    "return POSIX path of chosen & linefeed",
    "end run",
];

/// What the window for choosing a folder is called.
#[cfg(not(target_os = "macos"))]
const FOLDER_TITLE: &str = "Escolha a pasta onde salvar os arquivos";

/// What the window for saving is called.
#[cfg(not(target_os = "macos"))]
const SAVE_TITLE: &str = "Salvar como";

/// What the windows are for, in the words of a line that says one did not open.
#[cfg(not(target_os = "linux"))]
const CHOOSING: &str = "escolher arquivos";
#[cfg(not(target_os = "linux"))]
const SAVING: &str = "escolher onde salvar";

/// Shows the window and waits for the user. An empty list means they changed their mind.
#[cfg(target_os = "macos")]
pub fn choose_files() -> Result<Vec<PathBuf>, String> {
    choose(SCRIPT, &[], CHOOSING)
}

#[cfg(windows)]
pub fn choose_files() -> Result<Vec<PathBuf>, String> {
    windows::choose(&windows::script("Escolha o que enviar", None, true), CHOOSING)
}

#[cfg(target_os = "linux")]
pub fn choose_files() -> Result<Vec<PathBuf>, String> {
    crate::xdg::choose(&crate::xdg::Ask { title: "Escolha o que enviar", filter: None, many: true })
}

/// The same for one audio file. `None` means they changed their mind.
#[cfg(target_os = "macos")]
pub fn choose_sound() -> Result<Option<PathBuf>, String> {
    choose(SOUND_SCRIPT, &[], CHOOSING).map(|mut paths| paths.pop())
}

#[cfg(windows)]
pub fn choose_sound() -> Result<Option<PathBuf>, String> {
    let script = windows::script("Escolha o som da figurinha (até 30 segundos)", Some(windows::SOUNDS), false);
    windows::choose(&script, CHOOSING).map(|mut paths| paths.pop())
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

/// Shows the system's window for saving a file, which starts from `name` in `folder`
/// (wherever the system likes, without one), and waits for the user. Returns the path
/// they settled on: `None` means they changed their mind. A file that is already there
/// was asked about by the window, and the user said it is to be replaced.
#[cfg(target_os = "macos")]
pub fn choose_save(name: &str, folder: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let mut args = vec![std::ffi::OsStr::new(name)];
    args.extend(folder.map(Path::as_os_str));
    choose(SAVE_SCRIPT, &args, SAVING).map(|mut paths| paths.pop())
}

#[cfg(windows)]
pub fn choose_save(name: &str, folder: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let folder = folder.map(|folder| folder.display().to_string());
    windows::choose(&windows::save_script(SAVE_TITLE, name, folder.as_deref()), SAVING).map(|mut paths| paths.pop())
}

#[cfg(target_os = "linux")]
pub fn choose_save(name: &str, folder: Option<&Path>) -> Result<Option<PathBuf>, String> {
    crate::xdg::choose_save(SAVE_TITLE, name, folder)
}

/// Shows the system's window for choosing a folder, which starts from `folder` (wherever
/// the system likes, without one), and waits for the user. `None` means they changed their
/// mind.
#[cfg(target_os = "macos")]
pub fn choose_folder(folder: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let args: Vec<_> = folder.map(Path::as_os_str).into_iter().collect();
    choose(FOLDER_SCRIPT, &args, SAVING).map(|mut paths| paths.pop())
}

#[cfg(windows)]
pub fn choose_folder(folder: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let folder = folder.map(|folder| folder.display().to_string());
    windows::choose(&windows::folder_script(FOLDER_TITLE, folder.as_deref()), SAVING).map(|mut paths| paths.pop())
}

#[cfg(target_os = "linux")]
pub fn choose_folder(folder: Option<&Path>) -> Result<Option<PathBuf>, String> {
    crate::xdg::choose_folder(FOLDER_TITLE, folder)
}

/// Runs `script` and waits for the user. `what` is what its window is for, in the words
/// of a line that says it did not open.
#[cfg(target_os = "macos")]
fn choose(script: &[&str], args: &[&std::ffi::OsStr], what: &str) -> Result<Vec<PathBuf>, String> {
    let mut command = Command::new("osascript");
    for line in script {
        command.arg("-e").arg(line);
    }
    let output = command
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|_| format!("Não consegui abrir a janela para {what}."))?;
    if !output.status.success() {
        return Err(format!("O macOS não abriu a janela para {what}."));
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

    /// The script that shows the dialog for saving and prints the path the user settled
    /// on. It starts from `name` in `folder`, gives a name left without an ending the one
    /// of `name`, and asks before a file that is there is replaced.
    pub fn save_script(title: &str, name: &str, folder: Option<&str>) -> String {
        let folder = folder
            .map(|folder| format!("$dialog.InitialDirectory = {}\n", powershell::quoted(folder)))
            .unwrap_or_default();
        let ending = name
            .rsplit_once('.')
            .map(|(_, ending)| ending)
            .filter(|ending| !ending.is_empty() && ending.len() <= 8 && ending.chars().all(char::is_alphanumeric));
        let kind = ending
            .map(|ending| {
                let filter = format!("Arquivo {} (*.{ending})|*.{ending}|Todos os arquivos|*.*", ending.to_uppercase());
                format!(
                    "$dialog.Filter = {}\n$dialog.DefaultExt = {}\n$dialog.AddExtension = $true\n",
                    powershell::quoted(&filter),
                    powershell::quoted(ending)
                )
            })
            .unwrap_or_default();
        format!(
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8\n\
             Add-Type -AssemblyName System.Windows.Forms\n\
             $owner = New-Object System.Windows.Forms.Form -Property @{{ TopMost = $true; ShowInTaskbar = $false }}\n\
             $dialog = New-Object System.Windows.Forms.SaveFileDialog\n\
             $dialog.Title = {title}\n\
             $dialog.FileName = {name}\n\
             $dialog.OverwritePrompt = $true\n\
             {folder}\
             {kind}\
             if ($dialog.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK) {{\n\
             \x20   [Console]::Out.WriteLine($dialog.FileName)\n\
             }}\n\
             $owner.Dispose()\n",
            title = powershell::quoted(title),
            name = powershell::quoted(name),
        )
    }

    /// The script that shows the dialog for choosing a folder, starting from `folder`, and
    /// prints its path. A new folder can be made in it.
    pub fn folder_script(title: &str, folder: Option<&str>) -> String {
        let folder =
            folder.map(|folder| format!("$dialog.SelectedPath = {}\n", powershell::quoted(folder))).unwrap_or_default();
        format!(
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8\n\
             Add-Type -AssemblyName System.Windows.Forms\n\
             $owner = New-Object System.Windows.Forms.Form -Property @{{ TopMost = $true; ShowInTaskbar = $false }}\n\
             $dialog = New-Object System.Windows.Forms.FolderBrowserDialog\n\
             $dialog.Description = {title}\n\
             $dialog.ShowNewFolderButton = $true\n\
             {folder}\
             if ($dialog.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK) {{\n\
             \x20   [Console]::Out.WriteLine($dialog.SelectedPath)\n\
             }}\n\
             $owner.Dispose()\n",
            title = powershell::quoted(title),
        )
    }

    /// Runs the script and waits for the user. `what` is what its window is for, in the
    /// words of a line that says it did not open.
    #[cfg(windows)]
    pub fn choose(script: &str, what: &str) -> Result<Vec<PathBuf>, String> {
        let output = powershell::command(script, true)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(|_| format!("Não consegui abrir a janela para {what}."))?;
        if !output.status.success() {
            return Err(format!("O Windows não abriu a janela para {what}."));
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

        #[test]
        fn the_script_for_saving_starts_from_the_name_and_the_folder() {
            let photo = save_script("Salvar como", "Foto d'Ana.jpg", Some(r"C:\Users\ana\Downloads"));
            assert!(photo.contains("System.Windows.Forms.SaveFileDialog"));
            assert!(photo.contains("$dialog.Title = 'Salvar como'"));
            assert!(photo.contains("$dialog.FileName = 'Foto d''Ana.jpg'"), "{photo}");
            assert!(photo.contains(r"$dialog.InitialDirectory = 'C:\Users\ana\Downloads'"));
            assert!(photo.contains("$dialog.Filter = 'Arquivo JPG (*.jpg)|*.jpg|Todos os arquivos|*.*'"));
            assert!(photo.contains("$dialog.DefaultExt = 'jpg'"));
            assert!(photo.contains("$dialog.OverwritePrompt = $true"), "the dialog asks before replacing a file");
            assert!(photo.contains("WriteLine($dialog.FileName)"));
            // No folder known, and a name with nothing that says what kind of file it is.
            let bare = save_script("Salvar como", "Arquivo", None);
            assert!(!bare.contains("InitialDirectory") && !bare.contains("Filter") && !bare.contains("DefaultExt"));
            assert!(bare.contains("$dialog.FileName = 'Arquivo'"));
        }

        #[test]
        fn the_script_for_a_folder_starts_from_the_last_one() {
            let obra = folder_script("Escolha a pasta", Some(r"C:\Users\ana\Fotos d'Obra"));
            assert!(obra.contains("System.Windows.Forms.FolderBrowserDialog"));
            assert!(obra.contains("$dialog.Description = 'Escolha a pasta'"));
            assert!(obra.contains(r"$dialog.SelectedPath = 'C:\Users\ana\Fotos d''Obra'"), "{obra}");
            assert!(obra.contains("WriteLine($dialog.SelectedPath)"));
            assert!(!folder_script("Escolha a pasta", None).contains("$dialog.SelectedPath ="));
        }

        #[cfg(windows)]
        #[test]
        fn the_scripts_parse() {
            powershell::assert_parses(&folder_script("Escolha a pasta", Some(r"C:\Users\ana\Fotos d'Obra")));
            powershell::assert_parses(&script("Escolha o que enviar", None, true));
            powershell::assert_parses(&script("Som", Some(SOUNDS), false));
            powershell::assert_parses(&save_script("Salvar como", "Foto d'Ana.jpg", Some(r"C:\Users\ana\Downloads")));
            powershell::assert_parses(&save_script("Salvar como", "Arquivo", None));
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
        for script in [SCRIPT, SOUND_SCRIPT, SAVE_SCRIPT, FOLDER_SCRIPT] {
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
