//! Entering an account, step by step: a code to scan, or the phone number, the code
//! the service sends and the password of an account that asks for one.
//!
//! Every step is a raw request. The library's own login hides what the server said
//! of the code (where it went, how long it is) and has no code to scan at all.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use grammers_client::session::Session as _;
use grammers_client::session::types::{PeerAuth, PeerInfo, UpdateState, UpdatesState};
use grammers_client::{InvocationError, tl};
use tokio::sync::mpsc;
use zapspace_model::{CodeVia, Jid, LinkState, LoginAsk, LoginInput, LoginProblem, LoginStep, PairingPrompt};
use zapspace_wa::{Command, Event, GroupEnd, StatusAudience};
use zeroize::Zeroizing;

use crate::store::{AppKeys, Store};
use crate::wire::{Scan, Wire, flood_wait, is_connection};

/// How many codes are shown before the phone number is asked instead: about ten minutes.
const CODES: u32 = 20;

/// Why entering stopped without the account being in.
#[derive(Debug)]
pub enum End {
    /// The program asked to stop.
    Quit,
    /// The connection failed: another attempt may go through.
    Dropped,
    /// The service does not know the application's values.
    BadKeys,
    /// Other values were typed in the middle of it.
    NewKeys(AppKeys),
}

/// Answers a command the account cannot take right now, so that nobody waits for it.
pub async fn turn_down(command: Command, events: &mpsc::Sender<Event>) {
    match command {
        Command::SendText { chat, id, .. }
        | Command::SendContact { chat, id, .. }
        | Command::SendMedia { chat, id, .. }
        | Command::Forward { chat, id, .. } => {
            let _ = events.send(Event::Rejected { chat, id }).await;
        }
        // A status the user wrote waits for an answer like any other message.
        Command::PostStatus { id, .. } | Command::PostStatusText { id, .. } => {
            let _ = events.send(Event::Rejected { chat: Jid::new(Jid::STATUS), id }).await;
        }
        Command::Edit { chat, id, .. } | Command::Revoke { chat, id } | Command::Remove { chat, id, .. } => {
            let _ = events.send(Event::ChangeRefused { chat, id }).await;
        }
        Command::Fetch { reply, .. } => {
            let _ = reply.send(Err(zapspace_model::FetchError::Offline));
        }
        Command::FetchAvatar { reply, .. } => {
            let _ = reply.send(Err(()));
        }
        Command::FindNumber { reply, .. } => {
            let _ = reply.send(Err(()));
        }
        Command::DeleteChat { reply, .. }
        | Command::SetChat { reply, .. }
        | Command::ChangeSetting { reply, .. }
        | Command::SaveFolder { reply, .. }
        | Command::DeleteFolder { reply, .. }
        | Command::FolderChat { reply, .. } => {
            let _ = reply.send(false);
        }
        Command::EndGroup { reply, .. } => {
            let _ = reply.send(GroupEnd::default());
        }
        Command::Settings { reply } => {
            let _ = reply.send(Err(()));
        }
        Command::GroupMembers { reply, .. } => {
            let _ = reply.send(Err(()));
        }
        Command::ChangeGroup { reply, .. } => {
            let _ = reply.send(Err(zapspace_wa::GroupRefusal::Failed));
        }
        Command::Catalog { reply } => {
            let _ = reply.send(Err(zapspace_wa::CatalogRefusal::NotAllowed));
        }
        Command::StatusAudience { reply } => {
            let _ = reply.send(StatusAudience::Unsupported);
        }
        other => other.not_here(),
    }
}

/// The next thing typed or chosen at a login screen. Everything else is turned down.
async fn hear(commands: &mut mpsc::Receiver<Command>, events: &mpsc::Sender<Event>) -> Result<LoginInput, End> {
    loop {
        match commands.recv().await {
            None | Some(Command::Shutdown | Command::Logout) => return Err(End::Quit),
            Some(Command::Login(input)) => return Ok(input),
            Some(other) => turn_down(other, events).await,
        }
    }
}

async fn show(events: &mpsc::Sender<Event>, prompt: PairingPrompt) -> Result<(), End> {
    events.send(Event::State(LinkState::Pairing(prompt))).await.map_err(|_| End::Quit)
}

async fn ask(
    events: &mpsc::Sender<Event>,
    step: &LoginStep,
    problem: Option<LoginProblem>,
    busy: bool,
) -> Result<(), End> {
    show(events, PairingPrompt::Ask(LoginAsk { step: step.clone(), problem, busy })).await
}

