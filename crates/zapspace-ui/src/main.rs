//! ZapSpace: every WhatsApp number in one window, with the chats of all of them
//! in one list or of one number at a time.
//!
//! The window is a client of the engine in `zapspace-core`. `--demo` runs it on
//! pretend accounts and chats, with no network and no real account, to try it.

// No `unsafe` here, but for one module: `link::mac`, which answers the Apple Event that brings
// a link on the Mac and has no safe binding (see CONTRIBUTING.md).
#![deny(unsafe_code)]
// On Windows a program is a console program unless it says otherwise, and opening it
// would bring a black terminal window along with ours. Debug builds keep the console,
// so that the log can be read there.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod attach;
mod chime;
mod clean;
mod desk;
mod dress;
mod engine;
mod faces;
mod film;
mod fonts;
mod format;
mod haul;
mod link;
mod open;
mod picker;
mod powershell;
mod record;
mod scribe;
mod service;
mod sight;
mod speaker;
mod speech;
mod state;
mod talk;
mod theme;
mod thread;
mod update;
mod updater;
mod view;
mod watch;
#[cfg(unix)]
mod xdg;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use eframe::egui;
use tracing_subscriber::Layer as _;
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

use crate::engine::{DEFAULT_HISTORY, Engine, Mode, Scene, Wake};
use crate::format::Clock;
use crate::state::{Model, Show};
use crate::view::{Dialog, Options, Play, ZapApp};

const USAGE: &str = "\
ZapSpace: todos os seus números de WhatsApp em uma só janela.

Uso: zapspace-ui [opções]

  --demo               contas e conversas de mentira, sem rede e sem conta real
  --chatter SEGUNDOS   no modo --demo, de quanto em quanto tempo chega uma mensagem (padrão 4; 0 = nenhuma)
  --history N          no modo --demo, quantas mensagens cada conversa tem (padrão 80; no máximo 20000)
  --demo-qr            no modo --demo, acrescenta uma conta que ainda espera a leitura do QR
  --demo-telegram PASSO  no modo --demo, acrescenta uma conta do Telegram parada num passo da entrada:
                       dados, qr, telefone, codigo, codigo-errado, espera ou senha
  --demo-vazio         no modo --demo, começa sem conta nenhuma, como na primeira vez de quem instala
  --demo-atualizacao VERSÃO  no modo --demo, faz de conta que essa versão acabou de sair (nada é baixado)
  --data PASTA         onde ficam os dados (padrão: Library/Application Support/ZapSpace no Mac,
                       %APPDATA%\\ZapSpace no Windows)
  --verbose            mais detalhes no terminal
  --help               esta ajuda

Para experimentar sem ninguém na frente da janela:
  --open LISTA[:CONVERSA]  abre uma lista (0 = todas as contas, 1 = a primeira conta, 2 = a segunda...) e,
                           se quiser, a conversa na posição CONVERSA dela (a partir de 0)
  --dialog JANELA          abre uma janela por cima: adicionar, gerenciar, editar ou remover
  --show FILTRO            começa com a lista filtrada: tudo, nao-lidas ou grupos
  --search TEXTO           começa com esse texto na busca
  --draft TEXTO            deixa esse texto digitado na caixa de mensagem da conversa aberta (\\n quebra a linha)
  --shot ARQUIVO         grava uma imagem da janela (PPM) depois de --shot-after segundos (padrão 3)
  --scroll-top SEGUNDOS  depois desse tempo, rola a conversa até a mensagem mais antiga já carregada
  --exit-after SEGUNDOS  fecha a janela depois desse tempo
  --play ARQUIVO         faz na janela o que o roteiro manda, com o ponteiro e o teclado: uma linha por passo,
                         \"SEGUNDOS O-QUÊ ...\", com click X Y, drag X1 Y1 X2 Y2, move X Y, down, up,
                         key TECLA [cmd] [shift], text TEXTO, drop ARQUIVO, hover SEGUNDOS ARQUIVO,
                         shot ARQUIVO (PPM) e exit
  --float                mantém a janela sempre por cima
  --at X,Y               posição da janela, em pontos
  --size LARGURA,ALTURA  tamanho da janela, em pontos
  --theme sistema|claro|escuro|futurista   aparência só desta vez (padrão: a escolhida na janela)
