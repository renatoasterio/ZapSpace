//! `zapspace demo`: the whole engine against the in-memory WhatsApp.
//!
//! Three pretend accounts are linked, fed a pretend history and then chatted at
//! while the demo writes a message, cuts one connection and looks at what the
//! engine did. No network and no real account is involved, and the keys exist
//! only in this process. The exit status says whether everything held, so it
//! doubles as a smoke test.

use std::error::Error;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::broadcast;
use tokio::time::{sleep, timeout};
use zapspace_core::{AccountHandle, Event, Focus, StaticKeys, Workspace, WorkspaceConfig};
use zapspace_media::image::{Rgb, RgbImage};
use zapspace_media::{Cancel, Intent};
use zapspace_model::{AccountId, ChatFilter, DeliveryStatus, Jid, LinkState, MessageId};
use zapspace_wa::mock::{MockBackend, MockServer, fake_history, spawn_chatter};

use crate::term::{self, PALETTE};

pub struct Options {
    /// How long the live part lasts.
    pub seconds: u64,
    /// Old messages per contact in the pretend history.
    pub history: usize,
    /// How often a pretend contact writes, per account.
    pub every: Duration,
}

const LABELS: [&str; 3] = ["Empresa", "Cliente", "Pessoal"];
const PHONES: [&str; 3] = ["5511900000001", "5511900000002", "5511900000003"];
const CONTACTS: [(&str, &str); 4] = [
    ("Ana Souza", "5511911110001"),
    ("Bruno Lima", "5511911110002"),
    ("Carla Dias", "5511911110003"),
    ("Diego Alves", "5511911110004"),
];

/// What the printer saw, for the final verdict.
#[derive(Default)]
struct Seen {
    notifications: AtomicUsize,
    problems: AtomicUsize,
}

