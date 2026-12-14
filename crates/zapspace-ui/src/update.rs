//! A newer ZapSpace: what is known about it, with no network and no window.
//!
//! The versions people download are the releases of the project on GitHub. This file reads
//! what GitHub says about the latest one, tells whether it is newer than the program that
//! runs, picks the file of this system among the ones the release has, and decides whether
//! the user is to be told. Fetching, downloading and installing are in `updater.rs`; the
//! band that asks is in `view/update.rs`.
//!
//! What comes from the network is taken as data: a version is three numbers, a download
//! is an address of this project's releases and nothing else, and the notes are a line of
//! plain text that is only ever shown.

use std::fmt;
use std::path::Path;

/// Where GitHub tells which release is the latest.
pub const LATEST: &str = "https://api.github.com/repos/renatoasterio/ZapSpace/releases/latest";
/// What the page of a release begins with.
const PAGES: &str = "https://github.com/renatoasterio/ZapSpace/releases/tag/";
/// What the address of every file of a release begins with.
const FILES: &str = "https://github.com/renatoasterio/ZapSpace/releases/download/";
/// No file of a release is anywhere near this big: a size beyond it is not believed.
const BIGGEST: u64 = 400 * 1024 * 1024;
/// How much of the notes is shown, in characters.
const NOTE_LENGTH: usize = 140;

/// A version of ZapSpace: `0.2.0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    major: u32,
    minor: u32,
    patch: u32,
}

impl Version {
    /// Reads `0.2.0` or `v0.2.0`. Anything else (a test version such as `0.3.0-rc1`
    /// included) is no version to offer.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let mut parts = text.strip_prefix('v').unwrap_or(text).split('.');
        let mut number = || {
            let part = parts.next()?;
            (!part.is_empty() && part.len() <= 9 && part.bytes().all(|byte| byte.is_ascii_digit()))
                .then(|| part.parse().ok())
                .flatten()
        };
        let version = Self { major: number()?, minor: number()?, patch: number()? };
        parts.next().is_none().then_some(version)
    }

    /// The version of the program that runs.
    pub fn running() -> Self {
        Self::parse(env!("CARGO_PKG_VERSION")).unwrap_or(Self { major: 0, minor: 0, patch: 0 })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// The systems a release has a file for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum System {
    /// A Mac with Apple Silicon: a disk image.
    Mac,
    /// Windows on 64 bits: an installer.
    Windows,
    /// Linux on x86-64, of the Debian family: a package.
    Linux,
}

impl System {
    /// The system this program was built for, if releases have a file for it.
    pub fn here() -> Option<Self> {
        Self::of(std::env::consts::OS, std::env::consts::ARCH)
    }

    /// The system named as Rust names it (`macos`, `aarch64`).
    pub fn of(os: &str, arch: &str) -> Option<Self> {
        match (os, arch) {
            ("macos", "aarch64") => Some(Self::Mac),
            // Windows on ARM runs the 64-bit installer too.
            ("windows", "x86_64" | "aarch64") => Some(Self::Windows),
            ("linux", "x86_64") => Some(Self::Linux),
            _ => None,
        }
    }

    /// What the file of `version` for this system is called in a release.
    pub fn file_name(self, version: Version) -> String {
        match self {
            Self::Mac => format!("ZapSpace-{version}-macos-arm64.dmg"),
            Self::Windows => format!("ZapSpace-{version}-setup.exe"),
            Self::Linux => format!("zapspace_{version}_amd64.deb"),
        }
    }
}

/// The file of a release for this system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    /// Where it is downloaded from: always an address of this project's releases.
    pub url: String,
    /// How many bytes GitHub says it has.
    pub size: u64,
    /// The SHA-256 GitHub says it has, when it says.
    pub sha256: Option<[u8; 32]>,
}

/// A release of ZapSpace, as far as the window cares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    /// Its page, where the notes are.
    pub page: String,
    /// The first line of its notes, as plain text. May be empty.
    pub note: String,
    /// Its notes, line by line, as plain text: what changed.
    pub notes: Vec<Note>,
    /// The file for this system, when the release has one that can be trusted.
    pub asset: Option<Asset>,
}