";

struct Args {
    demo: bool,
    scene: Scene,
    history: usize,
    chatter: f64,
    data: Option<PathBuf>,
    verbose: bool,
    options: Options,
    float: bool,
    at: Option<[f32; 2]>,
    size: Option<[f32; 2]>,
    theme: Option<theme::Look>,
    /// A version the demonstration pretends is out.
    pretend_update: Option<update::Version>,
    /// Links of WhatsApp or Telegram the program was started with (see [`link`]).
    links: Vec<String>,
}

fn pair(text: &str, flag: &str) -> Result<[f32; 2], String> {
    let (first, second) =
        text.split_once(',').ok_or_else(|| format!("{flag} quer dois números separados por vírgula"))?;
    let number = |part: &str| part.trim().parse::<f32>().map_err(|_| format!("{flag}: \"{part}\" não é um número"));
    Ok([number(first)?, number(second)?])
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut args = Args {
        demo: false,
        scene: Scene::Linked,
        history: DEFAULT_HISTORY,
        chatter: 4.0,
        data: None,
        verbose: false,
        options: Options { shot_after: 3.0, ..Options::default() },
        float: false,
        at: None,
        size: None,
        theme: None,
        pretend_update: None,
        links: Vec::new(),
    };
    let mut words = std::env::args().skip(1);
    while let Some(word) = words.next() {
        let mut value = |flag: &str| words.next().ok_or_else(|| format!("{flag} precisa de um valor"));
        match word.as_str() {
            "--help" | "-h" => return Ok(None),
            "--demo" => args.demo = true,
            "--demo-qr" => {
                args.demo = true;
                args.scene = Scene::Pairing;
            }
            "--demo-telegram" => {
                let word = value("--demo-telegram")?;
                let step = engine::TelegramStep::from_word(&word).ok_or_else(|| {
                    format!(
                        "--demo-telegram: \"{word}\" não é dados, qr, telefone, codigo, codigo-errado, espera nem senha"
                    )
                })?;
                args.demo = true;
                args.scene = Scene::Telegram(step);
            }
            "--demo-vazio" => {
                args.demo = true;
                args.scene = Scene::Empty;
            }
            "--demo-atualizacao" => {
                args.demo = true;
                let word = value("--demo-atualizacao")?;
                args.pretend_update = Some(
                    update::Version::parse(&word)
                        .ok_or_else(|| format!("--demo-atualizacao: \"{word}\" não é uma versão como 0.3.0"))?,
                );
            }
            "--history" => {
                args.history = value("--history")?
                    .parse::<usize>()
                    .ok()
                    .filter(|count| (1..=20_000).contains(count))
                    .ok_or_else(|| "--history quer um número de 1 a 20000".to_owned())?;
            }
            "--chatter" => {
                args.chatter =
                    value("--chatter")?.parse().map_err(|_| "--chatter quer um número de segundos".to_owned())?;
            }
            "--data" => args.data = Some(PathBuf::from(value("--data")?)),
            "--verbose" => args.verbose = true,
            "--open" => {
                let text = value("--open")?;
                let (list, chat) = match text.split_once(':') {
                    Some((list, chat)) => (list, Some(chat)),
                    None => (text.as_str(), None),
                };
                let number =
                    |part: &str| part.parse::<usize>().map_err(|_| format!("--open: \"{part}\" não é uma posição"));
                args.options.open = Some((number(list)?, chat.map(number).transpose()?));
            }
            "--dialog" => {
                args.options.dialog = Some(match value("--dialog")?.as_str() {
                    "adicionar" | "add" => Dialog::Add,
                    "gerenciar" | "manage" => Dialog::Manage,
                    "editar" | "edit" => Dialog::Edit,
                    "remover" | "remove" => Dialog::Remove,
                    "configuracoes" | "settings" => Dialog::Settings,
                    other => {
                        return Err(format!(
                            "--dialog: \"{other}\" não é adicionar, gerenciar, editar, remover nem configuracoes"
                        ));
                    }
                });
            }
            "--show" => {
                args.options.show = match value("--show")?.as_str() {
                    "tudo" | "all" => Show::Everything,
                    "nao-lidas" | "não-lidas" | "unread" => Show::Unread,
                    "grupos" | "groups" => Show::Groups,
                    "comunidades" | "communities" => Show::Communities,
                    other => return Err(format!("--show: \"{other}\" não é tudo, nao-lidas, grupos nem comunidades")),
                };
            }
            "--search" => args.options.search = Some(value("--search")?),
            "--draft" => args.options.draft = Some(value("--draft")?.replace("\\n", "\n")),
            "--shot" => args.options.shot = Some(PathBuf::from(value("--shot")?)),
            "--shot-after" => {
                args.options.shot_after =
                    value("--shot-after")?.parse().map_err(|_| "--shot-after quer um número de segundos".to_owned())?;
            }
            "--scroll-top" => {
                args.options.scroll_top = Some(
                    value("--scroll-top")?.parse().map_err(|_| "--scroll-top quer um número de segundos".to_owned())?,
                );
            }
            "--exit-after" => {
                args.options.exit_after = Some(
                    value("--exit-after")?.parse().map_err(|_| "--exit-after quer um número de segundos".to_owned())?,
                );
            }
            "--play" => {
                let path = value("--play")?;
                let text = std::fs::read_to_string(&path)
                    .map_err(|error| format!("--play: não consegui ler \"{path}\": {error}"))?;
                args.options.play = Some(Play::parse(&text).map_err(|error| format!("--play: {error}"))?);
            }
            "--float" => args.float = true,
            "--at" => args.at = Some(pair(&value("--at")?, "--at")?),
            "--size" => args.size = Some(pair(&value("--size")?, "--size")?),
            "--theme" => {
                let word = value("--theme")?;
                args.theme = Some(
                    theme::Look::from_word(&word)
                        .ok_or_else(|| format!("--theme: \"{word}\" não é sistema, claro, escuro nem futurista"))?,
                );
            }
            other if link::is_link(other) => args.links.push(other.to_owned()),
            other => return Err(format!("opção desconhecida: {other} (veja --help)")),
        }
    }
    Ok(Some(args))
}

