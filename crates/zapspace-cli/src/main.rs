//! `zapspace`: the headless face of the engine, for developers.
//!
//! * `demo` runs the whole engine on three pretend accounts, with no network
//!   and no real account.
//! * `link` links a real number, with the user's own phone.
//! * `run` keeps the linked accounts connected and prints what happens.
//! * `send-file` sends one photo, video, audio file or document, as the user asks.
//!
//! The windowed app is built on the same engine (`zapspace-core`).
#![forbid(unsafe_code)]

mod demo;
mod live;
mod term;

use std::collections::{HashMap, HashSet};
use std::process::ExitCode;
use std::str::FromStr;
use std::time::Duration;

const USAGE: &str = "\
zapspace: ferramenta de linha de comando do ZapSpace

USO
  zapspace demo [--seconds N] [--history N] [--every-ms N]
      Roda o motor inteiro com 3 contas simuladas, sem rede e sem conta real.
      Sai com erro se algo não se comportar como deveria.

  zapspace link [--label NOME] [--phone DDI+NUMERO] [--data PASTA]
                [--light-background] [--wait SEGUNDOS] [--ephemeral]
      Vincula um número de verdade, com o seu celular: mostra um QR code ou,
      com --phone, um código para digitar no celular. --ephemeral só confere
      que o WhatsApp entrega um QR code, sem exibir nem vincular nada.

  zapspace link --telegram [--label NOME] [--phone DDI+NUMERO] [--data PASTA]
                [--light-background] [--wait SEGUNDOS]
      Vincula uma conta do Telegram, pela API do Telegram. Na primeira vez
      pede o api_id e o api_hash que você cria em my.telegram.org; depois
      mostra um QR code para ler no celular ou, com --phone, pede o código que
      o Telegram manda e, se a conta tiver, a senha da verificação em duas
      etapas. O que é segredo é digitado sem aparecer na tela.

  zapspace run [--data PASTA]
      Mantém as contas vinculadas conectadas e mostra o que acontece.
      Só escuta: não envia nada e nenhuma conta aparece online.

  zapspace send-file --to DDI+NUMERO --file ARQUIVO [--account NOME]
                     [--caption TEXTO] [--document] [--yes] [--data PASTA]
                     [--sticker [--sound AUDIO]] [--voice]
      Envia UM arquivo, a uma conversa, pela conta vinculada: foto, vídeo,
      áudio ou documento, conforme o tipo (--document manda como está, sem
      reduzir nem converter). Mostra o que vai enviar e pergunta antes
      (--yes dispensa a pergunta). Só envia o que você mandar aqui, nada mais.
      --sticker faz da imagem uma figurinha (512 x 512, WebP; um .webp que já
      é figurinha, inclusive animada, vai como está) e --sound põe nela um som
      de até 30 segundos.
      --voice manda um áudio como nota de voz (Opus em Ogg, com a forma de
      onda), em vez de arquivo de áudio.

  --verbose  (em qualquer comando) mais detalhes nos logs, que vão para stderr.
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match start(&args) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(message) => {
            eprintln!("erro: {message}");
            ExitCode::from(2)
        }
    }
}