impl Release {
    /// A release that exists nowhere, to show the window what one looks like.
    pub fn pretend(version: Version, system: Option<System>) -> Self {
        Self {
            version,
            page: format!("{PAGES}v{version}"),
            note: "Aviso de atualização dentro do aplicativo e outras melhorias.".to_owned(),
            notes: read_notes(
                "## Novidades\n\
                 - Links do wa.me e do t.me abrem a conversa no ZapSpace, com a mensagem já escrita.\n\
                 - Uma roda com todas as cores para a conta, além das seis prontas.\n\
                 - As janelas Adicionar conta e Contas de cara nova.\n\
                 ## Correções\n\
                 - Os avisos do sistema voltam a mostrar o ZapSpace no macOS 26.\n\
                 - A pasta Não lidas do Telegram não aparece duas vezes.",
            ),
            asset: system.map(|system| {
                let name = system.file_name(version);
                Asset { url: format!("{FILES}v{version}/{name}"), name, size: 19_404_832, sha256: None }
            }),
        }
    }
}

/// Why what GitHub answered is not a release to offer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotARelease {
    /// Not JSON, or not the JSON of a release.
    Unreadable,
    /// A draft, a test version, or a tag that is not a version.
    NotFinal,
}

/// Reads GitHub's answer about the latest release. The file for `system` is taken only if it
/// has the very name and the very address a file of that release has; one that says a size
/// or a digest that cannot be is left out, and the release is then only pointed to.
pub fn read_release(json: &str, system: Option<System>) -> Result<Release, NotARelease> {
    let answer: serde_json::Value = serde_json::from_str(json).map_err(|_| NotARelease::Unreadable)?;
    let tag = answer.get("tag_name").and_then(|tag| tag.as_str()).ok_or(NotARelease::Unreadable)?;
    let flag = |name: &str| answer.get(name).and_then(serde_json::Value::as_bool).unwrap_or(false);
    if flag("draft") || flag("prerelease") {
        return Err(NotARelease::NotFinal);
    }
    let version = Version::parse(tag).ok_or(NotARelease::NotFinal)?;
    // The tag is written again from the numbers: nothing of the answer goes into an address.
    let tag = format!("v{version}");
    let asset = system.and_then(|system| {
        let name = system.file_name(version);
        let expected = format!("{FILES}{tag}/{name}");
        let assets = answer.get("assets")?.as_array()?;
        let found = assets.iter().find(|asset| asset.get("name").and_then(|name| name.as_str()) == Some(&name))?;
        if found.get("browser_download_url").and_then(|url| url.as_str()) != Some(expected.as_str()) {
            return None;
        }
        let size = found.get("size")?.as_u64().filter(|size| (1..=BIGGEST).contains(size))?;
        let sha256 = match found.get("digest") {
            None | Some(serde_json::Value::Null) => None,
            // A digest that is there and cannot be read is a file that cannot be checked.
            Some(digest) => Some(sha256_of(digest.as_str()?)?),
        };
        Some(Asset { name, url: expected, size, sha256 })
    });
    let body = answer.get("body").and_then(|body| body.as_str()).unwrap_or_default();
    let note = first_line(body);
    let notes = read_notes(body);
    Ok(Release { version, page: format!("{PAGES}{tag}"), note, notes, asset })
}

/// `sha256:` and sixty-four hexadecimal digits, as GitHub writes the digest of a file.
fn sha256_of(text: &str) -> Option<[u8; 32]> {
    let digits = text.strip_prefix("sha256:")?.as_bytes();
    if digits.len() != 64 {
        return None;
    }
    let mut sum = [0_u8; 32];
    for (byte, pair) in sum.iter_mut().zip(digits.chunks(2)) {
        let digit = |digit: u8| char::from(digit).to_digit(16).and_then(|value| u8::try_from(value).ok());
        *byte = digit(pair[0])? << 4 | digit(pair[1])?;
    }
    Some(sum)
}

/// The first line of the notes that says something, without the marks of Markdown around it,
/// short enough for one line of the window. Plain text: it is shown, and nothing else.
pub fn first_line(notes: &str) -> String {
    let line = notes
        .lines()
        .map(|line| line.trim().trim_start_matches(['#', '>', '-', '*', ' ']).trim())
        .find(|line| line.chars().any(char::is_alphanumeric) && !line.starts_with('|'))
        .unwrap_or_default();
    let plain: String = line.chars().filter(|letter| !letter.is_control() && !matches!(letter, '`' | '*')).collect();
    if plain.chars().count() <= NOTE_LENGTH {
        return plain;
    }
    let mut short: String = plain.chars().take(NOTE_LENGTH - 1).collect();
    short.truncate(short.trim_end().len());
    short.push('…');
    short
}

