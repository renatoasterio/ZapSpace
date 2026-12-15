# Segurança

## Como avisar de uma falha

**Não abra uma issue pública.** Use o aviso privado do GitHub: na página do repositório, aba **Security** > **Report a vulnerability**. O aviso chega só a quem mantém o projeto.

Inclua, se puder:

- o que acontece e o que deveria acontecer;
- os passos para reproduzir, de preferência no modo `--demo` ou contra o WhatsApp e o Telegram falsos dos testes;
- se a conta é do WhatsApp ou do Telegram;
- o sistema (macOS, Windows ou Linux) com a versão dele, e a versão do ZapSpace ou o commit em que você viu o problema.

Não envie conversas, números de telefone, códigos de acesso nem arquivos de dados reais (a pasta de dados do ZapSpace; os caminhos de cada sistema estão no [README](README.md#onde-ficam-os-dados)).

## O que conta como falha

- Dado gravado em disco sem criptografia, ou chave fora do chaveiro do sistema (Chaveiro do macOS, Gerenciador de Credenciais do Windows, chaveiro da sessão no Linux).
- A sessão de uma conta do Telegram, o código de acesso ou a senha da verificação em duas etapas guardados em claro, ou enviados a qualquer lugar que não o Telegram.
- Texto de mensagem, número ou nome de contato aparecendo no log.
- Um arquivo, link ou mensagem recebida que faça o aplicativo executar algo, ler ou gravar fora das pastas dele.
- Envio de mensagem ou de arquivo que a pessoa não pediu.

## O que fica fora

- Restrição ou banimento de número pelo WhatsApp, ou de conta pelo Telegram, por uso de cliente de terceiros: é um risco conhecido, descrito no README e em [Telegram](docs/TELEGRAM.md).
- Falhas das bibliotecas [`whatsapp-rust`](https://crates.io/crates/whatsapp-rust) e [`grammers`](https://crates.io/crates/grammers-client), ou de outra dependência: avise também o projeto de origem.
- Acesso de alguém que já controla a sua sessão do computador desbloqueada.

## Versões

As correções entram no ramo principal e saem na versão seguinte, na página de [Releases](https://github.com/renatoasterio/ZapSpace/releases). Só a versão mais recente recebe correções.
