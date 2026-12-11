//! `zapspace link`, `zapspace run` and `zapspace send-file`: the real services.
//!
//! Linking is always done by the user, with their own phone. Nothing here
//! sends anything on its own: `run` only listens, and `send-file` sends the one
//! file it is told to, after showing what it is and asking.

use std::error::Error;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::broadcast;
use tokio::time::{Instant, sleep_until, timeout_at};
use zapspace_core::{AccountHandle, Backends, Event, KeyProvider, StaticKeys, Workspace, WorkspaceConfig};
use zapspace_media::{Cancel, Intent};
use zapspace_model::{
    ChatFilter, CodeVia, DeliveryStatus, Jid, LinkState, LoginAsk, LoginInput, LoginStep, MessageKind, OutgoingMedia,
    PairingPrompt, Secret,
};
use zapspace_tg::TelegramBackend;
use zapspace_wa::whatsapp::WhatsAppBackend;

use crate::term::{self, PALETTE};

/// Where an installation lives and how its keys are protected.
struct Target {
    root: PathBuf,
    keys: Box<dyn KeyProvider>,
    /// Keeps a throwaway folder alive until the command ends.
    _temp: Option<tempfile::TempDir>,
}

fn target(data: Option<PathBuf>, ephemeral: bool) -> Result<Target, Box<dyn Error>> {
    if ephemeral {
        let temp = tempfile::tempdir()?;
        Ok(Target { root: temp.path().to_owned(), keys: Box::new(StaticKeys::ephemeral()), _temp: Some(temp) })
    } else {
        let root = data.unwrap_or_else(term::default_data_dir);
        Ok(Target { root, keys: term::real_keys()?, _temp: None })
    }
}

/// Each account by the service it is of: a Telegram account is never started as a number.
fn backends() -> Backends {
    Backends::new(Arc::new(WhatsAppBackend::new())).with_telegram(Arc::new(TelegramBackend::new()))
}

fn announce(target: &Target) {
    println!("Dados em {}", target.root.display());
    println!("Na primeira vez o macOS cria o item \"ZapSpace\" no Chaveiro e pode pedir permissão.");
}

pub struct LinkOptions {
    pub label: Option<String>,
    /// Digits with country code: asks for a code to type on the phone instead
    /// of showing a QR code.
    pub phone: Option<String>,
    pub data: Option<PathBuf>,
    /// Throwaway data and keys. Only checks that WhatsApp hands out a QR code;
    /// the code is neither shown nor scanned, so nothing gets linked.
    pub ephemeral: bool,
    /// An account of Telegram instead of a number of WhatsApp.
    pub telegram: bool,
    pub light_background: bool,
    /// How long to wait for the user, in seconds.
    pub wait: u64,
}

pub async fn link(options: LinkOptions) -> Result<bool, Box<dyn Error>> {
    let target = target(options.data.clone(), options.ephemeral)?;
    if !options.ephemeral {
        announce(&target);
    }
    let workspace = Workspace::open(WorkspaceConfig::new(&target.root), backends(), &*target.keys).await?;

    let existing = workspace.accounts().len();
    let label = options.label.unwrap_or_else(|| format!("Conta {}", existing + 1));
    let mut events = workspace.subscribe();
    let color = PALETTE[existing % PALETTE.len()];
    let (handle, linked) = if options.telegram {
        let handle = workspace.add_telegram_account(&label, color, None).await?;
        let linked = wait_for_login(&handle, options.phone, options.light_background, options.wait).await;
        (handle, linked)
    } else {
        let handle = workspace.add_account(&label, color, options.phone).await?;
        let linked = wait_for_link(&handle, options.ephemeral, options.light_background, options.wait).await;
        (handle, linked)
    };
    let mut ok = linked;
    if linked && !options.ephemeral {
        let profile = handle.profile();
        println!(
            "Vinculada: {} (+{}). {}",
            profile.push_name.as_deref().unwrap_or("sem nome"),
            profile.phone.as_deref().unwrap_or("?"),
            if options.telegram {
                "Agora o Telegram manda a lista de conversas."
            } else {
                "Agora o celular manda o histórico recente."
            },
        );
        ok = wait_for_history(&handle, &mut events).await;
    }
    println!("Encerrando… (memória do processo: {})", term::rss_text());
    workspace.shutdown().await;
    Ok(ok)
}

