//! The engine the window runs on: a Tokio runtime, the workspace, and the pump
//! that carries engine events to the window's thread.
//!
//! Two kinds of workspace can be started. The real one opens the user's data
//! folder with the WhatsApp and the Telegram backends and the Keychain; the demo
//! one runs the in-memory server in a throwaway folder, with pretend accounts and
//! chats, so the window can be tried (and measured) with no account and no network.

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
    AccountId, Button, ButtonAction, Change, ChatFlags, ChatMeta, DeliveryStatus, Extra, Folder, FolderRules, Jid,
    Keyboard, LinkPreview, LinkState, LoginAsk, LoginInput, LoginStep, MediaInfo, MediaPart, Message, MessageChange,
    MessageId, MessageKind, Once, PairingPrompt, Reaction, Rgb, Secret, Span, SpanStyle, Timestamp,
};
use zapspace_wa::mock::{MockBackend, MockLogin, MockServer, fake_history, fake_incoming, spawn_chatter};
use zapspace_wa::{BotCommand, ButtonAnswer, Sponsored};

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
    /// The same, plus a number that still waits for its QR code to be read.
    Pairing,
    /// The same, plus a Telegram account stopped at one of the steps of its entry.
    Telegram(TelegramStep),
    /// No account at all, as on the very first run.
    Empty,
}

/// Where the demo leaves the Telegram account that is still being entered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TelegramStep {
    /// Asked for the application's values.
    Credentials,
    /// Showing the code to scan.
    Qr,
    /// Asked for the phone number.
    Phone,
    /// Asked for the code the service sent.
    Code,
    /// The same, after a wrong code.
    WrongCode,
    /// The same, after too many wrong codes: it must wait.
    Wait,
    /// Asked for the password.
    Password,
}

impl TelegramStep {
    pub fn from_word(word: &str) -> Option<Self> {
        match word.trim() {
            "dados" => Some(Self::Credentials),
            "qr" => Some(Self::Qr),
            "telefone" => Some(Self::Phone),
            "codigo" => Some(Self::Code),
            "codigo-errado" => Some(Self::WrongCode),
            "espera" => Some(Self::Wait),
            "senha" => Some(Self::Password),
            _ => None,
        }
    }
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
    /// The pretend server of the demo's Telegram accounts.
    pretend_telegram: Option<MockBackend>,
}

/// What the window needs to ask the engine for things without owning it.
#[derive(Clone)]
pub struct Control {
    handle: Handle,
    workspace: Workspace,
    notices: Sender<Msg>,
    wake: Wake,
    pretend_telegram: Option<MockBackend>,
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

        let (workspace, temp, pretend_telegram) = match mode {
            Mode::Real { data } => (runtime.block_on(open_real(data))?, None, None),
            Mode::Demo { chatter, scene, history } => {
                let dir = tempfile::tempdir()?;
                let (workspace, telegram) =
                    runtime.block_on(open_demo(dir.path().to_owned(), chatter, scene, history))?;
                (workspace, Some(dir), Some(telegram))
            }
        };