/// Logs go to stderr and, when the window runs on real accounts, to a file as well
/// (`~/Library/Logs/ZapSpace/zapspace.log` on macOS, `%LOCALAPPDATA%\ZapSpace\Logs\zapspace.log`
/// on Windows, `~/.local/state/zapspace/zapspace.log` on Linux): started from the Finder or the Start menu there is no stderr to
/// read, and "it gave an error" has to be answerable. Our own crates log warnings and
/// everything else too, so a dependency does not get to print identifiers unless the user
/// asks for `--verbose`. No log line carries what a message says.
fn init_logging(verbose: bool, to_file: bool) {
    let (ours, others) =
        if verbose { (LevelFilter::DEBUG, LevelFilter::INFO) } else { (LevelFilter::WARN, LevelFilter::WARN) };
    let filter = || Targets::new().with_default(others).with_target("zapspace", ours);
    let screen = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .without_time()
        .with_target(false)
        .with_filter(filter());
    let file = to_file.then(log_file).flatten().map(|file| {
        tracing_subscriber::fmt::layer()
            .with_writer(std::sync::Mutex::new(file))
            .with_ansi(false)
            .with_target(false)
            .with_filter(filter())
    });
    tracing_subscriber::registry().with(screen).with(file).init();
}

/// The log file, started afresh once it has grown past a megabyte.
fn log_file() -> Option<std::fs::File> {
    let folder = if cfg!(windows) {
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("ZapSpace").join("Logs")
    } else if cfg!(target_os = "macos") {
        PathBuf::from(std::env::var_os("HOME")?).join("Library/Logs/ZapSpace")
    } else {
        // `$XDG_STATE_HOME`, where logs belong, when it is set to a real path.
        let state = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).filter(|path| path.is_absolute());
        let state = match state {
            Some(state) => state,
            None => PathBuf::from(std::env::var_os("HOME")?).join(".local/state"),
        };
        state.join("zapspace")
    };
    std::fs::create_dir_all(&folder).ok()?;
    let path = folder.join("zapspace.log");
    let grown = std::fs::metadata(&path).is_ok_and(|meta| meta.len() > 1024 * 1024);
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(!grown).write(true).truncate(grown);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path).ok()
}