/// One line of the notes of a release, as the window shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    /// The title of a part: "Novidades", "Correções".
    Heading(String),
    /// One item of a list.
    Item(String),
    /// A paragraph.
    Text(String),
}

/// The most lines of the notes that are shown, and the most characters of one.
const MOST_NOTES: usize = 60;
const NOTE_LINE: usize = 400;

/// The notes of a release, from the Markdown GitHub keeps, as plain lines: titles, items and
/// paragraphs. Tables, code, pictures and HTML are left out; a link keeps only its words.
/// Nothing of it is ever followed or run: it is shown, and nothing else.
pub fn read_notes(body: &str) -> Vec<Note> {
    let mut notes: Vec<Note> = Vec::new();
    let mut code = false;
    let mut paragraph = false;
    for line in body.lines() {
        let line = line.trim();
        if line.starts_with("```") || line.starts_with("~~~") {
            code = !code;
            paragraph = false;
            continue;
        }
        if code || line.is_empty() || line.starts_with('|') || line.starts_with('<') || line.starts_with("---") {
            paragraph = false;
            continue;
        }
        let heading = line.strip_prefix('#').map(|rest| rest.trim_start_matches('#'));
        let item = ["- ", "* ", "+ "].iter().find_map(|mark| line.strip_prefix(mark)).or_else(|| {
            let digits = line.bytes().take_while(u8::is_ascii_digit).count();
            (digits > 0).then(|| line[digits..].strip_prefix(". ")).flatten()
        });
        let (kind, words): (fn(String) -> Note, &str) = match (heading, item) {
            (Some(words), _) => (Note::Heading, words),
            (None, Some(words)) => (Note::Item, words),
            (None, None) => (Note::Text, line.trim_start_matches('>')),
        };
        let words = plain_markdown(words);
        if words.is_empty() {
            continue;
        }
        // The lines of one paragraph come together.
        if let (true, None, None, Some(Note::Text(last))) = (paragraph, heading, item, notes.last_mut()) {
            if last.chars().count() + words.chars().count() < NOTE_LINE {
                last.push(' ');
                last.push_str(&words);
            }
            continue;
        }
        paragraph = heading.is_none() && item.is_none();
        notes.push(kind(words));
        if notes.len() == MOST_NOTES {
            break;
        }
    }
    notes
}