/// Shows what the user has to do and waits until the account is online.
async fn wait_for_link(handle: &AccountHandle, ephemeral: bool, light_background: bool, wait: u64) -> bool {
    let deadline = Instant::now() + Duration::from_secs(wait);
    let mut watch = handle.watch_link_state();
    let mut shown: Option<String> = None;
    loop {
        let state = watch.borrow_and_update().clone();
        match &state {
            LinkState::Pairing(PairingPrompt::Qr(data)) if ephemeral => {
                println!(
                    "O WhatsApp entregou um QR code de pareamento ({} caracteres). \
                     Modo --ephemeral: não o exibo e nada é vinculado.",
                    data.len()
                );
                return true;
            }
            LinkState::Pairing(PairingPrompt::Qr(data)) if shown.as_deref() != Some(data) => {
                shown = Some(data.clone());
                println!();
                println!("No celular: WhatsApp > Configurações > Aparelhos conectados > Conectar um aparelho.");
                match term::qr_text(data, !light_background) {
                    Some(qr) => println!("{qr}"),
                    None => println!("(não consegui desenhar o QR code)"),
                }
                println!("O código troca a cada ~20 s; este terminal mostra o novo sozinho.");
            }
            LinkState::Pairing(PairingPrompt::Code(code)) if shown.as_deref() != Some(code) => {
                shown = Some(code.clone());
                println!();
                println!("No celular: WhatsApp > Configurações > Aparelhos conectados > Conectar um aparelho >");
                println!("            Conectar com número de telefone. Digite este código:");
                println!();
                println!("    {code}");
            }
            LinkState::Online => return true,
            LinkState::NotLinked | LinkState::LoggedOut | LinkState::Blocked(_) | LinkState::Stopped => {
                println!("A conta parou: {}.", term::link_text(&state));
                return false;
            }
            _ => {}
        }
        match timeout_at(deadline, watch.changed()).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => return false,
            Err(_) => {
                println!("Tempo esgotado ({wait} s) sem terminar a vinculação.");
                return false;
            }
        }
    }
}

/// What the person typed at a step of entering an account, off the thread that
/// talks to the service: reading the terminal waits for as long as they take.
async fn typed(label: &'static str, hidden: bool) -> Option<zeroize::Zeroizing<String>> {
    let read = move || if hidden { term::ask_hidden(label) } else { term::ask(label) };
    tokio::task::spawn_blocking(read).await.ok()?.ok().filter(|answer| !answer.is_empty())
}

/// Where the service says it sent the code.
fn code_place(via: CodeVia, sent_to: &str) -> String {
    match via {
        CodeVia::App => "O Telegram mandou um código para o aplicativo, em outro aparelho desta conta.".to_owned(),
        CodeVia::Sms => format!("O Telegram mandou um código por SMS para {sent_to}."),
        CodeVia::Call => format!("O Telegram vai ligar para {sent_to} com o código."),
        CodeVia::Email => format!("O Telegram mandou um código para o e-mail {sent_to}."),
        CodeVia::Other => "O Telegram mandou um código.".to_owned(),
    }
}

