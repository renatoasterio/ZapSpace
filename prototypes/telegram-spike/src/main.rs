//! Throwaway probes for the Telegram plan. See README.md.

#![deny(unsafe_code)]

mod call;
mod keys;
mod link;
mod probes;
mod store;
mod term;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use link::{Failure, Link};
use probes::Commit;

const HELP: &str = "\
uso: telegram-spike [--data PASTA] <comando>

sem rede:
  link-check              o SQLite embutido é o SQLCipher, e só ele
  credentials             informa (de novo) o api_id e o api_hash

entrar e sair:
  login                   telefone, código e senha de duas etapas
  qr [--light]            QR code (--light para terminal de fundo claro)
  logout                  encerra a sessão e a remove desta pasta

sondas (pedem uma sessão ativa):
  whoami                  o que a sessão guardou
  dialogs [N]             percorre a lista de conversas (todas, ou as N primeiras)
  echo                    envia uma mensagem a si e cronometra o eco
  watch [--seconds N] [--commit each|exit|never] [--quiet]
                          ouve os updates (padrão: 120s, each)
  media [--again]         baixa a mídia mais recente das Mensagens Salvas
  bots                    os teclados dos bots com que a conta já conversa
  bot @nome [--start] [--press]
                          lê os teclados de um bot; aperta um botão
  sponsored @canal        mensagens patrocinadas e postagens de um canal

chamadas de voz e vídeo (versão 10.0.0; use fones de ouvido):
  call @nome [--video] [--fake-camera] [--vp8] [--seconds N]
                          liga para @nome e desliga depois de N segundos (padrão 30);
                          --video faz chamada de vídeo
  answer [--fake-camera] [--vp8] [--wait N] [--seconds N]
                          espera uma chamada por N segundos (padrão 120) e atende;
                          a câmera abre se a chamada for de vídeo
  (--fake-camera troca a câmera por imagens inventadas; --vp8 oferece só VP8,
  sem H.264; imagens do outro lado ficam em <pasta de dados>/chamada-video)
";

fn default_data() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/ZapSpaceTelegramSpike")
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map_or_else(|| home.join(".local/share"), PathBuf::from)
            .join("zapspace-telegram-spike")
    }
}

/// The arguments after the command: flags with or without a value, and the rest.
struct Args(Vec<String>);

impl Args {
    fn flag(&mut self, name: &str) -> bool {
        let found = self.0.iter().position(|arg| arg == name);
        found.map(|index| self.0.remove(index)).is_some()
    }

    fn value(&mut self, name: &str) -> Result<Option<String>, Failure> {
        let Some(index) = self.0.iter().position(|arg| arg == name) else { return Ok(None) };
        self.0.remove(index);
        if index >= self.0.len() {
            return Err(format!("{name} pede um valor").into());
        }
        Ok(Some(self.0.remove(index)))
    }

    fn next(&mut self) -> Option<String> {
        (!self.0.is_empty()).then(|| self.0.remove(0))
    }

    fn done(&self) -> Result<(), Failure> {
        match self.0.first() {
            None => Ok(()),
            Some(extra) => Err(format!("argumento que não conheço: {extra}").into()),
        }
    }
}

fn link_check() -> Result<(), Failure> {
    let (sqlite, cipher) = store::engine()?;
    println!("SQLite {sqlite}");
    println!("SQLCipher {}", cipher.as_deref().unwrap_or("AUSENTE: a sessão não seria cifrada"));
    println!("camada da API embutida na biblioteca: {}", grammers_client::tl::LAYER);
    if cipher.is_none() {
        return Err("o SQLite deste binário não é o SQLCipher".into());
    }
    Ok(())
}