/// A line of Markdown with its marks taken out: `**`, `_`, `` ` ``, `~~`, pictures, and links,
/// which keep their words. Cut at [`NOTE_LINE`] characters.
fn plain_markdown(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(at) = rest.find(['[', '!', '*', '_', '`', '~']) {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        if let Some(after) = tail.strip_prefix("![") {
            // A picture: gone, words and address.
            rest = after
                .find("](")
                .and_then(|end| after[end..].find(')').map(|close| &after[end + close + 1..]))
                .unwrap_or("");
        } else if let Some(after) = tail.strip_prefix('[') {
            match after.find("](").filter(|end| after[end + 2..].contains(')')) {
                Some(end) => {
                    out.push_str(&after[..end]);
                    let close = after[end + 2..].find(')').unwrap_or(0);
                    rest = &after[end + 2 + close + 1..];
                }
                None => {
                    out.push('[');
                    rest = after;
                }
            }
        } else if tail.starts_with('_') && !(out.ends_with(char::is_whitespace) || out.is_empty()) {
            // A word_with_underscores keeps them.
            out.push('_');
            rest = &tail[1..];
        } else if let Some(after) = tail.strip_prefix('!') {
            out.push('!');
            rest = after;
        } else {
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    let plain: String = out.chars().filter(|letter| !letter.is_control()).collect();
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    if plain.chars().count() <= NOTE_LINE {
        return plain;
    }
    let mut short: String = plain.chars().take(NOTE_LINE - 1).collect();
    short.push('…');
    short
}

/// Whether the user is told that `found` is out. A version they said "not now" to is not
/// brought up again by itself; when they ask, whatever is newer than the program is told.
pub fn worth_telling(running: Version, found: Version, dismissed: Option<Version>, asked: bool) -> bool {
    found > running && (asked || dismissed.is_none_or(|dismissed| found > dismissed))
}

/// The version the user said "not now" to, as kept in `file`.
pub fn dismissed_in(file: &Path) -> Option<Version> {
    Version::parse(&std::fs::read_to_string(file).ok()?)
}

/// Keeps in `file` that the user does not want to hear of `version` again.
pub fn keep_dismissed(file: &Path, version: Version) -> std::io::Result<()> {
    std::fs::write(file, version.to_string())
}

/// What a downloaded file turned out to be, against what the release said of it.
pub fn matches(asset: &Asset, length: u64, sha256: &[u8]) -> bool {
    length == asset.size && asset.sha256.is_none_or(|expected| expected.as_slice() == sha256)
}

/// A size as people read it: `18,5 MB`.
pub fn megabytes(bytes: u64) -> String {
    let tenths = (bytes.saturating_mul(10) + 524_288) / 1_048_576;
    format!("{},{} MB", tenths / 10, tenths % 10)
}

/// How far a download is, from 0 to 1.
pub fn fraction(done: u64, size: u64) -> f32 {
    if size == 0 { 0.0 } else { (done.min(size) as f64 / size as f64) as f32 }
}

/// What installs the package at `path` from a terminal, with the path safe inside quotes.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux only; tested everywhere"))]
pub fn apt_command(path: &Path) -> String {
    format!("sudo apt install '{}'", path.display().to_string().replace('\'', "'\\''"))
}

/// What waits for this program to end and opens the application again, on the Mac. It is
/// given, in this order: the process that has to end, the old application to throw away,
/// the new one to open, and what the program was started with. If the program is still
/// there after a minute nothing is opened: two copies would connect every number twice.
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "macOS only; tested everywhere"))]
pub const MAC_REOPEN: &str = r#"pid=$1; old=$2; app=$3; shift 3
tries=0
while kill -0 "$pid" 2>/dev/null; do
    tries=$((tries + 1))
    [ "$tries" -gt 300 ] && exit 1
    sleep 0.2
done
rm -rf "$old"
if [ "$#" -gt 0 ]; then
    exec /usr/bin/open -n "$app" --args "$@"
fi
exec /usr/bin/open -n "$app"
"#;