/// The answer to one question of the service, typed on the terminal. `None` when the
/// person typed nothing, or the terminal is gone: the link is given up.
async fn answer(ask: &LoginAsk, phone: Option<&str>) -> Option<LoginInput> {
    match &ask.step {
        LoginStep::Credentials => {
            println!();
            println!("O Telegram pede os valores do seu próprio aplicativo, criados em https://my.telegram.org");
            println!("(API development tools). Eles ficam guardados, cifrados, só neste computador.");
            let id = typed("api_id", false).await?;
            let hash = typed("api_hash (não aparece na tela)", true).await?;
            Some(LoginInput::Credentials(Secret::new(format!("{}:{}", id.as_str(), hash.as_str()))))
        }
        LoginStep::Phone => match phone {
            // Given on the command line: used once, and asked again if it was not taken.
            Some(phone) if ask.problem.is_none() => Some(LoginInput::Phone(phone.to_owned())),
            _ => Some(LoginInput::Phone(typed("Número de telefone, com o código do país", false).await?.to_string())),
        },
        LoginStep::Code { sent_to, via, .. } => {
            println!();
            println!("{}", code_place(*via, sent_to));
            Some(LoginInput::Code(Secret::new(typed("Código (não aparece na tela)", true).await?.to_string())))
        }
        LoginStep::Password { hint } => {
            println!();
            println!("Esta conta tem verificação em duas etapas.");
            if let Some(hint) = hint {
                println!("Dica da senha: {hint}");
            }
            Some(LoginInput::Password(Secret::new(typed("Senha (não aparece na tela)", true).await?.to_string())))
        }
    }
}

/// Takes an account of Telegram through the steps of entering it, asking on the
/// terminal what the service asks, and waits until the account is online.
async fn wait_for_login(handle: &AccountHandle, phone: Option<String>, light_background: bool, wait: u64) -> bool {
    let patience = Duration::from_secs(wait);
    let mut deadline = Instant::now() + patience;
    let mut watch = handle.watch_link_state();
    let mut shown: Option<String> = None;
    let mut asked_for_phone = false;
    loop {
        let state = watch.borrow_and_update().clone();
        match &state {
            // The code comes first; whoever gave a number wants the other way.
            LinkState::Pairing(PairingPrompt::Qr(_)) if phone.is_some() && !asked_for_phone => {
                asked_for_phone = true;
                handle.login(LoginInput::UsePhone);
            }
            LinkState::Pairing(PairingPrompt::Qr(data)) if shown.as_deref() != Some(data) => {
                shown = Some(data.clone());
                println!();
                println!("No celular: Telegram > Configurações > Dispositivos > Conectar dispositivo desktop.");
                match term::qr_text(data, !light_background) {
                    Some(qr) => println!("{qr}"),
                    None => println!("(não consegui desenhar o QR code)"),
                }
                println!("O código troca sozinho; este terminal mostra o novo.");
            }
            LinkState::Pairing(PairingPrompt::Ask(ask)) if !ask.busy => {
                if let Some(problem) = ask.problem {
                    println!("{}", term::login_problem_text(problem));
                }
                let Some(input) = answer(ask, phone.as_deref()).await else {
                    println!("Nada foi digitado: a vinculação foi deixada de lado.");
                    return false;
                };
                handle.login(input);
                // The time given is for each step, not for all of them.
                deadline = Instant::now() + patience;
                // What is on screen is still the question just answered: wait for the next.
                if watch.changed().await.is_err() {
                    return false;
                }
                continue;
            }
            LinkState::Online => return true,
            LinkState::NotLinked | LinkState::LoggedOut | LinkState::Blocked(_) | LinkState::Stopped => {
                println!("A conta parou: {}.", term::link_text(&state));
                return false;
            }
            _ => {}
        }
        match timeout_at(deadline, watch.changed()).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => return false,
            Err(_) => {
                println!("Tempo esgotado ({wait} s) sem terminar a vinculação.");
                return false;
            }
        }
    }
}