pub async fn run(options: Options) -> Result<bool, Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    println!("ZapSpace demo: 3 contas simuladas, sem rede e sem nenhuma conta real.");
    println!("Dados temporários em {} (apagados ao final; as chaves só existem na memória).", dir.path().display());
    let baseline = term::rss_text();

    let backend = MockBackend::new();
    let workspace =
        Workspace::open(WorkspaceConfig::new(dir.path()), Arc::new(backend.clone()), &StaticKeys::ephemeral()).await?;
    let started = Instant::now();
    let seen = Arc::new(Seen::default());
    let printer = tokio::spawn(print_events(workspace.clone(), workspace.subscribe(), started, seen.clone()));

    let contacts: Vec<(Jid, String)> = CONTACTS
        .iter()
        .map(|(name, number)| (Jid::new(format!("{number}@s.whatsapp.net")), (*name).to_owned()))
        .collect();

    let mut accounts: Vec<(AccountHandle, Arc<MockServer>)> = Vec::new();
    for (index, label) in LABELS.iter().enumerate() {
        let handle = workspace.add_account(label, PALETTE[index], None).await?;
        let server = backend.server(handle.id());
        server.set_profile(PHONES[index], label);
        for (jid, name) in &contacts {
            server.queue_history(fake_history(jid, name, options.history, 30));
        }
        accounts.push((handle, server));
    }

    // The user scans each QR code with the phone.
    for (handle, server) in &accounts {
        wait_state(handle, |state| matches!(state, LinkState::Pairing(_))).await?;
        server.scan();
    }
    for (handle, _) in &accounts {
        wait_state(handle, LinkState::is_online).await?;
    }

    // Wait for the pretend phones to hand over their history.
    let expected = (options.history * contacts.len()) as u64;
    for (handle, _) in &accounts {
        let filled = async {
            while handle.archive().stats().map_or(0, |stats| stats.messages) < expected {
                sleep(Duration::from_millis(50)).await;
            }
        };
        if timeout(Duration::from_secs(30), filled).await.is_err() {
            return Err(format!("{}: o histórico não chegou inteiro em 30 s", handle.profile().label).into());
        }
    }
    let after_history = term::rss_text();

    // The user is looking at the first account; the others stay quiet.
    workspace.set_focus(Focus { account: Some(accounts[0].0.id()), chat: None, window_active: true });
    let chatters: Vec<_> =
        accounts.iter().map(|(_, server)| spawn_chatter(server.clone(), contacts.clone(), options.every)).collect();

    let slice = Duration::from_secs(options.seconds.max(4)) / 4;
    sleep(slice).await;

    // The user writes from the first account.
    let (first, first_server) = &accounts[0];
    let text = "Olá! Esta mensagem é só da demonstração.";
    let sent_id = first.send_text(&contacts[0].0, text);
    // ...and attaches a photo and a document, prepared the way the window does it.
    let attachments = send_attachments(first, first_server, &contacts[0].0, dir.path()).await?;
    sleep(slice).await;

    // The network drops under the second account, which must come back alone.
    // Judged by what the engine reports: it goes through "reconnecting" and ends
    // online again.
    let (second, second_server) = &accounts[1];
    let mut link_events = workspace.subscribe();
    second_server.drop_connection();
    let reconnected = timeout(Duration::from_secs(30), came_back(&mut link_events, second.id())).await.unwrap_or(false);
    sleep(slice * 2).await;

    for chatter in &chatters {
        chatter.abort();
    }
    sleep(Duration::from_millis(400)).await;

    // -- the report -----------------------------------------------------------
    println!();
    println!(
        "{:<10} {:<8} {:>9} {:>10} {:>10}  {:>10}",
        "conta", "estado", "conversas", "mensagens", "não lidas", "arquivo"
    );
    let mut healthy = true;
    for (handle, _) in &accounts {
        let archive = handle.archive();
        let stats = archive.stats()?;
        let chats = archive.chats(ChatFilter::default(), 1000)?;
        let unread = handle.unread();
        let online = handle.link_state().is_online();
        healthy &= online && stats.messages >= expected && chats.len() == contacts.len();
        println!(
            "{:<10} {:<8} {:>9} {:>10} {:>10}  {:>10}",
            handle.profile().label,
            if online { "online" } else { "FORA" },
            chats.len(),
            stats.messages,
            unread.messages,
            term::mib(stats.file_bytes + stats.wal_bytes),
        );
    }

    let delivered = first_server.sent().iter().any(|sent| sent.id == sent_id && sent.text == text);
    let stored = stored_status(first, &contacts[0].0, &sent_id);
    let accepted = matches!(stored, Some(DeliveryStatus::Sent | DeliveryStatus::Delivered | DeliveryStatus::Read));
    println!();
    check("mensagem escrita pelo usuário chegou ao servidor", delivered);
    check("e ficou marcada como enviada no arquivo", accepted);
    check("a foto foi reduzida, enviada e seu arquivo temporário apagado", attachments.photo);
    check("o documento foi enviado com o nome e o tipo certos", attachments.document);
    check("conta cuja rede caiu voltou sozinha", reconnected);
    check("nenhum problema reportado pelo motor", seen.problems.load(Ordering::Relaxed) == 0);
    check("o motor avisou das mensagens novas", seen.notifications.load(Ordering::Relaxed) > 0);
    healthy &= delivered
        && accepted
        && attachments.photo
        && attachments.document
        && reconnected
        && seen.problems.load(Ordering::Relaxed) == 0;

    println!();
    println!(
        "Memória do processo (RSS, ps): início {baseline} | após o histórico {after_history} | agora {}",
        term::rss_text(),
    );
    println!("Não lidas somadas (Dock): {} mensagens", workspace.unread_total().messages);

    workspace.shutdown().await;
    printer.abort();
    println!("Tudo encerrado com calma. {}", if healthy { "Tudo certo." } else { "HOUVE FALHAS (veja acima)." });
    Ok(healthy)
}

/// What came of the attachments the demo sends.
struct Attachments {
    photo: bool,
    document: bool,
}

