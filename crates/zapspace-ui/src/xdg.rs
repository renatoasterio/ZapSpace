//! The Linux desktop, through what every one of them has: `xdg-open` for opening a file
//! in the program the user chose for it, the file manager's own D-Bus call to show a
//! file in its folder, and `zenity` (GNOME) or `kdialog` (KDE) for the window that
//! chooses files, the one that saves a file and the one that chooses a folder. Like PowerShell on Windows, they spare
//! the window a toolkit of its own and any unsafe code.

use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::process::{Command, Stdio};

/// Hands `path` to the program the desktop opens it with, and does not wait for it.
#[cfg(target_os = "linux")]
pub fn open_elsewhere(path: &Path) -> bool {
    spawn_and_forget(Command::new("xdg-open").arg(path))
}

/// Shows `path` selected in the file manager, without opening it: opening a document
/// could run what it carries. A file manager that does not answer the call (or no
/// session bus) gets the folder opened instead. The call is made off the window's thread.
#[cfg(target_os = "linux")]
pub fn show_in_folder(path: &Path) {
    let path = path.to_owned();
    std::thread::spawn(move || show_now(&path));
}

#[cfg(target_os = "linux")]
fn show_now(path: &Path) {
    use std::time::Duration;

    let shown = dbus::blocking::Connection::new_session().ok().is_some_and(|bus| {
        bus.with_proxy("org.freedesktop.FileManager1", "/org/freedesktop/FileManager1", Duration::from_secs(5))
            .method_call::<(), _, _, _>("org.freedesktop.FileManager1", "ShowItems", (vec![file_uri(path)], ""))
            .is_ok()
    });
    if !shown && let Some(folder) = path.parent() {
        spawn_and_forget(Command::new("xdg-open").arg(folder));
    }
}

/// Starts `command` with nothing attached, and reaps it off the window's thread.
#[cfg(target_os = "linux")]
fn spawn_and_forget(command: &mut Command) -> bool {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|mut child| {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        })
        .is_ok()
}

/// A `file://` address for `path`: every byte but the plain ones percent-encoded.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux only; tested everywhere"))]
pub fn file_uri(path: &Path) -> String {
    let mut out = String::from("file://");
    for &byte in path.as_os_str().as_encoded_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// What a chooser lets through: a name for the user and the endings it takes.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux only; tested everywhere"))]
pub struct Filter {
    pub name: &'static str,
    pub endings: &'static [&'static str],
}

/// The window that chooses files, and what it is asked.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux only; tested everywhere"))]
pub struct Ask<'a> {
    pub title: &'a str,
    pub filter: Option<&'a Filter>,
    pub many: bool,
}

/// The arguments for `zenity`. Paths come back one per line.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux only; tested everywhere"))]
pub fn zenity_args(ask: &Ask<'_>) -> Vec<String> {
    let mut args = vec!["--file-selection".to_owned(), format!("--title={}", ask.title)];
    if ask.many {
        args.extend(["--multiple".to_owned(), "--separator=\n".to_owned()]);
    }
    if let Some(filter) = ask.filter {
        let patterns: Vec<String> = filter.endings.iter().map(|ending| format!("*.{ending}")).collect();
        args.push(format!("--file-filter={} | {}", filter.name, patterns.join(" ")));
        args.push("--file-filter=Todos os arquivos | *".to_owned());
    }
    args
}

/// The arguments for `kdialog`. Paths come back one per line.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux only; tested everywhere"))]
pub fn kdialog_args(ask: &Ask<'_>, home: &Path) -> Vec<String> {
    let mut args = vec!["--title".to_owned(), ask.title.to_owned(), "--getopenfilename".to_owned()];
    if ask.many {
        args.extend(["--multiple".to_owned(), "--separate-output".to_owned()]);
    }
    args.push(home.display().to_string());
    if let Some(filter) = ask.filter {
        let patterns: Vec<String> = filter.endings.iter().map(|ending| format!("*.{ending}")).collect();
        args.push(format!("{}|{}", patterns.join(" "), filter.name));
    }
    args
}

/// The arguments for `zenity` to ask where a file is saved: it starts at `start`, the
/// folder and the name together, and asks before a file that is there is replaced.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux only; tested everywhere"))]
pub fn zenity_save_args(title: &str, start: &Path) -> Vec<String> {
    vec![
        "--file-selection".to_owned(),
        "--save".to_owned(),
        "--confirm-overwrite".to_owned(),
        format!("--title={title}"),
        format!("--filename={}", start.display()),
    ]
}

/// The same for `kdialog`, which asks about a file that is there by itself.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux only; tested everywhere"))]
pub fn kdialog_save_args(title: &str, start: &Path) -> Vec<String> {
    vec!["--title".to_owned(), title.to_owned(), "--getsavefilename".to_owned(), start.display().to_string()]
}

/// The arguments for `zenity` to ask for a folder, starting inside `start`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux only; tested everywhere"))]
pub fn zenity_folder_args(title: &str, start: &Path) -> Vec<String> {
    vec![
        "--file-selection".to_owned(),
        "--directory".to_owned(),
        format!("--title={title}"),
        // With the bar at the end it opens in the folder, and not beside it.
        format!("--filename={}/", start.display().to_string().trim_end_matches('/')),
    ]
}

/// The same for `kdialog`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux only; tested everywhere"))]
pub fn kdialog_folder_args(title: &str, start: &Path) -> Vec<String> {
    vec!["--title".to_owned(), title.to_owned(), "--getexistingdirectory".to_owned(), start.display().to_string()]
}

