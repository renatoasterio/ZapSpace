# Contribuindo com o ZapSpace

Obrigado pelo interesse. Este guia diz o que o projeto aceita e como deixar uma mudança pronta para revisão.

## Antes de começar

- **Abra uma issue antes de uma mudança grande.** Assim dá para combinar o caminho antes de você gastar tempo.
- **Não entram:** envio em massa, respostas automáticas, raspagem de contatos ou qualquer automação de mensagens. O ZapSpace só envia o que a pessoa digita.
- **Nunca use um número que você não pode perder** para testar. Vale para o WhatsApp e para o Telegram. Quase tudo se testa sem conta nenhuma, contra o WhatsApp falso (`zapspace-wa::mock`), o Telegram simulado dos testes de `zapspace-tg` ou no modo `--demo`.

## Preparar o ambiente

Dá para desenvolver nos três sistemas. Em todos: Rust 1.95 ou mais novo, CMake e a `libclang` (o `bindgen` lê com ela os cabeçalhos do whisper.cpp, da transcrição de áudio).

- **macOS:** as ferramentas de linha de comando do Xcode (que trazem a `libclang`) e `brew install cmake`.
- **Windows:** as ferramentas de compilação do Visual Studio (MSVC), Perl e o LLVM (`winget install LLVM.LLVM`). Para uma compilação `--release`, defina antes `CMAKE_C_FLAGS_RELEASE` e `CMAKE_CXX_FLAGS_RELEASE` como `/MD /O2 /Ob2 /DNDEBUG` (como faz `.github/workflows/windows.yml`): sem elas o whisper.cpp sai sem otimização e a transcrição fica umas vinte vezes mais lenta.
- **Linux (Ubuntu, Debian):** os pacotes listados em [README](README.md#linux).

**Os três sistemas são premissa.** Todo recurso tem que funcionar no macOS, no Windows e no Linux: nenhum entra com "não há" em um deles. Quando o caminho de um sistema não serve aos outros (um framework da Apple, por exemplo), o recurso ganha um caminho para cada um, com o mesmo comportamento na janela, e o empacotamento e a CI dos três acompanham.

O GitHub Actions compila, testa e roda o `clippy` com avisos como erro no Windows e no Ubuntu a cada mudança na `main`. Uma mudança em código de um sistema só (atrás de `cfg`) precisa passar nos três: o que você não conseguir rodar na sua máquina, diga no pull request.

```bash
cargo test --workspace
```

```bash
cargo run --release -p zapspace-ui -- --demo
```

## Regras do código

- Identificadores e comentários em inglês; textos da interface e documentação em português do Brasil.
- Sem `unsafe`: os crates do projeto usam `#![forbid(unsafe_code)]`. As exceções são duas: o módulo `media` de `zapspace-player`, que pede ao Windows os vídeos decodificados (toda função do Media Foundation é `unsafe` em Rust), e o módulo `link::mac` de `zapspace-ui`, que recebe do macOS os links `whatsapp://` e `tg://` (um evento do sistema sem ligação segura no objc2): o crate usa `#![deny(unsafe_code)]`, com `#[allow(unsafe_code)]` só ali (nos dois) e um comentário `SAFETY` em cada bloco.
- Formate com `cargo fmt` e deixe o `cargo clippy --workspace --all-targets` sem avisos.
- Toda mudança de comportamento vem com teste. Os testes não usam rede, não abrem janela, não tocam som e não usam microfone nem câmera de verdade.
- Texto de mensagem, número de telefone e nome de contato **nunca** vão para o log.
- **Código aberto e gratuito são premissa.** O ZapSpace é MIT, e tudo de que ele precisa para compilar e para funcionar tem licença de código aberto e não custa nada a quem usa: bibliotecas, modelos, arquivos baixados e serviços. Nada de componente de código fechado, serviço pago, chave paga nem cota, fora o que já vem com o sistema operacional. Diga a licença de cada dependência nova no pull request; fora das permissivas (MIT, Apache-2.0, BSD e parecidas), explique o que ela pede.
- Dependência nova precisa de justificativa: o que ela resolve, quanto pesa e quem a mantém. Exemplo: o `grammers-client` (cliente MTProto em Rust puro, sem TDLib nem código em C; mantido pelo autor do Telethon, com o repositório oficial no Codeberg) fala com a API do Telegram no `zapspace-tg`. Ele acrescenta 26 pacotes ao `Cargo.lock`, a maior parte dele mesmo e de criptografia, não tinha nenhum aviso no OSV quando entrou, e fica preso na versão exata (`=0.12.0`) porque ainda é anterior à 1.0 e muda de API a cada versão menor. O armazenamento de sessão dele que usa SQLite fica desligado: a sessão é guardada pelo próprio `zapspace-tg`, no SQLCipher que o projeto já usa. Outro: as ligações do Telegram usam a `str0m` (WebRTC em Rust: ICE, DTLS-SRTP e canal de dados), presa em `=0.26.0`, com a criptografia do RustCrypto. Ela trouxe 47 pacotes, quase todos de criptografia, e entre eles a `aws-lc-sys` (a biblioteca de criptografia da AWS, em C), que a `str0m` exige para gerar o certificado de cada ligação; nenhum tinha aviso no OSV quando entraram. A troca de chave e a cifra da sinalização usam `num-bigint`, `sha1`, `sha2`, `aes` e `ctr`, que já vinham com o `grammers`.
- Uma credencial só viaja para o serviço a que pertence e nunca vai para o log. O `api_id` e o `api_hash` do projeto no Telegram entram na compilação por variáveis de ambiente e nunca são gravados no repositório.
- Memória e CPU são requisitos. Se a mudança pesa na janela, meça com `prototypes/measure_ui.py` e ponha os números no pull request.

## Identidade visual

A janela tem uma aparência própria, e ela é premissa do projeto: nada na tela pode sair com o visual padrão do egui.

- **Todo menu e todo popup usa o componente `menu`** (`crates/zapspace-ui/src/view/menu.rs`): o cartão elevado, com cantos redondos e sombra, um ícone antes de cada linha, a linha sob o ponteiro realçada e o que não pode ser desfeito na cor de alerta. Nunca use `Response::context_menu`, `egui::Popup::menu`, `ui.menu_button`, `egui::ComboBox`, `ui.button` nem `ui.separator` para montar um menu.
- As cores vêm da `Palette` de `theme.rs` e os ícones de `view/icons.rs` (desenhados à mão; se faltar um, acrescente lá). Nada de cor solta no código nem de símbolo digitado como ícone.
- Ação destrutiva (apagar, remover, sair) usa `menu::danger` e fica por último, depois de um `menu::rule`.
- Antes de dar por pronto, abra a janela no modo de demonstração (`cargo run -p zapspace-ui -- --demo`), abra o que mudou ao lado do menu de uma conversa (botão direito na lista) e confira que os dois têm o mesmo visual, nos temas escuro, claro e futurista (`--theme`). Com `--play ROTEIRO` dá para abrir o menu e gravar a imagem sem ninguém na frente da janela.

Um menu de botão direito:

```rust
menu::context(&response, palette, menu::NARROW, |ui| {
    if menu::item(ui, palette, Icon::Pencil, "Editar nome, cor e som…") {
        chosen = Some(Action::Edit(index));
        ui.close();
    }
    menu::rule(ui, palette);
    if menu::danger(ui, palette, Icon::Trash, "Remover conta…") {
        chosen = Some(Action::Remove(index));
        ui.close();
    }
});
```

O que abre ao clicar em um botão usa `menu::dropdown` no lugar de `menu::context`; uma escolha entre várias, `menu::choice` (a escolhida ganha o tique); um título ou uma observação, `menu::note`. As larguras são `menu::WIDE` e `menu::NARROW`.

## Pull requests

- Um assunto por pull request, com a descrição do que mudou e de como você conferiu.
- Para mudança visual, inclua capturas de tela do modo `--demo`. **Nunca publique capturas com conversas ou contatos reais.**
- Diga o que não foi testado. Um limite conhecido e declarado vale mais do que um "funciona" sem prova.

## Falhas de segurança

Não abra issue pública. Veja [SECURITY.md](SECURITY.md).
