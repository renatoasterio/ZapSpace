//! Small helpers for talking to a terminal.

use std::io::{self, BufRead as _, Write as _};
use std::process::{Command, Stdio};

use qrcode::QrCode;
use qrcode::render::unicode::Dense1x2;
use tracing_subscriber::Layer as _;
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;
use zapspace_core::{AccountHandle, Event, KeyProvider, Workspace};
use zapspace_model::{AccountId, BlockReason, Jid, LinkState, LoginProblem, Rgb};
use zeroize::Zeroizing;

/// Colours handed to accounts in the order they are added.
pub const PALETTE: [Rgb; 6] = [
    Rgb(0x25, 0xd3, 0x66),
    Rgb(0x34, 0xb7, 0xf1),
    Rgb(0xa2, 0x59, 0xff),
    Rgb(0xff, 0x9f, 0x1c),
    Rgb(0xff, 0x5c, 0x5c),
    Rgb(0x1f, 0xbf, 0xb4),
];

/// Logs go to stderr, so what a command prints can be piped. Our own crates log
/// at INFO (WARN for a command that tells its own story) and everything else at
/// WARN: a dependency does not get to print identifiers unless the user asks for
/// `--verbose`.
pub fn init_logging(verbose: bool, quiet: bool) {
    let (ours, others) = match (verbose, quiet) {
        (true, _) => (LevelFilter::DEBUG, LevelFilter::INFO),
        (false, true) => (LevelFilter::WARN, LevelFilter::WARN),
        (false, false) => (LevelFilter::INFO, LevelFilter::WARN),
    };
    let filter = Targets::new().with_default(others).with_target("zapspace", ours);
    let layer = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .without_time()
        .with_target(false)
        .with_filter(filter);
    tracing_subscriber::registry().with(layer).init();
}

/// Where a real installation keeps its files. The window uses the same folder.
pub use zapspace_core::default_data_dir;

