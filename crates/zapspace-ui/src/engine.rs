//! The engine the window runs on: a Tokio runtime, the workspace, and the pump
//! that carries engine events to the window's thread.
//!
//! Two kinds of workspace can be started. The real one opens the user's data
//! folder with the WhatsApp backend and the Keychain; the demo one runs the
//! in-memory WhatsApp in a throwaway folder, with pretend accounts and chats,
//! so the window can be tried (and measured) with no account and no network.

use std::error::Error;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use tokio::runtime::{Handle, Runtime};
use tokio::sync::broadcast::error::RecvError;
use tokio::time::{sleep, timeout};
use zapspace_core::{AccountHandle, StaticKeys, Workspace, WorkspaceConfig};
use zapspace_media::image::{DynamicImage, Rgb as Pixel, RgbImage};
use zapspace_model::{
    AccountId, Change, ChatMeta, DeliveryStatus, Jid, LinkState, MediaInfo, MediaPart, Message, MessageChange,
    MessageKind, Rgb, Timestamp,
};
use zapspace_wa::mock::{MockBackend, MockServer, fake_history, fake_incoming, spawn_chatter};

use crate::state::Msg;

/// Called from any thread to make the window draw a frame.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

pub enum Mode {
    /// The user's real data, through the real WhatsApp backend.
    Real { data: Option<PathBuf> },
    /// Pretend accounts. `chatter` is how often a pretend contact writes; `None` keeps the demo still.
    Demo { chatter: Option<Duration>, scene: Scene, history: usize },
}

/// What the demo starts with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scene {
    /// Three linked accounts, each with its chats.
    #[default]
    Linked,
    /// The three, plus a fourth that still waits for its QR code to be read.
    Pairing,
    /// No account at all, as on the very first run.
    Empty,
}

/// Colours handed to new accounts in turn.
pub const ACCOUNT_COLORS: [Rgb; 6] = [
    Rgb(0x25, 0xd3, 0x66),
    Rgb(0x34, 0xb7, 0xf1),
    Rgb(0xa2, 0x59, 0xff),
    Rgb(0xff, 0x9f, 0x1c),
    Rgb(0xff, 0x5c, 0x5c),
    Rgb(0x1f, 0xbf, 0xb4),
];

/// Owns the runtime. Keep it alive for as long as the window runs, and call
/// [`Engine::shutdown`] when it closes.
pub struct Engine {
    runtime: Runtime,
    workspace: Workspace,
    /// Keeps the demo's throwaway folder until the engine is gone.
    _temp: Option<tempfile::TempDir>,
    notices: Sender<Msg>,
    wake: Wake,
}

/// What the window needs to ask the engine for things without owning it.
#[derive(Clone)]
pub struct Control {
    handle: Handle,
    workspace: Workspace,
    notices: Sender<Msg>,
    wake: Wake,
}

impl Engine {
    /// Opens the workspace, runs the demo's script if asked, and starts carrying
    /// events to the returned receiver. Blocks until the workspace is ready.
    pub fn start(mode: Mode, wake: Wake) -> Result<(Self, Workspace, Receiver<Msg>), Box<dyn Error>> {
        // One small runtime for everything, as the command line does: two
        // worker threads are plenty for a few accounts and the pool for
        // blocking work (disk) is capped.
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(8)
            .thread_name("zapspace-engine")
            .enable_all()
            .build()?;

        let (workspace, temp) = match mode {
            Mode::Real { data } => (runtime.block_on(open_real(data))?, None),
            Mode::Demo { chatter, scene, history } => {
                let dir = tempfile::tempdir()?;
                let workspace = runtime.block_on(open_demo(dir.path().to_owned(), chatter, scene, history))?;
                (workspace, Some(dir))
            }
        };

        let (notices, inbox) = mpsc::channel();
        runtime.spawn(pump(workspace.clone(), notices.clone(), wake.clone()));
        let engine = Self { runtime, workspace: workspace.clone(), _temp: temp, notices, wake };
        Ok((engine, workspace, inbox))
    }

    pub fn control(&self) -> Control {
        Control {
            handle: self.runtime.handle().clone(),
            workspace: self.workspace.clone(),
            notices: self.notices.clone(),
            wake: self.wake.clone(),
        }
    }

