//! A newer ZapSpace, fetched and installed: the part that touches the network, the disk and
//! the system. What is known and decided without them is in `update.rs`.
//!
//! Nothing here runs on the window's thread. The latest release is asked for a little after
//! the window opens and once a day after that; when the network or GitHub says no, nothing
//! is shown unless the user was the one who asked. Nothing is downloaded before the user
//! says so, and what is downloaded is checked against what the release said of it before
//! anything is done with it.
//!
//! Only HTTPS is spoken, to this project's releases on GitHub and to where GitHub sends
//! their files from. Nothing that comes from the network is logged but the version.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use eframe::egui;
use sha2::{Digest as _, Sha256};

use crate::update::{self, Asset, Release, System, Version};

/// How long after the window opens the latest release is first asked for.
const FIRST_LOOK: Duration = Duration::from_secs(4);
/// How long between one look and the next, while the window stays open.
const BETWEEN_LOOKS: Duration = Duration::from_secs(24 * 60 * 60);
/// GitHub's answer about a release is a few kilobytes: more than this is not read.
const ANSWER_LIMIT: u64 = 1024 * 1024;

/// Where the news of a version comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Nowhere: the demonstration talks to nobody.
    Off,
    /// A version that does not exist, to show what the window does about one.
    Pretend(Version),
    /// The releases of the project.
    GitHub,
}

/// What the updater is started with.
pub struct Setup {
    pub source: Source,
    /// The version the program takes itself to be.
    pub running: Version,
    /// The file that keeps the version the user said "not now" to, if anything is kept.
    pub dismissed: Option<PathBuf>,
    /// A folder of the program's own for what is downloaded. Emptied when the program starts.
    pub folder: PathBuf,
}

/// Why an update did not go through. What the network or the system said is not kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// No network, or GitHub said no.
    Network,
    /// What arrived is not what the release said: another size or another digest.
    Mismatch,
    /// The file could not be written.
    Disk,
    /// The system would not install it.
    Install,
}

/// What was left to the user, where the program cannot install by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Handed {
    /// The package was opened with the system's installer; `command` installs it from a terminal.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux only; tested everywhere"))]
    Package { command: String },
    /// The disk image was opened, for the application to be dragged to its folder.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "macOS only"))]
    DiskImage,
}

/// Where things are, as the band of the window shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Nothing to say.
    Quiet,
    /// The user asked, and GitHub is being asked.
    Checking,
    /// The user asked, and there is nothing newer.
    UpToDate,
    /// The user asked, and nobody answered.
    Unreachable,
    /// The user asked in the demonstration, which asks nobody.
    Demo,
    /// A newer version is out: the user is asked.
    Available(Release),
    Downloading {
        release: Release,
        done: u64,
    },
    Installing(Release),
    /// The new version is in place, or its installer waits for this program to end: the
    /// window closes.
    #[cfg_attr(target_os = "linux", allow(dead_code, reason = "Linux leaves the package to the user"))]
    Leaving(Release),
    /// The file was downloaded and opened for the user to finish.
    #[cfg_attr(windows, allow(dead_code, reason = "Windows runs the installer itself"))]
    Handed {
        release: Release,
        how: Handed,
    },
    /// The demonstration went as far as it goes.
    Pretended(Release),
    Failed {
        release: Release,
        why: Trouble,
    },
}

struct Shared {
    setup: Setup,
    stage: Mutex<Stage>,
    window: OnceLock<egui::Context>,
    /// The user gave the download up.
    cancelled: AtomicBool,
}

/// Looks for a newer version, and downloads and installs it when the user says so.
pub struct Updater {
    shared: Arc<Shared>,
}

/// Why a download stopped.
enum Stopped {
    ByTheUser,
    By(Trouble),
}

impl From<Trouble> for Stopped {
    fn from(trouble: Trouble) -> Self {
        Self::By(trouble)
    }
}

