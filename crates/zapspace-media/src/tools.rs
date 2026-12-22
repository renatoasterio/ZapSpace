//! Running the tools macOS ships with (`avconvert`, `afconvert`, `sips`...).
//!
//! They do the work the system is best at (hardware video encoding, HEIC) and
//! cost the app no code, no download and no memory of its own: the process
//! exits when it is done. Each run has a time limit and can be cancelled.

use std::ffi::OsStr;
use std::io::{self, Read};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::MediaError;

/// How often a running tool is looked at.
const POLL: Duration = Duration::from_millis(20);

/// The most of a tool's error output that is kept.
const DETAIL_BYTES: u64 = 4096;

/// The most of a tool's regular output that is kept.
const OUTPUT_BYTES: u64 = 64 * 1024;

/// Lets the window stop work that is under way (the user closed the preview).
/// Clones share one flag.
#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks everything holding a clone of this to stop as soon as it can.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Runs `tool` and waits for it, for at most `limit`.
pub(crate) fn run(tool: &'static str, args: &[&OsStr], limit: Duration, cancel: &Cancel) -> Result<(), MediaError> {
    capture(tool, args, limit, cancel).map(drop)
}

/// Like [`run`], and returns what the tool printed (the first 64 KiB of it).
pub(crate) fn capture(
    tool: &'static str,
    args: &[&OsStr],
    limit: Duration,
    cancel: &Cancel,
) -> Result<String, MediaError> {
    capture_at(tool.as_ref(), tool, args, limit, cancel, Pace::Usual)
}

/// Like [`run`], of a helper of ZapSpace's own: the file at `program`, spoken of as `tool`.
#[cfg(target_os = "macos")]
pub(crate) fn run_at(
    program: &std::path::Path,
    tool: &'static str,
    args: &[&OsStr],
    limit: Duration,
    cancel: &Cancel,
) -> Result<(), MediaError> {
    capture_at(program.as_os_str(), tool, args, limit, cancel, Pace::Usual).map(drop)
}

/// Like [`capture`], of a helper of ZapSpace's own: the file at `program`, spoken of as `tool`.
/// It works behind the window (see [`Pace::Behind`]).
pub(crate) fn capture_from(
    program: &std::path::Path,
    tool: &'static str,
    args: &[&OsStr],
    limit: Duration,
    cancel: &Cancel,
) -> Result<String, MediaError> {
    capture_at(program.as_os_str(), tool, args, limit, cancel, Pace::Behind)
}

/// How a tool shares the processor with the rest.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code, reason = "the other systems share the processor well by themselves"))]
enum Pace {
    Usual,
    /// Gives way to the window and to every other program: minutes of heavy work (a sound
    /// being written down) that nobody waits for with the hand on the mouse. Windows hands
    /// the processor out by priority, and at the usual one this work competes with the
    /// window for it.
    Behind,
}

fn capture_at(
    program: &OsStr,
    tool: &'static str,
    args: &[&OsStr],
    limit: Duration,
    cancel: &Cancel,
    #[cfg_attr(not(windows), allow(unused_variables, reason = "see `Pace`"))] pace: Pace,
) -> Result<String, MediaError> {
    if cancel.is_cancelled() {
        return Err(MediaError::Cancelled);
    }
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        /// `CREATE_NO_WINDOW`: the tools are console programs, and the window has no console.
        const NO_WINDOW: u32 = 0x0800_0000;
        /// `BELOW_NORMAL_PRIORITY_CLASS`.
        const BEHIND: u32 = 0x0000_4000;
        command.creation_flags(if pace == Pace::Behind { NO_WINDOW | BEHIND } else { NO_WINDOW });
    }
    let mut child =
        command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(
            |failure| match failure.kind() {
                io::ErrorKind::NotFound => MediaError::ToolMissing(tool),
                _ => MediaError::Io(failure),
            },
        )?;
    // Read both outputs on the side: a tool that writes more than a pipe holds
    // would block forever if nobody listened.
    let stdout = listen(child.stdout.take(), OUTPUT_BYTES);
    let stderr = listen(child.stderr.take(), DETAIL_BYTES);

    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let (output, detail) = (stdout.join().unwrap_or_default(), stderr.join().unwrap_or_default());
                return if status.success() {
                    Ok(output)
                } else {
                    Err(MediaError::Tool { tool, detail: scrub(&detail) })
                };
            }
            Ok(None) => {}
            Err(failure) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(MediaError::Io(failure));
            }
        }
        let stop = if cancel.is_cancelled() {
            Some(MediaError::Cancelled)
        } else if started.elapsed() > limit {
            Some(MediaError::TimedOut(tool))
        } else {
            None
        };
        if let Some(reason) = stop {
            let _ = child.kill();
            let _ = child.wait();
            let _ = (stdout.join(), stderr.join());
            return Err(reason);
        }
        thread::sleep(POLL);
    }
}