        let (notices, inbox) = mpsc::channel();
        runtime.spawn(pump(workspace.clone(), notices.clone(), wake.clone()));
        let engine = Self { runtime, workspace: workspace.clone(), _temp: temp, notices, wake, pretend_telegram };
        Ok((engine, workspace, inbox))
    }

    pub fn control(&self) -> Control {
        Control {
            handle: self.runtime.handle().clone(),
            workspace: self.workspace.clone(),
            notices: self.notices.clone(),
            wake: self.wake.clone(),
            pretend_telegram: self.pretend_telegram.clone(),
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

    /// Adds an account and starts connecting it; its QR code arrives as events. With
    /// `transcribe` the sounds that arrive for it are written down by themselves.
    pub fn add_account(&self, label: String, color: Rgb, phone: Option<String>, transcribe: bool) {
        let workspace = self.workspace.clone();
        let notices = self.notices.clone();
        let wake = self.wake.clone();
        self.handle.spawn(async move {
            match workspace.add_account(&label, color, phone).await {
                // Not worth a word if it fails: the account is there, and the choice is one
                // click away in its window.
                Ok(account) if transcribe => drop(workspace.set_transcribe(account.id(), true)),
                Ok(_) => {}
                Err(error) => {
                    let _ = notices.send(Msg::Notice(format!("Não foi possível adicionar a conta: {error}")));
                    wake();
                }
            }
        });
    }

    /// Adds a Telegram account and starts entering it: what to type next, or the code to scan,
    /// arrives as events. `credential` is `id:hash`, or `None` to use what another Telegram
    /// account of this run was given. With `transcribe` the sounds that arrive for it are
    /// written down by themselves.
    pub fn add_telegram_account(&self, label: String, color: Rgb, credential: Option<Secret>, transcribe: bool) {
        let (workspace, notices, wake) = (self.workspace.clone(), self.notices.clone(), self.wake.clone());
        self.handle.spawn(async move {
            let said = match workspace.add_telegram_account(&label, color, credential).await {
                Ok(account) => {
                    if transcribe {
                        let _ = workspace.set_transcribe(account.id(), true);
                    }
                    return;
                }
                Err(zapspace_core::CoreError::NoSuchChannel) => NO_TELEGRAM.to_owned(),
                Err(error) => format!("Não foi possível adicionar a conta: {error}"),
            };
            let _ = notices.send(Msg::Notice(said));
            wake();
        });
    }

    /// In the demo, the pretend phone reads the code a Telegram account shows, as the user
    /// would with the real one. Says whether there was a pretend phone to do it.
    pub fn pretend_scan(&self, account: AccountId) -> bool {
        match &self.pretend_telegram {
            Some(backend) => {
                backend.server(account).scan();
                true
            }
            None => false,
        }
    }

    /// Whether this is the demo, where a pretend phone stands for the real one.
    pub fn pretends(&self) -> bool {
        self.pretend_telegram.is_some()
    }

    /// Whether a Telegram account is entered without asking for the values of an
    /// application: the program carries its own. The demo plays one that does.
    pub fn telegram_app_built_in(&self) -> bool {
        self.pretends() || zapspace_tg::has_built_in_app()
    }
}

/// What is said when a Telegram account is asked for and this build has no way to run one.
const NO_TELEGRAM: &str = "Esta versão do ZapSpace ainda não conecta contas do Telegram. A conta não foi adicionada.";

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
    use zapspace_core::{Backends, SystemKeys, default_data_dir};
    use zapspace_wa::whatsapp::WhatsAppBackend;

    let root = data.unwrap_or_else(default_data_dir);
    let backends =
        Backends::new(Arc::new(WhatsAppBackend::new())).with_telegram(Arc::new(zapspace_tg::TelegramBackend::new()));
    let workspace = Workspace::open(WorkspaceConfig::new(root), backends, &SystemKeys::for_app()).await?;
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

/// The group for announcements of the pretend community.
const DEMO_NEWS: &str = "120363020000000101@g.us";

/// A history of calls, as the phone of a pretend account would send it: some received,
/// some placed, one missed, one of the group, over the last days.
fn pretend_calls(account: &DemoAccount, group: &Jid) -> Vec<zapspace_model::CallRecord> {
    use zapspace_model::{CallOutcome, CallRecord};
    let now = zapspace_model::Timestamp::now().as_secs();
    let person = |index: usize| person_jid(account.people[index % account.people.len()].1);
    let call = |n: usize, chat: Jid, outgoing: bool, video: bool, ago: i64, seconds: u32, outcome| CallRecord {
        id: format!("DEMO-CALL-{}-{n}", account.phone),
        group: chat.is_group(),
        chat,
        outgoing,
        video,
        at: zapspace_model::Timestamp::from_secs(now - ago),
        seconds,
        outcome,
    };
    vec![
        call(1, person(0), false, false, 40 * 60, 0, CallOutcome::Missed),
        call(2, person(1), true, false, 3 * 3600, 412, CallOutcome::Answered),
        call(3, person(0), false, true, 26 * 3600, 1_385, CallOutcome::Answered),
        call(4, group.clone(), false, false, 30 * 3600, 0, CallOutcome::Missed),
        call(5, person(2), true, false, 2 * 86_400, 0, CallOutcome::Missed),
        call(6, person(3), false, false, 3 * 86_400, 95, CallOutcome::Answered),
        call(7, person(1), true, true, 5 * 86_400, 0, CallOutcome::Cancelled),
        call(8, person(2), false, false, 9 * 86_400, 0, CallOutcome::Declined),
    ]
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
    for (place, width, height, scene) in [(8, 1600, 1067, 0), (11, 1080, 1350, 2), (17, 1350, 1080, 1)] {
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
        // The same voice for the note that is heard a single time.
        files.push((18, bytes.clone()));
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
        // To be seen a single time: one that was opened, one only the phone was given, a
        // photo and a voice note still to be opened, and one that went from here.
        7 | 15 | 17 | 18 | 19 => {
            let (kind, once, media) = match place {
                7 => (MessageKind::Image, Once::Opened, Some(pretend_picture("image/jpeg", 1350, 1080, 1))),
                15 => (MessageKind::Unsupported, Once::Elsewhere, None),
                17 => (MessageKind::Image, Once::Sealed, Some(pretend_picture("image/jpeg", 1350, 1080, 1))),
                18 => (
                    MessageKind::Voice,
                    Once::Sealed,
                    Some(MediaInfo {
                        mime: "audio/ogg; codecs=opus".to_owned(),
                        size: 41_300,
                        duration_ms: 17_000,
                        ..MediaInfo::default()
                    }),
                ),
                _ => {
                    mine(message, DeliveryStatus::Read);
                    (MessageKind::Image, Once::Sealed, Some(pretend_picture("image/jpeg", 1080, 1350, 2)))
                }
            };
            message.kind = kind;
            message.text = None;
            message.media = media.map(|info| MediaInfo { thumbnail: None, ..info });
            message.extra = Some(Extra { once: Some(once), ..Extra::default() });
            if matches!(place, 17 | 18) {
                message.raw = Some(pretend_raw(place));
            }
            return;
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

/// 22 photos sent one after the other at the end of a conversation, as whoever shows a car
/// for sale sends them: the conversation draws them together.
fn pretend_album(talk: &mut Vec<Message>) {
    let Some(last) = talk.iter().rfind(|message| !message.from_me).cloned() else {
        return;
    };
    let from = talk.last().map_or(last.timestamp, |message| message.timestamp).as_millis();
    for index in 0..22 {
        // Photos the pretend server has at full size (see `pretend_files`).
        let (place, width, height, scene) = [(8, 1600, 1067, 0), (11, 1080, 1350, 2), (17, 1350, 1080, 1)][index % 3];
        talk.push(Message {
            id: zapspace_model::MessageId::generate(),
            timestamp: Timestamp::from_millis(from + 60_000 + 2_000 * index as i64),
            kind: MessageKind::Image,
            text: None,
            quote: None,
            extra: None,
            media: Some(pretend_picture("image/jpeg", width, height, scene)),
            raw: Some(pretend_raw(place)),
            ..last.clone()
        });
    }
}

/// Contact cards near the newest end of a conversation: one somebody shared of a person
/// who has a picture, and one the account owner shared of a number nobody here knows.
fn pretend_cards(talk: &mut [Message], account: &DemoAccount) {
    let count = talk.len();
    if count < 3 {
        return;
    }
    let (name, number, _) = account.people[1];
    let from = talk[count - 1].clone();
    let theirs = &mut talk[count - 2];
    theirs.from_me = false;
    theirs.sender = from.sender;
    theirs.sender_name = from.sender_name;
    theirs.status = DeliveryStatus::Delivered;
    theirs.kind = MessageKind::Contact;
    theirs.text = Some(zapspace_model::card_text(name, number));
    let mine = &mut talk[count - 3];
    mine.from_me = true;
    mine.sender_name = None;
    mine.status = DeliveryStatus::Read;
    mine.kind = MessageKind::Contact;
    mine.text = Some(zapspace_model::card_text("Despachante Silva", "5521969391515"));
}

/// Web addresses at the newest end of a conversation, each with the page it went or came
/// with: a wide picture over the words, an address alone, an emblem beside them, and a
/// page with no picture. They are made up here: nothing is asked of any site.
/// What the first account of the demonstration sells.
fn pretend_catalog() -> Vec<zapspace_wa::CatalogItem> {
    let things = [
        ("Bolo de cenoura", "R$ 49,90", "Com cobertura de chocolate, para 12 fatias.", (false, false)),
        (
            "Pão de fermentação natural",
            "R$ 22,00",
            "Casca crocante e miolo macio. Sai do forno às 7h e às 16h.",
            (false, false),
        ),
        ("Torta de limão", "R$ 64,00", "Massa amanteigada, creme de limão e merengue maçaricado.", (false, true)),
        ("Caixa de brigadeiros", "R$ 38,50", "Doze brigadeiros de chocolate belga.", (false, false)),
        ("Cesta de café da manhã", "R$ 189,00", "Pães, frios, geleia, suco e bolo, para duas pessoas.", (true, false)),
        ("Encomenda para festas", "", "Bolos e doces sob medida. Fale com a gente para um orçamento.", (false, false)),
    ];
    let made = things.into_iter().enumerate().map(|(index, (name, price, about, (hidden, sold_out)))| {
        let id = format!("76543210987654{index:02}");
        zapspace_wa::CatalogItem {
            url: Some(format!("https://wa.me/p/{id}/5511983330002")),
            id,
            name: name.to_owned(),
            description: Some(about.to_owned()),
            price: Some(price.to_owned()).filter(|price| !price.is_empty()),
            // The last one has no picture, as a product may not.
            picture: (index < 5)
                .then(|| zapspace_media::card_picture(&DynamicImage::ImageRgb8(pretend_scene(200, 200, index))).ok())
                .flatten(),
            hidden,
            sold_out,
        }
    });
    made.collect()
}

fn pretend_pages(talk: &mut [Message]) {
    let count = talk.len();
    if count < 5 {
        return;
    }
    let picture = |wide: u32, tall: u32, scene: usize| {
        zapspace_media::card_picture(&DynamicImage::ImageRgb8(pretend_scene(wide, tall, scene))).ok()
    };
    let page = |url: &str, title: &str, line: &str, thumbnail: Option<Vec<u8>>| LinkPreview {
        url: url.to_owned(),
        title: title.to_owned(),
        description: Some(line.to_owned()).filter(|line| !line.is_empty()),
        thumbnail,
        size: None,
    };
    let pages = [
        (
            false,
            "Olha a receita que eu te falei: https://exemplo.com.br/pao-caseiro",
            page(
                "https://exemplo.com.br/pao-caseiro",
                "Pão caseiro em cinco passos",
                "Farinha, água, sal e fermento: a receita de pão que dá certo de primeira, com o tempo de cada etapa.",
                picture(320, 168, 1),
            ),
        ),
        (
            true,
            "https://exemplo.com.br/feira-de-sabado",
            page(
                "https://exemplo.com.br/feira-de-sabado",
                "Feira de sábado: o que está na época",
                "Frutas, verduras e legumes do mês, e onde encontrar os produtores da região.",
                picture(320, 180, 3),
            ),
        ),
        (
            false,
            "E a loja deles fica aqui www.exemplo.com.br/loja",
            page("www.exemplo.com.br/loja", "Loja do Exemplo", "Fermentos, farinhas e utensílios.", picture(96, 96, 2)),
        ),
        (
            true,
            "Achei o horário: https://exemplo.com.br/horarios",
            page("https://exemplo.com.br/horarios", "Horários de funcionamento", "", None),
        ),
        // A product sent from the catalog of a company, as it is kept: the card of its address.
        (
            false,
            "https://wa.me/p/7654321098765432/5511983330002",
            page(
                "https://wa.me/p/7654321098765432/5511983330002",
                "Bolo de cenoura",
                "R$ 49,90 · Com cobertura de chocolate, para 12 fatias.",
                picture(240, 240, 2),
            ),
        ),
    ];
    let theirs = talk.iter().find(|message| !message.from_me).cloned();
    for (message, (mine, words, link)) in talk[count - pages.len()..].iter_mut().zip(pages) {
        message.kind = MessageKind::Text;
        message.text = Some(words.to_owned());
        (message.media, message.quote) = (None, None);
        message.from_me = mine;
        match (&theirs, mine) {
            (Some(theirs), false) => {
                (message.sender, message.sender_name) = (theirs.sender.clone(), theirs.sender_name.clone());
                message.status = DeliveryStatus::Delivered;
            }
            _ => (message.sender_name, message.status) = (None, DeliveryStatus::Read),
        }
        message.extra = Some(Extra { link: Some(Box::new(link)), ..Extra::default() });
    }
}

/// Words dressed with the signs people type, at the newest end of a conversation: bold,
/// italic, struck, code inside a line and as a block, the two kinds of list, a line of
/// somebody else's words, an address among them, and signs that do not count.
fn pretend_signs(talk: &mut [Message]) {
    let words = [
        (false, "*Pauta de amanhã*\n1. Abertura\n2. Números do mês\n3. _Próximos passos_"),
        (true, "Levo:\n- o relatório ~antigo~ *novo*\n- a planilha\n- a pauta: https://exemplo.com.br/pauta_final"),
        (
            false,
            "> Levo o relatório novo\nPerfeito! Para gerar, rode `cargo run`:\n```\nfn main() {\n    println!(\"oi\");\n}\n```",
        ),
        (true, "Fechado. _Até amanhã_, *9h em ponto*! 🎉\nO nome_de_arquivo.txt e a conta 2*3*4 ficam como estão."),
    ];
    let count = talk.len();
    if count < words.len() {
        return;
    }
    let theirs = talk.iter().find(|message| !message.from_me).cloned();
    for (message, (mine, text)) in talk[count - words.len()..].iter_mut().zip(words) {
        message.kind = MessageKind::Text;
        message.text = Some(text.to_owned());
        (message.media, message.quote, message.extra) = (None, None, None);
        message.from_me = mine;
        match (&theirs, mine) {
            (Some(theirs), false) => {
                (message.sender, message.sender_name) = (theirs.sender.clone(), theirs.sender_name.clone());
                message.status = DeliveryStatus::Delivered;
            }
            _ => (message.sender_name, message.status) = (None, DeliveryStatus::Read),
        }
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
) -> Result<(Workspace, MockBackend), Box<dyn Error>> {
    use zapspace_core::Backends;

    let backend = MockBackend::new();
    // Telegram's accounts are entered step by step and have their messages numbered by the
    // server: a pretend server of their own, with those manners.
    let telegram = MockBackend::stepwise(pretend_login());
    let backends = Backends::new(Arc::new(backend.clone())).with_telegram(Arc::new(telegram.clone()));
    let workspace = Workspace::open(WorkspaceConfig::new(root), backends, &StaticKeys::ephemeral()).await?;
    if scene == Scene::Empty {
        return Ok((workspace, telegram));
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
        for (index, (name, number, days)) in account.people.iter().enumerate() {
            let mut talk = fake_history(&person_jid(number), name, history, *days);
            if index == 0 {
                pretend_cards(&mut talk, account);
            }
            if index == 1 {
                pretend_pages(&mut talk);
            }
            if index == 2 {
                pretend_signs(&mut talk);
                pretend_album(&mut talk);
            }
            server.queue_history(talk);
        }
        server.queue_history(group_history(&group, &members, history, 3));
        server.set_call_log(pretend_calls(account, &group));
        // The account runs its group, as whoever made it does.
        let me = zapspace_wa::GroupMember {
            phone: Some(account.phone.to_owned()),
            jid: person_jid(account.phone),
            hushed: false,
            admin: true,
            own: true,
        };
        let in_group = std::iter::once(me)
            .chain(members.iter().enumerate().map(|(index, (jid, _))| zapspace_wa::GroupMember {
                phone: Some(jid.user().to_owned()),
                jid: jid.clone(),
                hushed: false,
                admin: index == 0,
                own: false,
            }))
            .collect();
        server.set_group_members(&group, in_group);
        server.set_admin_of(&group);
        server.set_group_description(&group, "Pedidos, prazos e recados do time. Assuntos pessoais, no particular.");
        // Some have a picture and some do not, as in life.
        for (index, (_, number, _)) in account.people.iter().enumerate().filter(|(index, _)| index % 3 != 2) {
            server.set_avatar(&person_jid(number), pretend_face(index as u32 + account.phone.len() as u32));
        }
        server.set_avatar(&group, pretend_face(7));
        // Two people blocked: a number that wrote out of nowhere, with a picture, and somebody
        // of the account without one.
        let pest = person_jid(&format!("5521977{}", &account.phone[account.phone.len() - 6..]));
        server.set_avatar(&pest, pretend_face(11));
        let mut settings = server.settings();
        for blocked in [pest, person_jid(account.people[2 % account.people.len()].1)] {
            settings.blocked.push(zapspace_wa::Blocked { phone: Some(blocked.user().to_owned()), jid: blocked });
        }
        server.set_settings(settings);
        // The first account's group is of a community, which has a group for announcements too.
        if linked.is_empty() {
            let news = Jid::new(DEMO_NEWS);
            server.queue_history(group_history(&news, &members[..1], 3, 2));
            server.set_catalog(pretend_catalog());
            server.set_communities(vec![zapspace_model::Community {
                jid: Jid::new("120363020000000100@g.us"),
                name: Some("Rede de Lojas".to_owned()),
                groups: vec![
                    zapspace_model::CommunityGroup { jid: news, name: Some("Avisos".to_owned()), announcements: true },
                    zapspace_model::CommunityGroup {
                        jid: group.clone(),
                        name: Some(account.group.0.to_owned()),
                        announcements: false,
                    },
                ],
            }]);
        }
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
    for (index, (_, server, account)) in linked.iter().enumerate() {
        let mut metas = Vec::new();
        if index == 0 {
            let mut news = ChatMeta::new(Jid::new(DEMO_NEWS));
            news.name = Some("Avisos".to_owned());
            metas.push(news);
        }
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
        // A list made on the phone: the group and the two people it is about.
        let mut list = Folder::new("1", "Clientes");
        list.chats = vec![Jid::new(account.group.1), person_jid(account.people[1].1), person_jid(account.people[2].1)];
        server.set_folders(vec![list]);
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
    pretend_telegram(&workspace, &telegram, &files).await?;
    if let Scene::Telegram(step) = scene {
        pretend_entry(&workspace, step).await?;
    }
    Ok((workspace, telegram))
}

// ---------------------------------------------------------------------------
// The demo's Telegram
// ---------------------------------------------------------------------------

/// The colour of the demo's Telegram account.
const TELEGRAM_COLOR: Rgb = Rgb(0x3d, 0x8b, 0xfd);
/// What the demo's pretend Telegram takes. Made up: they open nothing anywhere.
pub const DEMO_APP: &str = "123456:0123456789abcdef0123456789abcdef";
/// Values the demo's pretend Telegram refuses.
const DEMO_BAD_APP: &str = "111111:00000000000000000000000000000000";
pub const DEMO_CODE: &str = "12345";
pub const DEMO_PASSWORD: &str = "zapspace";

/// The chats of the demo's Telegram account.
const TG_FRIEND: i64 = 7001;
const TG_GROUP: i64 = 7100;
const TG_NEWS: i64 = 7200;
const TG_TRAILS: i64 = 7201;
const TG_ORDERS: i64 = 7300;
const TG_WEATHER: i64 = 7301;
const TG_PEOPLE: [(i64, &str); 3] = [(TG_FRIEND, "Marina Lopes"), (7002, "Bruno Lima"), (7003, "Carla Dias")];

/// How the demo's Telegram accounts are entered: the code and the password its pretend
/// server takes, the values it refuses and the number it banned.
fn pretend_login() -> MockLogin {
    MockLogin {
        code: DEMO_CODE.to_owned(),
        password: Some((DEMO_PASSWORD.to_owned(), Some("nome do aplicativo, em minúsculas".to_owned()))),
        bad_credential: Some(DEMO_BAD_APP.to_owned()),
        built_in: Some(DEMO_APP.to_owned()),
        banned_phone: Some("5511900000000".to_owned()),
        ..MockLogin::default()
    }
}

/// A text with some of its stretches dressed: the pieces in order, each with how it is shown.
fn dressed(pieces: &[(&str, Option<SpanStyle>)]) -> (String, Vec<Span>) {
    let mut text = String::new();
    let mut spans = Vec::new();
    for (piece, style) in pieces {
        if let Some(style) = style {
            spans.push(Span { start: text.len() as u32, len: piece.len() as u32, style: style.clone() });
        }
        text.push_str(piece);
    }
    (text, spans)
}

/// Writes the messages of the demo's Telegram, numbering them as the service does.
struct Teller {
    number: u64,
}

impl Teller {
    /// A message of `chat`, written `ago` seconds ago: by the account with no `from`.
    fn tell(&mut self, chat: &Jid, from: Option<(i64, &str)>, ago: u64, text: &str) -> Message {
        self.number += 1;
        let mut message = fake_incoming(chat, "", Duration::from_secs(ago));
        message.id = MessageId::new(self.number.to_string());
        message.text = Some(text.to_owned());
        match from {
            Some((id, name)) => {
                message.sender = Jid::tg_user(id);
                message.sender_name = Some(name.to_owned());
            }
            None => (message.from_me, message.sender_name, message.status) = (true, None, DeliveryStatus::Read),
        }
        message
    }

    /// The same, with stretches of the text dressed.
    fn dress(
        &mut self,
        chat: &Jid,
        from: Option<(i64, &str)>,
        ago: u64,
        pieces: &[(&str, Option<SpanStyle>)],
    ) -> Message {
        let (text, spans) = dressed(pieces);
        let mut message = self.tell(chat, from, ago, &text);
        message.extra = Some(Extra { spans, ..Extra::default() });
        message
    }
}

fn button(text: &str, action: ButtonAction) -> Button {
    Button { text: text.to_owned(), action }
}

/// The demo's Telegram account: a friend who writes with formatting, a group with topics, a
/// channel with a sponsored message, one that was not joined, and two programs.
async fn pretend_telegram(
    workspace: &Workspace,
    backend: &MockBackend,
    files: &[(usize, Vec<u8>)],
) -> Result<(), Box<dyn Error>> {
    use SpanStyle::{Bold, Code, Command, Italic, Link, Mention, Pre, Quote, Spoiler, Strike, Underline, Url};

    let handle = workspace.add_telegram_account("Telegram", TELEGRAM_COLOR, Some(Secret::new(DEMO_APP))).await?;
    let server = backend.server(handle.id());
    server.set_profile("5511940000004", "Você");
    server.set_address(&Jid::tg_user(7000));
    for (place, bytes) in files {
        server.host_file(&pretend_raw(*place), MediaPart::Main, bytes.clone());
    }
    let mut teller = Teller { number: 400 };
    let mut history = Vec::new();

    // A friend, who dresses what she writes.
    let friend = Jid::tg_user(TG_FRIEND);
    let marina = Some(TG_PEOPLE[0]);
    history.extend([
        teller.tell(&friend, marina, 5400, "Oi! Saiu a ata da reunião de hoje, segue o que ficou decidido:"),
        teller.dress(
            &friend,
            marina,
            5340,
            &[
                ("Decisões", Some(Bold)),
                ("\n1. Lançamento ", None),
                ("na quarta", Some(Strike)),
                (" confirmado para ", None),
                ("sexta", Some(Underline)),
                ("\n2. ", None),
                ("Revisar", Some(Italic)),
                (" o texto da página inicial\n3. Rodar ", None),
                ("cargo test", Some(Code)),
                (" antes de publicar", None),
            ],
        ),
        teller.tell(&friend, None, 5100, "Perfeito. Onde está o documento?"),
        teller.dress(
            &friend,
            marina,
            5040,
            &[
                ("Aqui: ", None),
                ("documento do lançamento", Some(Link("https://example.com/lancamento".to_owned()))),
                (". Fala com ", None),
                ("@brunolima", Some(Mention)),
                (" sobre o orçamento; a pauta está em ", None),
                ("https://example.com/pauta", Some(Url)),
            ],
        ),
        teller.dress(
            &friend,
            marina,
            4200,
            &[("O ajuste que faltava era este:\n", None), ("fn main() {\n    println!(\"pronto\");\n}", Some(Pre))],
        ),
        teller.dress(
            &friend,
            marina,
            3600,
            &[
                ("O cliente escreveu assim:\n", None),
                ("Precisamos disso até o fim do mês, sem falta.", Some(Quote)),
                ("\nEntão virou prioridade.", None),
            ],
        ),
        teller.dress(
            &friend,
            marina,
            1800,
            &[("O valor aprovado foi ", None), ("R$ 48.000", Some(Spoiler)), (". Ainda não é para espalhar.", None)],
        ),
        teller.tell(&friend, None, 1500, "Combinado, fica entre nós. 🎉"),
    ]);
    let praised = history[1].id.clone();

    // A group whose talk is sorted into topics, each a conversation of its own.
    let group = Jid::tg_super(TG_GROUP);
    let (general, launch, support) =
        (Jid::tg_topic(TG_GROUP, 1), Jid::tg_topic(TG_GROUP, 7), Jid::tg_topic(TG_GROUP, 9));
    let [_, bruno, carla] = TG_PEOPLE.map(Some);
    history.extend([
        teller.tell(&general, carla, 86_400 * 3, "Bem-vindos! Cada assunto tem o seu tópico."),
        teller.tell(&launch, bruno, 9000, "A versão nova já está no ambiente de testes."),
        teller.tell(&launch, carla, 8700, "Testei o cadastro e o pagamento, tudo certo."),
        teller.dress(
            &launch,
            marina,
            8400,
            &[("Falta só o ", None), ("texto da página", Some(Bold)), (", que eu mando hoje.", None)],
        ),
        teller.tell(&launch, None, 8100, "Ótimo. Fechamos a data na sexta, então."),
        teller.tell(&support, carla, 2400, "Chegaram três chamados sobre a senha desde cedo."),
        teller.tell(&support, bruno, 2100, "É o e-mail de confirmação que está atrasando. Já olho."),
    ]);
    let cheered = history[history.len() - 3].id.clone();

    // A channel the account follows: its owners write, everybody else reads.
    let news = Jid::tg_channel(TG_NEWS);
    let posted = |mut message: Message, views: u32, signature: Option<&str>| {
        let mut extra = message.extra.take().unwrap_or_default();
        (extra.views, extra.signature) = (Some(views), signature.map(str::to_owned));
        message.extra = Some(extra);
        message.sender = news.clone();
        message.sender_name = None;
        message
    };
    let mut photo = teller.tell(&news, Some((TG_NEWS, "")), 86_400, "");
    pretend_attachment(8, &mut photo);
    (photo.from_me, photo.text) = (false, Some("A torra da semana chegou: notas de caramelo e laranja.".to_owned()));
    history.extend([
        posted(
            teller.dress(
                &news,
                Some((TG_NEWS, "")),
                3 * 86_400,
                &[
                    ("Como moer em casa", Some(Bold)),
                    ("\nA moagem certa muda tudo. Para o coador, o ponto é o de ", None),
                    ("areia média", Some(Italic)),
                    (". O guia completo está em ", None),
                    ("https://example.com/moagem", Some(Url)),
                ],
            ),
            12_480,
            Some("Ana"),
        ),
        posted(photo, 3051, None),
        posted(
            teller.tell(&news, Some((TG_NEWS, "")), 7200, "Sábado tem degustação aberta na loja, das 10h às 13h."),
            1284,
            Some("Ana"),
        ),
    ]);

    // One the account only looks at: it was never joined.
    let trails = Jid::tg_channel(TG_TRAILS);
    for (ago, views, text) in [
        (4 * 86_400, 8200, "Serra do Cipó em dois dias: o roteiro que cabe num fim de semana."),
        (86_400, 4630, "Checklist de mochila para trilha de um dia. Salve para a próxima saída."),
    ] {
        let mut post = teller.tell(&trails, Some((TG_TRAILS, "")), ago, text);
        post.sender = trails.clone();
        post.sender_name = None;
        post.extra = Some(Extra { views: Some(views), ..Extra::default() });
        history.push(post);
    }

    // A program that takes orders: buttons under what it says, ready answers over the text box.
    let orders = Jid::tg_user(TG_ORDERS);
    let robot = Some((TG_ORDERS, "Pedidos da Padaria"));
    let mut greeting =
        teller.tell(&orders, robot, 900, "Olá! Sou o atendimento de pedidos da padaria. Como posso ajudar?");
    greeting.extra = Some(Extra {
        buttons: vec![
            vec![
                button("Meus pedidos", ButtonAction::Callback(b"orders".to_vec())),
                button("Novo pedido", ButtonAction::Callback(b"new".to_vec())),
            ],
            vec![button("Abrir o cardápio no site", ButtonAction::Url("https://example.com/cardapio".to_owned()))],
            vec![button("Pagar no aplicativo", ButtonAction::Unsupported)],
        ],
        ..Extra::default()
    });
    let mut tips = teller.dress(
        &orders,
        robot,
        880,
        &[
            ("Use ", None),
            ("/pedidos", Some(Command)),
            (" para ver o que está a caminho, ou ", None),
            ("/ajuda", Some(Command)),
            (" para falar com alguém.", None),
        ],
    );
    if let Some(extra) = &mut tips.extra {
        extra.keyboard = Some(Keyboard::Show {
            rows: vec![
                vec![button("Cardápio de hoje", ButtonAction::Say), button("Horários", ButtonAction::Say)],
                vec![button("Falar com atendente", ButtonAction::Say)],
            ],
            once: false,
        });
    }
    history.extend([teller.tell(&orders, None, 960, "/start"), greeting, tips]);

    let expected = history.len() as u64;
    server.queue_history(history);

    // The pretend phone reads the code, and the password is typed.
    wait_for(&handle, |state| matches!(state, LinkState::Pairing(PairingPrompt::Qr(_)))).await?;
    server.scan();
    wait_for(&handle, |state| asks(state, |ask| matches!(ask.step, LoginStep::Password { .. }))).await?;
    handle.login(LoginInput::Password(Secret::new(DEMO_PASSWORD)));
    wait_for(&handle, LinkState::is_online).await?;
    let filled = async {
        while handle.archive().stats().map_or(0, |stats| stats.messages) < expected {
            sleep(Duration::from_millis(30)).await;
        }
    };
    timeout(Duration::from_secs(30), filled)
        .await
        .map_err(|_| "o histórico simulado do Telegram não chegou a tempo")?;

    // What the service says of each chat.
    let meta = |jid: &Jid, name: &str, flags: ChatFlags| ChatMeta {
        name: Some(name.to_owned()),
        flags: Some(flags),
        ..ChatMeta::new(jid.clone())
    };
    let mut friend_meta = meta(&friend, TG_PEOPLE[0].1, ChatFlags::NONE);
    friend_meta.pinned = Some(true);
    let group_meta = meta(&group, "Equipe de Produto", ChatFlags::FORUM);
    let mut support_meta = meta(&support, "Suporte", ChatFlags::NONE);
    support_meta.unread = Some(2);
    let weather = meta(&Jid::tg_user(TG_WEATHER), "Clima Agora", ChatFlags::BOT.with(ChatFlags::NOT_STARTED));
    server.update_chats(vec![
        friend_meta,
        group_meta,
        meta(&general, "General", ChatFlags::NONE),
        meta(&launch, "Lançamento", ChatFlags::NONE),
        support_meta,
        meta(&news, "Rota do Café", ChatFlags::READ_ONLY),
        meta(&trails, "Trilhas do Brasil", ChatFlags::READ_ONLY.with(ChatFlags::NOT_JOINED)),
        meta(&orders, "Pedidos da Padaria", ChatFlags::BOT),
    ]);
    // Folders made on the phone: one by hand, one that takes every channel, and Telegram's
    // own "Não Lido", which the window leaves out for its own "Não lidas".
    let mut work = Folder::new("2", "Trabalho");
    work.chats = vec![friend.clone(), group.clone(), orders.clone()];
    let mut reading = Folder::new("3", "Leituras");
    reading.rules = FolderRules::CHANNELS;
    let mut unread = Folder::new("4", "Não Lido");
    unread.rules = FolderRules::CONTACTS
        .with(FolderRules::NON_CONTACTS)
        .with(FolderRules::GROUPS)
        .with(FolderRules::CHANNELS)
        .with(FolderRules::BOTS)
        .with(FolderRules::NO_READ);
    server.set_folders(vec![work, reading, unread]);
    server.tell_contacts(
        TG_PEOPLE
            .iter()
            .map(|(id, name)| zapspace_model::ContactInfo {
                name: Some((*name).to_owned()),
                ..zapspace_model::ContactInfo::new(Jid::tg_user(*id))
            })
            .collect(),
    );
    server.set_avatar(&friend, pretend_face(5));
    server.set_avatar(&news, pretend_face(9));

    // What is older than what was handed over, given a page at a time when the top is reached.
    let mut older = Vec::new();
    for index in 0..70u64 {
        let ago = 86_400 * 2 + (70 - index) * 5400;
        let from = if index % 3 == 2 { None } else { marina };
        teller.number = index + 100;
        older.push(teller.tell(&friend, from, ago, OLDER_PHRASES[index as usize % OLDER_PHRASES.len()]));
    }
    server.set_older(&friend, older);

    // The programs: what they take, what they answer, and the one that was never started.
    let command = |command: &str, description: &str| BotCommand {
        command: command.to_owned(),
        description: description.to_owned(),
    };
    server.set_bot_commands(
        &orders,
        vec![
            command("start", "Começar de novo"),
            command("pedidos", "Ver os pedidos a caminho"),
            command("cardapio", "Ver o cardápio de hoje"),
            command("ajuda", "Falar com uma pessoa"),
        ],
    );
    server.set_bot_commands(
        &Jid::tg_user(TG_WEATHER),
        vec![command("start", "Começar"), command("hoje", "O tempo hoje")],
    );
    server.answer_buttons(
        ButtonAnswer { text: Some("Você não tem pedidos a caminho.".to_owned()), alert: false, url: None },
        None,
    );
    server.set_handle("climaagora", weather);
    let (text, spans) = dressed(&[
        ("Grãos selecionados direto do produtor, com ", None),
        ("frete grátis", Some(Bold)),
        (" na primeira compra.", None),
    ]);
    server.set_sponsored(
        &news,
        vec![Sponsored {
            token: b"demo-sponsored".to_vec(),
            title: "Torra Clara Cafés".to_owned(),
            text,
            spans,
            url: "https://example.com/torra-clara".to_owned(),
            button: "Conhecer a loja".to_owned(),
            recommended: false,
            sponsor: Some("Torra Clara Cafés Ltda.".to_owned()),
        }],
    );

    // How some of it was answered: totals, as the service gives them.
    let answered = |chat: &Jid, id: MessageId, reactions: &[(&str, u32, bool)]| MessageChange {
        chat: chat.clone(),
        id,
        by: chat.clone(),
        by_me: false,
        change: Change::ReactionsSet(
            reactions
                .iter()
                .map(|(emoji, count, mine)| Reaction { emoji: (*emoji).to_owned(), count: *count, mine: *mine })
                .collect(),
        ),
    };
    server.change(vec![
        answered(&friend, praised, &[("👍", 1, true)]),
        answered(&launch, cheered, &[("🔥", 12, false), ("👍", 5, true)]),
    ]);
    sleep(Duration::from_millis(200)).await;

    // For looking at "digitando…": `ZAPSPACE_DEMO_TYPING=1`.
    if std::env::var_os("ZAPSPACE_DEMO_TYPING").is_some() {
        tokio::spawn(async move {
            loop {
                sleep(Duration::from_secs(2)).await;
                server.typing(&friend, None, None);
                server.typing(&support, Some(&Jid::tg_user(TG_PEOPLE[1].0)), Some(TG_PEOPLE[1].1));
                sleep(Duration::from_secs(2)).await;
            }
        });
    }
    Ok(())
}

/// What the friend of the demo's Telegram said long ago.
const OLDER_PHRASES: [&str; 6] = [
    "Bom dia! Conseguiu ver o que mandei ontem?",
    "Vi sim, respondo até o almoço.",
    "Fechei com o fornecedor, chega na semana que vem.",
    "A reunião passou para as 15h, pode ser?",
    "Pode. Levo a planilha atualizada.",
    "Obrigada! Qualquer coisa me chama.",
];

/// Whether an account is asked something, and the question is as `wanted` says and still unanswered.
fn asks(state: &LinkState, wanted: impl Fn(&LoginAsk) -> bool) -> bool {
    matches!(state, LinkState::Pairing(PairingPrompt::Ask(ask)) if !ask.busy && wanted(ask))
}

/// A second Telegram account, left at one of the steps of its entry.
async fn pretend_entry(workspace: &Workspace, step: TelegramStep) -> Result<(), Box<dyn Error>> {
    use zapspace_model::LoginProblem;

    // The values are only asked for when the ones the program carries are refused.
    let credential = (step == TelegramStep::Credentials).then(|| Secret::new(DEMO_BAD_APP));
    let handle = workspace.add_telegram_account("Telegram pessoal", ACCOUNT_COLORS[3], credential).await?;
    if step == TelegramStep::Credentials {
        return Ok(wait_for(&handle, |state| asks(state, |ask| ask.step == LoginStep::Credentials)).await?);
    }
    wait_for(&handle, |state| matches!(state, LinkState::Pairing(PairingPrompt::Qr(_)))).await?;
    if step == TelegramStep::Qr {
        return Ok(());
    }
    handle.login(LoginInput::UsePhone);
    wait_for(&handle, |state| asks(state, |ask| ask.step == LoginStep::Phone)).await?;
    if step == TelegramStep::Phone {
        return Ok(());
    }
    handle.login(LoginInput::Phone("+55 11 98888-7777".to_owned()));
    let code = |ask: &LoginAsk| matches!(ask.step, LoginStep::Code { .. });
    wait_for(&handle, |state| asks(state, code)).await?;
    match step {
        TelegramStep::WrongCode => {
            handle.login(LoginInput::Code(Secret::new("00000")));
            wait_for(&handle, |state| asks(state, |ask| ask.problem == Some(LoginProblem::WrongCode))).await?;
        }
        TelegramStep::Wait => {
            for _ in 0..3 {
                handle.login(LoginInput::Code(Secret::new("00000")));
                wait_for(&handle, |state| asks(state, |ask| ask.problem.is_some())).await?;
            }
        }
        TelegramStep::Password => {
            handle.login(LoginInput::Code(Secret::new(DEMO_CODE)));
            wait_for(&handle, |state| asks(state, |ask| matches!(ask.step, LoginStep::Password { .. }))).await?;
        }
        _ => {}
    }
    Ok(())
}

async fn wait_for(handle: &AccountHandle, wanted: impl Fn(&LinkState) -> bool) -> Result<(), String> {
    let mut watch = handle.watch_link_state();
    match timeout(Duration::from_secs(20), watch.wait_for(|state| wanted(state))).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(_)) => Err(format!("{}: a conta simulada foi encerrada", handle.profile().label)),
        Err(_) => Err(format!("{}: a conta simulada não chegou ao estado esperado em 20 s", handle.profile().label)),
    }
}