/// Shows the chooser and waits for the user: `zenity` where there is one, else `kdialog`.
/// An empty list means they changed their mind.
#[cfg(target_os = "linux")]
pub fn choose(ask: &Ask<'_>) -> Result<Vec<PathBuf>, String> {
    let home = home();
    ask_one_of("escolher arquivos", [("zenity", zenity_args(ask)), ("kdialog", kdialog_args(ask, &home))])
}

/// Shows the window for saving a file, which starts from `name` in `folder` (the user's
/// own folder, without one), and waits for the user. `None` means they changed their mind.
#[cfg(target_os = "linux")]
pub fn choose_save(title: &str, name: &str, folder: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let start = folder.map_or_else(home, Path::to_owned).join(name);
    let tries = [("zenity", zenity_save_args(title, &start)), ("kdialog", kdialog_save_args(title, &start))];
    ask_one_of("escolher onde salvar", tries).map(|mut paths| paths.pop())
}

/// Shows the window for choosing a folder, which starts from `folder` (the user's own
/// folder, without one), and waits for the user. `None` means they changed their mind.
#[cfg(target_os = "linux")]
pub fn choose_folder(title: &str, folder: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let start = folder.map_or_else(home, Path::to_owned);
    let tries = [("zenity", zenity_folder_args(title, &start)), ("kdialog", kdialog_folder_args(title, &start))];
    ask_one_of("escolher onde salvar", tries).map(|mut paths| paths.pop())
}

#[cfg(target_os = "linux")]
fn home() -> PathBuf {
    std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from)
}

/// Runs the first of `tries` that is installed and gives back the paths it printed.
/// `what` is what the window is for, in the words of a line that says it did not open.
#[cfg(target_os = "linux")]
fn ask_one_of(what: &str, tries: [(&str, Vec<String>); 2]) -> Result<Vec<PathBuf>, String> {
    for (program, args) in tries {
        let output = Command::new(program).args(&args).stdin(Stdio::null()).stderr(Stdio::null()).output();
        match output {
            // Both say "cancelled" with 1 and print nothing.
            Ok(output) if output.status.success() || output.status.code() == Some(1) => {
                return Ok(paths(&String::from_utf8_lossy(&output.stdout)));
            }
            Ok(_) => return Err(format!("O sistema não abriu a janela para {what}.")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(format!("Não consegui abrir a janela para {what}.")),
        }
    }
    Err(format!("Para {what}, instale o zenity (sudo apt install zenity)."))
}

/// The paths in what the chooser printed. Anything that is not an absolute path is left out.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux only; tested everywhere"))]
pub fn paths(output: &str) -> Vec<PathBuf> {
    output.lines().map(str::trim_end).filter(|line| Path::new(line).is_absolute()).map(PathBuf::from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOUNDS: Filter = Filter { name: "Áudio", endings: &["mp3", "ogg"] };

    #[test]
    fn a_path_becomes_an_address_with_nothing_left_to_misread() {
        assert_eq!(file_uri(Path::new("/home/ana/Fotos/IMG 1.jpg")), "file:///home/ana/Fotos/IMG%201.jpg");
        assert_eq!(file_uri(Path::new("/tmp/ação#?.pdf")), "file:///tmp/a%C3%A7%C3%A3o%23%3F.pdf");
    }

    #[test]
    fn the_choosers_are_asked_what_they_were_told() {
        let many = Ask { title: "Escolha o que enviar", filter: None, many: true };
        assert_eq!(
            zenity_args(&many),
            ["--file-selection", "--title=Escolha o que enviar", "--multiple", "--separator=\n"]
        );
        let one = Ask { title: "Som", filter: Some(&SOUNDS), many: false };
        assert_eq!(
            zenity_args(&one),
            [
                "--file-selection",
                "--title=Som",
                "--file-filter=Áudio | *.mp3 *.ogg",
                "--file-filter=Todos os arquivos | *"
            ]
        );
        let home = Path::new("/home/ana");
        assert_eq!(
            kdialog_args(&many, home),
            ["--title", "Escolha o que enviar", "--getopenfilename", "--multiple", "--separate-output", "/home/ana"]
        );
        assert_eq!(kdialog_args(&one, home), ["--title", "Som", "--getopenfilename", "/home/ana", "*.mp3 *.ogg|Áudio"]);
    }

    #[test]
    fn the_windows_for_saving_start_from_the_folder_and_the_name() {
        let start = Path::new("/home/ana/Downloads/Foto do ZapSpace.jpg");
        assert_eq!(
            zenity_save_args("Salvar como", start),
            [
                "--file-selection",
                "--save",
                "--confirm-overwrite",
                "--title=Salvar como",
                "--filename=/home/ana/Downloads/Foto do ZapSpace.jpg"
            ]
        );
        assert_eq!(
            kdialog_save_args("Salvar como", start),
            ["--title", "Salvar como", "--getsavefilename", "/home/ana/Downloads/Foto do ZapSpace.jpg"]
        );
    }

    #[test]
    fn the_windows_for_a_folder_start_inside_the_last_one() {
        let start = Path::new("/home/ana/Fotos");
        assert_eq!(
            zenity_folder_args("Pasta", start),
            ["--file-selection", "--directory", "--title=Pasta", "--filename=/home/ana/Fotos/"]
        );
        assert_eq!(zenity_folder_args("Pasta", Path::new("/"))[3], "--filename=/");
        assert_eq!(
            kdialog_folder_args("Pasta", start),
            ["--title", "Pasta", "--getexistingdirectory", "/home/ana/Fotos"]
        );
    }

    #[test]
    fn only_absolute_paths_come_back() {
        let printed = "/home/ana/a b.jpg\n/home/ana/c.pdf\n\nGtk-Message: algo\n";
        assert_eq!(paths(printed), [PathBuf::from("/home/ana/a b.jpg"), PathBuf::from("/home/ana/c.pdf")]);
        assert!(paths("").is_empty(), "cancelled");
    }
}