/// Keeps the first `keep` bytes of what a pipe carries, and throws the rest away.
fn listen<R: Read + Send + 'static>(pipe: Option<R>, keep: u64) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut kept = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.by_ref().take(keep).read_to_end(&mut kept);
            let _ = io::copy(&mut pipe, &mut io::sink());
        }
        String::from_utf8_lossy(&kept).into_owned()
    })
}

/// One line of a tool's complaint, without the paths in it (they would put the
/// user's file names in the logs).
fn scrub(text: &str) -> String {
    let line = text.lines().find(|line| !line.trim().is_empty()).unwrap_or("no details");
    let cleaned: Vec<&str> =
        line.split_whitespace().map(|word| if word.contains('/') { "<path>" } else { word }).collect();
    let mut out = cleaned.join(" ");
    out.truncate(out.char_indices().nth(200).map_or(out.len(), |(at, _)| at));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args<'a>(list: &'a [&'a str]) -> Vec<&'a OsStr> {
        list.iter().map(OsStr::new).collect()
    }

    #[test]
    fn a_tool_that_succeeds_is_ok_and_one_that_fails_says_why_without_paths() {
        let cancel = Cancel::new();
        run("true", &[], Duration::from_secs(5), &cancel).unwrap();

        let failure = run("ls", &args(&["/does/not/exist/anywhere"]), Duration::from_secs(5), &cancel).unwrap_err();
        let MediaError::Tool { tool, detail } = failure else { panic!("expected a tool failure, got {failure:?}") };
        assert_eq!(tool, "ls");
        assert!(!detail.contains("anywhere"), "paths are scrubbed: {detail}");
        assert!(detail.contains("<path>"), "{detail}");
    }

    #[test]
    fn what_a_tool_prints_can_be_read_back() {
        let said = capture("echo", &args(&["olá", "mundo"]), Duration::from_secs(5), &Cancel::new()).unwrap();
        assert_eq!(said.trim(), "olá mundo");
        // Only the start of a flood is kept, and the tool is not left blocked.
        let flood = capture(
            "sh",
            &args(&["-c", "head -c 3000000 /dev/zero | tr '\\0' 'y'"]),
            Duration::from_secs(20),
            &Cancel::new(),
        )
        .unwrap();
        assert_eq!(flood.len(), OUTPUT_BYTES as usize);
    }

    #[test]
    fn a_missing_tool_is_reported_as_such() {
        let failure = run("zapspace-no-such-tool", &[], Duration::from_secs(5), &Cancel::new()).unwrap_err();
        assert!(matches!(failure, MediaError::ToolMissing("zapspace-no-such-tool")));
    }

    #[test]
    fn a_slow_tool_is_stopped_at_the_limit() {
        let started = Instant::now();
        let failure = run("sleep", &args(&["30"]), Duration::from_millis(200), &Cancel::new()).unwrap_err();
        assert!(matches!(failure, MediaError::TimedOut("sleep")));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn cancelling_stops_a_running_tool_and_refuses_a_new_one() {
        let cancel = Cancel::new();
        let handle = cancel.clone();
        let stopper = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            handle.cancel();
        });
        let started = Instant::now();
        let failure = run("sleep", &args(&["30"]), Duration::from_secs(60), &cancel).unwrap_err();
        stopper.join().unwrap();
        assert!(matches!(failure, MediaError::Cancelled));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(matches!(run("true", &[], Duration::from_secs(5), &cancel), Err(MediaError::Cancelled)));
    }

    #[test]
    fn a_tool_that_writes_a_lot_of_errors_does_not_block() {
        // Far more than a pipe holds, so a tool nobody listens to would hang.
        let script = "head -c 2000000 /dev/zero | tr '\\0' 'x' >&2; exit 3";
        let failure = run("sh", &args(&["-c", script]), Duration::from_secs(20), &Cancel::new()).unwrap_err();
        assert!(matches!(failure, MediaError::Tool { tool: "sh", .. }));
    }
}