/// A big picture and a text file go through `zapspace-media` and the engine, the
/// same road as in the window. Judged by what the pretend server received and by
/// what is left on disk.
async fn send_attachments(
    account: &AccountHandle,
    server: &MockServer,
    chat: &Jid,
    scratch: &Path,
) -> Result<Attachments, Box<dyn Error>> {
    let photo = scratch.join("foto-da-demo.png");
    RgbImage::from_fn(2400, 1800, |x, y| Rgb([(x / 10) as u8, (y / 8) as u8, 120])).save(&photo)?;
    let document = scratch.join("relatorio da demo.txt");
    std::fs::write(&document, "Relatório de teste, só da demonstração.\n")?;

    let outbox = account.outbox_dir()?;
    let mut ids = Vec::new();
    for (source, caption) in [(&photo, Some("Foto da demonstração")), (&document, None)] {
        let (from, to) = (source.clone(), outbox.clone());
        let mut media =
            tokio::task::spawn_blocking(move || zapspace_media::prepare(&from, &to, Intent::Auto, &Cancel::new()))
                .await??;
        media.caption = caption.map(str::to_owned);
        ids.push((media.path.clone(), account.send_media(chat, media)));
    }

    let mut done = [false; 2];
    let waiting = async {
        while !done.iter().all(|done| *done) {
            for (index, (file, id)) in ids.iter().enumerate() {
                let accepted = matches!(
                    stored_status(account, chat, id),
                    Some(DeliveryStatus::Sent | DeliveryStatus::Delivered | DeliveryStatus::Read)
                );
                // The file goes after the status, so wait for it too.
                done[index] = accepted && !file.exists();
            }
            sleep(Duration::from_millis(50)).await;
        }
    };
    let finished = timeout(Duration::from_secs(20), waiting).await.is_ok();

    let sent = server.sent_media();
    let photo_ok = finished
        && sent.iter().any(|item| {
            item.id == ids[0].1
                && item.file_len.is_some()
                && item.info.mime == "image/jpeg"
                && item.info.width == 1600
                && item.info.height == 1200
                && item.info.thumbnail.is_some()
        });
    let document_ok = finished
        && sent.iter().any(|item| {
            item.id == ids[1].1
                && item.info.mime == "text/plain"
                && item.info.file_name.as_deref() == Some("relatorio da demo.txt")
        });
    Ok(Attachments { photo: photo_ok, document: document_ok })
}

/// Whether `account` is seen dropping and then coming back online.
async fn came_back(events: &mut broadcast::Receiver<Event>, account: AccountId) -> bool {
    let mut dropped = false;
    loop {
        match events.recv().await {
            Ok(Event::LinkChanged { account: id, state }) if id == account => {
                if matches!(state, LinkState::Reconnecting { .. }) {
                    dropped = true;
                } else if dropped && state.is_online() {
                    return true;
                }
            }
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => return false,
        }
    }
}

fn check(what: &str, ok: bool) {
    println!("  [{}] {what}", if ok { "ok" } else { "FALHOU" });
}

fn stored_status(account: &AccountHandle, chat: &Jid, id: &MessageId) -> Option<DeliveryStatus> {
    account.archive().message(chat, id).ok().flatten().map(|stored| stored.message.status)
}

async fn wait_state(handle: &AccountHandle, wanted: impl Fn(&LinkState) -> bool) -> Result<(), String> {
    let label = handle.profile().label;
    let mut watch = handle.watch_link_state();
    match timeout(Duration::from_secs(20), watch.wait_for(|state| wanted(state))).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(_)) => Err(format!("{label}: a conta foi encerrada")),
        Err(_) => Err(format!("{label}: o estado esperado não chegou em 20 s")),
    }
}

/// Prints what happens, as it happens. The first few alerts are shown and the
/// rest only counted, so the output stays readable.
async fn print_events(workspace: Workspace, mut events: broadcast::Receiver<Event>, started: Instant, seen: Arc<Seen>) {
    const SHOWN_ALERTS: usize = 6;
    loop {
        let event = match events.recv().await {
            Ok(event) => event,
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return,
        };
        match &event {
            Event::Notify { .. } => {
                if seen.notifications.fetch_add(1, Ordering::Relaxed) >= SHOWN_ALERTS {
                    continue;
                }
            }
            Event::Problem { .. } => {
                seen.problems.fetch_add(1, Ordering::Relaxed);
            }
            // The history of every chat reports its progress; the end is enough.
            Event::HistoryProgress { percent, .. } if *percent < 100 => continue,
            _ => {}
        }
        if let Some(line) = term::describe(&workspace, &event) {
            println!("[{:>5.1}s] {line}", started.elapsed().as_secs_f64());
        }
    }
}