async fn run() -> Result<(), Failure> {
    let mut args = Args(std::env::args().skip(1).collect());
    let data = args.value("--data")?.map_or_else(default_data, PathBuf::from);
    let Some(command) = args.next() else {
        print!("{HELP}");
        return Ok(());
    };

    match command.as_str() {
        "help" | "--help" | "-h" => print!("{HELP}"),
        "link-check" => {
            args.done()?;
            link_check()?;
        }
        "credentials" => {
            args.done()?;
            link::credentials(&*link::open_store(&data)?, true)?;
        }
        "login" => {
            args.done()?;
            let link = Link::connect(&data, false)?;
            let outcome = link.login_phone().await;
            link.close().await;
            outcome?;
        }
        "qr" => {
            let light = args.flag("--light");
            args.done()?;
            let mut link = Link::connect(&data, false)?;
            let outcome = link.login_qr(!light).await;
            link.close().await;
            outcome?;
        }
        "logout" => {
            args.done()?;
            probes::logout(Link::connect(&data, false)?, &data).await?;
        }
        "call" | "answer" => {
            let seconds =
                args.value("--seconds")?.map(|text| text.parse()).transpose().map_err(|_| "--seconds é um número")?;
            let wait = args.value("--wait")?.map(|text| text.parse()).transpose().map_err(|_| "--wait é um número")?;
            let video = call::Video {
                wanted: args.flag("--video"),
                pretend: args.flag("--fake-camera"),
                folder: data.join("chamada-video"),
                only_vp8: args.flag("--vp8"),
            };
            let name = if command == "call" { Some(args.next().ok_or("falta o @nome")?) } else { None };
            args.done()?;
            let mut link = Link::connect(&data, true)?;
            let outcome = match name {
                Some(name) => call::place(&mut link, &name, seconds.unwrap_or(30), &video).await,
                None => call::answer(&mut link, wait.unwrap_or(120), seconds.unwrap_or(120), &video).await,
            };
            link.close().await;
            outcome?;
        }
        "whoami" | "dialogs" | "echo" | "watch" | "media" | "bots" | "bot" | "sponsored" => {
            // Everything is understood before the store is opened or anything
            // is sent: a mistyped flag must not cost a connection.
            let probe = Probe::parse(&command, &mut args)?;
            let mut link = Link::connect(&data, true)?;
            let outcome = probe.run(&mut link, &data).await;
            link.close().await;
            outcome?;
        }
        other => return Err(format!("comando que não conheço: {other}\n\n{HELP}").into()),
    }
    Ok(())
}

enum Probe {
    Whoami,
    Dialogs { limit: usize },
    Echo,
    Watch { seconds: u64, mode: Commit, quiet: bool },
    Media { again: bool },
    Bots,
    Bot { name: String, start: bool, press: bool },
    Sponsored { name: String },
}

impl Probe {
    fn parse(command: &str, args: &mut Args) -> Result<Self, Failure> {
        let probe = match command {
            "whoami" => Self::Whoami,
            "dialogs" => {
                let limit = args.next().map(|text| text.parse()).transpose().map_err(|_| "N é um número")?;
                Self::Dialogs { limit: limit.unwrap_or(usize::MAX) }
            }
            "echo" => Self::Echo,
            "watch" => {
                let seconds = args
                    .value("--seconds")?
                    .map(|text| text.parse())
                    .transpose()
                    .map_err(|_| "--seconds é um número")?;
                let mode = match args.value("--commit")?.as_deref() {
                    None | Some("each") => Commit::Each,
                    Some("exit") => Commit::Exit,
                    Some("never") => Commit::Never,
                    Some(_) => return Err("--commit é each, exit ou never".into()),
                };
                Self::Watch { seconds: seconds.unwrap_or(120), mode, quiet: args.flag("--quiet") }
            }
            "media" => Self::Media { again: args.flag("--again") },
            "bots" => Self::Bots,
            "bot" => {
                let (start, press) = (args.flag("--start"), args.flag("--press"));
                Self::Bot { name: args.next().ok_or("falta o @nome do bot")?, start, press }
            }
            "sponsored" => Self::Sponsored { name: args.next().ok_or("falta o @nome do canal")? },
            _ => unreachable!("only called with the commands above"),
        };
        args.done()?;
        Ok(probe)
    }

    async fn run(self, link: &mut Link, data: &Path) -> Result<(), Failure> {
        match self {
            Self::Whoami => probes::whoami(link).await,
            Self::Dialogs { limit } => probes::dialogs(link, limit).await,
            Self::Echo => probes::echo(link).await,
            Self::Watch { seconds, mode, quiet } => probes::watch(link, seconds, mode, quiet).await,
            Self::Media { again } => probes::media(link, data, again).await,
            Self::Bots => probes::bots(link).await,
            Self::Bot { name, start, press } => probes::bot(link, &name, start, press).await,
            Self::Sponsored { name } => probes::sponsored(link, &name).await,
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("erro: {error}");
            ExitCode::FAILURE
        }
    }
}