/// The phone sends its recent history right after the link. Disconnecting in
/// the middle of it would lose what has not arrived, so wait until it goes quiet.
async fn wait_for_history(handle: &AccountHandle, events: &mut broadcast::Receiver<Event>) -> bool {
    const QUIET: Duration = Duration::from_secs(15);
    const LIMIT: Duration = Duration::from_secs(180);
    let hard_stop = Instant::now() + LIMIT;
    let mut quiet_until = Instant::now() + QUIET;
    println!("Recebendo o histórico (espero {} s de silêncio, no máximo {} s)…", QUIET.as_secs(), LIMIT.as_secs());
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Ok(event) => {
                    if matches!(event, Event::HistoryProgress { .. } | Event::ChatsChanged { .. } | Event::MessagesChanged { .. }) {
                        quiet_until = (Instant::now() + QUIET).min(hard_stop);
                    }
                    if let Event::HistoryProgress { percent, .. } = event {
                        println!("  histórico {percent}%");
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => quiet_until = (Instant::now() + QUIET).min(hard_stop),
                Err(broadcast::error::RecvError::Closed) => break,
            },
            () = sleep_until(quiet_until) => break,
        }
    }
    let stats = handle.archive().stats();
    let chats = handle.archive().chats(ChatFilter::default(), 1000).map_or(0, |chats| chats.len());
    match stats {
        Ok(stats) => {
            println!(
                "Arquivo criptografado: {} conversas, {} mensagens, {} no disco.",
                chats,
                stats.messages,
                term::mib(stats.file_bytes + stats.wal_bytes)
            );
            true
        }
        Err(error) => {
            println!("Não consegui ler o arquivo da conta: {error}");
            false
        }
    }
}

pub struct RunOptions {
    pub data: Option<PathBuf>,
}

