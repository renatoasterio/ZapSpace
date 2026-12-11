//! What the probes say and ask on the terminal.
//!
//! Nothing here prints what was typed. Secrets are read with the echo off.

use std::io::{self, BufRead as _, Write as _};
use std::process::{Command, Stdio};

use qrcode::QrCode;
use qrcode::render::unicode::Dense1x2;
use zeroize::Zeroizing;

/// Turns the terminal echo back on when dropped, whatever happened in between.
struct Silence;

impl Silence {
    fn start() -> Option<Self> {
        let status = Command::new("stty").arg("-echo").stdin(Stdio::inherit()).status().ok()?;
        status.success().then_some(Self)
    }
}

impl Drop for Silence {
    fn drop(&mut self) {
        let _ = Command::new("stty").arg("echo").stdin(Stdio::inherit()).status();
    }
}

fn read_line(label: &str) -> io::Result<Zeroizing<String>> {
    print!("{label}: ");
    io::stdout().flush()?;
    let mut line = Zeroizing::new(String::new());
    if io::stdin().lock().read_line(&mut line)? == 0 {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "a entrada terminou"));
    }
    Ok(Zeroizing::new(line.trim().to_owned()))
}

/// Something the person types in view (a phone number, a number of items).
pub fn ask(label: &str) -> io::Result<Zeroizing<String>> {
    read_line(label)
}

/// Something that must not stay on the screen nor in the scrollback.
pub fn ask_hidden(label: &str) -> io::Result<Zeroizing<String>> {
    let silence = Silence::start();
    if silence.is_none() {
        println!("(não foi possível esconder a digitação neste terminal)");
    }
    let answer = read_line(label);
    drop(silence);
    println!();
    answer
}

/// The QR code as text, two rows of modules per line.
pub fn qr_text(data: &str, dark_background: bool) -> Option<String> {
    let code = QrCode::new(data.as_bytes()).ok()?;
    let mut renderer = code.render::<Dense1x2>();
    renderer.quiet_zone(true);
    if dark_background {
        renderer.dark_color(Dense1x2::Light).light_color(Dense1x2::Dark);
    }
    Some(renderer.build())
}

/// Resident memory and CPU time of this process, as `ps` tells them.
pub fn usage() -> Option<(f64, String)> {
    let output = Command::new("ps").args(["-o", "rss=,time=", "-p", &std::process::id().to_string()]).output().ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    let mut fields = text.split_whitespace();
    let kib: f64 = fields.next()?.parse().ok()?;
    Some((kib / 1024.0, fields.next()?.to_owned()))
}

pub fn usage_text() -> String {
    usage().map_or_else(|| "memória ?".to_owned(), |(mib, cpu)| format!("memória {mib:.1} MiB, CPU {cpu}"))
}

/// `base64url` without padding, which is how a login token goes into its link.
pub fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let word = u32::from(chunk[0]) << 16
            | u32::from(chunk.get(1).copied().unwrap_or(0)) << 8
            | u32::from(chunk.get(2).copied().unwrap_or(0));
        for index in 0..=chunk.len() {
            text.push(ALPHABET[(word >> (18 - 6 * index) & 63) as usize] as char);
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_encoded_as_the_link_expects() {
        assert_eq!(base64url(b""), "");
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
        assert_eq!(base64url(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64url(&[0xfb, 0xff, 0xfe]), "-__-");
    }

    #[test]
    fn a_login_link_fits_in_a_code() {
        let link = format!("tg://login?token={}", base64url(&[0xA5; 64]));
        let text = qr_text(&link, true).unwrap();
        assert!(text.lines().count() > 10);
    }
}
