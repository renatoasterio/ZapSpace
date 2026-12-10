# Código de terceiros com correção

Esta pasta guarda dependências que o ZapSpace compila a partir de uma cópia local, porque precisam de uma correção que ainda não saiu numa versão publicada. Não é código do projeto: fica fora do workspace (`exclude` no `Cargo.toml` da raiz), então o `cargo fmt`, o `clippy` e os testes do projeto não passam por ela, e a regra de não ter `unsafe` no nosso código não se aplica a ela.

## winit

- **Origem:** `winit` 0.30.13, como publicado no crates.io (licença Apache-2.0, em `winit/LICENSE`). Foram retirados da cópia só os arquivos que a compilação não usa (`docs/`, `Cargo.lock`, `Cargo.toml.orig` e os arquivos de controle do registro).
- **O que muda:** `winit/src/platform_impl/macos/view.rs` e uma linha em `winit/src/changelog/unreleased.md`. É a correção proposta ao próprio winit para a linha 0.30 em <https://github.com/rust-windowing/winit/pull/4878> (a mesma que já está na `master` deles).
- **Por quê:** no macOS, o painel de emojis e símbolos do sistema (tecla Fn/globo, ou Control+Command+Espaço) não entrega o emoji como tecla: chama `insertText:` direto na janela. O winit 0.30.13 só aceitava esse texto no meio de uma composição de IME e jogava fora o resto, então o emoji escolhido nunca chegava ao campo de mensagem. Com a correção, o texto que chega fora de uma tecla vira um `Ime::Commit`, que o campo de texto do egui já sabe receber.
- **Como é ligado:** `[patch.crates-io]` no `Cargo.toml` da raiz.
- **Quando sai:** quando houver uma versão do winit com a correção (0.30.14 ou a 0.31), apague `vendor/winit`, tire o `[patch.crates-io]` e o `exclude`, atualize a dependência e confira o painel de emojis no campo de mensagem.

Para ver exatamente o que difere do original:

```bash
diff -ru ~/.cargo/registry/src/index.crates.io-*/winit-0.30.13 vendor/winit
```