impl Updater {
    pub fn start(setup: Setup) -> Self {
        let stage = match setup.source {
            Source::Pretend(version) => Stage::Available(Release::pretend(version, System::here())),
            Source::Off | Source::GitHub => Stage::Quiet,
        };
        let watch = setup.source == Source::GitHub;
        let shared = Arc::new(Shared {
            setup,
            stage: Mutex::new(stage),
            window: OnceLock::new(),
            cancelled: AtomicBool::new(false),
        });
        if watch {
            let shared = shared.clone();
            let spawned = std::thread::Builder::new().name("zapspace-update".into()).spawn(move || {
                // What an earlier run downloaded has been installed, or never will be.
                let _ = std::fs::remove_dir_all(&shared.setup.folder);
                std::thread::sleep(FIRST_LOOK);
                loop {
                    shared.look(false);
                    std::thread::sleep(BETWEEN_LOOKS);
                }
            });
            if spawned.is_err() {
                tracing::warn!("newer versions will not be looked for: no thread for it");
            }
        }
        Self { shared }
    }

    /// Lets the updater wake the window when something changes.
    pub fn attach(&self, ctx: &egui::Context) {
        let _ = self.shared.window.set(ctx.clone());
    }

    pub fn stage(&self) -> Stage {
        self.shared.stage().clone()
    }

    /// The window is to close, for the new version to take this one's place.
    pub fn leaving(&self) -> bool {
        matches!(*self.shared.stage(), Stage::Leaving(_))
    }

    /// The version the program takes itself to be.
    pub fn running(&self) -> Version {
        self.shared.setup.running
    }

    /// The user asked whether there is a newer version.
    pub fn look_now(&self) {
        match self.shared.setup.source {
            Source::Off => {
                self.shared.replace(Stage::Demo);
            }
            Source::Pretend(version) => {
                self.shared.replace(Stage::Available(Release::pretend(version, System::here())));
            }
            Source::GitHub => {
                if !self.shared.replace(Stage::Checking) {
                    return;
                }
                let shared = self.shared.clone();
                let spawned =
                    std::thread::Builder::new().name("zapspace-update".into()).spawn(move || shared.look(true));
                if spawned.is_err() {
                    self.shared.replace(Stage::Unreachable);
                }
            }
        }
    }

    /// "Update": the user wants the version on offer (or wants it tried again).
    pub fn accept(&self) {
        let release = {
            let mut stage = self.shared.stage();
            let (Stage::Available(release) | Stage::Failed { release, .. }) = &*stage else {
                return;
            };
            if release.asset.is_none() {
                return;
            }
            let release = release.clone();
            *stage = Stage::Downloading { release: release.clone(), done: 0 };
            release
        };
        self.shared.cancelled.store(false, Ordering::Relaxed);
        let shared = self.shared.clone();
        let pretend = matches!(self.shared.setup.source, Source::Pretend(_));
        let spawned = std::thread::Builder::new().name("zapspace-update".into()).spawn({
            let release = release.clone();
            move || if pretend { shared.pretend(release) } else { shared.carry(release) }
        });
        if spawned.is_err() {
            self.shared.set(Stage::Failed { release, why: Trouble::Install });
        }
    }

    /// "Not now": this version is not brought up again by itself.
    pub fn dismiss(&self) {
        let mut stage = self.shared.stage();
        if let Stage::Available(release) = &*stage
            && let Some(file) = &self.shared.setup.dismissed
            && update::keep_dismissed(file, release.version).is_err()
        {
            tracing::warn!("the version left for later could not be kept");
        }
        *stage = Stage::Quiet;
    }

    /// Takes away a band that only tells something.
    pub fn close(&self) {
        let mut stage = self.shared.stage();
        if !matches!(*stage, Stage::Downloading { .. } | Stage::Installing(_) | Stage::Leaving(_)) {
            *stage = Stage::Quiet;
        }
    }