/// Keeps a second copy of the window off the same accounts. The Mac lets an app run once;
/// Windows starts as many copies as it is asked to (a second click on the shortcut, a click
/// on a notification), and two would connect every number twice. The first copy holds a file
/// in the data folder open and shared with nobody, for as long as it runs: a second one
/// cannot open it, and leaves. `Ok(None)` when the file could not be made for another reason:
/// that is no reason not to start.
#[cfg(windows)]
fn only_copy(data: &std::path::Path) -> Result<Option<std::fs::File>, ()> {
    use std::os::windows::fs::OpenOptionsExt as _;
    /// `ERROR_SHARING_VIOLATION`: another process holds the file.
    const IN_USE: i32 = 32;
    if std::fs::create_dir_all(data).is_err() {
        return Ok(None);
    }
    let opened = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(data.join("zapspace.lock"));
    match opened {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.raw_os_error() == Some(IN_USE) => Err(()),
        Err(_) => Ok(None),
    }
}

/// Linux starts as many copies as it is asked to, as Windows does. The first copy holds a
/// lock on a file in the data folder for as long as it runs (the system lets it go when
/// the copy ends, however it ends): a second one cannot take it, and leaves.
#[cfg(target_os = "linux")]
fn only_copy(data: &std::path::Path) -> Result<Option<std::fs::File>, ()> {
    if std::fs::create_dir_all(data).is_err() {
        return Ok(None);
    }
    let Ok(file) =
        std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(data.join("zapspace.lock"))
    else {
        return Ok(None);
    };
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Err(()),
        Err(std::fs::TryLockError::Error(_)) => Ok(None),
    }
}

/// No icon is set on the Mac: the Dock shows the one of the app bundle. The one eframe
/// sets otherwise is its own, and it costs some 7 MiB (decoded, drawn at 1024 pixels and
/// colour matched), for as long as the app runs.
#[cfg(target_os = "macos")]
fn window_icon() -> egui::IconData {
    egui::IconData::default()
}

/// Windows takes the taskbar button's and the title bar's icon from the window: a small
/// one, already decoded (64 by 64, red-green-blue-alpha), weighs 16 KiB. So does Linux
/// under X11; under Wayland the desktop takes it from the `.desktop` file instead.
#[cfg(not(target_os = "macos"))]
fn window_icon() -> egui::IconData {
    egui::IconData { rgba: include_bytes!("../assets/icon-64.rgba").to_vec(), width: 64, height: 64 }
}

