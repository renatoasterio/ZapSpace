# Protótipo de risco: conta Telegram

Código descartável. Existe para responder, antes de qualquer mudança no
workspace, às perguntas em aberto do plano de trazer contas do Telegram para o
ZapSpace. Não faz parte do workspace (tem o seu próprio `Cargo.lock`) e nada
daqui vai para o programa: o que der certo é reescrito no crate `zapspace-tg`.

Usa a biblioteca [grammers](https://codeberg.org/Lonami/grammers) 0.12, que fala
o protocolo do Telegram (MTProto) em Rust puro.

## O que ele já respondeu, sem conta

| Pergunta | Resposta | Como foi conferido |
| --- | --- | --- |
| O grammers traz uma segunda SQLite? | Não | `cargo tree -i libsql` não acha o pacote; `cargo tree -i libsqlite3-sys` mostra uma só, a 0.40 com SQLCipher |
| Linka junto do SQLCipher? | Sim | `link-check` responde SQLite 3.54.1 e SQLCipher 4.20.0 |
| Dá para guardar a sessão no nosso SQLCipher? | Sim | `src/store.rs` implementa `grammers_session::Session` sobre `rusqlite`; 12 testes |
| A sessão fica cifrada em disco? | Sim | teste lê o arquivo: sem cabeçalho de SQLite e sem o valor gravado; chave errada e arquivo em claro são recusados |
| A biblioteca aceita essa sessão? | Sim | `SenderPool::new` compila com ela (teste `the_library_takes_it_as_a_session`) |
| As chamadas de QR, patrocinadas e callback de bot existem na camada embutida? | Sim (camada 233) | `auth.exportLoginToken`, `auth.importLoginToken`, `updateLoginToken`, `messages.getSponsoredMessages`, `messages.getBotCallbackAnswer` no esquema; as sondas `qr`, `sponsored` e `bot` compilam contra elas |
| Dá para guardar uma mídia no nosso formato e baixá-la depois? | Compila; falta rodar | `StoredFile` implementa `Downloadable` sem tipos da biblioteca; testes de ida e volta |

As medidas de tamanho estão no fim deste arquivo.

## O que só você pode rodar

O resto depende de uma conta de verdade e das suas credenciais de API. Quem
digita telefone, código, senha, `api_id` e `api_hash` é você, no seu terminal.

### Antes de começar

1. Em <https://my.telegram.org> → *API development tools*, crie um aplicativo e
   anote o `api_id` e o `api_hash`. São seus e não devem ser compartilhados.
2. Use, se puder, uma conta de teste ou secundária. Conta que entra por cliente
   de terceiros fica sob observação do Telegram; o risco é pequeno, mas existe.

```bash
cd prototypes/telegram-spike
```

```bash
cargo build --release
```

Daqui em diante os comandos são `./target/release/telegram-spike <comando>`.

### Onde as coisas ficam

- Sessão e credenciais: `~/Library/Application Support/ZapSpaceTelegramSpike/device.db`,
  cifrado com SQLCipher. `--data PASTA` usa outra pasta.
- Chave desse arquivo: item "ZapSpace Telegram spike" no Keychain do macOS. O
  macOS pode pedir permissão de novo depois de recompilar; é esperado.
- Nada é impresso além de tipos, contagens, ids de mensagem e tempos. Nomes,
  usuários, telefones e textos nunca aparecem, então a saída pode ser colada num
  relatório.
- Cada login aparece no celular em Configurações → Dispositivos como
  "ZapSpace (protótipo)".

Para apagar tudo no fim: rode `logout`, apague a pasta de dados e remova o item
do Keychain:

```bash
security delete-generic-password -s "ZapSpace Telegram spike" -a session-key
```

### Roteiro

Rode na ordem. Em cada passo, o que interessa é a saída inteira.

**1. Login por QR code** (`qr`, ou `qr --light` em terminal de fundo claro)

Pede as credenciais na primeira vez e desenha o código. No celular:
Configurações → Dispositivos → Conectar dispositivo.

Responde: se `updateLoginToken` chega antes de haver sessão (a linha "chegou: o
código foi lido") ou se é preciso esperar o código vencer; se a troca de
datacenter funciona (linha "importando o token lá", quando a conta não mora no
datacenter 2); se a senha de duas etapas é pedida e aceita depois do QR.

**2. O que a sessão guardou** (`whoami`)

Responde: se a sessão sobrevive a um processo novo sem pedir nada.

**3. Sair e entrar por telefone** (`logout`, depois `login`)

Responde: por onde o código é enviado e com quantos dígitos (é o que a tela de
login vai mostrar); código errado; senha de duas etapas; `FLOOD_WAIT`, se vier
(não tente de novo antes do tempo que ele disser).

**4. Lista de conversas** (`dialogs`)

Responde: tempo e memória para percorrer todas as conversas, e quantos peers a
sessão passa a lembrar.

**5. Eco do envio** (`echo`)

Envia uma mensagem às Mensagens Salvas com um id escolhido aqui, envia de novo
com o mesmo id, e apaga o que criou.

Responde: se o eco chega pela stream antes ou depois do retorno da chamada (é o
que decide a trava de envio do adaptador); se `updateMessageID` aparece; se o
servidor recusa o id repetido (`RANDOM_ID_DUPLICATE`) ou duplica a mensagem.

**6. Queda entre receber e gravar** (`watch`)

```bash
./target/release/telegram-spike watch --commit never --seconds 600
```

Com ele rodando, envie três mensagens para si pelo celular e espere as três
linhas aparecerem. Em outro terminal:

```bash
pkill -9 telegram-spike
```

Depois:

```bash
./target/release/telegram-spike watch --commit each --seconds 30
```

Esperado: as mesmas três mensagens de novo, com os mesmos ids. Mate outra vez
com `pkill -9` e rode o mesmo comando: agora nenhuma das três deve voltar.

Responde: se nada se perde quando o programa morre antes de gravar, e se gravar
o estado até o último update confirmado basta para não receber em dobro.

**7. Rede que cai e volta** (`watch --seconds 300`)

Desligue o Wi-Fi por uns 30 segundos, envie uma mensagem para si pelo celular
(nos dados móveis) e religue.

Responde: se a conexão volta sozinha, em quanto tempo, e se a mensagem do
intervalo chega sem reiniciar.

**8. Custo em repouso** (`watch --quiet --seconds 300`)

Responde: memória e CPU de uma conta conectada e parada (linhas "ao começar" e
"ao terminar").

**9. Mídia depois de reiniciar** (`media`, depois `media --again`)

Antes, envie uma foto para as Mensagens Salvas. O primeiro comando baixa e
anota; o segundo, num processo novo, baixa só com a anotação. O arquivo baixado
é apagado em seguida.

Responde: se a referência guardada no nosso formato basta para baixar depois,
inclusive de outro datacenter, e o que acontece quando ela vence.

**10. Bot** (`bots`, e depois `bot @nome --start --press`)

`bots` olha os bots com que a conta já conversa e descreve o teclado da última
mensagem de cada um, sem enviar nada.

Escolha um bot que responda com botões. `--start` envia `/start`; `--press`
aperta o primeiro botão de callback.

Responde: se os teclados chegam legíveis e se apertar um botão funciona por
chamada direta.

**11. Canal** (`sponsored @canal`)

Um canal público grande, de preferência em que você não esteja inscrito.

Responde: se as mensagens patrocinadas vêm (os termos da API obrigam a
mostrá-las) e se as postagens trazem a contagem de visualizações. Conta Premium
não recebe patrocinadas: "nenhuma agora" também prova que a chamada funciona.

Se a digitação ficar invisível depois de um Ctrl-C num campo escondido, digite
`stty echo` e Enter.

## Resultados com conta

Preenchido à medida que o roteiro é rodado.

| Passo | Resultado |
| --- | --- |
| 1. QR code (2026-12-10) | **Funciona.** `updateLoginToken` chegou antes de haver sessão, 0,3s depois da leitura, sem precisar esperar o código vencer. A conta mora no datacenter 1: a troca (`loginTokenMigrateTo` → `auth.importLoginToken`) levou 2,1s. Os códigos se renovaram sozinhos a cada 30s. A sessão ficou com o datacenter da conta, quem é a conta e o ponto de partida dos updates. Conta sem senha de duas etapas: a senha depois do QR segue sem teste. |
| 2. Sessão num processo novo | **Funciona.** Um processo novo abriu o arquivo cifrado, conectou no datacenter 1 e se identificou sem pedir nada. Recém-conectado: 12,2 MiB de memória. |
| 3. Sair e entrar por telefone | **Funciona.** `logout` encerrou a sessão no servidor e removeu-a da pasta, mantendo as credenciais. `login` não pediu as credenciais de novo; o servidor mandou refazer o pedido no datacenter 1 (erro 303, tratado); o código foi enviado pelo próprio aplicativo (`auth.sentCodeTypeApp`), com 5 dígitos, sem via alternativa nem prazo de reenvio; entrou em 15,7s contando a digitação. Não exercitado: código errado, senha de duas etapas (a conta não tem) e `FLOOD_WAIT`. |
| 4. Lista de conversas | **Funciona.** 115 conversas (93 pessoas, 10 bots, 8 grupos, 4 canais) lidas em 0,6s, numa só passada. A memória foi de 12,3 para 14,1 MiB e a sessão passou a lembrar 127 peers. |
| 5. Eco do envio | **Funciona, com quatro lições.** (a) O retorno da chamada (130ms) e o eco na stream chegam no mesmo instante: não há ordem em que se apoiar. (b) Na stream, `updateMessageID` (que liga o nosso `random_id` ao id do servidor) vem **antes** da mensagem, no mesmo lote. (c) Reenviar com o mesmo `random_id` não duplica nem dá erro: o servidor devolve a mesma mensagem (id 1586), com o texto original. Testado com 3s de intervalo; a janela total é desconhecida. (d) A stream entregou a mesma mensagem duas vezes, uma por envio. |
| 6. Queda entre receber e gravar | **Nada se perde.** Quatro mensagens privadas (ids 1587 a 1590) e seis de um canal foram recebidas sem gravar o estado; no processo seguinte voltaram todas, por diferença, em 1 segundo. Depois de gravado o estado, uma terceira rodada não recebeu nenhuma de novo (0 updates). Não exercitado: a morte com `kill -9` no meio de uma gravação (as rodadas terminaram sozinhas ou por Ctrl-C); fica para um teste automático do adaptador. |
| 9. Mídia depois de reiniciar | **Funciona.** Foto de 127.453 bytes baixada em 0,48s; num processo novo, baixada de novo em 0,49s só com a anotação no nosso formato (130 bytes), com bytes idênticos. Não exercitado: mídia em datacenter diferente do da conta (a foto estava no 1) e referência de arquivo vencida. |
| 10. Bots (`bots`, que olha os bots com que a conta já conversa) | **Os teclados chegam legíveis.** Em 10 bots, 3 terminavam com teclado: botão de link (`inlineButtonTypeUrl`), botão de mini-app (`inlineButtonTypeWebView`) e uma ordem de esconder o teclado (`replyKeyboardHide`). Nenhum tinha botão de callback, então **apertar um botão (`messages.getBotCallbackAnswer`) segue sem teste**; fica para a entrega 9, com um bot de teste próprio. |
| 11. Canal (`sponsored @telegram`) | **A chamada funciona.** O nome foi resolvido como canal, as 5 últimas postagens foram lidas, todas com contagem de visualizações. `messages.getSponsoredMessages` foi aceita e respondeu vazio, o que é esperado num canal oficial. **Falta ver um anúncio de verdade** (o formato de uma patrocinada com texto, botão e mídia), num canal de notícias grande; fica para a entrega 8. |
| 8. Custo em repouso | 11,3 MiB de memória e 0,07s de CPU ao fim de 6,5 minutos conectada, com 29 updates recebidos. |

**Risco achado no passo 6, que muda o desenho.** Quando os updates chegam por
diferença (depois de reconectar ou de reabrir o programa), **todos os updates do
lote trazem o contador final do lote** (`pts=2967` nas quatro mensagens e na
marca de leitura que veio antes delas). Gravar o estado a cada update, como
`probes::commit` faz, marcaria o lote inteiro como recebido já no primeiro
update: uma queda no meio perderia as mensagens seguintes. A regra para o
adaptador é gravar o contador de um update só quando chegar um update com
contador maior ou quando a stream ficar ociosa, isto é, por lote e não por
update. Na entrega em tempo real cada update tem o seu contador e o problema não
aparece, o que o tornaria difícil de notar depois.

Outras observações do passo 6:

- Mensagens do canal/supergrupo chegaram de 60 em 60 segundos exatos, com até
  45s de atraso sobre a hora de envio; as privadas chegaram na hora. A biblioteca
  consulta o canal por tempo em vez de receber empurrado. A conversa aberta vai
  precisar de consulta mais frequente.
- Na diferença, uma mensagem apagada no intervalo não volta, e uma editada volta
  já com o texto final.
- Mensagens enviadas por outro aparelho da conta trazem `updateMessageID` com um
  `random_id` que não é nosso. O adaptador ignora os que não reconhece.
- O estado tinha "canais 0" depois do login e "canais 8" depois de `dialogs`:
  confirma o achado 4 abaixo.

Consequências do passo 5 para o adaptador:

- O casamento entre a mensagem pendente e a do servidor pode ser feito pela
  própria stream, com `updateMessageID`, sem depender de quem chega primeiro. A
  trava de envio prevista no plano deixa de ser necessária.
- O arquivo precisa mesmo ignorar a segunda entrega de um id já gravado.
- Mensagem nas Mensagens Salvas chega com `out = false`. "É minha" tem de ser
  decidido pelo remetente, não por esse sinal.
- A exclusão feita por nós volta pela stream sem os ids (o servidor só responde
  com contadores). Os ids saem do nosso próprio pedido.
- Marcas de leitura chegam como update cru (`updateReadHistoryInbox`).

Observação do passo 1: a sessão guardou chave para os datacenters 1 e 2. A do 2
é a da conexão inicial, que não chegou a ser autorizada; o adaptador pode
descartá-la ao trocar de datacenter.

## Achados da leitura do código do grammers 0.12

Valem para o desenho do adaptador, independentemente das sondas.

1. **Login pela biblioteca pode derrubar a tarefa.** `request_login_code` chama
   `unimplemented!()` quando o servidor responde que o envio do código é pago, e
   `panic!` em outras respostas inesperadas; `check_password` faz `unwrap` nos
   parâmetros da senha. O protótipo faz o login por chamadas diretas
   (`auth.sendCode`, `auth.signIn`), o que também devolve por onde o código foi
   enviado e o seu tamanho. Só a conferência da senha usa a biblioteca.
2. **O fim do login é privado.** `complete_login` não é público; depois do QR é
   preciso repetir o que ele faz (lembrar quem é a conta e o ponto de partida dos
   updates). Está em `Link::complete_login`.
3. **A fila de updates descarta quando enche.** A capacidade padrão é 100; o
   protótipo usa 4096. O que cai é recuperado depois por diferença, mas o
   adaptador não deve contar com a fila como armazenamento.
4. **Quem grava o estado dos updates.** A biblioteca só grava em quatro
   momentos: no login, na primeira leitura de uma sessão sem estado, quando se
   pede (`sync_update_state`) e **ao percorrer a lista de conversas**, quando
   grava o contador de cada canal visto. Os três primeiros combinam com a regra
   "só gravar depois que o motor confirmou". O último não: `iter_dialogs` avança
   o estado dos canais sozinho. O adaptador deve ler a lista de conversas por
   chamada direta, ou tratar essa leitura como um ponto de reconciliação.
5. **Cada update traz um contador**, o que permite gravar o estado até onde o
   motor confirmou, em vez do estado interno da biblioteca, que pode estar
   adiante. Mas o contador é por lote quando os updates vêm por diferença: ver o
   risco achado no passo 6.
6. **`iter_dialogs` também tem um `panic!`** para uma resposta que não deveria
   vir. Como o perfil de release do workspace mantém `panic = "unwind"`, um
   pânico fica contido na tarefa da conta, desde que o adaptador o trate como
   queda de conexão.

## Medidas

Tiradas em macOS arm64, com o mesmo perfil de release do workspace (LTO thin,
uma unidade de geração de código, símbolos removidos).

| Medida | Valor |
| --- | --- |
| Binário do protótipo | 6,6 MiB |
| O mesmo sem o grammers (SQLCipher, tokio, QR, Keychain) | 2,3 MiB |
| Peso do grammers e do código que o usa | cerca de 4,3 MiB |
| Pacotes que o grammers usa | 78, dos quais 16 não estão no `Cargo.lock` do workspace, mais 2 de build |
| Pacotes já presentes no workspace em outra versão | até 7 (`block-buffer`, `cpufeatures`, `ctutils`, `getrandom`, `hybrid-array`, `num-bigint`, `signal-hook-registry`); parte deve unificar ao resolver junto |

Os 16 novos: os seis `grammers-*`, `crypto-bigint`, `crypto-primes`,
`glass_pumpkin`, `pbkdf2`, `md5`, `mime`, `mime_guess`, `unicase`, `os_info` e
`locate-locale`. Os de build: `grammers-tl-gen` e `grammers-tl-parser`.

O protótipo usa só parte da biblioteca, então o peso no programa tende a ser um
pouco maior que o medido aqui. Memória e CPU em repouso saem do passo 8.

## Chamadas de voz e vídeo (protótipo do caminho em Rust)

Pergunta: dá para fazer uma ligação de voz entre o ZapSpace e o aplicativo
oficial do Telegram sem a biblioteca C++ dos clientes oficiais?

O que está em `src/call`:

| Arquivo | Papel |
| --- | --- |
| `dh.rs` | chave da chamada: Diffie-Hellman no grupo de `messages.getDhConfig`, conferência dos valores e impressão da chave |
| `wire.rs` | sinalização da versão 10.0.0: mensagens numeradas, confirmadas e reenviadas, cifradas com AES-256-CTR e `msg_key` derivados da chave da chamada |
| `media.rs` | sessão WebRTC com o `str0m` (ICE, DTLS-SRTP, canal "data"), endereço visto de fora por STUN e voz em Opus |
| `sound.rs` | microfone e alto-falante no formato de chamada do programa (16 kHz, quadros de 60 ms), sem cancelamento de eco |
| `camera.rs` | câmera e decodificação pelo ajudante do próprio programa (`zapspace-camera`, H.264 do sistema); VP8 da imagem pequena da câmera; guarda algumas imagens do outro lado em PNG |
| `vp8.rs`, `vp8.c` | VP8 pela libvpx (BSD-3), ligada de forma estática por `build.rs`; o único `unsafe` do protótipo, atrás de cinco funções em C que não expõem nenhuma estrutura da libvpx |
| `mod.rs` | `phone.requestCall`, `acceptCall`, `confirmCall`, `sendSignalingData`, `discardCall` e o resumo |

Escolhas:

- **Só a versão 10.0.0.** É a mais simples que os aplicativos oficiais ainda
  aceitam: oferta e resposta SDP e candidatos em JSON, sem SCTP nem gzip por
  cima da sinalização. A 11.0.0 (padrão de produção) é a mesma coisa com essa
  camada a mais; fica para depois de a 10 funcionar.
- **`str0m` 0.26 com a criptografia em Rust** (`rust-crypto`): nada de C a
  compilar além do Opus, que o programa já usa.
- **Vídeo em H.264 e VP8.** H.264 é o que o ajudante de câmera faz e o que o
  motor oficial prefere depois do H.265, e vem primeiro na oferta. VP8 é para
  os aparelhos cujo Telegram não tem codificador H.264: o motor oficial só
  aceita um formato que saiba codificar e decodificar, e no primeiro teste
  real um celular recusou a linha de vídeo inteira por isso. O VP8 sai da
  imagem inteira da câmera (640×480, 30 por segundo, 1 Mbit/s), que o
  ajudante passou a escrever quando recebe a ordem `R 1` (tipo 5 na saída);
  o ajudante instalado, mais antigo, só tem a imagem pequena (cerca de
  212×160), e ela é usada então. O protótipo procura o ajudante ao lado do
  próprio binário antes do instalado: compile-o com
  `xcrun swiftc -swift-version 5 -O crates/zapspace-ui/helper/camera.swift -o prototypes/telegram-spike/target/release/zapspace-camera`. `--vp8` oferece só VP8. Ao abrir o canal de dados cada lado manda
  `{"@type":"MediaState", "videoState":"active", …}`: é por ele que o
  aplicativo do outro lado decide mostrar o vídeo. A rotação dos celulares
  vem na extensão RTP de orientação e é passada ao decodificador.
- **Sem cliente TURN.** Este lado oferece o endereço local e o visto pelo
  STUN; o aplicativo do outro lado oferece os relés TURN dele. Se a rede dos
  dois bloquear o caminho direto, a conexão depende desses relés. Os
  refletores próprios do Telegram (não são TURN) não são usados.

Sem conta, já respondido: os dois lados de uma chamada dentro deste computador
se ligam e se ouvem (teste `two_ends_on_this_computer_hear_each_other`: oferta,
resposta, ICE, DTLS, canal de dados e voz nos dois sentidos em menos de 2 s), e
com vídeo também (`two_ends_on_this_computer_see_each_other`: o ajudante com
imagens inventadas, H.264 nos dois sentidos, 640×480 decodificado dos dois
lados e o estado "vídeo ativo" recebido por cada um), e em VP8 quando o lado que
atende não tem H.264 (`two_ends_see_each_other_in_vp8_when_one_has_no_h264`).

Primeiro teste real (contra o aplicativo oficial num celular): a versão 10.0.0
foi aceita, a conexão saiu em menos de 1 s e a voz passou nos dois sentidos;
o vídeo foi recusado pelo celular, sem H.264 em comum, o que levou ao VP8.

Com conta, só você pode rodar (use fones de ouvido; o macOS pede o microfone
para o Terminal na primeira vez):

```text
target/release/telegram-spike call @nome --video --seconds 60
target/release/telegram-spike answer --wait 120 --seconds 60
```

Custo medido: o binário de release foi de 6,6 MiB para 12 MiB (12,5 MiB com a
libvpx estática), e o `Cargo.lock` do protótipo ganhou 192 pacotes (str0m,
criptografia em Rust, cpal, Opus); a libvpx vem do sistema na compilação
(`brew install libvpx`, ou `LIBVPX_PREFIX`). Boa parte já está no workspace (cpal, Opus, AES, SHA).

A câmera é a do ajudante instalado com o ZapSpace
(`/Applications/ZapSpace.app/Contents/MacOS/zapspace-camera`, ou o caminho em
`ZAPSPACE_CAMERA`); o macOS pede a câmera para o Terminal na primeira vez.
`--fake-camera` manda imagens inventadas no lugar dela. Até 8 imagens do outro
lado, uma a cada 5 s, ficam em `chamada-video/` na pasta de dados do
protótipo; apague-as depois de olhar.

`call` liga para a pessoa (com `--video`, chamada de vídeo) e desliga sozinho; `answer` espera você ligar do
celular para a conta do protótipo e atende, com câmera se a chamada for de
vídeo. A saída diz cada passo, a versão
combinada, quantos servidores vieram, os tipos de candidato, os estados do ICE,
quando conectou e quantos pacotes de voz foram e vieram. Nunca nomes, números
ou endereços.
