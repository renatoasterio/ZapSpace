# Segurança

## Como avisar de uma falha

**Não abra uma issue pública.** Use o aviso privado do GitHub: na página do repositório, aba **Security** > **Report a vulnerability**. O aviso chega só a quem mantém o projeto.

Inclua, se puder:

- o que acontece e o que deveria acontecer;
- os passos para reproduzir, de preferência no modo `--demo` ou contra o WhatsApp falso;
- a versão do macOS e o commit em que você viu o problema.

Não envie conversas, números de telefone nem arquivos de dados reais (`~/Library/Application Support/ZapSpace`).

## O que conta como falha

- Dado gravado em disco sem criptografia, ou chave fora do Chaveiro do macOS.
- Texto de mensagem, número ou nome de contato aparecendo no log.
- Um arquivo, link ou mensagem recebida que faça o aplicativo executar algo, ler ou gravar fora das pastas dele.
- Envio de mensagem ou de arquivo que a pessoa não pediu.

## O que fica fora

- Restrição ou banimento de número pelo WhatsApp por uso de cliente não oficial: é um risco conhecido, descrito no README.
- Falhas da biblioteca [`whatsapp-rust`](https://crates.io/crates/whatsapp-rust) ou de outra dependência: avise também o projeto de origem.
- Acesso de alguém que já controla a sua sessão do macOS desbloqueada.

## Versões

O projeto ainda não tem versões publicadas; as correções entram no ramo principal.