    /// Disconnects every account cleanly and flushes the archives.
    pub fn shutdown(self) {
        self.runtime.block_on(self.workspace.shutdown());
        self.runtime.shutdown_timeout(Duration::from_secs(2));
    }
}

impl Control {
    /// Hands a message to the window from any thread, and wakes it.
    pub fn post(&self, msg: Msg) {
        if self.notices.send(msg).is_ok() {
            (self.wake)();
        }
    }

    /// Removes an account and deletes its files. With `unlink` the device is also taken off the
    /// phone's linked devices, which needs the account to be online. The window hears of it as an event.
    pub fn remove_account(&self, id: AccountId, unlink: bool) {
        let workspace = self.workspace.clone();
        let notices = self.notices.clone();
        let wake = self.wake.clone();
        self.handle.spawn(async move {
            if let Err(error) = workspace.remove_account(id, unlink).await {
                let _ = notices.send(Msg::Notice(format!("Não foi possível remover a conta: {error}")));
                wake();
            }
        });
    }

    /// Adds an account and starts connecting it; its QR code arrives as events.
    pub fn add_account(&self, label: String, color: Rgb, phone: Option<String>) {
        let workspace = self.workspace.clone();
        let notices = self.notices.clone();
        let wake = self.wake.clone();
        self.handle.spawn(async move {
            if let Err(error) = workspace.add_account(&label, color, phone).await {
                let _ = notices.send(Msg::Notice(format!("Não foi possível adicionar a conta: {error}")));
                wake();
            }
        });
    }
}

/// Carries engine events to the window, and wakes it for each one.
async fn pump(workspace: Workspace, to_window: Sender<Msg>, wake: Wake) {
    let mut events = workspace.subscribe();
    loop {
        let msg = match events.recv().await {
            Ok(event) => Msg::Event(event),
            Err(RecvError::Lagged(_)) => Msg::Resync,
            Err(RecvError::Closed) => return,
        };
        if to_window.send(msg).is_err() {
            return;
        }
        wake();
    }
}

