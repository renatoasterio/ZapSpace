//! Makes a voice note of an audio file, to listen to what would be sent:
//! `cargo run -p zapspace-media --example voice -- gravacao.wav pasta-de-saida`
use std::path::PathBuf;

fn main() {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let (Some(source), Some(folder)) = (args.next(), args.next()) else {
        eprintln!("usage: voice AUDIO FOLDER");
        std::process::exit(2);
    };
    match zapspace_media::voice::prepare(&source, &folder, &zapspace_media::Cancel::new()) {
        Ok(media) => {
            println!("{}", media.path.display());
            println!("{} bytes, {} ms, levels {:?}", media.info.size, media.info.duration_ms, media.info.waveform);
        }
        Err(failure) => {
            eprintln!("{failure}");
            std::process::exit(1);
        }
    }
}