    /// The user gave the download up.
    pub fn cancel(&self) {
        self.shared.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Shared {
    fn stage(&self) -> std::sync::MutexGuard<'_, Stage> {
        self.stage.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake(&self) {
        if let Some(window) = self.window.get() {
            window.request_repaint();
        }
    }

    fn set(&self, stage: Stage) {
        *self.stage() = stage;
        self.wake();
    }

    /// Changes the stage unless a download or an installation is going on. Says whether it did.
    fn replace(&self, stage: Stage) -> bool {
        let mut now = self.stage();
        if matches!(*now, Stage::Downloading { .. } | Stage::Installing(_) | Stage::Leaving(_)) {
            return false;
        }
        *now = stage;
        drop(now);
        self.wake();
        true
    }

    /// Asks GitHub for the latest release. `asked` when the user wants to know now: only
    /// then is "nothing newer" or "nobody answered" said.
    fn look(&self, asked: bool) {
        let system = System::here();
        match latest(system) {
            Ok(release) => {
                let dismissed = self.setup.dismissed.as_deref().and_then(update::dismissed_in);
                if update::worth_telling(self.setup.running, release.version, dismissed, asked) {
                    tracing::info!(version = %release.version, "a newer version is out");
                    self.replace(Stage::Available(release));
                } else if asked {
                    self.replace(Stage::UpToDate);
                }
            }
            Err(trouble) => {
                tracing::debug!(?trouble, "the latest version could not be asked for");
                if asked {
                    self.replace(Stage::Unreachable);
                }
            }
        }
    }

    /// Downloads the file of `release`, checks it and installs it.
    fn carry(&self, release: Release) {
        let Some(asset) = release.asset.clone() else {
            return;
        };
        let downloaded = self.download(&release, &asset);
        let next = match downloaded {
            Ok(file) => {
                self.set(Stage::Installing(release.clone()));
                match install(&release, &file) {
                    Ok(next) => next,
                    Err(why) => {
                        let _ = std::fs::remove_file(&file);
                        Stage::Failed { release, why }
                    }
                }
            }
            Err(Stopped::ByTheUser) => Stage::Available(release),
            Err(Stopped::By(why)) => Stage::Failed { release, why },
        };
        if let Stage::Failed { release, why } = &next {
            tracing::warn!(version = %release.version, ?why, "the newer version was not installed");
        }
        self.set(next);
    }

    /// Where the download goes: on Linux the user's own Downloads folder, since the package
    /// is left for them to install; elsewhere a folder of the program's own.
    fn folder(&self) -> PathBuf {
        if cfg!(target_os = "linux")
            && let Some(downloads) = crate::open::downloads().filter(|folder| folder.is_dir())
        {
            return downloads;
        }
        self.setup.folder.clone()
    }

    /// Downloads `asset` and gives the file back once it is whole and is what the release said.
    fn download(&self, release: &Release, asset: &Asset) -> Result<PathBuf, Stopped> {
        let folder = self.folder();
        std::fs::create_dir_all(&folder).map_err(|_| Trouble::Disk)?;
        let whole = folder.join(&asset.name);
        let part = folder.join(format!("{}.part", asset.name));
        let outcome = self.download_to(release, asset, &part);
        if outcome.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        outcome?;
        std::fs::rename(&part, &whole).map_err(|_| Trouble::Disk)?;
        Ok(whole)
    }

    fn download_to(&self, release: &Release, asset: &Asset, part: &Path) -> Result<(), Stopped> {
        let mut file = std::fs::File::create(part).map_err(|_| Trouble::Disk)?;
        let mut response = agent(None).get(&asset.url).call().map_err(|_| Trouble::Network)?;
        let mut body = response.body_mut().as_reader();
        let mut sum = Sha256::new();
        let mut done = 0_u64;
        let mut buffer = vec![0_u8; 64 * 1024];
        let mut told = Instant::now();
        loop {
            if self.cancelled.load(Ordering::Relaxed) {
                return Err(Stopped::ByTheUser);
            }
            let read = body.read(&mut buffer).map_err(|_| Trouble::Network)?;
            if read == 0 {
                break;
            }
            done += read as u64;
            // More than the release said is not what the release said: no need to take it all.
            if done > asset.size {
                return Err(Trouble::Mismatch.into());
            }
            sum.update(&buffer[..read]);
            file.write_all(&buffer[..read]).map_err(|_| Trouble::Disk)?;
            if told.elapsed() >= Duration::from_millis(80) {
                told = Instant::now();
                self.set(Stage::Downloading { release: release.clone(), done });
            }
        }
        file.sync_all().map_err(|_| Trouble::Disk)?;
        if !update::matches(asset, done, sum.finalize().as_slice()) {
            return Err(Trouble::Mismatch.into());
        }
        Ok(())
    }

    /// What a download and an installation look like, with nothing downloaded or installed.
    fn pretend(&self, release: Release) {
        let size = release.asset.as_ref().map_or(0, |asset| asset.size);
        for step in 0..=30 {
            if self.cancelled.load(Ordering::Relaxed) {
                self.set(Stage::Available(release));
                return;
            }
            self.set(Stage::Downloading { release: release.clone(), done: size / 30 * step });
            std::thread::sleep(Duration::from_millis(100));
        }
        self.set(Stage::Installing(release.clone()));
        std::thread::sleep(Duration::from_millis(1200));
        self.set(Stage::Pretended(release));
    }
}

/// What speaks HTTPS, and only HTTPS, wherever it is sent on to. `whole` is how long the
/// whole exchange may take, for the short ones.
fn agent(whole: Option<Duration>) -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(5)
        .user_agent(concat!("ZapSpace/", env!("CARGO_PKG_VERSION")))
        .timeout_global(whole)
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        // A download that stops coming is given up, however long a whole one may take.
        .timeout_per_read(Some(Duration::from_secs(30)))
        .build()
        .new_agent()
}

/// Asks GitHub which release is the latest.
fn latest(system: Option<System>) -> Result<Release, Trouble> {
    let mut response = agent(Some(Duration::from_secs(30)))
        .get(update::LATEST)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|_| Trouble::Network)?;
    let answer =
        response.body_mut().with_config().limit(ANSWER_LIMIT).read_to_string().map_err(|_| Trouble::Network)?;
    update::read_release(&answer, system).map_err(|_| Trouble::Network)
}