#[cfg(any(target_os = "macos", windows, target_os = "linux"))]
async fn open_real(data: Option<PathBuf>) -> Result<Workspace, Box<dyn Error>> {
    use zapspace_core::{SystemKeys, default_data_dir};
    use zapspace_wa::whatsapp::WhatsAppBackend;

    let root = data.unwrap_or_else(default_data_dir);
    let workspace =
        Workspace::open(WorkspaceConfig::new(root), Arc::new(WhatsAppBackend::new()), &SystemKeys::for_app()).await?;
    Ok(workspace)
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
async fn open_real(_data: Option<PathBuf>) -> Result<Workspace, Box<dyn Error>> {
    Err("o armazenamento de chaves do sistema só existe para macOS, Windows e Linux por enquanto".into())
}

// ---------------------------------------------------------------------------
// The demo
// ---------------------------------------------------------------------------

/// One pretend account: who it is, and who writes to it.
struct DemoAccount {
    label: &'static str,
    phone: &'static str,
    color: Rgb,
    /// Name, number, and how many days the history spans.
    people: &'static [(&'static str, &'static str, u64)],
    /// A group: name, id, and the members' indices into `people`.
    group: (&'static str, &'static str, &'static [usize]),
}

static DEMO: [DemoAccount; 3] = [
    DemoAccount {
        label: "Empresa",
        phone: "5511940000001",
        color: ACCOUNT_COLORS[0],
        people: &[
            ("Mariana Duarte", "5511981110001", 3),
            ("Rafael Nogueira", "5511981110002", 6),
            ("Letícia Prado", "5511981110003", 12),
            ("Fornecedor Alfa", "5511981110004", 40),
            ("Financeiro", "5511981110005", 150),
        ],
        group: ("Time Comercial", "120363020000000001@g.us", &[0, 1, 2]),
    },
    DemoAccount {
        label: "Cliente",
        phone: "5511940000002",
        color: ACCOUNT_COLORS[1],
        people: &[
            ("Paulo Menezes", "5511982220001", 2),
            ("Camila Barros", "5511982220002", 5),
            ("Suporte de TI", "5511982220003", 20),
            ("Diretoria", "5511982220004", 90),
        ],
        group: ("Equipe do Projeto", "120363020000000002@g.us", &[0, 1, 2]),
    },
    DemoAccount {
        label: "Pessoal",
        phone: "5511940000003",
        color: ACCOUNT_COLORS[2],
        people: &[
            ("Mãe", "5511983330001", 4),
            ("Bruno Lima", "5511983330002", 9),
            ("Carla Dias", "5511983330003", 25),
            ("Diego Alves", "5511983330004", 60),
            ("Academia", "5511983330005", 200),
        ],
        group: ("Família", "120363020000000003@g.us", &[0, 1, 2]),
    },
];

/// Messages per pretend chat unless `--history` says otherwise.
pub const DEFAULT_HISTORY: usize = 80;

/// A small picture to stand for somebody's photo: a head and shoulders over a colour.
fn pretend_face(seed: u32) -> Option<Vec<u8>> {
    use zapspace_media::image::{ImageFormat, Rgb as Pixel, RgbImage};
    const SIDE: u32 = 96;
    const GROUNDS: [[u8; 3]; 6] = [
        [0x4f, 0x7c, 0xac],
        [0xc0, 0x6c, 0x54],
        [0x5f, 0x9e, 0x7a],
        [0x8e, 0x6a, 0xb5],
        [0xc9, 0x9a, 0x3c],
        [0x3f, 0x8f, 0x9b],
    ];
    let ground = GROUNDS[seed as usize % GROUNDS.len()];
    let figure = [0xf2, 0xea, 0xdc];
    let inside = |x: f32, y: f32, cx: f32, cy: f32, rx: f32, ry: f32| {
        let (dx, dy) = ((x - cx) / rx, (y - cy) / ry);
        dx * dx + dy * dy <= 1.0
    };
    let picture = RgbImage::from_fn(SIDE, SIDE, |x, y| {
        let (x, y) = (x as f32, y as f32);
        let head = inside(x, y, 48.0, 38.0, 17.0, 19.0);
        let shoulders = inside(x, y, 48.0, 100.0, 36.0, 38.0);
        if head || shoulders {
            Pixel(figure)
        } else {
            // A little darker towards the bottom, so that it does not read as a flat icon.
            let shade = 1.0 - 0.25 * (y / SIDE as f32);
            Pixel(ground.map(|channel| (f32::from(channel) * shade) as u8))
        }
    });
    let mut bytes = Vec::new();
    picture.write_to(&mut std::io::Cursor::new(&mut bytes), ImageFormat::Jpeg).ok()?;
    Some(bytes)
}

fn person_jid(number: &str) -> Jid {
    Jid::new(format!("{number}@s.whatsapp.net"))
}

/// A long message with paragraphs and a very long link, to see how a bubble wraps.
const LONG_MESSAGE: &str = "Pessoal, segue o resumo da reunião de hoje:\n\n\
1. Fechamos o prazo da entrega para a próxima sexta.\n\
2. O contrato novo está em revisão com o jurídico.\n\
3. Precisamos confirmar o orçamento até quarta-feira, senão perdemos o desconto do fornecedor.\n\n\
Qualquer dúvida é só chamar. A pasta com tudo: \
https://exemplo.com.br/pasta-compartilhada/projeto-alfa/2026/dezembro/relatorio-final-versao-3-revisado.pdf";

/// The colours of a made-up photograph: the top of the sky, the sky at the horizon, the ground.
const SCENES: [[[f32; 3]; 3]; 4] = [
    [[0.20, 0.42, 0.78], [0.99, 0.80, 0.55], [0.18, 0.33, 0.24]],
    [[0.08, 0.10, 0.28], [0.90, 0.42, 0.40], [0.10, 0.11, 0.19]],
    [[0.40, 0.68, 0.94], [0.88, 0.95, 0.99], [0.84, 0.76, 0.58]],
    [[0.52, 0.58, 0.63], [0.86, 0.87, 0.86], [0.36, 0.38, 0.41]],
];

/// The small preview of a made-up photograph of `width` by `height` pixels: a sky, a sun and some
/// hills, so that a picture in the demo has something to show. `scene` picks the colours.
fn pretend_preview(width: u32, height: u32, scene: usize) -> Option<Vec<u8>> {
    // No bigger than the preview is going to be.
    let scale = 256.0 / width.max(height).max(1) as f32;
    let (wide, tall) = ((width as f32 * scale).max(1.0), (height as f32 * scale).max(1.0));
    zapspace_media::picture_thumbnail(&DynamicImage::ImageRgb8(pretend_scene(wide as u32, tall as u32, scene))).ok()
}

/// The made-up photograph itself, `wide` by `tall` pixels.
fn pretend_scene(wide: u32, tall: u32, scene: usize) -> RgbImage {
    let (wide, tall) = (wide as f32, tall as f32);
    let [top, horizon, ground] = SCENES[scene % SCENES.len()];
    let blend = |from: [f32; 3], to: [f32; 3], amount: f32| {
        let amount = amount.clamp(0.0, 1.0);
        [0, 1, 2].map(|channel| from[channel] + (to[channel] - from[channel]) * amount)
    };
    let sun = (wide * 0.68, tall * 0.44, wide.max(tall) * 0.06);
    RgbImage::from_fn(wide as u32, tall as u32, |x, y| {
        let (x, y) = (x as f32, y as f32);
        // Two rows of hills, the far one lighter.
        let far = tall * (0.60 + 0.035 * (x / wide * 7.0).sin());
        let near = tall * (0.72 + 0.050 * (x / wide * 4.0 + 1.3).sin());
        let color = if y >= near {
            blend(ground, [0.0, 0.0, 0.0], (y - near) / tall * 0.9)
        } else if y >= far {
            blend(ground, horizon, 0.45)
        } else {
            let sky = blend(top, horizon, (y / far).powf(1.7));
            let away = ((x - sun.0).powi(2) + (y - sun.1).powi(2)).sqrt() / sun.2;
            let glow = if away < 1.0 { 1.0 } else { (1.0 - (away - 1.0) / 4.0).max(0.0).powi(2) * 0.55 };
            blend(sky, [1.0, 0.97, 0.86], glow)
        };
        Pixel(color.map(|channel| (channel.clamp(0.0, 1.0) * 255.0) as u8))
    })
}

/// A few notes, one after the other, each fading out: the sound of the demo's audios.
fn pretend_melody(seconds: u32) -> Vec<i16> {
    const RATE: u32 = 16_000;
    const NOTES: [f32; 8] = [261.6, 329.6, 392.0, 523.3, 392.0, 329.6, 293.7, 392.0];
    let note_len = RATE * 2 / 5;
    (0..RATE * seconds)
        .map(|index| {
            let pitch = NOTES[(index / note_len) as usize % NOTES.len()];
            let into = (index % note_len) as f32 / note_len as f32;
            let loud = (into * 40.0).min(1.0) * (1.0 - into).powf(1.5);
            let wave = (index as f32 * pitch * std::f32::consts::TAU / RATE as f32).sin();
            (wave * loud * 9_000.0) as i16
        })
        .collect()
}

/// A one-page document that says `title`, written by hand.
fn pretend_pdf(title: &str) -> Vec<u8> {
    let text = format!("BT /F1 28 Tf 72 720 Td ({title}) Tj ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_owned(),
        format!("<< /Length {} >>\nstream\n{text}\nendstream", text.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let table = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{table}\n%%EOF\n", objects.len() + 1).as_bytes(),
    );
    out
}

/// What the server gives back when a demo message with [`pretend_raw`] is opened.
fn pretend_raw(place: usize) -> Vec<u8> {
    format!("demo:{place}").into_bytes()
}

/// The files behind the demo's attachments, by their place in the conversation (see
/// `pretend_attachment`): the photos at full size, the voice note and the audio as real sound,
/// the document as a real page. The video and the spreadsheet have none, as with a message so
/// old that WhatsApp no longer keeps its file.
fn pretend_files() -> Vec<(usize, Vec<u8>)> {
    use zapspace_media::image::codecs::jpeg::JpegEncoder;
    use zapspace_media::voice;

    let mut files = Vec::new();
    for (place, width, height, scene) in [(8, 1600, 1067, 0), (11, 1080, 1350, 2)] {
        let mut jpeg = Vec::new();
        if JpegEncoder::new_with_quality(&mut jpeg, 88).encode_image(&pretend_scene(width, height, scene)).is_ok() {
            files.push((place, jpeg));
        }
    }
    files.push((9, pretend_pdf("Proposta comercial - dezembro")));

    // The sounds are made by the system's converter, in a folder that goes away with them.
    let Ok(scratch) = tempfile::tempdir() else {
        return files;
    };
    if let Ok(note) =
        voice::prepare_recording(16_000, &pretend_melody(17), scratch.path(), &zapspace_media::Cancel::new())
        && let Ok(bytes) = std::fs::read(&note.path)
    {
        files.push((10, bytes));
    }
    let (wav, m4a) = (scratch.path().join("audio.wav"), scratch.path().join("audio.m4a"));
    if std::fs::write(&wav, voice::wav::write(16_000, &pretend_melody(30))).is_ok()
        && std::process::Command::new("afconvert")
            .args(["-f", "m4af", "-d", "aac"])
            .arg(&wav)
            .arg(&m4a)
            .status()
            .is_ok_and(|status| status.success())
        && let Ok(bytes) = std::fs::read(&m4a)
    {
        files.push((13, bytes));
    }
    files
}

/// What a made-up photo or video says about itself.
fn pretend_picture(mime: &str, width: u32, height: u32, scene: usize) -> MediaInfo {
    MediaInfo {
        mime: mime.to_owned(),
        size: u64::from(width) * u64::from(height) / 5,
        width,
        height,
        thumbnail: pretend_preview(width, height, scene),
        ..MediaInfo::default()
    }
}

/// A few stickers for the demo's library: faces of different colours, one of which makes a sound.
fn pretend_stickers(workspace: &Workspace) {
    use zapspace_media::image::{DynamicImage, Rgba, RgbaImage};
    use zapspace_media::sticker;

    let Ok(vault) = workspace.stickers() else {
        return;
    };
    const FACES: [([u8; 3], f32); 7] = [
        ([0xff, 0xc9, 0x3c], 1.0),
        ([0x4c, 0xc9, 0xf0], 0.6),
        ([0xff, 0x6b, 0x6b], -0.8),
        ([0x8a, 0xe2, 0x6f], 1.4),
        ([0xc7, 0x7d, 0xff], 0.2),
        ([0xff, 0x9f, 0x43], -0.3),
        ([0x5e, 0xe6, 0xc4], 0.9),
    ];
    let face = |color: [u8; 3], mood: f32| {
        RgbaImage::from_fn(512, 512, |x, y| {
            let (dx, dy) = (x as f32 - 256.0, y as f32 - 256.0);
            let from_centre = dx.hypot(dy);
            if from_centre > 236.0 {
                return Rgba([0, 0, 0, 0]);
            }
            let eye = |cx: f32| (dx - cx).hypot(dy + 60.0) < 30.0;
            // The mouth: a curve that turns up or down with the mood.
            let curve = 70.0 + mood * 70.0 * (1.0 - (dx / 130.0).powi(2));
            let mouth = dx.abs() < 130.0 && (dy - curve).abs() < 13.0;
            if from_centre > 218.0 || eye(-80.0) || eye(80.0) || mouth {
                Rgba([0x1d, 0x22, 0x2b, 255])
            } else {
                Rgba([color[0], color[1], color[2], 255])
            }
        })
    };
    for (index, (color, mood)) in FACES.into_iter().enumerate() {
        // The first one moves: its mood comes and goes.
        let moving = (index == 0)
            .then(|| {
                let frames: Vec<RgbaImage> =
                    (0..8).map(|step| face(color, (step as f32 * std::f32::consts::TAU / 8.0).sin() * 1.3)).collect();
                sticker::animate(&frames, 90).and_then(|file| sticker::import(&file).ok())
            })
            .flatten();
        let animated = moving.is_some();
        let made = match moving {
            Some(made) => made,
            None => match sticker::make(&DynamicImage::ImageRgba8(face(color, mood))) {
                Ok(made) => made,
                Err(_) => continue,
            },
        };
        let loud = index == 2;
        let data = zapspace_store::StickerData {
            webp: made.webp,
            preview: made.preview,
            width: made.width,
            height: made.height,
            animated,
            sound: loud.then(|| vec![0; 2048]),
            sound_ms: if loud { 2300 } else { 0 },
        };
        // The first is the most recent: the order of the list is the order here, backwards.
        let _ = vault.add(&data, Timestamp::from_millis(Timestamp::now().as_millis() - index as i64));
    }
}

/// The loudness of a made-up voice note: words, with pauses between them.
fn pretend_waveform() -> Vec<u8> {
    (0..64)
        .map(|index| {
            let at = index as f32;
            let word = ((at * 0.42).sin() * 0.5 + 0.5).powf(0.7);
            let syllable = (at * 1.9 + 0.6).sin() * 0.5 + 0.5;
            (8.0 + 88.0 * word * (0.35 + 0.65 * syllable)) as u8
        })
        .collect()
}

/// The attachments of the demo: every kind the conversation draws, and every state of one being sent.
/// `place` counts from the newest message, which is 1.
fn pretend_attachment(place: usize, message: &mut Message) {
    let mine = |message: &mut Message, status: DeliveryStatus| {
        message.from_me = true;
        message.sender_name = None;
        message.status = status;
    };
    let (kind, caption, media) = match place {
        2 => {
            mine(message, DeliveryStatus::Failed);
            (MessageKind::Image, None, pretend_picture("image/jpeg", 1200, 1600, 1))
        }
        8 => {
            // As a phone sends it: with a preview of a few dozen pixels.
            let mut media = pretend_picture("image/jpeg", 1600, 1067, 0);
            let mut small = Vec::new();
            let coarse = pretend_scene(72, 48, 0);
            if zapspace_media::image::codecs::jpeg::JpegEncoder::new_with_quality(&mut small, 60)
                .encode_image(&coarse)
                .is_ok()
            {
                media.thumbnail = Some(small);
            }
            (MessageKind::Image, Some("Segue a foto do local"), media)
        }
        9 => (
            MessageKind::Document,
            None,
            MediaInfo {
                mime: "application/pdf".to_owned(),
                file_name: Some("Proposta comercial - dezembro.pdf".to_owned()),
                size: 2_516_582,
                ..MediaInfo::default()
            },
        ),
        10 => (
            MessageKind::Voice,
            None,
            MediaInfo {
                mime: "audio/ogg; codecs=opus".to_owned(),
                size: 41_300,
                duration_ms: 17_000,
                waveform: Some(pretend_waveform()),
                ..MediaInfo::default()
            },
        ),
        11 => {
            mine(message, DeliveryStatus::Read);
            (MessageKind::Image, None, pretend_picture("image/jpeg", 1080, 1350, 2))
        }
        12 => (
            MessageKind::Video,
            Some("Olha como ficou a entrada"),
            MediaInfo { duration_ms: 42_000, ..pretend_picture("video/mp4", 1280, 720, 3) },
        ),
        13 => {
            mine(message, DeliveryStatus::Delivered);
            (
                MessageKind::Audio,
                None,
                MediaInfo { mime: "audio/mp4".to_owned(), size: 242_000, duration_ms: 30_000, ..MediaInfo::default() },
            )
        }
        14 => {
            mine(message, DeliveryStatus::Read);
            (
                MessageKind::Document,
                Some("A planilha com os números que combinamos"),
                MediaInfo {
                    mime: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet".to_owned(),
                    file_name: Some("Orçamento 2027 - versão final revisada pelo financeiro.xlsx".to_owned()),
                    size: 48_640,
                    ..MediaInfo::default()
                },
            )
        }
        16 => {
            // Still on its way: it has no file in the outbox, so nothing tries to send it.
            mine(message, DeliveryStatus::Pending);
            (MessageKind::Image, Some("Enviando esta agora"), pretend_picture("image/jpeg", 1600, 900, 2))
        }
        _ => return,
    };
    message.kind = kind;
    message.text = caption.map(str::to_owned);
    message.media = Some(media);
    // What is sent, or was not, has its file here; the rest is asked of the server.
    if !matches!(place, 2 | 14 | 16) {
        message.raw = Some(pretend_raw(place));
    }
}

/// A pretend group conversation: members talk, the account owner answers now and then.
fn group_history(group: &Jid, members: &[(Jid, String)], count: usize, days: u64) -> Vec<Message> {
    let span = Duration::from_secs(days * 86_400);
    (0..count)
        .map(|index| {
            let age = span.mul_f64(1.0 - (index as f64 + 1.0) / (count as f64 + 1.0));
            let (jid, name) = &members[index % members.len()];
            let mut message = fake_incoming(jid, name, age);
            message.chat = group.clone();
            if index % 5 == 4 {
                message.from_me = true;
                message.sender_name = None;
                message.status = DeliveryStatus::Read;
            }
            // A few messages that are not one short line, near the newest end.
            match count - index {
                4 => message.text = Some(LONG_MESSAGE.to_owned()),
                6 => message.text = Some("Fechado! 👍 Valeu pela ajuda 😊🎉".to_owned()),
                // One its author corrected, and one that was taken back.
                3 => message.edited = true,
                5 => {
                    message.kind = MessageKind::Revoked;
                    message.text = None;
                }
                place => pretend_attachment(place, &mut message),
            }
            message
        })
        .collect()
}

async fn open_demo(
    root: PathBuf,
    chatter: Option<Duration>,
    scene: Scene,
    history: usize,
) -> Result<Workspace, Box<dyn Error>> {
    let backend = MockBackend::new();
    let workspace =
        Workspace::open(WorkspaceConfig::new(root), Arc::new(backend.clone()), &StaticKeys::ephemeral()).await?;
    if scene == Scene::Empty {
        return Ok(workspace);
    }
    let library = workspace.clone();
    tokio::task::spawn_blocking(move || pretend_stickers(&library)).await?;
    let mut files = tokio::task::spawn_blocking(pretend_files).await?;
    // A real film for the pretend video, to see it play: `ZAPSPACE_DEMO_FILM=<file.mp4>`.
    let demo_film = std::env::var_os("ZAPSPACE_DEMO_FILM").and_then(|path| std::fs::read(path).ok());
    if let Some(film) = &demo_film {
        files.retain(|(place, _)| *place != 12);
        files.push((12, film.clone()));
    }

    let mut linked: Vec<(AccountHandle, Arc<MockServer>, &DemoAccount)> = Vec::new();
    for account in DEMO.iter() {
        let handle = workspace.add_account(account.label, account.color, None).await?;
        let server = backend.server(handle.id());
        server.set_profile(account.phone, account.label);
        for (place, bytes) in &files {
            server.host_file(&pretend_raw(*place), MediaPart::Main, bytes.clone());
        }
        let group = Jid::new(account.group.1);
        let members: Vec<(Jid, String)> = account
            .group
            .2
            .iter()
            .map(|&index| (person_jid(account.people[index].1), account.people[index].0.to_owned()))
            .collect();
        for (name, number, days) in account.people {
            server.queue_history(fake_history(&person_jid(number), name, history, *days));
        }
        server.queue_history(group_history(&group, &members, history, 3));
        let in_group = members
            .iter()
            .map(|(jid, _)| zapspace_wa::GroupMember {
                phone: Some(jid.user().to_owned()),
                jid: jid.clone(),
                hushed: false,
            })
            .collect();
        server.set_group_members(&group, in_group);
        // Some have a picture and some do not, as in life.
        for (index, (_, number, _)) in account.people.iter().enumerate().filter(|(index, _)| index % 3 != 2) {
            server.set_avatar(&person_jid(number), pretend_face(index as u32 + account.phone.len() as u32));
        }
        server.set_avatar(&group, pretend_face(7));
        linked.push((handle, server, account));
    }

    // The user scans each QR code with the phone.
    for (handle, server, _) in &linked {
        wait_for(handle, |state| matches!(state, LinkState::Pairing(_))).await?;
        server.scan();
    }
    for (handle, _, _) in &linked {
        wait_for(handle, LinkState::is_online).await?;
    }

    // The pretend phones hand over their history.
    for (handle, _, account) in &linked {
        let expected = ((account.people.len() + 1) * history) as u64;
        let filled = async {
            while handle.archive().stats().map_or(0, |stats| stats.messages) < expected {
                sleep(Duration::from_millis(30)).await;
            }
        };
        timeout(Duration::from_secs(30), filled).await.map_err(|_| "o histórico simulado não chegou a tempo")?;
    }

    // What the phone says about its chats: names of groups, a pin, a mute, unread counts.
    for (_, server, account) in &linked {
        let mut metas = Vec::new();
        let mut group = ChatMeta::new(Jid::new(account.group.1));
        group.name = Some(account.group.0.to_owned());
        group.muted_until = Some(Some(Timestamp::MAX));
        metas.push(group);
        let mut pinned = ChatMeta::new(person_jid(account.people[0].1));
        pinned.pinned = Some(true);
        metas.push(pinned);
        for (index, unread) in [(1, 3), (2, 1)] {
            let mut meta = ChatMeta::new(person_jid(account.people[index].1));
            meta.unread = Some(unread);
            metas.push(meta);
        }
        server.update_chats(metas);
    }
    sleep(Duration::from_millis(200)).await;

    // What some of them posted as their status today, and a few messages answered with an emoji.
    for (handle, server, account) in &linked {
        let status = Jid::new(Jid::STATUS);
        let mut posts = Vec::new();
        for (index, (name, number, _)) in account.people.iter().take(3).enumerate() {
            let who = person_jid(number);
            let hours = index as u64 + 1;
            let mut words = fake_incoming(&who, name, Duration::from_secs(3600 * hours));
            words.chat = status.clone();
            words.text = Some("Bom dia! ☀️ Semana cheia por aqui, mas seguimos firmes.".to_owned());
            posts.push(words);
            if index == 1 && demo_film.is_some() {
                let mut film = fake_incoming(&who, name, Duration::from_secs(1500));
                film.chat = status.clone();
                pretend_attachment(12, &mut film);
                film.text = None;
                posts.push(film);
            }
            if index != 1 {
                let mut photo = fake_incoming(&who, name, Duration::from_secs(1700 * hours));
                photo.chat = status.clone();
                pretend_attachment(if index == 0 { 11 } else { 8 }, &mut photo);
                photo.from_me = false;
                photo.sender_name = Some((*name).to_owned());
                posts.push(photo);
            }
        }
        server.deliver(posts);
        // The people are saved in the pretend phone: they are who a status goes to.
        server.tell_contacts(
            account
                .people
                .iter()
                .map(|(name, number, _)| zapspace_model::ContactInfo {
                    name: Some((*name).to_owned()),
                    ..zapspace_model::ContactInfo::new(person_jid(number))
                })
                .collect(),
        );

        let chat = person_jid(account.people[0].1);
        if let Ok(page) = handle.archive().page(&chat, None, 4) {
            let react = |stored: &zapspace_model::StoredMessage, by_me: bool, emoji: &str| MessageChange {
                chat: chat.clone(),
                id: stored.message.id.clone(),
                by: chat.clone(),
                by_me,
                change: Change::Reacted(Some(emoji.to_owned())),
            };
            let mut changes = Vec::new();
            if let Some(newest) = page.messages.first() {
                changes.push(react(newest, true, "👍"));
            }
            if let Some(before) = page.messages.get(2) {
                changes.push(react(before, false, "❤️"));
                changes.push(react(before, true, "❤️"));
            }
            server.change(changes);
        }
    }
    sleep(Duration::from_millis(200)).await;

    // Whoever the demo calls answers after a moment.
    for (_, server, _) in &linked {
        server.answer_calls_after(Some(Duration::from_secs(2)));
    }

    // For looking at the band of a call that rings: `ZAPSPACE_DEMO_CALL=1`.
    if std::env::var_os("ZAPSPACE_DEMO_CALL").is_some()
        && let Some((_, server, account)) = linked.first()
        && let Some((_, number, _)) = account.people.first()
    {
        // On its own, late enough for the window to be listening.
        let (server, from) = (server.clone(), person_jid(number));
        tokio::spawn(async move {
            sleep(Duration::from_secs(3)).await;
            server.call(zapspace_wa::CallNotice {
                id: "DEMO-CALL".to_owned(),
                from,
                video: false,
                group: false,
                state: zapspace_wa::CallState::Ringing,
            });
        });
    }

    if let Some(every) = chatter {
        for (_, server, account) in linked {
            let contacts: Vec<(Jid, String)> =
                account.people.iter().map(|(name, number, _)| (person_jid(number), (*name).to_owned())).collect();
            spawn_chatter(server, contacts, every);
        }
    }

    if scene == Scene::Pairing {
        // A fourth number whose QR code nobody reads.
        let handle = workspace.add_account("Novo número", ACCOUNT_COLORS[3], None).await?;
        wait_for(&handle, |state| matches!(state, LinkState::Pairing(_))).await?;
    }
    Ok(workspace)
}

async fn wait_for(handle: &AccountHandle, wanted: impl Fn(&LinkState) -> bool) -> Result<(), String> {
    let mut watch = handle.watch_link_state();
    match timeout(Duration::from_secs(20), watch.wait_for(|state| wanted(state))).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(_)) => Err(format!("{}: a conta simulada foi encerrada", handle.profile().label)),
        Err(_) => Err(format!("{}: a conta simulada não chegou ao estado esperado em 20 s", handle.profile().label)),
    }
}