/// Asks for the application's values until two that look like them are typed. Whether
/// the service knows them is only found out by using them.
pub async fn ask_keys(
    commands: &mut mpsc::Receiver<Command>,
    events: &mpsc::Sender<Event>,
    mut problem: Option<LoginProblem>,
) -> Result<AppKeys, End> {
    loop {
        ask(events, &LoginStep::Credentials, problem.take(), false).await?;
        let LoginInput::Credentials(typed) = hear(commands, events).await? else { continue };
        ask(events, &LoginStep::Credentials, None, true).await?;
        match AppKeys::parse(typed.expose()) {
            Some(keys) => return Ok(keys),
            None => problem = Some(LoginProblem::BadCredentials),
        }
    }
}

/// A request the server may answer with "ask the other datacenter".
async fn at_home<W, R>(wire: &W, request: &R) -> Result<R::Return, InvocationError>
where
    W: Wire,
    R: tl::RemoteCall + Send + Sync + 'static,
    R::Return: Send + 'static,
{
    match wire.invoke(request).await {
        Err(InvocationError::Rpc(error)) if error.code == 303 => {
            let Some(dc) = error.value.and_then(|dc| i32::try_from(dc).ok()) else {
                return Err(InvocationError::Rpc(error));
            };
            wire.move_home(dc).await?;
            wire.invoke(request).await
        }
        other => other,
    }
}

/// What an error means to somebody who is entering.
enum Trouble {
    Problem(LoginProblem),
    End(End),
}

fn trouble(error: &InvocationError) -> Trouble {
    if is_connection(error) {
        return Trouble::End(End::Dropped);
    }
    if let Some(seconds) = flood_wait(error) {
        return Trouble::Problem(LoginProblem::Wait(seconds));
    }
    let named = |names: &[&str]| names.iter().any(|name| error.is(name));
    if named(&["API_ID_INVALID", "API_ID_PUBLISHED_FLOOD"]) {
        return Trouble::End(End::BadKeys);
    }
    Trouble::Problem(if named(&["PHONE_NUMBER_INVALID", "PHONE_NUMBER_UNOCCUPIED"]) {
        LoginProblem::BadPhone
    } else if named(&["PHONE_NUMBER_BANNED"]) {
        LoginProblem::Banned
    } else if named(&["PHONE_CODE_INVALID", "PHONE_CODE_EMPTY"]) {
        LoginProblem::WrongCode
    } else if named(&["PHONE_CODE_EXPIRED"]) {
        LoginProblem::ExpiredCode
    } else if named(&["PASSWORD_HASH_INVALID", "SRP_ID_INVALID", "SRP_PASSWORD_CHANGED"]) {
        LoginProblem::WrongPassword
    } else {
        LoginProblem::Failed
    })
}

/// Where the login stands.
enum Step {
    Qr,
    Phone,
    Code { phone: String, hash: String, asked: LoginStep },
    Password { info: Box<tl::types::account::Password> },
    In,
}

/// The base 64 of addresses, without the padding.
fn base64url(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let group = chunk.iter().fold(0u32, |group, byte| group << 8 | u32::from(*byte)) << (8 * (3 - chunk.len()));
        for index in 0..=chunk.len() {
            text.push(LETTERS[(group >> (18 - 6 * index) & 0x3f) as usize] as char);
        }
    }
    text
}

/// How long a code to scan stays on screen.
fn time_left(expires: i32) -> Duration {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs() as i64);
    Duration::from_secs((i64::from(expires) - now).clamp(5, 60) as u64)
}

fn sent_code(sent: &tl::types::auth::SentCode) -> (CodeVia, Option<u8>) {
    use tl::enums::auth::SentCodeType as Kind;
    let (via, length) = match &sent.r#type {
        Kind::App(code) => (CodeVia::App, Some(code.length)),
        Kind::Sms(code) => (CodeVia::Sms, Some(code.length)),
        Kind::FragmentSms(code) => (CodeVia::Sms, Some(code.length)),
        Kind::FirebaseSms(code) => (CodeVia::Sms, Some(code.length)),
        Kind::SmsWord(_) | Kind::SmsPhrase(_) => (CodeVia::Sms, None),
        Kind::Call(code) => (CodeVia::Call, Some(code.length)),
        Kind::MissedCall(code) => (CodeVia::Call, Some(code.length)),
        Kind::FlashCall(_) => (CodeVia::Call, None),
        Kind::EmailCode(code) => (CodeVia::Email, Some(code.length)),
        Kind::SetUpEmailRequired(_) => (CodeVia::Other, None),
    };
    (via, length.and_then(|length| u8::try_from(length).ok()).filter(|length| *length > 0))
}

