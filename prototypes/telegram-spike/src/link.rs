//! The connection and the two ways of signing in.
//!
//! Both logins go through raw calls on purpose: the library's own
//! `request_login_code` panics on answers it does not expect and hides what the
//! server said about the code (where it was sent, how long it is), and it has
//! no QR login at all. What is done here by hand is what the adapter will do.

use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use grammers_client::client::PasswordToken;
use grammers_client::sender::{ConnectionParams, NoRetries, SenderPoolHandle};
use grammers_client::session::Session as _;
use grammers_client::session::types::{PeerAuth, PeerId, PeerInfo, UpdateState, UpdatesState};
use grammers_client::session::updates::UpdatesLike;
use grammers_client::{Client, InvocationError, SenderPool, SignInError, tl};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use crate::store::SqlCipherSession;
use crate::{keys, term};

pub type Failure = Box<dyn std::error::Error + Send + Sync>;

const ATTEMPTS: usize = 3;
/// How many codes are drawn before giving up: about five minutes.
const CODES: usize = 10;

/// Opens the encrypted session store of `data`, creating both if needed.
pub fn open_store(data: &Path) -> Result<Arc<SqlCipherSession>, Failure> {
    std::fs::create_dir_all(data)?;
    let key = keys::session_key(data)?;
    Ok(Arc::new(SqlCipherSession::open(&data.join("device.db"), &key)?))
}

/// The API credentials of the person, typed by them and kept in the encrypted
/// store. Never printed, never passed on a command line.
pub fn credentials(store: &SqlCipherSession, ask_again: bool) -> Result<(i32, Zeroizing<String>), Failure> {
    if !ask_again && let (Some(id), Some(hash)) = (store.meta("api_id")?, store.meta("api_hash")?) {
        let id = std::str::from_utf8(&id)?.parse()?;
        let hash = Zeroizing::new(std::str::from_utf8(&hash)?.to_owned());
        return Ok((id, hash));
    }
    println!("Credenciais da API (my.telegram.org → API development tools). Ficam só no arquivo cifrado desta pasta.");
    let id: i32 = term::ask("api_id")?.parse().map_err(|_| "o api_id é um número")?;
    if id <= 0 {
        return Err("o api_id é um número positivo".into());
    }
    let hash = term::ask_hidden("api_hash (não aparece ao digitar)")?;
    if hash.len() != 32 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("o api_hash tem 32 caracteres hexadecimais".into());
    }
    store.set_meta("api_id", id.to_string().as_bytes())?;
    store.set_meta("api_hash", hash.as_bytes())?;
    println!("Credenciais guardadas.");
    Ok((id, hash))
}

pub struct Link {
    pub session: Arc<SqlCipherSession>,
    pub client: Client,
    pub pool: SenderPoolHandle,
    /// What the server pushes. Handed to the update stream by the probes that
    /// have one; read raw by the QR login, which runs before there is a stream.
    pub updates: Option<mpsc::Receiver<UpdatesLike>>,
    api_id: i32,
    api_hash: Zeroizing<String>,
    runner: JoinHandle<()>,
}

impl Link {
    /// `patient` lets the library wait out short flood limits by itself. A
    /// login never does: the person is told and decides.
    pub fn connect(data: &Path, patient: bool) -> Result<Self, Failure> {
        let session = open_store(data)?;
        let (api_id, api_hash) = credentials(&session, false)?;
        let mut params = ConnectionParams {
            device_model: "ZapSpace (protótipo)".to_owned(),
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            // The default (100) drops updates once the reader falls behind.
            updates_channel_capacity: NonZeroUsize::new(4096).expect("not zero"),
            ..Default::default()
        };
        if !patient {
            params.retry_policy = Box::new(NoRetries);
        }
        let SenderPool { runner, handle, updates } =
            SenderPool::with_configuration(Arc::clone(&session), api_id, params);
        let pool = handle.thin.clone();
        let client = Client::new(handle);
        let runner = tokio::spawn(runner.run());
        Ok(Self { session, client, pool, updates: Some(updates), api_id, api_hash, runner })
    }

    pub async fn close(self) {
        self.client.disconnect();
        let _ = tokio::time::timeout(Duration::from_secs(5), self.runner).await;
    }

