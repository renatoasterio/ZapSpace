<div align="center">

<img src="crates/zapspace-ui/assets/icon-1024.png" width="112" alt="Ícone do ZapSpace">

# ZapSpace

**WhatsApp e Telegram, com várias contas, num só aplicativo nativo para macOS, Windows e Linux.**

O número da empresa, o do cliente, o pessoal e a sua conta do Telegram na mesma janela, numa lista só ou uma por vez.
Escrito em Rust, sem Electron e sem navegador: abre rápido e usa pouca memória.

[Português](README.md) · [English](README.en.md)

![macOS](https://img.shields.io/badge/macOS-Apple%20Silicon-000000?logo=apple&logoColor=white)
![Windows](https://img.shields.io/badge/Windows-10%20e%2011%20(x64)-0078D4)
![Linux](https://img.shields.io/badge/Linux-Ubuntu%20·%20Debian%20·%20Mint%20(x86__64)-E95420?logo=linux&logoColor=white)
![Rust](https://img.shields.io/badge/Rust-1.95%2B-B7410E?logo=rust&logoColor=white)
![Interface](https://img.shields.io/badge/interface-egui-2E7D6B)
![Testes](https://img.shields.io/badge/testes-530%20sem%20rede-2E7D32)
![Licença](https://img.shields.io/badge/licen%C3%A7a-MIT-3B82F6)

</div>

![ZapSpace com três números de WhatsApp e uma conta do Telegram na mesma janela, no tema escuro, com uma conversa do Telegram aberta](docs/img/zapspace-todas-as-contas.png)

<sub>Todas as imagens desta página são do modo de demonstração, com contas e conversas fictícias.</sub>

## O que é

O ZapSpace é um cliente de WhatsApp e de Telegram para computador (macOS, Windows e Linux) feito para quem atende por mais de um número e por mais de um serviço. Em vez de um navegador aberto para cada conta, de um aplicativo para cada serviço ou de trocar de perfil o dia inteiro, todas as contas ficam conectadas ao mesmo tempo num aplicativo só:

- **WhatsApp e Telegram lado a lado.** Vários números de WhatsApp, vinculados como aparelhos conectados, e contas pessoais do Telegram, pela API do Telegram: conversas privadas, grupos, canais e bots na mesma lista, com ligações de voz e vídeo nos dois. Cada conta leva o logotipo do seu serviço. O que entra do Telegram e o que fica de fora está em [Telegram](docs/TELEGRAM.md).
- **Todas as contas numa lista.** As conversas de todas as contas aparecem juntas, cada uma com a etiqueta e a cor da conta. Um clique mostra só uma.
- **Impossível responder pelo número errado sem perceber.** O cabeçalho diz "via Empresa", a caixa de texto diz "Escrever como Empresa" e os seus balões têm a cor da conta.
- **Nativo e leve.** Um único processo em Rust. No modo de demonstração, com três contas e uma conversa aberta, a janela ocupa perto de 68 MiB de memória e, parada, não gasta CPU.
- **Seus dados ficam no seu computador, criptografados.** Mensagens e chaves vão para um arquivo SQLCipher; a chave mestra fica no chaveiro do sistema (Chaveiro do macOS, Gerenciador de Credenciais do Windows, chaveiro da sessão no Linux).
- **O mesmo aplicativo nos três sistemas.** A janela e o motor são os mesmos; só muda o que é do sistema (notificações, chaveiro, câmera, instalador). As diferenças estão em [Plataformas](#plataformas).

## Recursos

| | |
| --- | --- |
| **Contas** | Várias contas de **WhatsApp e de Telegram** conectadas ao mesmo tempo, cada uma com o logotipo do serviço; nome, cor e **som de mensagem** por conta; pausar, reconectar e remover |
| **WhatsApp** | Vários **números de WhatsApp**, cada um vinculado como um aparelho conectado, por QR code ou por código: conversas, grupos, **status**, figurinhas, **ligações em grupo**, **comunidades**, **gestão de grupos** (participantes com foto, adicionar e remover, nome e descrição), produtos de **catálogo** como cartão na conversa e, numa conta comercial, o **catálogo da própria empresa**, avisos de lojas e empresas e as **configurações de privacidade** da conta |
| **Telegram** | **Contas pessoais do Telegram**, pela API do Telegram: entrar por QR code ou por telefone, código e senha; conversas privadas, grupos, grupos com tópicos (cada tópico com a sua conversa), **canais** (com visualizações e as mensagens patrocinadas) e **bots** (botões, teclado de respostas e comandos); histórico sob demanda; **ligações de voz e vídeo** com uma pessoa; a lista sem os avisos de "entrou no Telegram" nem contas excluídas. O que fica de fora e o passo a passo estão em [Telegram](docs/TELEGRAM.md) |
| **Conversas** | Lista unificada, que **encolhe para só as fotos** (privacidade ao compartilhar a tela), filtros Tudo / Não lidas / Grupos / Comunidades, **pastas do Telegram e listas do WhatsApp** (sincronizadas com o celular), fixar sem limite, silenciar, rascunho por conversa, iniciar conversa por número ou, no Telegram, pelo @nome de usuário; **links do wa.me e do t.me** abrem a conversa no ZapSpace; **menu de botão direito** na lista (marcar como lida, fixar, silenciar, dados, apagar) e, num grupo, **sair e excluir o grupo** |
| **Busca** | Pesquisa na lista de conversas e **busca dentro da conversa (⌘F)** pelo histórico inteiro, sem diferenciar acentos nem maiúsculas |
| **Mensagens** | Texto **com formatação** (negrito, itálico, riscado, código, listas e citação, com os sinais do WhatsApp ou por ⌘B, ⌘I e ⌘⇧X), **responder citando uma mensagem** (dois cliques ou arrastar para a direita), **responder no particular** a uma mensagem de grupo, reações (lista completa de emojis com busca), editar, encaminhar ou **apagar para todos várias de uma vez**, menções com **@** em grupos (também na legenda de um anexo), **enviar um contato**, ver **quem leu** uma mensagem sua, links clicáveis; **avisos de lojas e empresas** (pedido, envio, rastreio, com os links dos botões) e o nome verificado da empresa no lugar do número |
| **Mídia** | Fotos, vídeos, áudios e documentos, com arrastar e colar; visualizador que **passa de uma mídia para outra com as setas** e, no botão direito, faz com a foto aberta **o que o menu da mensagem faz** (reagir, responder, encaminhar, ir para a mensagem, apagar), além de copiar, salvar e **editar** a foto; **editor de fotos** (cortar, girar, desenhar, seta, texto, borrar); galeria de mídias da conversa |
| **Voz e vídeo** | Nota de voz gravada no microfone, com escuta antes de enviar; áudios e vídeos tocam dentro da janela, e o vídeo tem **pausa e linha do tempo** para ir a qualquer ponto; **transcrição de áudio** em português e inglês, feita no próprio computador, no macOS, no Windows e no Linux, para ler o que não dá para ouvir; por conta, pode ser **automática ao chegar** |
| **Figurinhas** | Biblioteca única para todas as contas, criar figurinha de qualquer imagem, guardar as que você recebe, e as **favoritas do WhatsApp do celular** chegam sozinhas |
| **Ligações** | Voz e vídeo pela webcam e pelo microfone do computador, uma por vez, no WhatsApp e no Telegram; no WhatsApp, **também em grupo** (até oito vídeos lado a lado); **histórico de ligações** de cada conta, com as perdidas em destaque e um botão para ligar de novo; **cancelamento de eco**, redução de ruído e controle de volume no microfone |
| **Status** | No WhatsApp: ver o status dos contatos (o que já foi visto sai da faixa), **responder ou curtir** um status, publicar foto, vídeo ou texto com prévia de link, remover o que publicou |
| **Configurações** | No WhatsApp: privacidade da conta (visto por último, online, foto, recado, grupos, confirmações de leitura, ligações), nome, recado e contatos bloqueados, com foto, nome e número |
| **No sistema** | Notificações do sistema em todos; no macOS, selo de não lidas no Dock e item na barra de menus; no Windows, o botão da barra de tarefas pisca; no Linux, contador de não lidas na dock do Ubuntu |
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
<tr>
<td width="50%"><img src="docs/img/zapspace-telegram-canal.png" alt="Um canal do Telegram aberto, com as visualizações de cada postagem e uma mensagem patrocinada"></td>
<td width="50%"><img src="docs/img/zapspace-telegram-bot.png" alt="Conversa com um bot do Telegram, com os botões sob a mensagem e o teclado de respostas"></td>
</tr>
<tr>
<td align="center"><sub>Um canal do Telegram, com visualizações e a mensagem patrocinada</sub></td>
<td align="center"><sub>Um bot do Telegram, com os botões e o teclado de respostas</sub></td>
</tr>
</table>

![ZapSpace no tema futurista](docs/img/zapspace-tema-futurista.png)

<sub>Tema futurista, com luzes que se movem atrás das mensagens</sub>

## Plataformas

| Sistema | Onde roda | Como instalar | Detalhes |
| --- | --- | --- | --- |
| **macOS** | Apple Silicon (Intel não foi testado) | Imagem `ZapSpace-<versão>-macos-arm64.dmg`, ou compilado no seu Mac com `scripts/package-macos.sh` | [Instalar](#instalar) |
| **Windows** | Windows 10 e 11, Intel ou AMD de 64 bits | Instalador `ZapSpace-<versão>-setup.exe`, só para o seu usuário, sem senha de administrador | [docs/WINDOWS.md](docs/WINDOWS.md) |
| **Linux** | Ubuntu 22.04+, Debian 12, Linux Mint 21+, x86_64, GNOME ou KDE, Wayland ou X11 | Pacote `zapspace_<versão>_amd64.deb` | [docs/LINUX.md](docs/LINUX.md) |

O Mac é o sistema de origem e o mais completo. O que muda nos outros:

| | macOS | Windows | Linux |
| --- | --- | --- | --- |
| **Chave das contas** | Chaveiro | Gerenciador de Credenciais | Chaveiro da sessão (GNOME "Senhas e chaves", KWallet) |
| **Ligações de voz e vídeo** | Sim | Sim | Sim |
| **Câmera e H.264 das ligações** | AVFoundation e VideoToolbox | Auxiliar `zapspace-webcam` (Media Foundation e OpenH264) | Auxiliar `zapspace-webcam` (Video4Linux2 e OpenH264) |
| **Enviar vídeo** | Convertido para o formato do WhatsApp | Vai como vídeo se já for MP4 (H.264) e couber no limite; senão, como documento | Igual ao Windows |
| **Vídeo recebido** | Toca dentro da janela | Toca dentro da janela | Abre no player do sistema |
| **Transcrição de áudio** | Reconhecimento de fala do macOS 26 ou mais novo; num macOS anterior, como no Windows | Auxiliar `zapspace-whisper` (whisper.cpp), com um modelo de fala de 547 MB baixado uma vez | Igual ao Windows |
| **Notificações** | Do próprio ZapSpace; o clique abre a conversa | Do Windows; a barra de tarefas pisca | Do sistema; o clique abre a conversa |
| **Atalhos** | **⌘** | **Ctrl** no lugar de **⌘** | **Ctrl** no lugar de **⌘** |

## Leia antes de conectar uma conta

O ZapSpace conversa com o WhatsApp pela biblioteca [`whatsapp-rust`](https://crates.io/crates/whatsapp-rust), um cliente **não oficial**. O WhatsApp pode restringir ou banir números que usam clientes não oficiais, e isso está fora do controle deste projeto.

- Comece por um número que você aceite arriscar, não pelo da empresa.
- O ZapSpace só envia o que **você** digita. Não existe envio em massa nem automação, e não deve passar a existir.
- Para um uso profissional que não possa correr esse risco, o caminho é a API oficial (WhatsApp Business Platform).

Uma conta do Telegram usa a **API do Telegram**, com os dados de aplicativo (`api_id` e `api_hash`) do próprio projeto, que já vêm nos instaladores. Também ali o ZapSpace é um cliente de terceiros, e o Telegram pode restringir contas que entram por eles. Os detalhes estão em [Telegram](docs/TELEGRAM.md).

O ZapSpace é um projeto independente. Não é afiliado, endossado nem mantido pelo WhatsApp, pela Meta ou pelo Telegram. "WhatsApp" e "Telegram" são marcas registradas de seus donos.

## Experimente em um minuto, sem conta nenhuma

O modo de demonstração abre a janela com quatro contas fictícias (três números de WhatsApp e uma conta do Telegram), histórico falso e mensagens chegando. Não usa rede nem toca nos seus dados.

```bash
cargo run --release -p zapspace-ui -- --demo
```

A primeira compilação leva alguns minutos.

## Instalar

Os instaladores de cada versão ficam na página de [Releases](https://github.com/renatoasterio/ZapSpace/releases/latest): o `.dmg` do macOS, o `-setup.exe` do Windows e o `.deb` do Linux. A [página do ZapSpace](https://renatoasterio.github.io/ZapSpace/) leva direto ao do seu sistema. Também dá para compilar, como descrito abaixo.

Nenhum dos instaladores é assinado ainda. No macOS, na primeira vez, o sistema avisa que não conseguiu verificar o aplicativo: abra Ajustes do Sistema, Privacidade e Segurança, e clique em "Abrir Mesmo Assim". No Windows, se o SmartScreen aparecer, clique em "Mais informações" e em "Executar assim mesmo".

### macOS

Foi desenvolvido e usado em Macs com Apple Silicon; em Macs Intel não foi testado.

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

### Windows

Baixe o instalador `ZapSpace-<versão>-setup.exe` da página de Releases (a cada mudança na `main` ele também sai do fluxo **Windows** do GitHub Actions, como o artefato `zapspace-windows-setup`). Dê dois cliques nele e abra o ZapSpace pelo menu Iniciar. O passo a passo, as pastas e o que fazer se algo falhar estão em [docs/WINDOWS.md](docs/WINDOWS.md).

Para compilar: Rust 1.95 ou mais novo com as ferramentas de compilação do Visual Studio (MSVC), CMake, Perl e o LLVM (`winget install LLVM.LLVM`; a transcrição de áudio usa a `libclang` dele ao compilar).

```bash
cargo build --release --locked -p zapspace-ui -p zapspace-webcam -p zapspace-player -p zapspace-whisper
```

O instalador é montado pelo Inno Setup a partir de `packaging/windows/ZapSpace.iss`, como faz `.github/workflows/windows.yml`.

### Linux

Baixe o pacote `zapspace_<versão>_amd64.deb` da página de Releases (a cada mudança na `main` ele também sai do fluxo **Linux** do GitHub Actions, como o artefato `zapspace-linux-deb`).

```bash
sudo apt install ./zapspace_*_amd64.deb
```

O passo a passo, as pastas e o que fazer se algo falhar estão em [docs/LINUX.md](docs/LINUX.md).

Para compilar no Ubuntu ou no Debian, instale o Rust 1.95 ou mais novo, o CMake e estes pacotes:

```bash
sudo apt install pkg-config libdbus-1-dev libasound2-dev libxkbcommon-dev libwayland-dev libx11-dev libxcursor-dev libxrandr-dev libxi-dev nasm libclang-dev
```

```bash
cargo build --release --locked -p zapspace-ui -p zapspace-webcam -p zapspace-whisper
```

```bash
packaging/linux/build-deb.sh 1.5.0 target/release target/installer
```

### Vincular um número do WhatsApp

Abra o ZapSpace, clique em **Adicionar**, escolha **WhatsApp** (já vem marcado), dê um nome e uma cor à conta e leia o QR code no celular: WhatsApp > Configurações > Aparelhos conectados > Conectar um aparelho. Também dá para digitar um código no celular em vez de ler o QR code.

### Conectar uma conta do Telegram

Clique em **Adicionar**, escolha **Telegram**, dê um nome e uma cor e leia o QR code no celular (Telegram > Configurações > Dispositivos > Conectar dispositivo) ou entre com o número de telefone, o código e, se a conta tiver, a senha da verificação em duas etapas. O passo a passo está em [Telegram](docs/TELEGRAM.md).

### Onde ficam os dados

Na primeira vez o macOS cria o item **"ZapSpace"** no Chaveiro e pode pedir permissão. Os dados ficam em:

| Sistema | Contas e conversas (cifradas) | Registro de erros |
| --- | --- | --- |
| macOS | `~/Library/Application Support/ZapSpace` | `~/Library/Logs/ZapSpace/zapspace.log` |
| Windows | `%APPDATA%\ZapSpace` | `%LOCALAPPDATA%\ZapSpace\Logs\zapspace.log` |
| Linux | `~/.local/share/zapspace` | `~/.local/state/zapspace/zapspace.log` |

## Atualizações

O ZapSpace confere sozinho se saiu uma versão nova: pouco depois de abrir e uma vez por dia, na página de Releases do projeto. Quando há, uma faixa no alto da janela diz qual é a versão e pergunta. **Nada é baixado antes de você clicar em Atualizar.** **Agora não** tira o aviso e não volta a perguntar por aquela versão; **Novidades** abre as notas no navegador. Para conferir na hora: **Contas** > **Procurar atualização**.

O arquivo baixado é conferido com o tamanho e o SHA-256 que o GitHub informa para a versão antes de qualquer coisa ser instalada. Depois, cada sistema faz o que dá para fazer sem pedir senha:

| Sistema | O que o Atualizar faz |
| --- | --- |
| macOS | Baixa o `.dmg`, troca o `ZapSpace.app` onde ele está e abre o ZapSpace de novo. Se o aplicativo estiver numa pasta em que não dá para gravar, o `.dmg` é aberto para você arrastar. |
| Windows | Baixa o instalador, fecha o ZapSpace, instala (sem administrador, com a barra de progresso do instalador) e abre de novo. |
| Linux | Baixa o `.deb` para a pasta Downloads e o abre com o instalador do sistema, que pede a sua senha. A faixa também mostra o comando `sudo apt install` para o terminal. |

As contas e as conversas não são tocadas. No macOS, como o aplicativo ainda não é assinado com um certificado da Apple, o sistema pode pedir de novo as permissões de microfone, câmera e Chaveiro depois de atualizar.

## Atalhos

No Windows e no Linux, use **Ctrl** onde a tabela diz **⌘**.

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

- Tudo o que vai para o disco é criptografado com SQLCipher: mensagens, contatos, fotos de perfil, as chaves do aparelho vinculado ao WhatsApp e a sessão do Telegram. A chave mestra fica no chaveiro do sistema (Chaveiro do macOS, Gerenciador de Credenciais do Windows, chaveiro da sessão no Linux), e cada conta usa uma chave derivada.
- O programa **se recusa a gravar** se o SQLite da compilação não for SQLCipher, em vez de gravar em claro sem avisar.
- O log nunca contém texto de mensagem. No Mac ele fica em `~/Library/Logs/ZapSpace/zapspace.log`, legível só pelo seu usuário; os caminhos do Windows e do Linux estão na tabela de [Onde ficam os dados](#onde-ficam-os-dados).
- Não há telemetria nem servidor do projeto: o aplicativo fala com o WhatsApp, com o Telegram quando há uma conta dele conectada e, quando você pede a prévia de um link, com o site do link.
- Numa conta do Telegram, a sessão fica cifrada no computador e só é enviada ao Telegram. As mensagens do Telegram ficam nos servidores dele e não são cifradas de ponta a ponta; chats secretos não entram. Não há opção de esconder leitura, "digitando" ou presença numa conta do Telegram, porque os termos da API proíbem.

Para avisar de uma falha de segurança, veja [SECURITY.md](SECURITY.md).

## O que ainda não foi verificado

O autor usa o aplicativo com contas reais no dia a dia, no Mac, mas nem tudo passou por esse teste:

- **Windows e Linux.** O que está conferido é o que a integração contínua executa a cada mudança: compilação, todos os testes, `clippy` sem avisos, o instalador instalado numa máquina limpa e o auxiliar de câmera com imagens inventadas (no Linux, também com a câmera de teste do kernel e com o chaveiro de verdade). O uso com conta real nesses sistemas não está registrado aqui como o do Mac.
- **Ligações do Telegram**: a voz e o vídeo (em VP8, para um celular que não aceita H.264) foram conferidos numa ligação real com o aplicativo oficial, pelo protótipo; dentro do ZapSpace, só nos testes. Ainda não usam os servidores de retransmissão do Telegram.
- **Ligações de voz** funcionam com conta real. As de **vídeo** conectam com conta real; a correção do giro da imagem recebida e o envio a 30 quadros por segundo ainda não foram conferidos numa ligação de verdade. As **ligações em grupo** foram testadas só contra o simulado, nunca com conta real. O som do microfone passa por cancelamento de eco, redução de ruído e controle de volume (o processamento de voz do WebRTC, em Rust), conferido numa ligação real no Mac; no Windows e no Linux o mesmo código ainda não foi ouvido numa ligação.
- **Responder citando**, **responder no particular**, **responder a um status** e o **clique na notificação** foram testados só contra o simulado. A resposta citada vale para texto: um anexo ainda sai sem a citação. A curtida num status é uma resposta com 💚 na conversa da pessoa, não a curtida própria do WhatsApp, que a biblioteca ainda não oferece.
- O **menu de botão direito** da lista, **sair e excluir grupo** e o **som por número** foram conferidos no Mac com conta real.
- **Enviar contato**, **menção na legenda de um anexo**, **Dados da mensagem** (quem leu), o aviso de **grupo só de administradores** e o acerto de **não lidas ao responder pelo celular** foram testados só contra o simulado.
- As **configurações da conta** (privacidade, bloqueados, nome e recado) foram testadas só contra o simulado. Apagar conversa no WhatsApp funciona com conta real.
- A **gestão de grupos**, as **comunidades**, os **cartões de produto** e o **histórico de ligações** foram testados só contra o simulado. O **catálogo da própria conta comercial** ainda não foi lido de uma conta real, e no histórico falta confirmar que o celular manda as ligações antigas.
- O **menu da foto aberta** (reagir, responder, ir para a mensagem, editar e apagar) foi conferido no modo de demonstração; editar uma foto recebida e enviá-la ainda não foi feito com conta real.
- O **Telegram** foi testado contra um serviço simulado. Com uma conta de verdade só rodou o protótipo que veio antes do adaptador, com a mesma biblioteca. A lista do que conferir ao vincular a primeira conta está em [Telegram](docs/TELEGRAM.md).
- **Macs Intel** e versões antigas do macOS não foram testados.
- A busca dentro da conversa acha palavras inteiras ou o começo da última palavra, não trechos no meio de uma palavra.

## Como é feito

Um workspace Cargo com dez crates. O motor não depende da interface, e tudo é testado contra um WhatsApp e um Telegram falsos, em memória, sem rede. O mesmo código compila nos três sistemas; o que é de cada um fica atrás de `cfg`.

| Crate | Papel |
| --- | --- |
| `zapspace-model` | Tipos de domínio: conta, conversa, mensagem |
| `zapspace-store` | Arquivo criptografado de uma conta: SQLCipher, busca de texto (FTS5), caixa de saída, figurinhas |
| `zapspace-wa` | A fronteira com o WhatsApp: trait `Backend`, WhatsApp falso para testes e o adaptador do `whatsapp-rust` |
| `zapspace-tg` | Uma conta do Telegram, pela API do Telegram (biblioteca `grammers`): o mesmo trait `Backend`, com a sessão no SQLCipher |
| `zapspace-core` | O motor: contas, supervisão das conexões, notificações, chaves |
| `zapspace-media` | Prepara anexos: fotos, vídeo, áudio, miniaturas, figurinhas |
| `zapspace-editor` | O editor de fotos, sem interface |
| `zapspace-cli` | Ferramenta de linha de comando `zapspace` (demo, link, link --telegram, run) |
| `zapspace-ui` | A janela, em egui |
| `zapspace-webcam` | Auxiliar das ligações de vídeo no Windows e no Linux: abre a webcam e codifica e decodifica H.264 |
| `zapspace-player` | Auxiliar que toca os vídeos recebidos no Windows, com os decodificadores do sistema (Media Foundation) |
| `zapspace-whisper` | Auxiliar da transcrição de áudio no Windows, no Linux e em Macs anteriores ao macOS 26: whisper.cpp, no próprio computador |

Para ir mais fundo: [arquitetura](docs/ARQUITETURA.md) (decisões, medições de memória, riscos) e [mídia](docs/MIDIA.md) (anexos, áudio, vídeo, figurinhas).

## Desenvolvimento

```bash
cargo test --workspace
```

```bash
cargo clippy --workspace --all-targets
```

São cerca de 530 testes, todos sem rede e sem janela. A cada mudança na `main`, o GitHub Actions compila, testa, roda o `clippy` com avisos como erro e monta o instalador no Windows (`.github/workflows/windows.yml`) e no Ubuntu 22.04 (`.github/workflows/linux.yml`). O `cargo build` sem `-p zapspace-ui` deixa a janela de fora e compila só o motor em segundos. O diretório `target/` de desenvolvimento ocupa vários GB.

Quer contribuir? Leia o [CONTRIBUTING.md](CONTRIBUTING.md).

## Licença

[MIT](LICENSE). As dependências têm as próprias licenças.