/// Asks the server who the account is. Also how a kept session is found to be good.
pub async fn who_am_i<W: Wire>(wire: &W) -> Result<tl::types::User, InvocationError> {
    let request = tl::functions::users::GetUsers { id: vec![tl::enums::InputUser::UserSelf] };
    match wire.invoke(&request).await?.into_iter().next() {
        Some(tl::enums::User::User(user)) => Ok(user),
        _ => Err(InvocationError::Dropped("the server did not say who the account is")),
    }
}

/// What the library does at the end of its own logins: remember who the account is
/// and where its updates start.
async fn settle<W: Wire>(wire: &W, store: &Store) -> Result<tl::types::User, InvocationError> {
    let session = |error| InvocationError::Session(Box::new(error));
    let user = who_am_i(wire).await?;
    store
        .cache_peer(PeerInfo::User {
            id: user.id,
            auth: user.access_hash.map(PeerAuth::from_hash),
            bot: Some(user.bot),
            is_self: Some(true),
        })
        .await
        .map_err(session)?;
    if let Ok(tl::enums::updates::State::State(state)) = wire.invoke(&tl::functions::updates::GetState {}).await {
        let state =
            UpdatesState { pts: state.pts, qts: state.qts, date: state.date, seq: state.seq, channels: Vec::new() };
        store.set_update_state(UpdateState::All(state)).await.map_err(session)?;
    }
    Ok(user)
}