fn start(args: &[String]) -> Result<bool, String> {
    let Some((command, rest)) = args.split_first() else {
        print!("{USAGE}");
        return Ok(true);
    };
    match command.as_str() {
        "-h" | "--help" | "help" => {
            print!("{USAGE}");
            Ok(true)
        }
        "demo" => {
            let args = Parsed::new(rest, &["verbose"], &["seconds", "history", "every-ms"])?;
            let options = demo::Options {
                seconds: args.number("seconds", 12)?,
                history: args.number("history", 300)?,
                every: Duration::from_millis(args.number("every-ms", 700)?),
            };
            term::init_logging(args.switch("verbose"), true);
            block_on(demo::run(options))
        }
        "link" => {
            let args = Parsed::new(
                rest,
                &["verbose", "light-background", "ephemeral", "telegram"],
                &["label", "phone", "data", "wait"],
            )?;
            if args.switch("telegram") && args.switch("ephemeral") {
                return Err("--ephemeral só vale para o WhatsApp".into());
            }
            let options = live::LinkOptions {
                label: args.text("label"),
                phone: args.text("phone"),
                data: args.text("data").map(Into::into),
                ephemeral: args.switch("ephemeral"),
                telegram: args.switch("telegram"),
                light_background: args.switch("light-background"),
                wait: args.number("wait", 180)?,
            };
            term::init_logging(args.switch("verbose"), false);
            block_on(live::link(options))
        }
        "run" => {
            let args = Parsed::new(rest, &["verbose"], &["data"])?;
            let options = live::RunOptions { data: args.text("data").map(Into::into) };
            term::init_logging(args.switch("verbose"), false);
            block_on(live::run(options))
        }
        "send-file" => {
            let args = Parsed::new(
                rest,
                &["verbose", "document", "yes", "sticker", "voice"],
                &["data", "account", "to", "file", "caption", "sound"],
            )?;
            if args.text("sound").is_some() && !args.switch("sticker") {
                return Err("--sound só vale junto com --sticker".into());
            }
            if args.switch("sticker") && (args.switch("document") || args.text("caption").is_some()) {
                return Err("uma figurinha não leva legenda nem vai como documento".into());
            }
            if args.switch("voice")
                && (args.switch("sticker") || args.switch("document") || args.text("caption").is_some())
            {
                return Err("uma nota de voz não leva legenda e não combina com --sticker nem --document".into());
            }
            let options = live::SendFileOptions {
                data: args.text("data").map(Into::into),
                account: args.text("account"),
                to: args.text("to").ok_or("falta --to (o número da conversa, com DDI)")?,
                file: args.text("file").map(Into::into).ok_or("falta --file (o arquivo a enviar)")?,
                caption: args.text("caption"),
                as_document: args.switch("document"),
                sticker: args.switch("sticker"),
                sound: args.text("sound").map(Into::into),
                voice: args.switch("voice"),
                yes: args.switch("yes"),
            };
            term::init_logging(args.switch("verbose"), false);
            block_on(live::send_file(options))
        }
        other => Err(format!("comando desconhecido: {other}\n\n{USAGE}")),
    }
}

/// One small runtime for everything: two worker threads are plenty for a few
/// accounts, and the pool for blocking work (disk) is capped.
fn block_on(
    command: impl std::future::Future<Output = Result<bool, Box<dyn std::error::Error>>>,
) -> Result<bool, String> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(8)
        .thread_name("zapspace")
        .enable_all()
        .build()
        .map_err(|error| format!("não consegui iniciar o runtime: {error}"))?;
    runtime.block_on(command).map_err(|error| error.to_string())
}

/// The options of one command, checked against what the command accepts.
#[derive(Debug, Default)]
struct Parsed {
    switches: HashSet<String>,
    values: HashMap<String, String>,
}

impl Parsed {
    fn new(args: &[String], switches: &[&str], options: &[&str]) -> Result<Self, String> {
        let mut parsed = Self::default();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let name = arg.strip_prefix("--").ok_or_else(|| format!("argumento inesperado: {arg}"))?;
            if switches.contains(&name) {
                parsed.switches.insert(name.to_owned());
            } else if options.contains(&name) {
                let value = args.next().ok_or_else(|| format!("--{name} precisa de um valor"))?;
                parsed.values.insert(name.to_owned(), value.clone());
            } else {
                return Err(format!("opção desconhecida: --{name}"));
            }
        }
        Ok(parsed)
    }

    fn switch(&self, name: &str) -> bool {
        self.switches.contains(name)
    }

    fn text(&self, name: &str) -> Option<String> {
        self.values.get(name).cloned()
    }

    fn number<T: FromStr>(&self, name: &str, default: T) -> Result<T, String> {
        match self.values.get(name) {
            None => Ok(default),
            Some(value) => value.parse().map_err(|_| format!("--{name}: \"{value}\" não é um número válido")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn switches_values_and_numbers_are_read() {
        let parsed =
            Parsed::new(&words("--verbose --seconds 5 --label Empresa"), &["verbose"], &["seconds", "label"]).unwrap();
        assert!(parsed.switch("verbose"));
        assert_eq!(parsed.number("seconds", 12u64), Ok(5));
        assert_eq!(parsed.number("history", 300usize), Ok(300), "absent options use the default");
        assert_eq!(parsed.text("label").as_deref(), Some("Empresa"));
    }

    #[test]
    fn mistakes_are_named_not_ignored() {
        assert!(Parsed::new(&words("--nope"), &[], &[]).unwrap_err().contains("nope"));
        assert!(Parsed::new(&words("--seconds"), &[], &["seconds"]).unwrap_err().contains("valor"));
        assert!(Parsed::new(&words("stray"), &[], &[]).unwrap_err().contains("stray"));
        let parsed = Parsed::new(&words("--seconds abc"), &[], &["seconds"]).unwrap();
        assert!(parsed.number::<u64>("seconds", 1).unwrap_err().contains("abc"));
    }
}