/// The PowerShell that waits for this program (`pid`) to end, runs the installer with its
/// progress on screen and no questions, and opens ZapSpace again. The installer is for the
/// user alone and asks for no administrator.
#[cfg_attr(not(windows), allow(dead_code, reason = "Windows only; tested everywhere"))]
pub fn windows_script(pid: u32, installer: &Path, program: &Path) -> String {
    use crate::powershell::quoted;
    format!(
        "Wait-Process -Id {pid} -Timeout 60 -ErrorAction SilentlyContinue\n\
         if (Get-Process -Id {pid} -ErrorAction SilentlyContinue) {{ exit 1 }}\n\
         Start-Process -FilePath {installer} -ArgumentList '/SILENT','/SUPPRESSMSGBOXES','/NORESTART' -Wait\n\
         Start-Process -FilePath {program}\n",
        installer = quoted(&installer.display().to_string()),
        program = quoted(&program.display().to_string()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What GitHub answers for a release, cut down to what matters and a little around it.
    const ANSWER: &str = r###"{
        "url": "https://api.github.com/repos/renatoasterio/ZapSpace/releases/1",
        "html_url": "https://github.com/renatoasterio/ZapSpace/releases/tag/v0.3.0",
        "tag_name": "v0.3.0",
        "name": "ZapSpace 0.3.0",
        "draft": false,
        "prerelease": false,
        "assets": [
            {
                "name": "ZapSpace-0.3.0-macos-arm64.dmg",
                "size": 19404832,
                "digest": "sha256:0c323150a281a0a8ebdb4242ba452d0539d0fa43edfcca76b35aea40190d3e1d",
                "browser_download_url": "https://github.com/renatoasterio/ZapSpace/releases/download/v0.3.0/ZapSpace-0.3.0-macos-arm64.dmg"
            },
            {
                "name": "ZapSpace-0.3.0-setup.exe",
                "size": 17650555,
                "digest": null,
                "browser_download_url": "https://github.com/renatoasterio/ZapSpace/releases/download/v0.3.0/ZapSpace-0.3.0-setup.exe"
            },
            {
                "name": "zapspace_0.3.0_amd64.deb",
                "size": 18657060,
                "browser_download_url": "https://github.com/renatoasterio/ZapSpace/releases/download/v0.3.0/zapspace_0.3.0_amd64.deb"
            }
        ],
        "body": "## Novidades\n\nO ZapSpace agora **avisa** quando sai uma versão nova.\n\n| Sistema | Arquivo |\n"
    }"###;

    fn version(text: &str) -> Version {
        Version::parse(text).expect("a version")
    }

    #[test]
    fn a_version_is_three_numbers() {
        assert_eq!(version("v0.2.0"), version("0.2.0"));
        assert_eq!(version(" 1.20.3\n").to_string(), "1.20.3");
        for bad in ["", "v", "0.2", "0.2.0.1", "0.3.0-rc1", "0.3.x", "v0.+3.0", "0..1", "latest", "1.2.99999999999"] {
            assert_eq!(Version::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(version("0.10.0") > version("0.9.9"));
        assert!(version("1.0.0") > version("0.99.99"));
        assert!(version("0.2.1") > version("0.2.0"));
        assert!(version("0.2.0") <= version("0.2.0"));
    }

    #[test]
    fn the_program_knows_its_own_version() {
        assert_eq!(Version::running().to_string(), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn each_system_has_its_file() {
        let new = version("0.3.0");
        assert_eq!(System::Mac.file_name(new), "ZapSpace-0.3.0-macos-arm64.dmg");
        assert_eq!(System::Windows.file_name(new), "ZapSpace-0.3.0-setup.exe");
        assert_eq!(System::Linux.file_name(new), "zapspace_0.3.0_amd64.deb");
        assert_eq!(System::of("macos", "aarch64"), Some(System::Mac));
        assert_eq!(System::of("windows", "x86_64"), Some(System::Windows));
        assert_eq!(System::of("linux", "x86_64"), Some(System::Linux));
        // No release has a file for these: the user is pointed to the page instead.
        assert_eq!(System::of("macos", "x86_64"), None);
        assert_eq!(System::of("linux", "aarch64"), None);
        assert_eq!(System::of("freebsd", "x86_64"), None);
    }

    #[test]
    fn the_answer_of_github_is_read() {
        let release = read_release(ANSWER, Some(System::Mac)).expect("a release");
        assert_eq!(release.version, version("0.3.0"));
        assert_eq!(release.page, "https://github.com/renatoasterio/ZapSpace/releases/tag/v0.3.0");
        assert_eq!(release.note, "Novidades");
        let asset = release.asset.expect("the disk image");
        assert_eq!(asset.name, "ZapSpace-0.3.0-macos-arm64.dmg");
        assert_eq!(asset.size, 19_404_832);
        assert_eq!(asset.sha256.map(|sum| (sum[0], sum[31])), Some((0x0c, 0x1d)));

        // With no digest, the size is what is checked.
        let windows = read_release(ANSWER, Some(System::Windows)).expect("a release").asset.expect("the installer");
        assert_eq!((windows.name.as_str(), windows.sha256), ("ZapSpace-0.3.0-setup.exe", None));
        let linux = read_release(ANSWER, Some(System::Linux)).expect("a release").asset.expect("the package");
        assert!(linux.url.ends_with("/v0.3.0/zapspace_0.3.0_amd64.deb"));
        // A system with no file still hears of the release.
        assert_eq!(read_release(ANSWER, None).expect("a release").asset, None);
    }

    #[test]
    fn what_is_not_a_final_release_is_not_offered() {
        assert_eq!(read_release("<html>rate limit</html>", None), Err(NotARelease::Unreadable));
        assert_eq!(read_release(r#"{"message":"Not Found"}"#, None), Err(NotARelease::Unreadable));
        assert_eq!(
            read_release(&ANSWER.replace("\"draft\": false", "\"draft\": true"), None),
            Err(NotARelease::NotFinal)
        );
        assert_eq!(
            read_release(&ANSWER.replace("\"prerelease\": false", "\"prerelease\": true"), None),
            Err(NotARelease::NotFinal)
        );
        assert_eq!(read_release(&ANSWER.replace("\"v0.3.0\"", "\"v0.3.0-rc1\""), None), Err(NotARelease::NotFinal));
    }

    #[test]
    fn a_file_from_anywhere_else_is_not_taken() {
        for (from, to) in [
            // Another host, another project, plain HTTP, another release, something after the name.
            (
                "https://github.com/renatoasterio/ZapSpace/releases/download/v0.3.0/ZapSpace-0.3.0-macos",
                "https://example.com/ZapSpace-0.3.0-macos",
            ),
            (
                "renatoasterio/ZapSpace/releases/download/v0.3.0/ZapSpace-0.3.0-macos",
                "alguem/ZapSpace/releases/download/v0.3.0/ZapSpace-0.3.0-macos",
            ),
            (
                "https://github.com/renatoasterio/ZapSpace/releases/download/v0.3.0/ZapSpace-0.3.0-macos",
                "http://github.com/renatoasterio/ZapSpace/releases/download/v0.3.0/ZapSpace-0.3.0-macos",
            ),
            ("download/v0.3.0/ZapSpace-0.3.0-macos", "download/v0.2.0/ZapSpace-0.3.0-macos"),
            ("macos-arm64.dmg\"\n", "macos-arm64.dmg?x=1\"\n"),
            // A size that cannot be, and a digest that cannot be read.
            ("\"size\": 19404832", "\"size\": 0"),
            ("\"size\": 19404832", "\"size\": 99999999999"),
            ("sha256:0c32", "md5:0c32"),
            ("sha256:0c32", "sha256:zz32"),
        ] {
            let changed = ANSWER.replace(from, to);
            assert_ne!(changed, ANSWER, "{from}");
            let release = read_release(&changed, Some(System::Mac)).expect("still a release");
            assert_eq!(release.asset, None, "{to}");
            // The page is never taken from the answer.
            assert_eq!(release.page, "https://github.com/renatoasterio/ZapSpace/releases/tag/v0.3.0");
        }
    }

    #[test]
    fn the_notes_become_one_plain_line() {
        assert_eq!(first_line("\n\n## Novidades da **0.3.0**\n\nMais texto."), "Novidades da 0.3.0");
        assert_eq!(first_line("- `Atualização` dentro do aplicativo\n- outra"), "Atualização dentro do aplicativo");
        assert_eq!(first_line("| Sistema | Arquivo |\n| --- | --- |\nDepois da tabela"), "Depois da tabela");
        assert_eq!(first_line("---\n\n"), "");
        assert_eq!(first_line("um\u{7}sino\te\u{1b}[31mcor"), "umsinoe[31mcor");
        let long = first_line(&"palavra ".repeat(60));
        assert_eq!(long.chars().count(), NOTE_LENGTH);
        assert!(long.ends_with("palavra…") || long.ends_with('…'));
    }

    #[test]
    fn not_now_is_remembered_for_that_version_only() {
        let (running, found) = (version("0.2.0"), version("0.3.0"));
        // Nothing newer: nothing to say, even when asked.
        assert!(!worth_telling(running, running, None, false));
        assert!(!worth_telling(running, version("0.1.0"), None, true));
        // Newer and never dismissed: told.
        assert!(worth_telling(running, found, None, false));
        // "Not now" to this very version: not brought up again by itself...
        assert!(!worth_telling(running, found, Some(found), false));
        // ...but shown when the user asks...
        assert!(worth_telling(running, found, Some(found), true));
        // ...and the one after it is told again.
        assert!(worth_telling(running, version("0.3.1"), Some(found), false));
        // An old "not now" does not hide what is newer than it.
        assert!(worth_telling(running, found, Some(version("0.2.5")), false));
    }

    #[test]
    fn not_now_is_kept_in_a_file() {
        let folder = tempfile::tempdir().expect("a folder");
        let file = folder.path().join("atualizacao-dispensada");
        assert_eq!(dismissed_in(&file), None);
        keep_dismissed(&file, version("0.3.0")).expect("kept");
        assert_eq!(dismissed_in(&file), Some(version("0.3.0")));
        std::fs::write(&file, "qualquer coisa").expect("written");
        assert_eq!(dismissed_in(&file), None);
    }

    #[test]
    fn a_download_is_checked_against_the_release() {
        let mut asset = read_release(ANSWER, Some(System::Mac)).expect("a release").asset.expect("the disk image");
        let sum = asset.sha256.expect("a digest");
        assert!(matches(&asset, 19_404_832, &sum));
        assert!(!matches(&asset, 19_404_831, &sum));
        let mut other = sum;
        other[5] ^= 1;
        assert!(!matches(&asset, 19_404_832, &other));
        // With no digest in the release, the size alone decides.
        asset.sha256 = None;
        assert!(matches(&asset, 19_404_832, &other));
        assert!(!matches(&asset, 1, &other));
    }

    #[test]
    fn sizes_are_written_for_people() {
        assert_eq!(megabytes(0), "0,0 MB");
        assert_eq!(megabytes(19_404_832), "18,5 MB");
        assert_eq!(megabytes(1_048_576), "1,0 MB");
        assert_eq!(fraction(5, 10), 0.5);
        assert_eq!(fraction(20, 10), 1.0);
        assert_eq!(fraction(1, 0), 0.0);
    }

    #[test]
    fn a_path_cannot_write_commands() {
        assert_eq!(
            apt_command(Path::new("/home/ana/Downloads/zapspace_0.3.0_amd64.deb")),
            "sudo apt install '/home/ana/Downloads/zapspace_0.3.0_amd64.deb'"
        );
        assert_eq!(
            apt_command(Path::new("/tmp/a'; rm -rf ~; '.deb")),
            "sudo apt install '/tmp/a'\\''; rm -rf ~; '\\''.deb'"
        );
        let script = windows_script(4242, Path::new(r"C:\Users\O'Neil\setup.exe"), Path::new(r"C:\Apps\ZapSpace.exe"));
        assert!(script.contains(r"-FilePath 'C:\Users\O''Neil\setup.exe' -ArgumentList '/SILENT'"));
        assert!(script.contains("Wait-Process -Id 4242 "));
        assert!(script.trim_end().ends_with(r"Start-Process -FilePath 'C:\Apps\ZapSpace.exe'"));
    }

    #[cfg(windows)]
    #[test]
    fn the_script_parses() {
        crate::powershell::assert_parses(&windows_script(1, Path::new(r"C:\a b\setup.exe"), Path::new(r"C:\z.exe")));
    }

    /// The script that reopens the Mac application is run for real, with a process that has
    /// already ended and `open` out of reach: it must throw the old application away.
    #[cfg(unix)]
    #[test]
    fn the_old_application_is_thrown_away_before_reopening() {
        let folder = tempfile::tempdir().expect("a folder");
        let old = folder.path().join("antiga.app");
        std::fs::create_dir_all(old.join("Contents")).expect("an old application");
        let mut gone = std::process::Command::new("true").spawn().expect("a process");
        gone.wait().expect("ended");
        // `exec` of a path that may not exist (Linux) ends the script after the cleaning.
        let _ = std::process::Command::new("/bin/sh")
            .args(["-c", &MAC_REOPEN.replace("/usr/bin/open", "/nonexistent/open"), "sh"])
            .arg(gone.id().to_string())
            .arg(&old)
            .arg(folder.path().join("nova.app"))
            .stderr(std::process::Stdio::null())
            .status();
        assert!(!old.exists());
    }

    #[test]
    fn the_notes_become_titles_items_and_paragraphs_of_plain_text() {
        let notes = read_notes(
            "## Novidades\n\nO ZapSpace agora **avisa** quando sai uma versão nova,\ne mostra o que mudou.\n\n\
             - Links do [wa.me](https://wa.me) abrem aqui\n* `tg://` também\n1. Primeiro\n\n\
             | Sistema | Arquivo |\n|---|---|\n```\ncodigo()\n```\n![foto](https://x/y.png)\n<img src=x>\n\
             ### Correções\n- nome_com_traço continua",
        );
        assert_eq!(
            notes,
            vec![
                Note::Heading("Novidades".into()),
                Note::Text("O ZapSpace agora avisa quando sai uma versão nova, e mostra o que mudou.".into()),
                Note::Item("Links do wa.me abrem aqui".into()),
                Note::Item("tg:// também".into()),
                Note::Item("Primeiro".into()),
                Note::Heading("Correções".into()),
                Note::Item("nome_com_traço continua".into()),
            ]
        );
    }

    #[test]
    fn long_notes_are_cut() {
        let body = (0..200).map(|n| format!("- item {n}")).collect::<Vec<_>>().join("\n");
        assert_eq!(read_notes(&body).len(), MOST_NOTES);
        let long = format!("- {}", "a".repeat(1000));
        let Note::Item(line) = &read_notes(&long)[0] else { panic!("an item") };
        assert_eq!(line.chars().count(), NOTE_LINE);
    }
}