/// Takes the account in: shows a code to scan first, and asks what has to be typed
/// when the user would rather type. Returns who the account is.
pub async fn enter<W: Wire>(
    wire: &W,
    store: &Store,
    keys: &AppKeys,
    commands: &mut mpsc::Receiver<Command>,
    events: &mpsc::Sender<Event>,
) -> Result<tl::types::User, End> {
    let mut step = Step::Qr;
    let mut problem: Option<LoginProblem> = None;
    // The values are kept once the server has taken them for a first request.
    let mut kept = false;
    let mut keep = |store: &Store| {
        if !std::mem::replace(&mut kept, true) {
            let _ = store.set_app_keys(keys);
        }
    };
    macro_rules! fail {
        ($error:expr, $to:expr) => {
            match trouble(&$error) {
                Trouble::End(end) => return Err(end),
                Trouble::Problem(found) => {
                    problem = Some(found);
                    step = $to;
                    continue;
                }
            }
        };
    }
    loop {
        match step {
            Step::In => {
                return match settle(wire, store).await {
                    Ok(user) => Ok(user),
                    Err(_) => Err(End::Dropped),
                };
            }
            Step::Qr => {
                let export = tl::functions::auth::ExportLoginToken {
                    api_id: keys.id,
                    api_hash: keys.hash.to_string(),
                    except_ids: Vec::new(),
                };
                let mut shown = 0;
                let mut answer = at_home(wire, &export).await;
                step = loop {
                    match answer {
                        Ok(tl::enums::auth::LoginToken::Token(token)) => {
                            keep(store);
                            shown += 1;
                            if shown > CODES {
                                problem = Some(LoginProblem::QrFailed);
                                break Step::Phone;
                            }
                            let link = format!("tg://login?token={}", base64url(&token.token));
                            show(events, PairingPrompt::Qr(link)).await?;
                            let until = tokio::time::Instant::now() + time_left(token.expires);
                            let typed = loop {
                                let left = until.saturating_duration_since(tokio::time::Instant::now());
                                tokio::select! {
                                    scan = wire.scanned(left) => match scan {
                                        Scan::Closed => return Err(End::Dropped),
                                        Scan::Seen | Scan::Expired => break None,
                                    },
                                    input = hear(commands, events) => match input? {
                                        LoginInput::Credentials(typed) => break Some(LoginInput::Credentials(typed)),
                                        LoginInput::UsePhone | LoginInput::StartOver => break Some(LoginInput::UsePhone),
                                        // Nothing else is asked while a code is on screen.
                                        _ => {}
                                    },
                                }
                            };
                            match typed {
                                Some(LoginInput::Credentials(typed)) => match AppKeys::parse(typed.expose()) {
                                    Some(keys) => return Err(End::NewKeys(keys)),
                                    None => return Err(End::BadKeys),
                                },
                                Some(_) => break Step::Phone,
                                None => answer = at_home(wire, &export).await,
                            }
                        }
                        Ok(tl::enums::auth::LoginToken::MigrateTo(migrate)) => {
                            keep(store);
                            if wire.move_home(migrate.dc_id).await.is_err() {
                                return Err(End::Dropped);
                            }
                            answer = wire.invoke(&tl::functions::auth::ImportLoginToken { token: migrate.token }).await;
                        }
                        Ok(tl::enums::auth::LoginToken::Success(_)) => {
                            keep(store);
                            break Step::In;
                        }
                        Err(error) if error.is("SESSION_PASSWORD_NEEDED") => {
                            keep(store);
                            match password_info(wire).await {
                                Ok(info) => break Step::Password { info },
                                Err(error) => match trouble(&error) {
                                    Trouble::End(end) => return Err(end),
                                    Trouble::Problem(found) => {
                                        problem = Some(found);
                                        break Step::Phone;
                                    }
                                },
                            }
                        }
                        // A code that ran out between being shown and being asked about.
                        Err(error) if error.is("AUTH_TOKEN_*") && shown < CODES => {
                            shown += 1;
                            answer = at_home(wire, &export).await;
                        }
                        Err(error) => match trouble(&error) {
                            Trouble::End(end) => return Err(end),
                            Trouble::Problem(LoginProblem::Wait(seconds)) => {
                                problem = Some(LoginProblem::Wait(seconds));
                                break Step::Phone;
                            }
                            Trouble::Problem(_) => {
                                problem = Some(LoginProblem::QrFailed);
                                break Step::Phone;
                            }
                        },
                    }
                };
            }
            Step::Phone => {
                ask(events, &LoginStep::Phone, problem.take(), false).await?;
                let typed = match hear(commands, events).await? {
                    LoginInput::Phone(typed) => typed,
                    LoginInput::UseQr => {
                        step = Step::Qr;
                        continue;
                    }
                    LoginInput::Credentials(typed) => {
                        return Err(AppKeys::parse(typed.expose()).map_or(End::BadKeys, End::NewKeys));
                    }
                    _ => continue,
                };
                ask(events, &LoginStep::Phone, None, true).await?;
                let digits: String = typed.chars().filter(char::is_ascii_digit).collect();
                if digits.len() < 8 {
                    problem = Some(LoginProblem::BadPhone);
                    continue;
                }
                let phone = format!("+{digits}");
                let request = tl::functions::auth::SendCode {
                    phone_number: phone.clone(),
                    api_id: keys.id,
                    api_hash: keys.hash.to_string(),
                    settings: tl::types::CodeSettings {
                        allow_flashcall: false,
                        current_number: false,
                        allow_app_hash: false,
                        allow_missed_call: false,
                        allow_firebase: false,
                        logout_tokens: None,
                        token: None,
                        app_sandbox: None,
                        unknown_number: false,
                    }
                    .into(),
                };
                match at_home(wire, &request).await {
                    Ok(tl::enums::auth::SentCode::Code(sent)) => {
                        keep(store);
                        let (via, length) = sent_code(&sent);
                        let asked = LoginStep::Code { sent_to: phone.clone(), via, length };
                        step = Step::Code { phone, hash: sent.phone_code_hash, asked };
                    }
                    Ok(tl::enums::auth::SentCode::Success(_)) => {
                        keep(store);
                        step = Step::In;
                    }
                    // The service wants to be paid to send this number a code: only the
                    // code to scan is left.
                    Ok(tl::enums::auth::SentCode::PaymentRequired(_)) => problem = Some(LoginProblem::Failed),
                    Err(error) => fail!(error, Step::Phone),
                }
            }
            Step::Code { phone, hash, asked } => {
                ask(events, &asked, problem.take(), false).await?;
                let code = match hear(commands, events).await? {
                    LoginInput::Code(code) => code,
                    LoginInput::UseQr => {
                        step = Step::Qr;
                        continue;
                    }
                    LoginInput::UsePhone | LoginInput::StartOver => {
                        step = Step::Phone;
                        continue;
                    }
                    LoginInput::Credentials(typed) => {
                        return Err(AppKeys::parse(typed.expose()).map_or(End::BadKeys, End::NewKeys));
                    }
                    _ => {
                        step = Step::Code { phone, hash, asked };
                        continue;
                    }
                };
                ask(events, &asked, None, true).await?;
                let request = tl::functions::auth::SignIn {
                    phone_number: phone.clone(),
                    phone_code_hash: hash.clone(),
                    phone_code: Some(code.expose().trim().to_owned()),
                    email_verification: None,
                };
                match wire.invoke(&request).await {
                    Ok(tl::enums::auth::Authorization::Authorization(_)) => step = Step::In,
                    // A number that has no account: one is made in the official app.
                    Ok(tl::enums::auth::Authorization::SignUpRequired(_)) => {
                        problem = Some(LoginProblem::BadPhone);
                        step = Step::Phone;
                    }
                    Err(error) if error.is("SESSION_PASSWORD_NEEDED") => match password_info(wire).await {
                        Ok(info) => step = Step::Password { info },
                        Err(error) => fail!(error, Step::Phone),
                    },
                    Err(error) => match trouble(&error) {
                        Trouble::End(end) => return Err(end),
                        // A code that is no longer good has to be asked for again.
                        Trouble::Problem(LoginProblem::ExpiredCode) => {
                            problem = Some(LoginProblem::ExpiredCode);
                            step = Step::Phone;
                        }
                        Trouble::Problem(found) => {
                            problem = Some(found);
                            step = Step::Code { phone, hash, asked };
                        }
                    },
                }
            }
            Step::Password { info } => {
                let asked = LoginStep::Password { hint: info.hint.clone().filter(|hint| !hint.trim().is_empty()) };
                ask(events, &asked, problem.take(), false).await?;
                let password = match hear(commands, events).await? {
                    LoginInput::Password(password) => password,
                    LoginInput::StartOver | LoginInput::UsePhone => {
                        step = Step::Phone;
                        continue;
                    }
                    LoginInput::UseQr => {
                        step = Step::Qr;
                        continue;
                    }
                    LoginInput::Credentials(typed) => {
                        return Err(AppKeys::parse(typed.expose()).map_or(End::BadKeys, End::NewKeys));
                    }
                    _ => {
                        step = Step::Password { info };
                        continue;
                    }
                };
                ask(events, &asked, None, true).await?;
                let typed = Zeroizing::new(password.expose().as_bytes().to_vec());
                match wire.check_password((*info).clone(), typed).await {
                    Ok(true) => step = Step::In,
                    Ok(false) => {
                        problem = Some(LoginProblem::WrongPassword);
                        // What proves a password is good for one try.
                        step = match password_info(wire).await {
                            Ok(info) => Step::Password { info },
                            Err(error) => fail!(error, Step::Password { info }),
                        };
                    }
                    Err(error) => fail!(error, Step::Password { info }),
                }
            }
        }
    }
}