/// The key store for real accounts. The window asks for the same item.
#[cfg(any(target_os = "macos", windows, target_os = "linux"))]
pub fn real_keys() -> Result<Box<dyn KeyProvider>, String> {
    Ok(Box::new(zapspace_core::SystemKeys::for_app()))
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
pub fn real_keys() -> Result<Box<dyn KeyProvider>, String> {
    Err("o armazenamento de chaves do sistema só existe para macOS, Windows e Linux por enquanto".into())
}

/// The resident memory of this process in MiB, as `ps` reports it. It counts
/// pages shared with other processes, so it overstates a little.
pub fn rss_mib() -> Option<f64> {
    let output = Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output().ok()?;
    let kib: f64 = String::from_utf8(output.stdout).ok()?.trim().parse().ok()?;
    Some(kib / 1024.0)
}

/// [`rss_mib`] as text, or `?` when `ps` could not say.
pub fn rss_text() -> String {
    rss_mib().map_or_else(|| "?".to_owned(), |mib| format!("{mib:.1} MiB"))
}

pub fn mib(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
}

/// The QR code as text, two rows of modules per line. Terminals with a dark
/// background need the light modules drawn; light ones the opposite.
pub fn qr_text(data: &str, dark_background: bool) -> Option<String> {
    let code = QrCode::new(data.as_bytes()).ok()?;
    let mut renderer = code.render::<Dense1x2>();
    renderer.quiet_zone(true);
    if dark_background {
        renderer.dark_color(Dense1x2::Light).light_color(Dense1x2::Dark);
    }
    Some(renderer.build())
}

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

/// Something the person types in view: a phone number, a public identifier.
pub fn ask(label: &str) -> io::Result<Zeroizing<String>> {
    read_line(label)
}

/// Something that must not stay on the screen nor in the scrollback. A terminal
/// whose echo cannot be turned off is not given the secret at all.
pub fn ask_hidden(label: &str) -> io::Result<Zeroizing<String>> {
    let Some(silence) = Silence::start() else {
        println!("Este terminal não esconde o que é digitado. Faça esta parte pela janela do ZapSpace.");
        return Err(io::Error::new(io::ErrorKind::Unsupported, "the echo cannot be turned off"));
    };
    let answer = read_line(label);
    drop(silence);
    println!();
    answer
}

/// Why the last answer of a login was not taken, for people.
pub fn login_problem_text(problem: LoginProblem) -> String {
    match problem {
        LoginProblem::BadCredentials => "O Telegram não aceitou os dados do aplicativo (api_id e api_hash).".into(),
        LoginProblem::BadPhone => "O Telegram não reconheceu esse número.".into(),
        LoginProblem::Banned => "Esse número foi banido pelo Telegram.".into(),
        LoginProblem::WrongCode => "Código errado.".into(),
        LoginProblem::ExpiredCode => "O código venceu: um novo foi pedido.".into(),
        LoginProblem::WrongPassword => "Senha errada.".into(),
        LoginProblem::Wait(seconds) => format!("Tentativas demais: o Telegram só aceita outra em {seconds} s."),
        LoginProblem::QrFailed => "O QR code não foi lido a tempo.".into(),
        LoginProblem::Failed => "Não foi possível falar com o Telegram.".into(),
    }
}

/// What a link state means, for people.
pub fn link_text(state: &LinkState) -> String {
    match state {
        LinkState::NotLinked => "não vinculada".into(),
        LinkState::Pairing(zapspace_model::PairingPrompt::Qr(_)) => "aguardando a leitura do QR code".into(),
        LinkState::Pairing(zapspace_model::PairingPrompt::Code(_)) => "aguardando o código digitado no celular".into(),
        LinkState::Pairing(zapspace_model::PairingPrompt::Ask(ask)) => match ask.step {
            zapspace_model::LoginStep::Credentials => "aguardando o api_id e o api_hash".into(),
            zapspace_model::LoginStep::Phone => "aguardando o número de telefone".into(),
            zapspace_model::LoginStep::Code { .. } => "aguardando o código de acesso".into(),
            zapspace_model::LoginStep::Password { .. } => "aguardando a senha da verificação em duas etapas".into(),
        },
        LinkState::Connecting => "conectando".into(),
        LinkState::Online => "online".into(),
        LinkState::Reconnecting { attempt } => format!("reconectando (tentativa {attempt})"),
        LinkState::LoggedOut => "desvinculada pelo celular (é preciso vincular de novo)".into(),
        LinkState::Blocked(BlockReason::TemporaryBan) => "restringida temporariamente pelo WhatsApp".into(),
        LinkState::Blocked(BlockReason::ClientOutdated) => "versão do cliente desatualizada".into(),
        LinkState::Blocked(BlockReason::Other(why)) => format!("bloqueada: {why}"),
        LinkState::Stopped => "parada".into(),
    }
}

/// How a chat is called: its name, or else the number it belongs to.
pub fn chat_title(account: &AccountHandle, chat: &Jid) -> String {
    account.archive().chat(chat).ok().flatten().and_then(|chat| chat.name).unwrap_or_else(|| chat.user().to_owned())
}

/// One line for an event worth showing, or `None`. Never includes message text.
pub fn describe(workspace: &Workspace, event: &Event) -> Option<String> {
    let label = |id: AccountId| workspace.account(id).map_or_else(|| "?".to_owned(), |account| account.profile().label);
    match event {
        Event::AccountAdded(profile) => Some(format!("{}: conta adicionada", profile.label)),
        Event::LinkChanged { account, state } => Some(format!("{}: {}", label(*account), link_text(state))),
        Event::HistoryProgress { account, percent } => Some(format!("{}: histórico {percent}%", label(*account))),
        Event::Notify { account, chat, .. } => {
            let handle = workspace.account(*account)?;
            Some(format!("{}: nova mensagem de {}", handle.profile().label, chat_title(&handle, chat)))
        }
        Event::Problem { account, problem } => Some(format!("{}: problema ({problem:?})", label(*account))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_qr_code_is_drawn_for_the_background_it_is_shown_on() {
        let on_dark = qr_text("2@pairing-data", true).unwrap();
        let on_light = qr_text("2@pairing-data", false).unwrap();
        // The quiet zone around the code is made of light modules.
        assert!(on_dark.lines().next().unwrap().contains('█'));
        assert!(!on_light.lines().next().unwrap().contains('█'));
        assert!(on_dark.lines().count() > 10);
    }

    #[test]
    fn states_read_as_sentences() {
        assert_eq!(link_text(&LinkState::Online), "online");
        assert!(link_text(&LinkState::Reconnecting { attempt: 2 }).contains('2'));
        assert!(link_text(&LinkState::Blocked(BlockReason::TemporaryBan)).contains("restringida"));
    }
}
