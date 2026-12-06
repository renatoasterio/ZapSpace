# Contribuindo com o ZapSpace

Obrigado pelo interesse. Este guia diz o que o projeto aceita e como deixar uma mudança pronta para revisão.

## Antes de começar

- **Abra uma issue antes de uma mudança grande.** Assim dá para combinar o caminho antes de você gastar tempo.
- **Não entram:** envio em massa, respostas automáticas, raspagem de contatos ou qualquer automação de mensagens. O ZapSpace só envia o que a pessoa digita.
- **Nunca use um número que você não pode perder** para testar. Quase tudo se testa sem conta nenhuma, contra o WhatsApp falso (`zapspace-wa::mock`) ou no modo `--demo`.

## Preparar o ambiente

Dá para desenvolver nos três sistemas. Em todos: Rust 1.95 ou mais novo e CMake.

- **macOS:** as ferramentas de linha de comando do Xcode e `brew install cmake`.
- **Windows:** as ferramentas de compilação do Visual Studio (MSVC) e Perl.
- **Linux (Ubuntu, Debian):** os pacotes listados em [README](README.md#linux).

O GitHub Actions compila, testa e roda o `clippy` com avisos como erro no Windows e no Ubuntu a cada mudança na `main`. Uma mudança em código de um sistema só (atrás de `cfg`) precisa passar nos três: o que você não conseguir rodar na sua máquina, diga no pull request.

```bash
cargo test --workspace
```

```bash
cargo run --release -p zapspace-ui -- --demo
```

## Regras do código

- Identificadores e comentários em inglês; textos da interface e documentação em português do Brasil.
- Sem `unsafe`: os crates do projeto usam `#![forbid(unsafe_code)]`.
- Formate com `cargo fmt` e deixe o `cargo clippy --workspace --all-targets` sem avisos.
- Toda mudança de comportamento vem com teste. Os testes não usam rede, não abrem janela, não tocam som e não usam microfone nem câmera de verdade.
- Texto de mensagem, número de telefone e nome de contato **nunca** vão para o log.
- Dependência nova precisa de justificativa: o que ela resolve, quanto pesa e quem a mantém.
- Memória e CPU são requisitos. Se a mudança pesa na janela, meça com `prototypes/measure_ui.py` e ponha os números no pull request.

## Pull requests

- Um assunto por pull request, com a descrição do que mudou e de como você conferiu.
- Para mudança visual, inclua capturas de tela do modo `--demo`. **Nunca publique capturas com conversas ou contatos reais.**
- Diga o que não foi testado. Um limite conhecido e declarado vale mais do que um "funciona" sem prova.

## Falhas de segurança

Não abra issue pública. Veja [SECURITY.md](SECURITY.md).