/// On the Mac the application is replaced where it is, from the disk image, and opened again
/// once this program has ended. Where that cannot be done (the program does not run from an
/// application, or its folder cannot be written) the disk image is opened for the user.
#[cfg(target_os = "macos")]
fn install(release: &Release, image: &Path) -> Result<Stage, Trouble> {
    use std::os::unix::process::CommandExt as _;
    use std::process::{Command, Stdio};

    let hand = || {
        let opened = Command::new("/usr/bin/open").arg(image).status().is_ok_and(|status| status.success());
        if opened {
            Ok(Stage::Handed { release: release.clone(), how: Handed::DiskImage })
        } else {
            Err(Trouble::Install)
        }
    };
    let Some(bundle) = std::env::current_exe().ok().and_then(|program| mac::bundle_of(&program)) else {
        return hand();
    };
    let old = match mac::replace(&bundle, image, release.version) {
        Ok(old) => old,
        Err(mac::Refused::NoRoom) => return hand(),
        Err(mac::Refused::NotOurs) => return Err(Trouble::Install),
    };
    let _ = std::fs::remove_file(image);
    // It outlives this program, in a group of its own, and opens the application once
    // this one is gone, with what this one was started with.
    let waiting = Command::new("/bin/sh")
        .args(["-c", update::MAC_REOPEN, "sh"])
        .arg(std::process::id().to_string())
        .arg(&old)
        .arg(&bundle)
        .args(std::env::args_os().skip(1))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
    if waiting.is_err() {
        // The new version is in place all the same: it opens the next time.
        tracing::warn!("the new version is installed, but could not be set to open by itself");
    }
    Ok(Stage::Leaving(release.clone()))
}