/// Keeps every linked account connected and says what happens. It only
/// listens: nothing is sent and no account shows as online, so the phones keep
/// getting their notifications.
pub async fn run(options: RunOptions) -> Result<bool, Box<dyn Error>> {
    let target = target(options.data, false)?;
    announce(&target);
    let workspace = Workspace::open(WorkspaceConfig::new(&target.root), backends(), &*target.keys).await?;
    let mut events = workspace.subscribe();

    for failed in workspace.failed() {
        println!("{}: não foi possível abrir ({}).", failed.record.label, failed.reason);
    }
    let accounts = workspace.accounts();
    if accounts.is_empty() {
        println!("Nenhuma conta vinculada. Use `zapspace link` primeiro.");
        workspace.shutdown().await;
        return Ok(false);
    }
    for account in &accounts {
        println!("{}: {}", account.profile().label, term::link_text(&account.link_state()));
    }
    println!("{} conta(s) conectada(s). Ctrl-C para sair.", accounts.len());

    let started = std::time::Instant::now();
    // One listener for the whole loop: a Ctrl-C that lands between two
    // iterations must not be missed.
    let mut interrupt = std::pin::pin!(tokio::signal::ctrl_c());
    // The memory of a program that stays open all day is worth watching.
    let mut memory = tokio::time::interval(Duration::from_secs(600));
    memory.tick().await;
    loop {
        tokio::select! {
            _ = &mut interrupt => break,
            _ = memory.tick() => {
                println!("[{:>7.1}s] memória do processo: {}", started.elapsed().as_secs_f64(), term::rss_text());
            }
            event = events.recv() => match event {
                Ok(event) => {
                    if let Event::HistoryProgress { percent, .. } = event
                        && percent < 100
                    {
                        continue;
                    }
                    if let Some(line) = term::describe(&workspace, &event) {
                        println!("[{:>7.1}s] {line}", started.elapsed().as_secs_f64());
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            },
        }
    }
    println!("Encerrando… (memória do processo: {})", term::rss_text());
    workspace.shutdown().await;
    Ok(true)
}

pub struct SendFileOptions {
    pub data: Option<PathBuf>,
    /// The account's name; may be left out when there is only one.
    pub account: Option<String>,
    /// The chat: digits with country code, or a full JID.
    pub to: String,
    pub file: PathBuf,
    pub caption: Option<String>,
    /// Send the file as it is, whatever it is.
    pub as_document: bool,
    /// Make a sticker of the picture.
    pub sticker: bool,
    /// The audio a sticker plays.
    pub sound: Option<PathBuf>,
    /// Send an audio as a voice note.
    pub voice: bool,
    /// Skip the question.
    pub yes: bool,
}

/// Sends one file. The window does the same things, with buttons.
pub async fn send_file(options: SendFileOptions) -> Result<bool, Box<dyn Error>> {
    let chat = chat_jid(&options.to)?;
    let target = target(options.data.clone(), false)?;
    announce(&target);
    let workspace = Workspace::open(WorkspaceConfig::new(&target.root), backends(), &*target.keys).await?;
    let outcome = send_file_with(&workspace, &options, &chat).await;
    workspace.shutdown().await;
    outcome
}

async fn send_file_with(workspace: &Workspace, options: &SendFileOptions, chat: &Jid) -> Result<bool, Box<dyn Error>> {
    let account = pick_account(workspace, options.account.as_deref())?;
    let label = account.profile().label;
    println!("Conta \"{label}\": {}", term::link_text(&account.link_state()));

    // Prepare first (no network needed), so the question below is about the real thing.
    let (source, outbox) = (options.file.clone(), account.outbox_dir()?);
    let intent = if options.as_document { Intent::Document } else { Intent::Auto };
    println!("Preparando o arquivo…");
    let started = std::time::Instant::now();
    let (as_sticker, as_voice, sound) = (options.sticker, options.voice, options.sound.clone());
    let mut media = tokio::task::spawn_blocking(move || {
        let cancel = Cancel::new();
        if as_voice {
            return zapspace_media::voice::prepare(&source, &outbox, &cancel);
        }
        if !as_sticker {
            return zapspace_media::prepare(&source, &outbox, intent, &cancel);
        }
        let sticker = zapspace_media::sticker::from_file(&source, &outbox, &cancel)?;
        let sound = sound.map(|audio| zapspace_media::sticker::prepare_sound(&audio, &outbox, &cancel)).transpose()?;
        zapspace_media::sticker::prepare(&sticker, sound.as_ref(), &outbox)
    })
    .await?
    .map_err(|failure| format!("não consegui preparar o arquivo: {failure}"))?;
    media.caption = options.caption.clone();
    println!("Pronto em {:.1} s: {}", started.elapsed().as_secs_f64(), describe(&media));

    if !options.yes
        && !confirm(&format!("Enviar {} a {} pela conta \"{label}\"? [s/N] ", kind_name(media.kind), options.to)).await
    {
        discard(&media);
        println!("Não enviei nada.");
        return Ok(false);
    }

    let mut watch = account.watch_link_state();
    println!("Esperando a conta ficar online…");
    match timeout_at(Instant::now() + Duration::from_secs(90), watch.wait_for(LinkState::is_online)).await {
        Ok(Ok(_)) => {}
        _ => {
            discard(&media);
            return Err(format!("a conta não ficou online em 90 s ({})", term::link_text(&account.link_state())).into());
        }
    }

    let file = media.path.clone();
    let id = account.send_media(chat, media);
    println!("Enviando…");
    let started = Instant::now();
    let deadline = started + Duration::from_secs(15 * 60);
    let accepted = loop {
        let status = account.archive().message(chat, &id)?.map(|stored| stored.message.status);
        match status {
            Some(DeliveryStatus::Failed) => break false,
            Some(DeliveryStatus::Pending) | None => {}
            Some(_) => break true,
        }
        if Instant::now() >= deadline {
            break false;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };
    if accepted {
        println!("O servidor aceitou em {:.1} s.", started.elapsed().as_secs_f64());
        // Give the engine a moment to finish its bookkeeping, then show it did.
        tokio::time::sleep(Duration::from_millis(500)).await;
        println!("Arquivo temporário {}.", if file.exists() { "AINDA está no disco" } else { "apagado" });
    } else {
        println!("O envio falhou. O arquivo preparado fica guardado por alguns dias, para tentar de novo.");
    }
    Ok(accepted)
}

/// Lets go of a prepared file that will not be sent after all (and of a sticker's sound).
fn discard(media: &OutgoingMedia) {
    let _ = std::fs::remove_file(&media.path);
    if let Some(sound) = media.sound_path() {
        let _ = std::fs::remove_file(sound);
    }
}

fn pick_account(workspace: &Workspace, wanted: Option<&str>) -> Result<AccountHandle, String> {
    // Files go out to a phone number, which is how a WhatsApp chat is addressed.
    let accounts: Vec<AccountHandle> =
        workspace.accounts().into_iter().filter(|account| account.channel().is_whatsapp()).collect();
    match wanted {
        None if accounts.len() == 1 => Ok(accounts[0].clone()),
        None if accounts.is_empty() => Err("nenhuma conta vinculada. Use `zapspace link` primeiro.".into()),
        None => Err("há várias contas: diga qual com --account NOME".into()),
        Some(name) => accounts
            .into_iter()
            .find(|account| account.profile().label.eq_ignore_ascii_case(name))
            .ok_or_else(|| format!("não achei a conta \"{name}\"")),
    }
}

/// `5511999990000`, `+55 (11) 99999-0000` or a full JID.
fn chat_jid(to: &str) -> Result<Jid, String> {
    if to.contains('@') {
        return Ok(Jid::new(to.trim()));
    }
    let digits: String = to.chars().filter(char::is_ascii_digit).collect();
    if !(8..=15).contains(&digits.len()) {
        return Err(format!("--to precisa do número com DDI, de 8 a 15 dígitos (recebi {})", digits.len()));
    }
    Ok(Jid::new(format!("{digits}@s.whatsapp.net")))
}

fn kind_name(kind: MessageKind) -> &'static str {
    match kind {
        MessageKind::Image => "a foto",
        MessageKind::Video => "o vídeo",
        MessageKind::Audio => "o áudio",
        MessageKind::Voice => "a nota de voz",
        MessageKind::Sticker => "a figurinha",
        _ => "o documento",
    }
}

fn describe(media: &OutgoingMedia) -> String {
    let info = &media.info;
    let mut parts = vec![format!("{} ({})", kind_name(media.kind), term::mib(info.size))];
    if info.width > 0 {
        parts.push(format!("{}x{} px", info.width, info.height));
    }
    if info.duration_ms > 0 {
        parts.push(format!("{:.1} s", f64::from(info.duration_ms) / 1000.0));
    }
    if let Some(name) = &info.file_name {
        parts.push(format!("nome \"{name}\""));
    }
    if info.thumbnail.is_some() {
        parts.push("com prévia".into());
    }
    parts.join(", ")
}

async fn confirm(question: &str) -> bool {
    use std::io::Write;
    print!("{question}");
    let _ = std::io::stdout().flush();
    let answer = tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).map(|_| line)
    })
    .await;
    matches!(answer, Ok(Ok(line)) if matches!(line.trim().to_lowercase().as_str(), "s" | "sim" | "y" | "yes"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phone_number_becomes_a_chat_and_nonsense_is_refused() {
        assert_eq!(chat_jid("+55 (11) 99999-0000").unwrap().as_str(), "5511999990000@s.whatsapp.net");
        assert_eq!(chat_jid("5511999990000").unwrap().as_str(), "5511999990000@s.whatsapp.net");
        assert_eq!(chat_jid("120363000000000000@g.us").unwrap().as_str(), "120363000000000000@g.us");
        assert!(chat_jid("123").is_err());
        assert!(chat_jid("abc").is_err());
        assert!(chat_jid("1234567890123456789").is_err());
    }
}
