<div align="center">

<img src="crates/zapspace-ui/assets/icon-1024.png" width="112" alt="Ícone do ZapSpace">

# ZapSpace

**Várias contas de WhatsApp num só aplicativo nativo para macOS.**

A conta da empresa, a do cliente e a pessoal na mesma janela, numa lista só ou uma por vez.
Escrito em Rust, sem Electron e sem navegador: abre rápido e usa pouca memória.

[Português](README.md) · [English](README.en.md)

![macOS](https://img.shields.io/badge/macOS-Apple%20Silicon-000000?logo=apple&logoColor=white)
![Rust](https://img.shields.io/badge/Rust-1.95%2B-B7410E?logo=rust&logoColor=white)
![Interface](https://img.shields.io/badge/interface-egui-2E7D6B)
![Testes](https://img.shields.io/badge/testes-470%20sem%20rede-2E7D32)
![Licença](https://img.shields.io/badge/licen%C3%A7a-MIT-3B82F6)

</div>

![ZapSpace com três contas de WhatsApp na mesma janela, no tema escuro](docs/img/zapspace-todas-as-contas.png)

<sub>Todas as imagens desta página são do modo de demonstração, com contas e conversas fictícias.</sub>

## O que é

O ZapSpace é um cliente de WhatsApp para Mac feito para quem atende por mais de um número. Em vez de um navegador aberto para cada conta, ou de trocar de perfil o dia inteiro, todos os números ficam conectados ao mesmo tempo num aplicativo só:

- **Todas as contas numa lista.** As conversas de todos os números aparecem juntas, cada uma com a etiqueta e a cor da conta. Um clique mostra só um número.
- **Impossível responder pelo número errado sem perceber.** O cabeçalho diz "via Empresa", a caixa de texto diz "Escrever como Empresa" e os seus balões têm a cor da conta.
- **Nativo e leve.** Um único processo em Rust. No modo de demonstração, com três contas e uma conversa aberta, a janela ocupa perto de 68 MiB de memória e, parada, não gasta CPU.
- **Seus dados ficam no seu Mac, criptografados.** Mensagens e chaves vão para um arquivo SQLCipher; a chave mestra fica no Chaveiro do macOS.

## Recursos

| | |
| --- | --- |
| **Contas** | Várias contas conectadas ao mesmo tempo, vinculadas por QR code ou por código; nome e cor por conta; pausar, reconectar e remover |
| **Conversas** | Lista unificada, que **encolhe para só as fotos** (privacidade ao compartilhar a tela), filtros Tudo / Não lidas / Grupos, fixar sem limite, silenciar, rascunho por conversa, iniciar conversa por número |
| **Busca** | Pesquisa na lista de conversas e **busca dentro da conversa (⌘F)** pelo histórico inteiro, sem diferenciar acentos nem maiúsculas |
| **Mensagens** | Texto, **responder citando uma mensagem** (dois cliques ou arrastar para a direita), reações (lista completa de emojis com busca), editar, encaminhar ou **apagar para todos várias de uma vez**, menções com **@** em grupos (também na legenda de um anexo), **enviar um contato**, ver **quem leu** uma mensagem sua, links clicáveis |
| **Mídia** | Fotos, vídeos, áudios e documentos, com arrastar e colar; visualizador que **passa de uma mídia para outra com as setas**; **editor de fotos** (cortar, girar, desenhar, seta, texto, borrar); galeria de mídias da conversa |
| **Voz e vídeo** | Nota de voz gravada no microfone, com escuta antes de enviar; áudios e vídeos tocam dentro da janela, e o vídeo tem **pausa e linha do tempo** para ir a qualquer ponto |
| **Figurinhas** | Biblioteca única para todas as contas, criar figurinha de qualquer imagem, guardar as que você recebe |
| **Ligações** | Voz e vídeo pela webcam e pelo microfone do Mac, uma por vez, **também em grupo** (até oito vídeos lado a lado) |
| **Status** | Ver o status dos contatos (o que já foi visto sai da faixa), **responder ou curtir** um status, publicar foto, vídeo ou texto com prévia de link, remover o que publicou |
| **Configurações** | Privacidade da conta (visto por último, online, foto, recado, grupos, confirmações de leitura, ligações), nome, recado e contatos bloqueados |
| **macOS** | Selo de não lidas no Dock, item na barra de menus, notificações do sistema que abrem a conversa ao clicar |
| **Temas** | Claro, escuro, igual ao sistema e um **futurista** com luzes de neon animadas |

O passo a passo de cada tela está no [guia de uso](docs/GUIA.md).

<table>
<tr>
<td width="50%"><img src="docs/img/zapspace-busca-na-conversa.png" alt="Busca por texto dentro de uma conversa com ⌘F"></td>
<td width="50%"><img src="docs/img/zapspace-tema-claro.png" alt="Conversa aberta no tema claro, respondendo pela conta Empresa"></td>
</tr>
<tr>
<td align="center"><sub>Busca dentro da conversa com ⌘F</sub></td>
<td align="center"><sub>Tema claro, respondendo pela conta Empresa</sub></td>
</tr>
</table>

![ZapSpace no tema futurista](docs/img/zapspace-tema-futurista.png)

<sub>Tema futurista, com luzes que se movem atrás das mensagens</sub>

## Leia antes de vincular um número

O ZapSpace conversa com o WhatsApp pela biblioteca [`whatsapp-rust`](https://crates.io/crates/whatsapp-rust), um cliente **não oficial**. O WhatsApp pode restringir ou banir números que usam clientes não oficiais, e isso está fora do controle deste projeto.

- Comece por um número que você aceite arriscar, não pelo da empresa.
- O ZapSpace só envia o que **você** digita. Não existe envio em massa nem automação, e não deve passar a existir.
- Para um uso profissional que não possa correr esse risco, o caminho é a API oficial (WhatsApp Business Platform).

O ZapSpace é um projeto independente. Não é afiliado, endossado nem mantido pelo WhatsApp ou pela Meta. "WhatsApp" é marca registrada de seus donos.

## Experimente em um minuto, sem conta nenhuma

O modo de demonstração abre a janela com três contas fictícias, histórico falso e mensagens chegando. Não usa rede nem toca nos seus dados.

```bash
cargo run --release -p zapspace-ui -- --demo
```

A primeira compilação leva alguns minutos.

## Instalar

Ainda não há um instalador pronto para baixar: o aplicativo é compilado no seu Mac. Foi desenvolvido e usado em Macs com Apple Silicon; em Macs Intel não foi testado.

Você precisa de:

- macOS com as ferramentas de linha de comando do Xcode (`xcode-select --install`)
- [Rust](https://rustup.rs) 1.95 ou mais novo
- CMake (`brew install cmake`)

Depois de clonar o repositório, dentro da pasta dele:

```bash
cargo fetch
```

```bash
scripts/package-macos.sh --install
```

O primeiro comando baixa as dependências; o segundo compila, monta o `ZapSpace.app` e o copia para `/Applications` (ele nunca sobrescreve um aplicativo que já esteja lá). O pacote é assinado só para o Mac em que foi compilado.

### Vincular um número

Abra o ZapSpace, clique em **Adicionar**, dê um nome e uma cor à conta e leia o QR code no celular: WhatsApp > Configurações > Aparelhos conectados > Conectar um aparelho. Também dá para digitar um código no celular em vez de ler o QR code.

Na primeira vez o macOS cria o item **"ZapSpace"** no Chaveiro e pode pedir permissão. Os dados ficam em `~/Library/Application Support/ZapSpace`.

## Atalhos

| Atalho | O que faz |
| --- | --- |
| **⌘0** | Todas as contas |
| **⌘1** a **⌘9** | Uma conta |
| **Ctrl+Tab** | Percorre as listas |
| **⌘F** | Busca dentro da conversa aberta |
| **⌘⇧F** | Pesquisa na lista de conversas |
| **Enter** / **Shift+Enter** | Envia / quebra a linha |
| **⌘V** | Cola uma imagem como anexo |
| **Esc** | Fecha a busca, sai da caixa de texto ou fecha a conversa |

## Privacidade e segurança

- Tudo o que vai para o disco é criptografado com SQLCipher: mensagens, contatos, fotos de perfil e as chaves do aparelho vinculado. A chave mestra fica no Chaveiro do macOS, e cada conta usa uma chave derivada.
- O programa **se recusa a gravar** se o SQLite da compilação não for SQLCipher, em vez de gravar em claro sem avisar.
- O log nunca contém texto de mensagem. Ele fica em `~/Library/Logs/ZapSpace/zapspace.log`, legível só pelo seu usuário.
- Não há telemetria nem servidor do projeto: o aplicativo fala com o WhatsApp e, quando você pede a prévia de um link, com o site do link.

Para avisar de uma falha de segurança, veja [SECURITY.md](SECURITY.md).

## O que ainda não foi verificado

O autor usa o aplicativo com contas reais no dia a dia, mas nem tudo passou por esse teste:

- **Ligações de voz** funcionam com conta real. As de **vídeo** conectam com conta real; a correção do giro da imagem recebida e o envio a 30 quadros por segundo ainda não foram conferidos numa ligação de verdade. As **ligações em grupo** foram testadas só contra o simulado, nunca com conta real. O som do microfone passa por cancelamento de eco, redução de ruído e controle de volume (o processamento de voz do WebRTC, em Rust); a eficácia numa ligação real com caixas de som ainda precisa ser conferida.
- **Responder citando**, **responder a um status** e o **clique na notificação** foram testados só contra o simulado. A resposta citada vale para texto: um anexo ainda sai sem a citação. A curtida num status é uma resposta com 💚 na conversa da pessoa, não a curtida própria do WhatsApp, que a biblioteca ainda não oferece.
- **Enviar contato**, **menção na legenda de um anexo**, **Dados da mensagem** (quem leu), o aviso de **grupo só de administradores** e o acerto de **não lidas ao responder pelo celular** foram testados só contra o simulado.
- As **configurações da conta** (privacidade, bloqueados, nome e recado) foram testadas só contra o simulado. Apagar conversa no WhatsApp funciona com conta real.
- **Macs Intel** e versões antigas do macOS não foram testados.
- A busca dentro da conversa acha palavras inteiras ou o começo da última palavra, não trechos no meio de uma palavra.

## Como é feito

Um workspace Cargo com oito crates. O motor não depende da interface, e tudo é testado contra um WhatsApp falso em memória, sem rede.

| Crate | Papel |
| --- | --- |
| `zapspace-model` | Tipos de domínio: conta, conversa, mensagem |
| `zapspace-store` | Arquivo criptografado de uma conta: SQLCipher, busca de texto (FTS5), caixa de saída, figurinhas |
| `zapspace-wa` | A fronteira com o WhatsApp: trait `Backend`, WhatsApp falso para testes e o adaptador do `whatsapp-rust` |
| `zapspace-core` | O motor: contas, supervisão das conexões, notificações, chaves |
| `zapspace-media` | Prepara anexos: fotos, vídeo, áudio, miniaturas, figurinhas |
| `zapspace-editor` | O editor de fotos, sem interface |
| `zapspace-cli` | Ferramenta de linha de comando `zapspace` (demo, link, run) |
| `zapspace-ui` | A janela, em egui |

Para ir mais fundo: [arquitetura](docs/ARQUITETURA.md) (decisões, medições de memória, riscos) e [mídia](docs/MIDIA.md) (anexos, áudio, vídeo, figurinhas).

## Desenvolvimento

```bash
cargo test --workspace
```

```bash
cargo clippy --workspace --all-targets
```

São cerca de 470 testes, todos sem rede e sem janela. O `cargo build` sem `-p zapspace-ui` deixa a janela de fora e compila só o motor em segundos. O diretório `target/` de desenvolvimento ocupa vários GB.

Quer contribuir? Leia o [CONTRIBUTING.md](CONTRIBUTING.md).

## Licença

[MIT](LICENSE). As dependências têm as próprias licenças.
