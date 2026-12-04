//! Prepares one file the way the window will, and says what came out, so the
//! result can be looked at by hand.
//!
//!     cargo run --offline -p zapspace-media --example prepare -- <file> [--document] [--out <folder>]
//!
//! The prepared file and its preview (`preview.jpg`) are left in the folder
//! (a new temporary one unless `--out` says otherwise).

use std::path::PathBuf;
use std::process::ExitCode;

use zapspace_media::{Cancel, Intent, prepare};

fn main() -> ExitCode {
    let mut source = None;
    let mut intent = Intent::Auto;
    let mut out = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--document" => intent = Intent::Document,
            "--out" => out = args.next().map(PathBuf::from),
            _ => source = Some(PathBuf::from(arg)),
        }
    }
    let Some(source) = source else {
        eprintln!("usage: prepare <file> [--document] [--out <folder>]");
        return ExitCode::from(2);
    };
    let out = out.unwrap_or_else(|| std::env::temp_dir().join(format!("zapspace-prepare-{}", std::process::id())));
    if let Err(failure) = std::fs::create_dir_all(&out) {
        eprintln!("cannot use the folder: {failure}");
        return ExitCode::FAILURE;
    }

    let started = std::time::Instant::now();
    match prepare(&source, &out, intent, &Cancel::new()) {
        Ok(media) => {
            println!("kind:      {:?}", media.kind);
            println!("mime:      {}", media.info.mime);
            println!("size:      {} bytes", media.info.size);
            println!("pixels:    {} x {}", media.info.width, media.info.height);
            println!("duration:  {} ms", media.info.duration_ms);
            println!("file name: {:?}", media.info.file_name);
            println!("file:      {}", media.path.display());
            match &media.info.thumbnail {
                Some(thumb) => {
                    let preview = out.join("preview.jpg");
                    let _ = std::fs::write(&preview, thumb);
                    println!("preview:   {} bytes, {}", thumb.len(), preview.display());
                }
                None => println!("preview:   none"),
            }
            println!("took:      {:.2?}", started.elapsed());
            ExitCode::SUCCESS
        }
        Err(failure) => {
            eprintln!("failed after {:.2?}: {failure}", started.elapsed());
            ExitCode::FAILURE
        }
    }
}