/// Where the news of a newer version comes from in this run, and where what is about it is
/// kept. The demonstration asks nobody, unless it is told to pretend a version is out.
///
/// `ZAPSPACE_UPDATE_AS=<version>` makes the program take itself for that version and ask
/// GitHub even in the demonstration: it is how updating is tried end to end, with a copy
/// of the application and no real account.
fn update_setup(args: &Args) -> updater::Setup {
    let data = || args.data.clone().unwrap_or_else(zapspace_core::default_data_dir);
    let tried_as = std::env::var("ZAPSPACE_UPDATE_AS").ok().and_then(|word| update::Version::parse(&word));
    let source = match (args.pretend_update, tried_as, args.demo) {
        (Some(version), _, _) => updater::Source::Pretend(version),
        (None, Some(_), _) | (None, None, false) => updater::Source::GitHub,
        (None, None, true) => updater::Source::Off,
    };
    updater::Setup {
        source,
        running: tried_as.unwrap_or_else(update::Version::running),
        // The demonstration keeps nothing.
        dismissed: (!args.demo).then(|| data().join("atualizacao-dispensada")),
        folder: if args.demo { std::env::temp_dir().join("zapspace-atualizacao") } else { data().join("atualizacao") },
    }
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(Some(args)) => args,
        Ok(None) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    init_logging(args.verbose, !args.demo);

    // Real accounts are opened by one copy at a time (see `only_copy`).
    #[cfg(any(windows, target_os = "linux"))]
    let _only = if args.demo {
        None
    } else {
        let data = args.data.clone().unwrap_or_else(zapspace_core::default_data_dir);
        match only_copy(&data) {
            Ok(lock) => {
                // A link given to a second copy comes to this one through the data folder.
                link::watch_drop(data);
                lock
            }
            Err(()) => {
                tracing::warn!("ZapSpace is already open: this copy goes away");
                link::leave(&data, &args.links);
                return ExitCode::SUCCESS;
            }
        }
    };

    // The engine wakes the window through this cell, which the window fills in
    // as soon as it exists.
    let context: Arc<OnceLock<egui::Context>> = Arc::default();
    let wake: Wake = {
        let context = context.clone();
        Arc::new(move || {
            if let Some(context) = context.get() {
                watch::woken();
                context.request_repaint();
            }
        })
    };

    let mode = if args.demo {
        Mode::Demo {
            chatter: (args.chatter > 0.0).then(|| Duration::from_secs_f64(args.chatter)),
            scene: args.scene,
            history: args.history,
        }
    } else {
        Mode::Real { data: args.data.clone() }
    };
    let (engine, workspace, inbox) = match Engine::start(mode, wake) {
        Ok(started) => started,
        Err(error) => {
            eprintln!("Não consegui abrir o ZapSpace: {error}");
            return ExitCode::FAILURE;
        }
    };
    let control = engine.control();
    let mut model = Model::new(workspace, Clock::system());
    // The demo talks to nobody: its calls open no microphone and make no sound.
    model.pretend_sound = args.demo;

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("ZapSpace")
        // On Linux, the name the desktop matches with `zapspace.desktop` (its icon, its
        // place in the dock); elsewhere it is not used.
        .with_app_id("zapspace")
        .with_icon(window_icon())
        .with_inner_size(args.size.unwrap_or([1180.0, 760.0]))
        .with_min_inner_size([760.0, 480.0]);
    if args.float {
        viewport = viewport.with_always_on_top();
    }
    if let Some(at) = args.at {
        viewport = viewport.with_position(at);
    }
    let native = eframe::NativeOptions { viewport, ..Default::default() };
    let theme = args.theme;
    // The look chosen in the window is kept beside the accounts; the demo keeps nothing.
    let kept = theme::keep_in(
        (!args.demo).then(|| args.data.clone().unwrap_or_else(zapspace_core::default_data_dir).join("aparencia")),
    );
    let updates = updater::Updater::start(update_setup(&args));
    let options = args.options;
    for url in args.links {
        link::arrived(url);
    }
    // Before the window: the link the Mac started the app with arrives while it starts.
    link::listen();
    let outcome = eframe::run_native(
        "ZapSpace",
        native,
        Box::new(move |creation| {
            let _ = context.set(creation.egui_ctx.clone());
            watch::start();
            link::attach(&creation.egui_ctx);
            link::listen();
            fonts::install(&creation.egui_ctx);
            theme::use_look(&creation.egui_ctx, theme.unwrap_or(kept));
            Ok(Box::new(ZapApp::new(model, inbox, control, updates, options)))
        }),
    );

    // The window is gone: disconnect every account cleanly before leaving.
    engine.shutdown();
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("A janela fechou com erro: {error}");
            ExitCode::FAILURE
        }
    }
}