async fn password_info<W: Wire>(wire: &W) -> Result<Box<tl::types::account::Password>, InvocationError> {
    let tl::enums::account::Password::Password(info) = wire.invoke(&tl::functions::account::GetPassword {}).await?;
    Ok(Box::new(info))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::task::JoinHandle;
    use zapspace_model::Secret;

    use super::*;
    use crate::fixtures;
    use crate::wire::testing::{Fake, rpc};

    const ME: i64 = 4242;
    const HASH: &str = "0123456789abcdef0123456789abcdef";

    struct Run {
        wire: Arc<Fake>,
        store: Arc<Store>,
        commands: mpsc::Sender<Command>,
        events: mpsc::Receiver<Event>,
        task: JoinHandle<Result<tl::types::User, End>>,
        _dir: tempfile::TempDir,
    }

    fn token(marker: u8) -> tl::enums::auth::LoginToken {
        tl::types::auth::LoginToken { expires: i32::MAX, token: vec![marker; 8] }.into()
    }

    fn success() -> tl::enums::auth::LoginToken {
        tl::types::auth::LoginTokenSuccess { authorization: fixtures::authorization(fixtures::me(ME)) }.into()
    }

    fn start(script: impl FnOnce(&Fake)) -> Run {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(&dir.path().join("device.db"), &[7; 32]).unwrap());
        let wire = Fake::new();
        wire.on(|_: &tl::functions::users::GetUsers| Ok(vec![fixtures::me(ME).into()]));
        wire.on(|_: &tl::functions::updates::GetState| Ok(fixtures::state()));
        script(&wire);
        let (commands, mut heard) = mpsc::channel(16);
        let (told, events) = mpsc::channel(64);
        let task = tokio::spawn({
            let (wire, store) = (Arc::clone(&wire), Arc::clone(&store));
            async move {
                let keys = AppKeys::parse(&format!("12345:{HASH}")).unwrap();
                enter(&*wire, &store, &keys, &mut heard, &told).await
            }
        });
        Run { wire, store, commands, events, task, _dir: dir }
    }

    impl Run {
        async fn prompt(&mut self) -> PairingPrompt {
            loop {
                let event = tokio::time::timeout(Duration::from_secs(5), self.events.recv())
                    .await
                    .expect("the login says where it stands")
                    .expect("the login goes on");
                match event {
                    Event::State(LinkState::Pairing(PairingPrompt::Ask(ask))) if ask.busy => {}
                    Event::State(LinkState::Pairing(prompt)) => return prompt,
                    other => panic!("not a step of a login: {other:?}"),
                }
            }
        }

        async fn asked(&mut self) -> LoginAsk {
            match self.prompt().await {
                PairingPrompt::Ask(ask) => ask,
                other => panic!("a code to scan where a question was expected: {other:?}"),
            }
        }

        async fn qr(&mut self) -> String {
            match self.prompt().await {
                PairingPrompt::Qr(link) => link,
                other => panic!("a question where a code to scan was expected: {other:?}"),
            }
        }

        async fn type_in(&self, input: LoginInput) {
            self.commands.send(Command::Login(input)).await.unwrap();
        }

        async fn end(self) -> Result<tl::types::User, End> {
            tokio::time::timeout(Duration::from_secs(5), self.task).await.expect("the login ends").unwrap()
        }
    }

    /// Answers with each of `answers` in turn, and with the last one from then on.
    fn in_turn<T: Clone + Send + 'static>(
        answers: Vec<Result<T, (i32, &'static str)>>,
    ) -> impl FnMut() -> Result<T, InvocationError> + Send + 'static {
        let at = AtomicUsize::new(0);
        move || {
            let index = at.fetch_add(1, Ordering::SeqCst).min(answers.len() - 1);
            answers[index].clone().map_err(|(code, name)| rpc(code, name))
        }
    }

    fn sent(length: i32) -> tl::enums::auth::SentCode {
        tl::types::auth::SentCode {
            r#type: tl::types::auth::SentCodeTypeApp { length }.into(),
            phone_code_hash: "hash".to_owned(),
            next_type: None,
            timeout: None,
        }
        .into()
    }

    #[test]
    fn a_token_becomes_a_link_the_phone_reads() {
        assert_eq!(base64url(&[]), "");
        assert_eq!(base64url(&[0xfb]), "-w");
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
        assert_eq!(base64url(&[0xfb, 0xff, 0xfe]), "-__-");
        assert_eq!(base64url(b"any carnal pleas"), "YW55IGNhcm5hbCBwbGVhcw");
    }

    #[tokio::test]
    async fn a_scanned_code_takes_the_account_in() {
        let mut next = in_turn(vec![Ok(token(1)), Ok(success())]);
        let mut run = start(|wire| wire.on(move |_: &tl::functions::auth::ExportLoginToken| next()));
        assert_eq!(run.qr().await, format!("tg://login?token={}", base64url(&[1; 8])));
        run.wire.scan();
        let (wire, store) = (Arc::clone(&run.wire), Arc::clone(&run.store));
        let user = run.end().await.unwrap();
        assert_eq!(user.id, ME);
        // Who the account is and where its updates start are kept, and so are the
        // application's values, now that the server took them.
        assert_eq!(store.me().unwrap(), Some(ME));
        assert_eq!(store.updates_state().await.unwrap().pts, 10);
        assert_eq!(store.app_keys().unwrap().unwrap().id, 12345);
        assert_eq!(wire.asked(), ["ExportLoginToken", "ExportLoginToken", "GetUsers", "GetState"]);
    }

    #[tokio::test]
    async fn a_code_that_runs_out_is_replaced_by_another() {
        let mut next = in_turn(vec![Ok(token(1)), Ok(token(2)), Ok(success())]);
        let mut run = start(|wire| wire.on(move |_: &tl::functions::auth::ExportLoginToken| next()));
        let first = run.qr().await;
        run.wire.expire();
        let second = run.qr().await;
        assert_ne!(first, second);
        run.wire.scan();
        assert!(run.end().await.is_ok());
    }

    #[tokio::test]
    async fn an_account_of_another_datacenter_with_a_password_enters_by_code_to_scan() {
        let mut next =
            in_turn(vec![Ok(token(1)), Ok(tl::types::auth::LoginTokenMigrateTo { dc_id: 4, token: vec![9] }.into())]);
        let mut run = start(|wire| {
            wire.on(move |_: &tl::functions::auth::ExportLoginToken| next());
            wire.on(|request: &tl::functions::auth::ImportLoginToken| {
                assert_eq!(request.token, [9]);
                Err(rpc(401, "SESSION_PASSWORD_NEEDED"))
            });
            wire.on(|_: &tl::functions::account::GetPassword| Ok(fixtures::password(Some("a de sempre"))));
            *wire.password.lock().unwrap() = Some("segredo".to_owned());
        });
        run.qr().await;
        run.wire.scan();
        let ask = run.asked().await;
        assert_eq!(ask.step, LoginStep::Password { hint: Some("a de sempre".to_owned()) });
        assert_eq!(ask.problem, None);
        run.type_in(LoginInput::Password(Secret::new("errada"))).await;
        assert_eq!(run.asked().await.problem, Some(LoginProblem::WrongPassword));
        run.type_in(LoginInput::Password(Secret::new("segredo"))).await;
        let wire = Arc::clone(&run.wire);
        assert!(run.end().await.is_ok());
        assert_eq!(*wire.homes.lock().unwrap(), [4]);
        assert_eq!(wire.count("CheckPassword"), 2);
    }

    #[tokio::test]
    async fn a_phone_number_a_code_and_what_goes_wrong_with_them() {
        let mut codes = in_turn(vec![Err((303, "PHONE_MIGRATE_2")), Ok(sent(5))]);
        let mut sign = in_turn(vec![
            Err((400, "PHONE_CODE_INVALID")),
            Err((420, "FLOOD_WAIT_30")),
            Err((400, "PHONE_CODE_EXPIRED")),
            Ok(fixtures::authorization(fixtures::me(ME))),
        ]);
        let mut run = start(|wire| {
            wire.on(|_: &tl::functions::auth::ExportLoginToken| Ok(token(1)));
            wire.on(move |request: &tl::functions::auth::SendCode| {
                assert_eq!((request.phone_number.as_str(), request.api_id), ("+5511988887777", 12345));
                assert_eq!(request.api_hash, HASH);
                codes()
            });
            wire.on(move |request: &tl::functions::auth::SignIn| {
                assert_eq!(request.phone_code_hash, "hash");
                sign()
            });
        });
        run.qr().await;
        run.type_in(LoginInput::UsePhone).await;
        assert_eq!(run.asked().await.step, LoginStep::Phone);
        // Too short to be a number: nothing is asked of the server.
        run.type_in(LoginInput::Phone("123".to_owned())).await;
        assert_eq!(run.asked().await.problem, Some(LoginProblem::BadPhone));
        assert_eq!(run.wire.count("SendCode"), 0);

        run.type_in(LoginInput::Phone("+55 (11) 98888-7777".to_owned())).await;
        let ask = run.asked().await;
        let code = LoginStep::Code { sent_to: "+5511988887777".to_owned(), via: CodeVia::App, length: Some(5) };
        assert_eq!((ask.step.clone(), ask.problem), (code.clone(), None));
        // The account lives in another datacenter: the request was made again there.
        assert_eq!(*run.wire.homes.lock().unwrap(), [2]);

        run.type_in(LoginInput::Code(Secret::new("00000"))).await;
        let ask = run.asked().await;
        assert_eq!((ask.step, ask.problem), (code.clone(), Some(LoginProblem::WrongCode)));
        run.type_in(LoginInput::Code(Secret::new("11111"))).await;
        let ask = run.asked().await;
        assert_eq!((ask.step, ask.problem), (code, Some(LoginProblem::Wait(30))));
        // A code that is no longer good sends the user back to ask for another.
        run.type_in(LoginInput::Code(Secret::new("22222"))).await;
        let ask = run.asked().await;
        assert_eq!((ask.step, ask.problem), (LoginStep::Phone, Some(LoginProblem::ExpiredCode)));

        run.type_in(LoginInput::Phone("5511988887777".to_owned())).await;
        assert!(matches!(run.asked().await.step, LoginStep::Code { .. }));
        run.type_in(LoginInput::Code(Secret::new(" 33333 "))).await;
        assert_eq!(run.end().await.unwrap().id, ME);
    }

    #[tokio::test]
    async fn a_password_asked_after_the_code() {
        let mut run = start(|wire| {
            wire.on(|_: &tl::functions::auth::ExportLoginToken| Ok(token(1)));
            wire.on(|_: &tl::functions::auth::SendCode| Ok(sent(6)));
            wire.on(|_: &tl::functions::auth::SignIn| Err(rpc(401, "SESSION_PASSWORD_NEEDED")));
            wire.on(|_: &tl::functions::account::GetPassword| Ok(fixtures::password(None)));
            *wire.password.lock().unwrap() = Some("segredo".to_owned());
        });
        run.qr().await;
        run.type_in(LoginInput::UsePhone).await;
        run.asked().await;
        run.type_in(LoginInput::Phone("5511988887777".to_owned())).await;
        run.asked().await;
        run.type_in(LoginInput::Code(Secret::new("123456"))).await;
        assert_eq!(run.asked().await.step, LoginStep::Password { hint: None });
        run.type_in(LoginInput::Password(Secret::new("segredo"))).await;
        assert!(run.end().await.is_ok());
    }

    #[tokio::test]
    async fn values_the_service_does_not_know_end_the_attempt() {
        let run = start(|wire| {
            wire.on(|_: &tl::functions::auth::ExportLoginToken| Err(rpc(400, "API_ID_INVALID")));
        });
        let store = Arc::clone(&run.store);
        assert!(matches!(run.end().await, Err(End::BadKeys)));
        assert!(store.app_keys().unwrap().is_none());
    }

    #[tokio::test]
    async fn a_banned_number_is_told_and_another_may_be_typed() {
        let mut run = start(|wire| {
            wire.on(|_: &tl::functions::auth::ExportLoginToken| Ok(token(1)));
            wire.on(|_: &tl::functions::auth::SendCode| Err(rpc(400, "PHONE_NUMBER_BANNED")));
        });
        run.qr().await;
        run.type_in(LoginInput::UsePhone).await;
        run.asked().await;
        run.type_in(LoginInput::Phone("5511988887777".to_owned())).await;
        let ask = run.asked().await;
        assert_eq!((ask.step, ask.problem), (LoginStep::Phone, Some(LoginProblem::Banned)));
    }

    #[tokio::test]
    async fn other_values_typed_half_way_start_it_over_with_them() {
        let mut run = start(|wire| wire.on(|_: &tl::functions::auth::ExportLoginToken| Ok(token(1))));
        run.qr().await;
        run.type_in(LoginInput::Credentials(Secret::new(format!("777:{HASH}")))).await;
        assert!(matches!(run.end().await, Err(End::NewKeys(keys)) if keys.id == 777));
    }

    #[tokio::test]
    async fn a_lost_connection_ends_the_attempt_for_another_to_be_made() {
        let run = start(|wire| {
            wire.on(|_: &tl::functions::auth::ExportLoginToken| Err(InvocationError::Dropped("gone")));
        });
        assert!(matches!(run.end().await, Err(End::Dropped)));
    }

    #[tokio::test]
    async fn the_server_asking_to_wait_for_a_code_to_scan_falls_back_to_the_phone() {
        let mut run = start(|wire| {
            wire.on(|_: &tl::functions::auth::ExportLoginToken| Err(rpc(420, "FLOOD_WAIT_120")));
        });
        let ask = run.asked().await;
        assert_eq!((ask.step, ask.problem), (LoginStep::Phone, Some(LoginProblem::Wait(120))));
        // Asking for the code to scan again is the user's to do: nothing is retried alone.
        assert_eq!(run.wire.count("ExportLoginToken"), 1);
    }

    #[tokio::test]
    async fn being_told_to_stop_stops_it() {
        let mut run = start(|wire| wire.on(|_: &tl::functions::auth::ExportLoginToken| Ok(token(1))));
        run.qr().await;
        run.commands.send(Command::Shutdown).await.unwrap();
        assert!(matches!(run.end().await, Err(End::Quit)));
    }

    #[tokio::test]
    async fn the_values_are_asked_until_they_look_like_values() {
        let (commands, mut heard) = mpsc::channel(4);
        let (told, mut events) = mpsc::channel(16);
        let task = tokio::spawn(async move { ask_keys(&mut heard, &told, None).await });
        let mut next = async || loop {
            match events.recv().await.unwrap() {
                Event::State(LinkState::Pairing(PairingPrompt::Ask(ask))) if !ask.busy => return ask,
                _ => {}
            }
        };
        assert_eq!(next().await.problem, None);
        commands.send(Command::Login(LoginInput::Credentials(Secret::new("12345:curto")))).await.unwrap();
        assert_eq!(next().await.problem, Some(LoginProblem::BadCredentials));
        commands.send(Command::Login(LoginInput::Credentials(Secret::new(format!(" 12345 : {HASH} "))))).await.unwrap();
        let keys = task.await.unwrap().unwrap();
        assert_eq!((keys.id, keys.hash.as_str()), (12345, HASH));
    }
}