    /// Makes `dc` the home of the account, as the library does on its own
    /// logins: the old connection is dropped and the next request goes there.
    async fn move_home(&self, dc: i32) -> Result<(), InvocationError> {
        let old = self.session.home_dc_id().map_err(|error| InvocationError::Session(Box::new(error)))?;
        self.pool.disconnect_from_dc(old);
        self.session.set_home_dc_id(dc).await.map_err(|error| InvocationError::Session(Box::new(error)))
    }

    /// A request that the server may answer with "ask the other datacenter".
    async fn invoke_home<R: tl::RemoteCall>(&self, request: &R) -> Result<R::Return, InvocationError> {
        match self.client.invoke(request).await {
            Err(InvocationError::Rpc(error)) if error.code == 303 => {
                let Some(dc) = error.value else { return Err(InvocationError::Rpc(error)) };
                println!("  a conta mora no datacenter {dc}; refazendo o pedido lá");
                self.move_home(dc as i32).await?;
                self.client.invoke(request).await
            }
            other => other,
        }
    }

    /// What the library does at the end of its own logins and keeps private:
    /// remember who the account is and where its updates start.
    async fn complete_login(&self, authorization: tl::types::auth::Authorization) -> Result<(), Failure> {
        let tl::enums::User::User(user) = authorization.user else {
            return Err("o servidor autorizou sem dizer quem é a conta".into());
        };
        self.session
            .cache_peer(PeerInfo::User {
                id: user.id,
                auth: user.access_hash.map(PeerAuth::from_hash),
                bot: Some(user.bot),
                is_self: Some(true),
            })
            .await?;
        if let Ok(tl::enums::updates::State::State(state)) =
            self.client.invoke(&tl::functions::updates::GetState {}).await
        {
            self.session
                .set_update_state(UpdateState::All(UpdatesState {
                    pts: state.pts,
                    qts: state.qts,
                    date: state.date,
                    seq: state.seq,
                    channels: Vec::new(),
                }))
                .await?;
        }
        Ok(())
    }

    async fn finish(&self, authorization: tl::enums::auth::Authorization) -> Result<bool, Failure> {
        match authorization {
            tl::enums::auth::Authorization::Authorization(authorization) => {
                self.complete_login(authorization).await?;
                Ok(true)
            }
            tl::enums::auth::Authorization::SignUpRequired(_) => {
                println!("Este número ainda não tem conta. Crie a conta no aplicativo oficial e tente de novo.");
                Ok(false)
            }
        }
    }

    /// The second step of an account that has one. The library checks the
    /// password and completes the login itself.
    async fn password(&self) -> Result<bool, Failure> {
        let tl::enums::account::Password::Password(info) =
            self.client.invoke(&tl::functions::account::GetPassword {}).await.map_err(explain)?;
        println!("A conta tem verificação em duas etapas (dica cadastrada: {}).", yes_no(info.hint.is_some()));
        let mut token = PasswordToken::new(info);
        for attempt in 1..=ATTEMPTS {
            let password = term::ask_hidden("Senha de duas etapas (não aparece ao digitar)")?;
            match self.client.check_password(token, password.as_bytes()).await {
                Ok(_) => return Ok(true),
                Err(SignInError::InvalidPassword(again)) => {
                    println!("Senha incorreta ({attempt} de {ATTEMPTS}).");
                    token = again;
                }
                Err(SignInError::Other(error)) => return Err(explain(error)),
                Err(other) => return Err(other.to_string().into()),
            }
        }
        Ok(false)
    }

    async fn report(&self, signed_in: bool, started: Instant) -> Result<(), Failure> {
        if !signed_in {
            println!("Não entrou.");
            return Ok(());
        }
        let me = self.session.peer(PeerId::self_user()).await?;
        println!("Entrou em {:.1}s.", started.elapsed().as_secs_f32());
        println!("  datacenter da conta: {}", self.session.home_dc_id()?);
        println!("  datacenters com chave guardada: {:?}", self.session.keyed_dcs()?);
        println!("  a sessão sabe quem é a conta: {}", yes_no(me.is_some()));
        let state = self.session.updates_state().await?;
        println!("  ponto de partida dos updates guardado: {}", yes_no(state.pts > 0));
        Ok(())
    }