/// On Windows the installer of the release is run, once this program has ended and let go
/// of its files, and ZapSpace is opened again when it is done.
#[cfg(windows)]
fn install(release: &Release, installer: &Path) -> Result<Stage, Trouble> {
    let program = std::env::current_exe().map_err(|_| Trouble::Install)?;
    let script = update::windows_script(std::process::id(), installer, &program);
    crate::powershell::command(&script, false).spawn().map_err(|_| Trouble::Install)?;
    Ok(Stage::Leaving(release.clone()))
}

/// On Linux installing a package takes the administrator's password, which is not this
/// program's to ask for: the package is opened with the installer of the desktop, and the
/// command that does the same in a terminal is shown.
#[cfg(target_os = "linux")]
fn install(release: &Release, package: &Path) -> Result<Stage, Trouble> {
    crate::xdg::open_elsewhere(package);
    Ok(Stage::Handed { release: release.clone(), how: Handed::Package { command: update::apt_command(package) } })
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
fn install(_release: &Release, _file: &Path) -> Result<Stage, Trouble> {
    Err(Trouble::Install)
}

/// Replacing the application on the Mac, with the tools of the system.
#[cfg(target_os = "macos")]
mod mac {
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    use crate::update::Version;

    /// What `CFBundleIdentifier` says in every ZapSpace (`scripts/package-macos.sh`).
    const IDENTIFIER: &str = "br.com.asoft.zapspace";

    pub enum Refused {
        /// What is in the disk image is not the ZapSpace of that version, or is damaged.
        NotOurs,
        /// The application could not be put where the old one is.
        NoRoom,
    }

    /// The application `program` runs from: `X.app/Contents/MacOS/program`. None when it
    /// runs from somewhere else, or from the read-only copy the system makes of an
    /// application opened straight from a download.
    pub fn bundle_of(program: &Path) -> Option<PathBuf> {
        let folder = program.parent()?;
        let contents = folder.parent()?;
        let bundle = contents.parent()?;
        let named = folder.file_name()? == "MacOS"
            && contents.file_name()? == "Contents"
            && bundle.extension().is_some_and(|extension| extension == "app");
        let moved = bundle.components().any(|part| part.as_os_str() == "AppTranslocation");
        (named && !moved).then(|| bundle.to_owned())
    }

    fn runs(command: &mut Command) -> bool {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    /// One text of an application's `Info.plist`.
    fn told(bundle: &Path, key: &str) -> Option<String> {
        let output = Command::new("/usr/bin/plutil")
            .args(["-extract", key, "raw", "-o", "-"])
            .arg(bundle.join("Contents/Info.plist"))
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    /// A disk image attached where nobody sees it, and let go of when this is dropped.
    struct Attached(tempfile::TempDir);

    impl Drop for Attached {
        fn drop(&mut self) {
            runs(Command::new("/usr/bin/hdiutil").args(["detach", "-quiet", "-force"]).arg(self.0.path()));
        }
    }

    /// Puts the ZapSpace of `image` where `bundle` is. The old application is moved aside,
    /// not deleted: this program still runs from it. Gives back where it went.
    pub fn replace(bundle: &Path, image: &Path, version: Version) -> Result<PathBuf, Refused> {
        let point = tempfile::tempdir().map_err(|_| Refused::NotOurs)?;
        let attached = runs(
            Command::new("/usr/bin/hdiutil")
                .args(["attach", "-nobrowse", "-readonly", "-noautoopen", "-mountpoint"])
                .arg(point.path())
                .arg(image),
        );
        if !attached {
            return Err(Refused::NotOurs);
        }
        let attached = Attached(point);
        let fresh = attached.0.path().join("ZapSpace.app");
        // It has to be the application itself, of the version that was offered, and whole:
        // the signature (ad hoc, so it names nobody) still seals every file of the bundle.
        let ours = fresh.symlink_metadata().is_ok_and(|meta| meta.is_dir())
            && told(&fresh, "CFBundleIdentifier").as_deref() == Some(IDENTIFIER)
            && told(&fresh, "CFBundleShortVersionString").and_then(|text| Version::parse(&text)) == Some(version)
            && runs(Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict"]).arg(&fresh));
        if !ours {
            return Err(Refused::NotOurs);
        }
        let parent = bundle.parent().ok_or(Refused::NoRoom)?;
        let staged = parent.join(".ZapSpace-nova.app");
        let old = parent.join(".ZapSpace-antiga.app");
        let _ = std::fs::remove_dir_all(&staged);
        let _ = std::fs::remove_dir_all(&old);
        if !runs(Command::new("/usr/bin/ditto").arg(&fresh).arg(&staged)) {
            let _ = std::fs::remove_dir_all(&staged);
            return Err(Refused::NoRoom);
        }
        drop(attached);
        if std::fs::rename(bundle, &old).is_err() {
            let _ = std::fs::remove_dir_all(&staged);
            return Err(Refused::NoRoom);
        }
        if std::fs::rename(&staged, bundle).is_err() {
            // Back to how it was.
            let _ = std::fs::rename(&old, bundle);
            let _ = std::fs::remove_dir_all(&staged);
            return Err(Refused::NoRoom);
        }
        Ok(old)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_application_is_found_around_the_program() {
            assert_eq!(
                bundle_of(Path::new("/Applications/ZapSpace.app/Contents/MacOS/ZapSpace")),
                Some(PathBuf::from("/Applications/ZapSpace.app"))
            );
            assert_eq!(bundle_of(Path::new("/Users/ana/zapspace/target/release/zapspace-ui")), None);
            assert_eq!(bundle_of(Path::new("/Applications/ZapSpace.app/Contents/Helpers/x")), None);
            assert_eq!(
                bundle_of(Path::new(
                    "/private/var/folders/x/T/AppTranslocation/1234/d/ZapSpace.app/Contents/MacOS/ZapSpace"
                )),
                None
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn updater(source: Source, dismissed: Option<PathBuf>) -> Updater {
        let folder = std::env::temp_dir().join("zapspace-update-test-never-made");
        Updater::start(Setup { source, running: Version::running(), dismissed, folder })
    }

    fn newer() -> Version {
        Version::parse("99.0.0").expect("a version")
    }

    #[test]
    fn the_demonstration_asks_nobody() {
        let updater = updater(Source::Off, None);
        assert_eq!(updater.stage(), Stage::Quiet);
        updater.look_now();
        assert_eq!(updater.stage(), Stage::Demo);
        updater.accept();
        assert_eq!(updater.stage(), Stage::Demo);
        updater.close();
        assert_eq!(updater.stage(), Stage::Quiet);
    }

    #[test]
    fn not_now_keeps_the_version_and_takes_the_band_away() {
        let folder = tempfile::tempdir().expect("a folder");
        let file = folder.path().join("atualizacao-dispensada");
        let updater = updater(Source::Pretend(newer()), Some(file.clone()));
        assert!(matches!(updater.stage(), Stage::Available(release) if release.version == newer()));
        // Nothing was downloaded, and nothing is until the user says so.
        updater.dismiss();
        assert_eq!(updater.stage(), Stage::Quiet);
        assert_eq!(update::dismissed_in(&file), Some(newer()));
        // Asked for, it is shown again.
        updater.look_now();
        assert!(matches!(updater.stage(), Stage::Available(_)));
    }

    #[test]
    fn a_download_given_up_goes_back_to_the_question() {
        let updater = updater(Source::Pretend(newer()), None);
        updater.accept();
        assert!(matches!(updater.stage(), Stage::Downloading { .. }));
        // While it downloads, the band cannot be closed nor replaced by another look.
        updater.close();
        updater.look_now();
        assert!(matches!(updater.stage(), Stage::Downloading { .. }));
        updater.cancel();
        let waited = Instant::now();
        while !matches!(updater.stage(), Stage::Available(_)) {
            assert!(waited.elapsed() < Duration::from_secs(5), "the download was not given up");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