    pub async fn login_phone(&self) -> Result<(), Failure> {
        if self.client.is_authorized().await.map_err(explain)? {
            println!("Esta pasta já tem uma sessão ativa. Use `logout` antes de entrar de novo.");
            return Ok(());
        }
        let phone = term::ask("Telefone com o código do país (ex.: +55…)")?;
        let started = Instant::now();
        let request = tl::functions::auth::SendCode {
            phone_number: phone.to_string(),
            api_id: self.api_id,
            api_hash: self.api_hash.to_string(),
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
        let sent = match self.invoke_home(&request).await.map_err(explain)? {
            tl::enums::auth::SentCode::Code(sent) => sent,
            tl::enums::auth::SentCode::Success(success) => {
                let signed_in = self.finish(success.authorization).await?;
                return self.report(signed_in, started).await;
            }
            tl::enums::auth::SentCode::PaymentRequired(_) => {
                println!("O servidor exige pagamento para enviar o código a este número. Entre pelo QR code.");
                return Ok(());
            }
        };
        println!(
            "Código enviado: via {}, {} dígitos, próxima via {}, reenvio em {}.",
            tl_name(&sent.r#type),
            code_length(&sent.r#type).map_or_else(|| "?".to_owned(), |length| length.to_string()),
            sent.next_type.as_ref().map_or("nenhuma", tl_name),
            sent.timeout.map_or_else(|| "?".to_owned(), |seconds| format!("{seconds}s")),
        );

        let mut signed_in = false;
        for attempt in 1..=ATTEMPTS {
            let code = term::ask_hidden("Código recebido (não aparece ao digitar)")?;
            let request = tl::functions::auth::SignIn {
                phone_number: phone.to_string(),
                phone_code_hash: sent.phone_code_hash.clone(),
                phone_code: Some(code.to_string()),
                email_verification: None,
            };
            match self.client.invoke(&request).await {
                Ok(authorization) => {
                    signed_in = self.finish(authorization).await?;
                    break;
                }
                Err(error) if error.is("SESSION_PASSWORD_NEEDED") => {
                    signed_in = self.password().await?;
                    break;
                }
                Err(error) if error.is("PHONE_CODE_INVALID") || error.is("PHONE_CODE_EMPTY") => {
                    println!("Código incorreto ({attempt} de {ATTEMPTS}).");
                }
                Err(error) if error.is("PHONE_CODE_EXPIRED") => {
                    println!("O código expirou. Rode `login` de novo para receber outro.");
                    break;
                }
                Err(error) => return Err(explain(error)),
            }
        }
        self.report(signed_in, started).await
    }

    pub async fn login_qr(&mut self, dark_terminal: bool) -> Result<(), Failure> {
        if self.client.is_authorized().await.map_err(explain)? {
            println!("Esta pasta já tem uma sessão ativa. Use `logout` antes de entrar de novo.");
            return Ok(());
        }
        let mut updates = self.updates.take().ok_or("os updates já têm dono")?;
        let started = Instant::now();
        let stamp = |what: &str| println!("  +{:>5.1}s {what}", started.elapsed().as_secs_f32());
        let export = tl::functions::auth::ExportLoginToken {
            api_id: self.api_id,
            api_hash: self.api_hash.to_string(),
            except_ids: Vec::new(),
        };

        let mut codes = 0;
        let mut answer = self.invoke_home(&export).await;
        let signed_in = loop {
            match answer {
                Ok(tl::enums::auth::LoginToken::Token(token)) => {
                    codes += 1;
                    if codes > CODES {
                        println!("Ninguém leu o código. Rode `qr` de novo quando estiver com o celular.");
                        break false;
                    }
                    let link = format!("tg://login?token={}", term::base64url(&token.token));
                    let picture = term::qr_text(&link, dark_terminal).ok_or("o token não coube num QR code")?;
                    println!(
                        "\nNo celular: Configurações → Dispositivos → Conectar dispositivo. Código {codes} de {CODES}:\n"
                    );
                    println!("{picture}");
                    match wait_for_scan(&mut updates, token.expires).await {
                        Scan::Signalled => stamp("updateLoginToken chegou: o código foi lido"),
                        Scan::Expired { others } => {
                            stamp(&format!(
                                "o código venceu sem aviso ({others} outros updates no intervalo); pedindo outro"
                            ));
                        }
                        Scan::Closed => return Err("a conexão fechou enquanto o código estava na tela".into()),
                    }
                    answer = self.invoke_home(&export).await;
                }
                Ok(tl::enums::auth::LoginToken::MigrateTo(migrate)) => {
                    stamp(&format!("a conta mora no datacenter {}; importando o token lá", migrate.dc_id));
                    self.move_home(migrate.dc_id).await.map_err(explain)?;
                    answer = self.client.invoke(&tl::functions::auth::ImportLoginToken { token: migrate.token }).await;
                }
                Ok(tl::enums::auth::LoginToken::Success(success)) => {
                    stamp("autorizado pelo celular");
                    break self.finish(success.authorization).await?;
                }
                Err(error) if error.is("SESSION_PASSWORD_NEEDED") => {
                    stamp("o celular autorizou; falta a senha de duas etapas");
                    break self.password().await?;
                }
                Err(error) => return Err(explain(error)),
            }
        };
        self.updates = Some(updates);
        self.report(signed_in, started).await
    }
}

enum Scan {
    /// The server said the token was used: the question the spike asks.
    Signalled,
    Expired {
        others: usize,
    },
    Closed,
}

/// Waits for the phone, or for the code on screen to stop being valid.
async fn wait_for_scan(updates: &mut mpsc::Receiver<UpdatesLike>, expires: i32) -> Scan {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs() as i64);
    let wait = (i64::from(expires) - now).clamp(5, 60) as u64;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(wait);
    let mut others = 0;
    loop {
        match tokio::time::timeout_at(deadline, updates.recv()).await {
            Err(_) => return Scan::Expired { others },
            Ok(None) => return Scan::Closed,
            Ok(Some(update)) if mentions_login_token(&update) => return Scan::Signalled,
            Ok(Some(_)) => others += 1,
        }
    }
}

fn mentions_login_token(update: &UpdatesLike) -> bool {
    let is_token = |update: &tl::enums::Update| matches!(update, tl::enums::Update::LoginToken);
    match update {
        UpdatesLike::Updates(tl::enums::Updates::UpdateShort(short)) => is_token(&short.update),
        UpdatesLike::Updates(tl::enums::Updates::Updates(all)) => all.updates.iter().any(is_token),
        UpdatesLike::Updates(tl::enums::Updates::Combined(all)) => all.updates.iter().any(is_token),
        _ => false,
    }
}

fn code_length(kind: &tl::enums::auth::SentCodeType) -> Option<i32> {
    use tl::enums::auth::SentCodeType as Kind;
    match kind {
        Kind::App(code) => Some(code.length),
        Kind::Sms(code) => Some(code.length),
        Kind::Call(code) => Some(code.length),
        Kind::MissedCall(code) => Some(code.length),
        Kind::EmailCode(code) => Some(code.length),
        Kind::FragmentSms(code) => Some(code.length),
        Kind::FirebaseSms(code) => Some(code.length),
        _ => None,
    }
}

pub fn yes_no(value: bool) -> &'static str {
    if value { "sim" } else { "não" }
}

/// The schema name of a value (`auth.sentCodeTypeApp`): says which answer came
/// without printing anything it carries.
pub fn tl_name<T: tl::Serializable>(value: &T) -> &'static str {
    let bytes = value.to_bytes();
    bytes.first_chunk::<4>().map_or("?", |id| tl::name_for_id(u32::from_le_bytes(*id)))
}

/// An error of the server or of the connection, in words. Server errors are
/// names of the protocol (`PHONE_NUMBER_INVALID`) and carry nothing personal.
pub fn explain(error: InvocationError) -> Failure {
    match &error {
        InvocationError::Rpc(rpc) if rpc.code == 420 => {
            let wait = rpc.value.map_or_else(|| "um tempo".to_owned(), |seconds| format!("{seconds}s"));
            format!("o servidor pediu para esperar {wait} ({}). Não tente de novo antes disso.", rpc.name).into()
        }
        InvocationError::Rpc(rpc) if rpc.name == "API_ID_INVALID" => {
            "o servidor recusou as credenciais (API_ID_INVALID). Rode `credentials` para informá-las de novo.".into()
        }
        InvocationError::Rpc(rpc) => format!("o servidor respondeu {} ({})", rpc.name, rpc.code).into(),
        other => format!("falha de conexão: {other}").into(),
    }
}
