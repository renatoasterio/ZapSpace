# Arquitetura do ZapSpace

Este documento registra o que foi decidido, por quê, e o que ainda não foi validado. Os números de memória só valem depois de medidos; onde ainda não foram, está escrito.

O ZapSpace nasceu no macOS, e a maior parte deste documento descreve esse sistema: as medições, os auxiliares em Swift e as decisões da seção 10 (inclusive a linha "Outros sistemas", escrita antes dos portes). Desde dezembro de 2026 o mesmo código roda também no **Windows** e no **Linux**; o que muda neles está na seção 12.

## 1. Objetivo e prioridades

Um único aplicativo nativo que mantém **várias contas de WhatsApp conectadas ao mesmo tempo**, numa janela só: a conta da empresa, a de um cliente, a pessoal. Hoje isso exige o app do macOS, o WhatsApp Web no Chrome e outro no Firefox, e fechar um navegador por engano significa deixar de responder alguém.

Desde a versão 0.3.0, contas pessoais do **Telegram** entram na mesma janela, como mais um canal (seção 3). As prioridades abaixo valem para os dois serviços; onde o texto diz "número", leia também "conta do Telegram".

Em ordem de importância:

1. **Nunca perder nem esquecer uma mensagem.** Toda conta fica conectada em segundo plano, o aplicativo avisa de qualquer conta, e uma mensagem só é confirmada ao WhatsApp depois de gravada em disco.
2. **Pouca memória e pouco CPU.** Um processo só, um runtime pequeno, nada de navegador embutido por conta.
3. **Saber sempre qual número está ativo.** Cada conta tem nome e cor; a barra de contas mostra o estado da conexão e as não lidas de cada uma, e a conversa aberta diz por qual número se escreve.
4. **Privacidade.** Nada em claro no disco, nada de conteúdo em log, nada saindo da máquina além do próprio protocolo do WhatsApp.

## 2. Decisões

| Decisão | Motivo | Custo |
| --- | --- | --- |
| Construir do zero sobre [`whatsapp-rust`](https://crates.io/crates/whatsapp-rust) 0.8 (MIT), em vez de bifurcar o ZapFast | O motor próprio fica independente da interface e dá para medir e controlar a memória de ponta a ponta | Mais código nosso para manter |
| **Cliente não oficial** | É o único caminho para usar o próprio número em vários aparelhos sem a API empresarial | Risco de restrição ou banimento do número pelo WhatsApp (seção 9) |
| Motor sem interface (`zapspace-core`) e a interface por cima | Dá para trocar de interface, testar tudo sem janela e medir a interface sozinha | Uma camada a mais |
| Um processo, um runtime Tokio pequeno (2 threads de trabalho), uma tarefa por conta | Memória e troca de contexto mínimas; uma conta que falha não derruba as outras | Mais disciplina: nada pode bloquear |
| SQLCipher para tudo que vai ao disco | Mensagens e chaves do aparelho vinculado nunca ficam em claro | Compila SQLCipher junto (no macOS usa o CommonCrypto, sem OpenSSL) |
| Uma pasta por conta | Remover uma conta é apagar uma pasta; nada é compartilhado entre contas | Pequena duplicação |
| **Interface em Rust puro (egui)**, escolhida pelo dono do projeto em 2026-12-02, embora a medição recomendasse SwiftUI (seção 10) | O aplicativo nativo do WhatsApp para macOS que ele usa todo dia é lento, pesado e trava, com muita memória e swap; ele quer tudo em Rust, e o egui medido (71,5 MiB no protótipo e perto de 68 MiB na janela real em demonstração, as duas visíveis numa tela Retina, seção 10) é bem menos que os 317 MB daquele aplicativo | 28 MiB a mais que o SwiftUI com a conversa aberta; notificações, selo no Dock, barra de menus, ditado e acessibilidade viram trabalho nosso |

## 3. Visão geral

```
zapspace-model     tipos de domínio, sem dependências pesadas
   ▲      ▲
   │      └───────────────┐
zapspace-store             │      arquivo criptografado de uma conta (SQLCipher + FTS5)
   ▲                       │
   │             zapspace-wa      trait Backend  ─┬─ MockBackend (WhatsApp falso, em memória)
   │                 ▲            Command/Event   ├─ WhatsAppBackend (whatsapp-rust, feature `whatsapp`)
   │                 │                            └─ TelegramBackend (zapspace-tg, API do Telegram)
   └────────┬────────┘
       zapspace-core          Workspace → uma tarefa (ator) por conta, supervisão, foco, notificações
            ▲
   ┌────────┴────────┐
zapspace-cli      zapspace-ui (a janela, em egui; seção 10)
```

A interface faz só três coisas: **lê** o arquivo direto (leituras nunca esperam gravações), **chama** os métodos pequenos e sem bloqueio de `AccountHandle`, e **escuta** os `Event` do motor, que carregam identificadores e nunca texto de mensagem. Quem fica atrás do receptor e se atrasa recebe `Lagged` e relê o que está mostrando.

## 4. O contrato com o WhatsApp (`zapspace-wa`)

O resto do programa só conhece o trait `Backend`: "inicie uma conexão para esta conta e me dê um canal de `Event` e um de `Command`". Duas implementações:

- **`MockBackend`**: um WhatsApp em memória que também faz o papel do celular e da rede (ler o QR code, entregar mensagens, derrubar a conexão, travar o backend). Alimenta os testes e o `zapspace demo`.
- **`WhatsAppBackend`** (feature `whatsapp`): usa o `whatsapp-rust`. A feature é opcional para que o motor e seus testes compilem em segundos, sem a pilha de protocolo.

Trocar de biblioteca de protocolo mexe em um módulo só.

### Mais de um serviço: `Channel` e `Capabilities`

Cada conta tem um **canal** (`Channel::WhatsApp` ou `Channel::Telegram`, em `zapspace-model`), gravado em `accounts.json`. O `Workspace` recebe um backend por canal (`Backends`) e escolhe pelo canal da conta. Uma lista só com contas de WhatsApp é gravada exatamente como antes; com uma conta de outro serviço, a versão do arquivo sobe para 2, para que um ZapSpace antigo recuse a lista em vez de abrir essa conta como se fosse um número.

O que cada canal sabe fazer é uma tabela estática (`Capabilities`): ligações, status, cartão de contato, figurinhas, configurações remotas, "digitando", histórico sob demanda, conversa iniciada por nome de usuário, programas, canais, e os limites de tamanho de arquivo e de texto. A janela consulta a tabela e não mostra o que o canal não faz; o backend, por sua vez, responde na hora a qualquer comando sem suporte, para que nada fique esperando.

- **Credencial.** O que uma conta precisa para entrar e que não é um telefone viaja em `AccountContext.credential`, um `Secret` que não aparece em log, e `AccountHandle::start_with` entrega uma nova quando a guardada deixa de servir.
- **Envio recusado.** `Event::Refused` leva o motivo (`TooLarge`, `NotAllowed`): o motor marca a mensagem como não enviada e a janela explica.

### Telegram: `TelegramBackend` (`zapspace-tg`)

Uma conta pessoal do Telegram (não um bot) entra como mais um canal, pela **API do Telegram** (MTProto), com a biblioteca `grammers` em Rust puro, presa na versão exata. O que o usuário vê, e os limites, estão em [TELEGRAM.md](TELEGRAM.md); aqui fica o desenho.

- **Valores do aplicativo.** O Telegram exige um `api_id` e um `api_hash` de quem usa a API. Os do projeto entram na compilação, por `ZAPSPACE_TELEGRAM_API_ID` e `ZAPSPACE_TELEGRAM_API_HASH` (`option_env!` em `AppKeys::built_in`), e nunca ficam no repositório: nos instaladores vêm de segredos da integração contínua e, no Mac, do arquivo `~/.config/zapspace/telegram-app.env` de quem empacota. Com eles, a conta vai direto ao QR code. A ordem é: os digitados, os guardados na conta (`device.db`, cifrados com a chave do aparelho), os de outra conta da mesma execução e, por fim, os da compilação. Sem nenhum, ou quando o serviço recusa os que há (`API_ID_INVALID`, `API_ID_PUBLISHED_FLOOD`), a tela pede os de quem usa. Quem tem o binário consegue extrair os valores embutidos, como em qualquer cliente do Telegram; eles identificam o aplicativo, não dão acesso a conta nenhuma.
- **Entrada.** O contrato de login é o de `PairingPrompt::Ask`: valores do aplicativo, depois o QR code (`auth.exportLoginToken`, com troca de centro de dados quando o serviço manda) ou telefone, código e, se a conta tiver, a senha da verificação em duas etapas. A cada resposta a tela recebe primeiro o mesmo passo marcado como ocupado e depois o próximo passo, o mesmo com o problema, ou a conta online. Uma espera pedida pelo serviço (`FLOOD_WAIT`) vira `LoginProblem::Wait(n)` e **nunca** é tentada de novo sozinha. Um 401 numa sessão guardada esquece a sessão (os valores do aplicativo ficam) e a conta passa a `LoggedOut`; conta desativada pelo serviço vira `Blocked`, sem nova tentativa.
- **Endereços.** `<id>@user.tg` (pessoa ou programa), `<id>@chat.tg` (grupo pequeno), `<id>@super.tg` (supergrupo), `<grupo>.<tópico>@topic.tg` (um tópico de um grupo com tópicos) e `<id>@channel.tg` (canal). O `access_hash` de cada um fica na sessão (`device.db`), nunca no arquivo de mensagens. O SQL de nomes do arquivo ignora endereços `.tg` ao comparar com telefones, porque um id do Telegram pode coincidir com um número.
- **Ids de mensagem.** O id do arquivo é o número que o Telegram deu à mensagem. Uma mensagem que sai leva o id provisório de sempre; o adaptador deriva dele o `random_id` (FNV-1a de 64 bits), então reenviar com o mesmo id não duplica, e `Event::Accepted` traz o `server_id` para o motor renomear a linha. O instante é `data × 1000 + id % 1000`: o Telegram só informa segundos, e o resto do id mantém a ordem dentro do mesmo segundo.
- **A nota de cada mensagem** (`Message.raw`) é um formato próprio e versionado (`tg1|conversa|mensagem` e, havendo arquivo, de que tipo ele é, o id, o `access_hash`, a referência, a miniatura, o centro de dados e o tamanho), e não a mensagem serializada do protocolo, que muda a cada versão da biblioteca. É com ela que se baixa uma mídia depois de reiniciar e se encaminha uma mensagem. Referência de arquivo vencida (`FILE_REFERENCE_*`) é renovada pedindo a mensagem de novo, uma vez.
- **Entrega sem perda.** O serviço empurra atualizações em lotes. Cada evento durável de um lote sai com o seu `Committed`; só depois de todos confirmados o adaptador grava o lugar no fluxo (`sync_update_state`). Um lote que o motor não confirmou não é marcado, e o serviço o entrega de novo na próxima conexão (o arquivo ignora o que já tem).
- **Lista de conversas e o que é novidade.** Ao conectar, o adaptador lista as conversas (as em vista e as arquivadas; dez páginas na primeira vez, duas depois) e informa o número de não lidas que o próprio Telegram conta. Uma mensagem empurrada que já estava nessa contagem entra como `Origin::History`; uma com mais de dois minutos, como `Offline` (conta como não lida, sem aviso); as outras são `Live`.
- **Conversas sem conteúdo.** O aviso de que alguém entrou no Telegram (`messageActionContactSignUp`) não vira mensagem. Na lista de conversas, uma cuja mensagem mais nova é esse aviso, ou que é com uma conta excluída, não é informada; o adaptador a manda em `Event::Unwanted`, e o motor a apaga do arquivo local (sem pedir nada ao serviço), o que limpa também o que uma versão anterior tinha guardado.
- **Histórico sob demanda.** O Telegram guarda o histórico; o arquivo local começa com a última mensagem de cada conversa e `Command::History` traz páginas de 50 para trás. A resposta só sai depois que a página foi gravada.
- **Envio.** Uma fila por conta mantém a ordem. Arquivos sobem em partes de 512 KiB (`upload.saveFilePart`, ou `saveBigFilePart` acima de 10 MiB), com `Event::Progress` e cancelamento entre uma parte e outra. Encaminhar usa `messages.forwardMessages` a partir da nota; sem nota, vai o texto. Editar, apagar e reagir são confirmados por um `Event::Changes` da própria conta, ou por `ChangeRefused`.
- **Grupos, canais e programas.** Cada tópico de um grupo com tópicos é uma conversa própria (`topic.tg`); o endereço do grupo continua existindo e leva a marca `FORUM`, mas não guarda mensagens. A sessão sabe quais grupos têm tópicos pela tabela `forum` do `device.db`, que a listagem preenche, e é por ela que uma mensagem é posta no tópico certo (sem tópico, no General). Os tópicos vêm de `messages.getForumTopics`; o histórico de um, de `messages.getReplies`; lido, de `messages.readDiscussion`; enviar, responder, encaminhar e "digitando" levam o `top_msg_id`. Os arquivos de antes disso tinham as mensagens do grupo achatadas: na primeira listagem a sessão as descarta (marca `topics_apart`) e o serviço as entrega de novo, já nos tópicos. Na janela, a linha do grupo soma os tópicos e um clique mostra os tópicos no lugar da lista. De um canal que a conta só está olhando o serviço não empurra nada, então a conversa aberta é consultada a cada 20 segundos. As mensagens patrocinadas de um canal vêm de `messages.getSponsoredMessages` e a janela as mostra, como os termos da API exigem; ver e clicar são informados ao serviço. Botões de um programa viram `Extra.buttons` e `Extra.keyboard`, e apertar um chama `messages.getBotCallbackAnswer`; o que este aplicativo não faz (pagamento, mini-aplicativo, jogo) aparece desabilitado.
- **Ligações** de duas pessoas, de voz e de vídeo, como os aplicativos oficiais fazem (`call/`). A chave é combinada por Diffie-Hellman pelo servidor (`phone.requestCall`, `acceptCall`, `confirmCall`, com o grupo de `messages.getDhConfig` conferido e a impressão da chave comparada; `dh.rs`). Depois os dois lados conversam pelo servidor (`phone.sendSignalingData` e `updatePhoneCallSignalingData`) no formato da versão 10.0.0: mensagens numeradas, confirmadas e reenviadas, cada pacote cifrado com AES-256-CTR e a chave da ligação (`signal.rs`); dentro delas vão a oferta, a resposta e os candidatos do WebRTC em JSON. A mídia é WebRTC de verdade (`media.rs`, com a `str0m`): ICE, DTLS-SRTP e um canal de dados por onde vai o estado de mídia (`MediaState`: microfone fechado, câmera ligada), num fio próprio com um socket UDP. A voz é Opus a 16 kHz; a imagem vai em H.264 quando o outro lado aceita e em VP8 quando só aceita esse (o aplicativo oficial só aceita um codec que sabe codificar e decodificar, e há celulares sem codificador H.264); cada lado manda no seu. Cada ligação é uma tarefa, do toque ao fim, e recebe o que o servidor diz dela e o que a janela pede por uma linha (`Calls`). Os candidatos são o endereço local e o refletido pelos servidores STUN da ligação; TURN e os refletores do Telegram ainda não são usados. Uma ligação feita daqui toca até 60 s; uma conexão que não sobe em 40 s, ou cai por 20 s, é dada como perdida.
- **O que só existe em outros serviços** (status, busca por número, configurações do WhatsApp) é recusado na hora, com resposta, para que nada fique esperando.
- **Fora, por decisão:** chats secretos, ligações em grupo, escrever com formatação, links de convite, figurinhas animadas e bloquear usuário.
- **Termos da API.** Não há modo de esconder leitura, "digitando" ou presença numa conta do Telegram; o nome e o ícone do aplicativo não usam a marca; a documentação diz que o aplicativo usa a API do Telegram.
- **Testes.** Toda conversa com o serviço passa por um trait interno (`Wire`), que os testes trocam por uma linha que responde o que cada teste combina, com um arquivo de sessão de verdade numa pasta temporária. Nenhum teste usa rede.

### Entrega sem perda: `Committed` e o gancho de durabilidade

O barramento de eventos do `whatsapp-rust` **descarta eventos novos quando enche**. Se o motor dependesse dele, uma rajada (por exemplo, o celular ligando depois de um dia desligado) poderia perder mensagens sem ninguém perceber.

Por isso as mensagens recebidas não passam pelo barramento. O adaptador usa o `InboundDurabilityHook` da biblioteca: ela só avisa o WhatsApp de que recebeu **depois** que o gancho retorna `Ok`. O gancho entrega o lote ao motor junto com um `Committed` e espera a confirmação, que o motor só dá depois de o lote estar gravado no arquivo criptografado. Sem confirmação em 30 s (disco cheio, motor travado, aplicativo fechando), o gancho falha, a mensagem não é confirmada e **o servidor entrega de novo** na próxima conexão. Entrega "pelo menos uma vez", e o arquivo ignora duplicatas (mesma conversa e mesmo id).

Duas exceções, tratadas à parte: mensagens que a biblioteca recupera depois, pedindo ao celular (elas chegam só como evento e não têm o que confirmar), e o histórico antigo, que não é "novo" para ninguém.

### Outros contratos

- **Pastas.** `Event::Folders` traz todas as pastas da conta, em ordem, e substitui as guardadas. Uma `Folder` tem as conversas postas à mão (`chats`), as deixadas de fora (`left_out`) e as regras (`FolderRules`: contatos, não contatos, grupos, canais, programas, e sem as silenciadas, lidas ou arquivadas); `Folder::holds` decide se uma conversa está nela, e a janela filtra a lista com isso, sem ir ao disco. `SaveFolder`, `DeleteFolder` e `FolderChat` mudam a pasta no serviço; o que ele aceita volta como `Event::Folders`. No Telegram são as pastas (`messages.getDialogFilters` e `updateDialogFilter`; a pasta como veio fica no estado da conexão, para que os pares que ninguém mexeu voltem como estavam), e uma conversa com uma pessoa diz se ela é contato (`ChatFlags::CONTACT`), que é o que as regras olham. No WhatsApp são as listas (etiquetas do app state, `client.labels()`), só as criadas pela pessoa; as mudanças chegam uma a uma e são lidas juntas um instante depois.
- `ReadTarget { id, sender }`: um recibo de leitura em grupo precisa do autor de cada mensagem, não só do id.
- Estados terminais (`LoggedOut`, `NotLinked`, `Blocked`) **nunca** disparam nova tentativa automática: insistir num número restringido só piora a situação. Uma queda comum é diferente: o backend reconecta sozinho, e se a tarefa dele terminar sem estado terminal o motor trata como falha e reinicia com espera crescente.
- Se o celular revoga o aparelho (ou o usuário desvincula), o arquivo de chaves do aparelho é reiniciado, com chaves novas, para que a conta possa ser vinculada de novo do zero.

### Quem são as pessoas: nomes, números e fotos

O WhatsApp endereça muita gente por um **LID** (`…@lid`), um código que esconde o telefone. Mostrar esse código como se fosse um número não serve a ninguém, então o backend conta ao motor tudo o que descobre (`Event::Contacts`), e o arquivo junta:

| O quê | De onde vem |
| --- | --- |
| Nome da agenda do celular | sincronização de estado do aplicativo (`ContactUpdate`), e os contatos embutidos no histórico |
| Nome que a pessoa deu a si mesma | cada mensagem recebida, e a lista que vem no histórico |
| Telefone por trás de um LID | o par que acompanha a mensagem, os pares do histórico, e a tabela que o próprio aparelho mantém (`Command::ResolveNumbers`, sem perguntar nada ao servidor) |

O título de uma conversa é, nesta ordem: nome da agenda (procurado pelo endereço da conversa **e** pelo telefone), nome que a conversa já tinha, nome que a pessoa se deu, telefone, e por último "Contato sem nome (…1234)". O autor de cada mensagem de grupo segue a mesma regra. Uma conta vinculada antes de o ZapSpace guardar contatos pede a agenda de novo uma única vez (`Command::SyncAddressBook`, 45 s depois de conectar e só se ninguém tiver nome salvo).

**Nome dos grupos.** As mensagens de um grupo não dizem como ele se chama: o nome só vem junto com o histórico que o celular entrega no pareamento. Um grupo em que a conta entrou depois, ou que foi renomeado com o programa fechado, ficaria como "Grupo sem nome". Por isso o motor pergunta ao servidor como se chamam os grupos da conta (`Command::GroupNames` → `client.groups().list_participating()`, uma pergunta só para todos) cada vez que a conta conecta e quando chega mensagem num grupo ainda sem nome (uma vez por grupo e por sessão). A resposta vem em `Event::GroupNames` e `Archive::name_groups` grava o nome **só nos grupos que já têm conversa**: a conta pode estar em dezenas de grupos que nunca abriu, e eles não passam a aparecer na lista por isso. Uma renomeação com a conta conectada chega pelo mesmo evento (`GroupUpdate` com `Subject`). Um grupo do qual a conta já saiu não está na resposta do servidor e continua com o nome que o histórico trouxe, ou sem nome.

**Uma pessoa, uma conversa.** A mesma pessoa pode chegar ora pelo LID, ora pelo telefone, e o WhatsApp trata os dois como endereços diferentes; sem cuidado, viram duas conversas com o mesmo nome. Quando o telefone por trás de um LID é conhecido, o arquivo muda a conversa `…@lid` para `telefone@s.whatsapp.net`, juntando as mensagens das duas (ao abrir o arquivo e sempre que um par novo é aprendido), e o motor passa a entregar nesse endereço tudo o que chegar pelo LID (`bring_home`). O índice `contact_by_phone` (esquema 6) serve a essa procura. Não validado com um WhatsApp de verdade: editar, apagar e confirmar leitura de mensagens que chegaram pelo LID saem com o endereço do telefone.

**Fotos de perfil** são pedidas só para o que está desenhado na tela, uma por vez, com 1,5 s entre duas, no máximo 600 por execução, e cada resposta (foto ou "não tem") vale por 7 dias no arquivo da conta. Pedir centenas de fotos de uma vez é o que um programa de coleta faz, e é assim que o servidor trata. Quando alguém troca a foto, o WhatsApp avisa e ela é buscada de novo na próxima vez que aparecer.

**Status não são conversa.** O que as pessoas publicam no status chega pelo endereço `status@broadcast`. Ele é guardado no mesmo arquivo, mas fica fora da lista de conversas, da contagem de não lidas, da busca e dos avisos, e nunca ganha nome (antes, aparecia como uma conversa com o nome de quem publicou por último). O motor apaga o que tem mais de 24 horas ao conectar (`STORY_LIFE`, `Archive::expire_stories`), e a janela lê o restante com `Archive::stories` para mostrar a faixa de status acima das conversas. O ZapSpace não avisa a ninguém que um status foi visto. O esquema 7 limpa o nome e as não lidas que a conversa de status tinha acumulado. O visualizador (`view/status.rs`) conta o tempo de cada publicação pelo relógio, não pelos quadros (uma janela encoberta desenha pouco): 10 s para foto e texto, a duração da mídia mais 1 s para vídeo e áudio (30 s quando a duração não veio), contados a partir da chegada do arquivo; ao fim, `step_story(true)`. Vídeo e áudio são pedidos sozinhos quando entram em cena (`open_story_file`). Filmes tocam dentro da janela, no status e no visualizador das conversas, sem nenhum programa do sistema (ver "Filmes" abaixo); o do status faz a barrinha andar pelo seu próprio relógio e passa adiante quando acaba.

**Publicar status.** No WhatsApp é o aparelho que publica quem nomeia cada pessoa que recebe o status; o servidor não calcula a audiência. O motor monta essa lista (`zapspace-core/src/status.rs`, função pura e testada): a agenda do celular (`Archive::address_book`, contatos com nome salvo), cortada pela regra de privacidade que o celular sincronizou (`Command::StatusAudience` → `StatusAudience::{Contacts, Only, Except, Unknown, Unsupported}`). Cada pessoa entra uma vez, mesmo salva sob dois endereços (número e LID), e quem está numa lista de exclusão sai por qualquer um dos endereços: o adaptador devolve os nomes da lista nos dois formatos que o aparelho conhece. Regra que o programa não sabe seguir (lista personalizada, "amigos próximos") não publica nada; regra ainda não sincronizada é tratada como "Meus contatos" (o padrão do WhatsApp), e o painel avisa isso antes de publicar. `AccountHandle::post_status` guarda a mídia como um anexo pendente na conversa `status@broadcast` e, na hora de enviar, o ator troca o `SendMedia` por `Command::PostStatus { id, media, to }`; o adaptador real usa `client.status().send_raw` com o mesmo upload dos anexos, e sem ninguém em `to` recusa (vira falha de envio normal). `ask_status_reach` responde com `Event::StatusReach` para o painel mostrar quantas pessoas verão. Vídeo longo: `zapspace_media::prepare_video_parts` lê a duração e chama o conversor (o auxiliar `zapspace-video`, ou o `avconvert` quando ele não foi compilado) com `--start/--duration` para cada trecho de até 59 s (`STATUS_PART`); um resto menor que meio segundo é descartado, e se um trecho falha nenhum fica para trás. Tudo isso foi exercitado com o adaptador de mentira e na demonstração; **nunca foi publicado um status numa conta real**.

**Status de texto, prévia de link e remoção.** `AccountHandle::post_status_text(texto, cor, link)` guarda o texto como uma mensagem pendente em `status@broadcast` e lembra a cor do cartão e a prévia em memória (`Shared.status_cards`); na hora de enviar o ator manda `Command::PostStatusText { id, text, background, link, to }`, e o adaptador monta um `ExtendedTextMessage` (`background_argb`, texto branco, e, com prévia, `matched_text`, `title`, `description` e `jpeg_thumbnail`). A cor e a prévia não vão para o arquivo: um status de texto que só sai depois de o programa ser fechado e reaberto vai num cartão liso, sem prévia, e o nosso visualizador mostra os status de texto sempre na cor da conta, sem o cartão da prévia. A prévia é feita por `zapspace_media::fetch_link_preview` (`link.rs`): o `curl` do sistema, só `http`/`https` (inclusive nos redirecionamentos, no máximo cinco), dez segundos, tamanho limitado, sem cookies; lê `og:title`, `og:description`, `og:image` (ou `<title>`) do começo da página e decodifica a imagem com os mesmos limites das fotos. Na janela, o pedido só parte 0,9 s depois de a digitação parar, numa thread própria (`Worker::fetch_link`), e a resposta de um pedido antigo é ignorada pelo número de série do rascunho; em `--demo` e nos roteiros nada é buscado na rede (a prévia é de mentira). `AccountHandle::remove_status(id)` é um `Change::Revoked` na conversa de status: o ator calcula a audiência **de agora** (a lista para quem o status foi não é guardada) e manda `Command::RevokeStatus { id, to }` (`client.status().revoke`); desconectado, ou sem ninguém na audiência, a janela recebe `Event::ChangeRefused` e avisa que o status continua publicado. Quem entrou na agenda depois da publicação recebe um aviso de remoção de algo que nunca viu, e quem saiu dela continua vendo o status até ele vencer. Status revogado sai de `Archive::stories`. Como o resto, só foi exercitado com o adaptador de mentira e na demonstração.

**Responder a um status.** Não há comando novo: a resposta é um texto comum com citação (`AccountHandle::send_reply`), enviado à conversa de quem publicou. O motor não acha a mensagem citada na conversa, procura em `status@broadcast` e marca a resposta como vinda de um status (`Reply.from_status`); o adaptador então põe `remote_jid = status@broadcast` no `ContextInfo`, que é como o WhatsApp mostra "respondeu ao seu status". A curtida da janela é essa mesma resposta com o texto 💚: o `whatsapp-rust` 0.8 não tem a reação de status. Exercitado só contra o servidor simulado.

**Filmes.** Decodificar H.264/HEVC em Rust puro pediria dependências grandes; quem decodifica é o próprio macOS. Um ajudante pequeno em Swift (`crates/zapspace-ui/helper/film.swift`, compilado por `scripts/build-film-helper.sh` com o `swiftc` do Xcode, sem baixar nada, e posto ao lado do binário como `zapspace-film`) toca o arquivo com AVFoundation: o som sai por ele, sincronizado pelo sistema, e cada quadro (BGRA, já na orientação certa e nunca maior que a janela) é escrito no `stdout` atrás de um cabeçalho de cinco palavras (`"ZFLM"`, largura, altura, posição e duração em ms; largura zero é o fim). Pelo `stdin` ele recebe uma letra por ordem: `p` pausa, `r` continua, `m`/`u` som, `s` seguido de quatro bytes (milissegundos, little-endian) vai exatamente àquele ponto, mesmo em pausa, `q` sai; a opção `--from <ms>` começa o filme de um ponto, e é assim que a linha do tempo do visualizador move um filme que já terminou (o ajudante é iniciado de novo dali); e sai sozinho quando o `stdin` fecha, então não sobra processo se a janela morrer. Do lado Rust (`film.rs`), uma thread lê o cano e guarda só o quadro mais novo, que a tela transforma em uma textura: janela lenta pula quadros, nunca atrasa o som, e a memória é a de um quadro. `Film` mata o ajudante ao ser largado (fechar o visualizador, sair do status). Cabeçalho que não é o do ajudante ou quadro acima de 4096 px é recusado antes de reservar memória. O ajudante não tem laço de eventos do AppKit (`dispatchMain`), por isso os avisos de fim do filme são ouvidos sem fila nomeada: nomear a fila principal de operações trava o processo. Sem o ajudante ao lado do binário, o visualizador diz que não conseguiu tocar e oferece salvar em Downloads ou onde a pessoa escolher. Conferido com filmes de teste em modo de demonstração (tocar, pausar, ir a um ponto pela linha do tempo, antes e depois do fim, repetir, fechar, avanço do status); vídeos reais do WhatsApp ainda não foram exercitados.

**Menções.** Numa menção o WhatsApp manda no texto só "@" e os dígitos do endereço da pessoa (o número, ou o LID que o esconde, que é o que os grupos usam); o nome fica por conta de quem mostra. A janela troca os dígitos pelo nome ao ler as mensagens e a linha de prévia da lista (`format::name_mentions` e `mentioned`, em `state.rs`): nome da agenda, senão o nome que a pessoa se deu, senão o telefone; o próprio número da conta vira "@Você". Quem não é conhecido continua como veio. O arquivo guarda o texto original, então o nome acompanha a agenda. A menção aparece na cor dos links, com um fundo leve. **Ao escrever num grupo**, um "@" abre sobre a caixa a lista de quem está no grupo (`Command::GroupMembers` → `client.groups().fetch_metadata`, pedido uma vez por grupo e por sessão; `Model::people_to_point_at`); a pessoa escolhida entra no rascunho pelo nome e, ao enviar, o nome vira "@" e os dígitos do endereço (`point_by_address`). O adaptador, ao enviar um texto para um grupo que tenha "@dígitos" de um participante, manda a mensagem como texto estendido com `mentioned_jid` (`text_message`), que é o que faz o celular da pessoa avisá-la. Sem conexão a lista não aparece. Editar uma mensagem enviada não refaz as menções.

**Responder.** Uma mensagem guarda o que ela responde em `Message::quote` (id, autor, tipo e um trecho; uma coluna só no arquivo, esquema 9). Ao chegar, vem do `ContextInfo` do protobuf; ao sair, `AccountHandle::send_reply` grava a pendente já com a citação (a caixa de saída a reenvia igual) e o adaptador monta o `ContextInfo` com o que foi guardado da mensagem original, quando há. Só texto por enquanto.

**Encaminhar.** `AccountHandle::forward` guarda uma cópia pendente em cada conversa de destino e manda `Command::Forward` com o que a mensagem original era (`raw`): o adaptador a decodifica, tira o contexto da conversa de origem e marca `is_forwarded`. Texto, foto, vídeo, áudio, documento e figurinha seguem sem baixar nem subir o arquivo de novo. Só com a conta conectada, para conversas da mesma conta e até cinco por vez (`Event::ForwardRefused` nos outros casos).

**Apagar conversa.** `AccountHandle::delete_chat` apaga primeiro no WhatsApp e só depois aqui. Com a conta conectada, o motor lê a mensagem mais nova da conversa e manda `Command::DeleteChat` com ela (`LastMessage`); o adaptador chama `chat_actions().delete_chat` da biblioteca, com o intervalo de mensagens que os outros aparelhos precisam para aplicar a mesma exclusão. Se o servidor aceitar, `Archive::delete_chat` tira a conversa, as mensagens, miniaturas, reações e o índice da busca numa transação, e o motor remove os arquivos da fila de envio e os que foram trazidos para ver (`viewing`). Se a conta estiver desconectada ou o servidor recusar, nada é apagado e sai `Event::ChatNotDeleted`. Conferido com conta real em 2026-12-03.

**Configurações da conta.** `Command::Settings` lê do servidor a privacidade (`PrivacySettingsSpec`), a lista de bloqueados (`blocking().get_blocklist`, com o número resolvido pelo mapa LID↔telefone quando existe), o nome (`push_name`) e o recado (`contacts().get_user_info` do próprio número). `Command::ChangeSetting` aplica uma mudança (`SettingChange`: privacidade, nome, recado, bloquear, desbloquear). No motor, `AccountHandle::ask_settings` e `change_setting` respondem com `Event::Settings` (tudo relido depois de uma mudança aceita) ou `Event::SettingNotChanged`. Nada é guardado em disco: a janela pede de novo cada vez que abre. Testado só contra o WhatsApp falso.

**Temas.** `theme::Look` (sistema, claro, escuro, futurista) é um valor global da janela; `Palette::of` devolve as cores do tema em uso, então o código de desenho não mudou. A escolha é gravada em texto no arquivo `aparencia`, na pasta de dados (o demo não grava). No futurista, `theme::beat` dá a fase das animações e pede o próximo quadro a cada 50 ms, só com a janela em foco: é o único caso em que a janela se redesenha sem que algo tenha acontecido. O custo de processador em build de release ainda não foi medido.

**Atualização.** `update.rs` não conhece rede nem janela: lê a resposta de `releases/latest` da API do GitHub, compara a versão (três números; rascunho e pré-lançamento não contam) com a do programa, escolhe o arquivo do sistema pelo nome exato e só o aceita se o endereço for o de um arquivo daquele release deste repositório, e decide se avisa (`worth_telling`: a versão dispensada com "Agora não" fica em `atualizacao-dispensada`, ao lado de `aparencia`). `updater.rs` faz o resto fora da thread da janela: pergunta 4 s depois de abrir e a cada 24 h, só por HTTPS (o `ureq` que a biblioteca do protocolo já compila; nenhum pacote novo), baixa só depois do "Atualizar", confere tamanho e SHA-256 e instala: no macOS monta o `.dmg` fora do Finder, confere identificador, versão e o selo da assinatura do `ZapSpace.app`, copia para o lado do aplicativo em uso, troca os dois por `rename` e deixa um `sh` esperando o processo acabar para abrir o novo (um arquivo baixado pelo próprio programa não leva a marca de quarentena, então o Gatekeeper não barra a troca; sem pasta gravável, abre o `.dmg`); no Windows um PowerShell espera o processo acabar, roda o instalador com `/SILENT` e reabre; no Linux o `.deb` é aberto com `xdg-open` e o comando `sudo apt install` é mostrado, porque a senha de administrador não é do programa pedir. `view/update.rs` é a faixa. Da rede, só a versão vai para o log; as notas viram uma linha de texto e nenhum endereço da resposta é aberto. `--demo` não pergunta a ninguém; `--demo-atualizacao 0.3.0` finge uma versão para ver a faixa, e `ZAPSPACE_UPDATE_AS=0.0.1` faz o programa se tomar por essa versão e perguntar ao GitHub mesmo em `--demo`, para testar a instalação numa cópia do aplicativo. Conferido de ponta a ponta só no macOS; Windows e Linux são compilados e testados no CI, sem instalação real.

**Buscar dentro da conversa.** A janela usa `Archive::search` restrita a uma conversa (FTS5, sem acentos nem caixa, a última palavra como prefixo, até 200 ocorrências, as mais novas primeiro). Para mostrar uma ocorrência antiga, o modelo lê o histórico para trás em páginas de 500 até chegar nela e pede à conversa que a ponha no meio da tela. As linhas lidas ficam na memória enquanto a conversa estiver aberta.

A lista de anexos dos detalhes do contato lê `Archive::media_of` (fotos e vídeos, áudios, documentos), em páginas.

**Reações.** Uma reação é uma mudança numa mensagem (`Change::Reacted`), guardada na tabela `reaction` (esquema 7): uma por pessoa e por mensagem, a nova troca a anterior e a vazia tira. `Command::React` envia a nossa. Só as reações que chegam com a conta conectada são lidas; as do histórico sincronizado e as de comunidades (cifradas à parte) ainda não.

**Conversa por número.** `Command::FindNumber` pergunta ao WhatsApp se um número tem conta (`is_on_whatsapp`) e devolve o endereço certo, que pode diferir do digitado (o nono dígito no Brasil); o motor cria a conversa vazia (`Archive::ensure_chat`) e avisa com `Event::NumberFound`. **Silenciar.** `Command::SetChat` leva ao WhatsApp o que mudou numa conversa (`muted_until`, e `pinned` só para desafixar), pelas ações de conversa da biblioteca (`mute_chat`, `mute_chat_until`, `unmute_chat`, `unpin_chat`). O que o servidor aceita volta como `Event::Chats`, igual a uma mudança feita no celular; a recusa vira `Event::ChatRefused`. A tela de detalhes do contato usa isso e `Archive::media_counts`.

**Fixar sem limite.** O WhatsApp guarda três conversas fixadas. No ZapSpace o alfinete é só daqui (coluna `pinned_here`, esquema 8, `Archive::pin_here`): quantas o usuário quiser, funciona com a conta desconectada, e o celular não fica sabendo. Uma conversa aparece fixada se estiver fixada aqui ou no celular; desafixar uma que foi fixada no celular pede ao servidor.

**Ligações de voz.** Quando alguém liga, o adaptador transforma os eventos `IncomingCall`, `MissedCall` e `CallEndedElsewhere` da biblioteca em `Event::Call` e a janela mostra uma faixa com quem liga, em que conta, e os botões Atender, Recusar (`Command::RejectCall`), Silenciar e Dispensar. Enquanto alguma toca e não foi silenciada (nem desligada em Contas, no arquivo `ligacoes-sem-toque` ao lado de `aparencia`), o toque de `chime::ringtone` se repete, o ícone pede atenção (`RequestUserAttention`) e cada ligação nova ganha um aviso do sistema, como as mensagens. Atender (`Command::AnswerCall`) e ligar pelo telefone do cabeçalho da conversa (`Command::PlaceCall`) usam a parte `voip` da `whatsapp-rust`: `client.voip().accept(..)` e `client.voip().call(..)`, com `.audio(microfone, alto-falante)`. Cada ligação daqui tem uma tarefa que a acompanha (`Bridge::watch`): avisa `CallState::Live` quando `CallHandle::media_connected()` fica verdadeiro, `Failed` quando o relay não conecta ou cai, `Over` quando termina, e desiste de uma ligação feita daqui que ninguém atende em 60 s. `Command::HangUp` chama `terminate()` e `Command::MuteCall` chama `set_muted()`. Ao encerrar a sessão, as ligações abertas são terminadas.

O som passa por dois canais (`zapspace_wa::CallAudio`): quadros de 960 amostras (60 ms) de um canal a 16 kHz. Na janela, `talk.rs` abre o microfone e a saída padrão com `cpal`, mistura os canais, muda a taxa (média na descida, reta entre amostras na subida) e corta em quadros; o que chega atrasado é descartado para a conversa não ficar com eco de atraso. Onde o som da outra pessoa falha ou pula (quadro atrasado descartado, rede que não entregou), ele some e volta em rampa de alguns milissegundos, sem estalo. **Cancelamento de eco** (`clean.rs`): o que o microfone ouve passa, em blocos de 10 ms a 16 kHz, pelo processamento de voz do WebRTC portado para Rust (crate `sonora`, sem C++ para compilar, igual no macOS, no Windows e no Linux): filtro de graves, AEC3, redução de ruído moderada e AGC2 (ganho adaptativo de até 30 dB com limitador). O alto-falante conta ao processamento cada bloco que toca (canal `Played` → `Cleaner`, sem trava; até meio segundo esperando) e o microfone tira esse som do que ouviu; o atraso entre os dois o próprio AEC3 estima. Na saída para a ligação e para o alto-falante a conversão para i16 usa um limite suave (`soft_limit`: intocado até −2 dB, depois curva `tanh` até o topo) em vez de corte seco. Um microfone que chega ao topo da escala em mais de 5% dos blocos é avisado uma vez no log (volume alto demais no sistema). `ZAPSPACE_CALL_RAW=1` desliga o processamento para comparar. A biblioteca não processa o som: decodifica e, em grupo, soma as vozes com corte seco, o que não dá para mudar daqui. Só há uma ligação por vez em todas as contas. No modo `--demo` e nos roteiros nenhum aparelho é aberto (`Rig::pretend`).

O recurso `voip` da biblioteca acrescentou 64 pacotes ao `Cargo.lock`, entre eles o codec Opus em C (`opusic-sys`, libopus 1.6.1, que exige o **CMake** instalado para compilar) e a pilha DTLS/SCTP `rtc-*`. Antes de entrarem, foram conferidos contra o banco OSV, o checksum do crates.io e, no caso da libopus, arquivo por arquivo contra o pacote oficial da Xiph.

**Vídeo.** A biblioteca transporta H.264 já codificado e não codifica nem decodifica. Isso fica com um auxiliar em Swift (`helper/camera.swift`, compilado como `zapspace-camera` pelo `scripts/build-film-helper.sh`, sem baixar nada): abre a webcam com AVFoundation, codifica com o VideoToolbox (Constrained Baseline, até 30 quadros por segundo, cerca de 1 Mbit/s, sem reordenação, SPS/PPS antes de cada quadro inteiro, em Annex-B; cada quadro leva o horário em que a câmera o tirou, no relógio de 90 kHz, e vai à biblioteca por `timed_frames`: contados em passo fixo, os quadros de uma câmera que desacelera com pouca luz tocavam aos trancos do outro lado) e decodifica o que a outra pessoa envia. `sight.rs` liga os canos do auxiliar aos canais de `zapspace_wa::CallVideo` (`camera`, `screen`, `refresh` para pedir um quadro inteiro à câmera, `ask` para pedir um à outra pessoa) e guarda só a imagem mais nova de cada lado para desenhar. No adaptador, `.video(fonte, destino)` entra em `call(..)` e em `accept(..)` (este só quando a oferta é de vídeo); o giro que a outra pessoa anuncia (`VideoFrame::orientation`) é desfeito no sentido contrário (`upright_turns`: um celular em pé chegava de cabeça para baixo quando era aplicado no mesmo sentido); `VideoKeyframeNeeded` vira `refresh`, e `Command::CallCamera` chama `stop_video()`/`resume_video()`. O auxiliar sai quando a janela fecha o cano, então a câmera nunca fica aberta sem ligação. No Linux o auxiliar é outro, em Rust, e fala o mesmo protocolo: `zapspace-webcam` (crate `crates/zapspace-webcam`) lê a webcam pelo Video4Linux2 (`linuxvideo`, YUYV de preferência, Motion JPEG se for o que a câmera dá), codifica e decodifica com o OpenH264 compilado do código-fonte, nos mesmos parâmetros do VideoToolbox; `sight.rs` procura `zapspace-webcam` fora do Mac. No `--demo` e nos roteiros a câmera não é tocada (`--pretend`: imagens inventadas passam pelo mesmo codificador, e o servidor de mentira devolve o que recebe).

**VP8, para o Telegram.** Há celulares cujo Telegram não tem codificador H.264 e só aceitam VP8. No Mac o mesmo `zapspace-camera` também codifica e decodifica VP8, com a libvpx ligada de forma estática na compilação (`helper/vp8.c`, chamado do Swift pelo cabeçalho `helper/vp8.h`; o `build-film-helper.sh` usa a libvpx do Homebrew, ou a de `LIBVPX_PREFIX`, e sem ela compila `vp8-none.c` e o auxiliar fica só com H.264). `zapspace-camera --abilities` diz se há VP8, e `sight.rs` põe isso em `CallVideo.formats`. A ordem `F` troca o codificador da câmera (o backend pede por `CallVideo.encode_as`), `E` leva um quadro VP8 da outra pessoa ao decodificador, e o tipo 6 traz da câmera um quadro VP8. Com VP8 a câmera manda a imagem inteira, não espelhada, até 1080p a cerca de 1,5 Mbit/s. O Linux e o Windows ficam só com H.264 por enquanto.

**Ligações em grupo.** `Command::PlaceCall` com o endereço de um grupo vira `voip.group_call_by_id` (toca para todos), e `voip.accept` já atende ofertas de grupo. O som de todos chega misturado pela biblioteca no mesmo destino de áudio, então o caminho da voz é o de uma ligação comum. Quem está na ligação vem de `handle.group_state()` e de `CallEvent::GroupUpdated`, e sobe como `Event::CallPeople` (lista de `CallPerson`: o endereço que as conversas conhecem, o endereço que a ligação usa e se a pessoa já entrou; os endereços da própria conta ficam de fora). Cada quadro de vídeo diz de quem é (`VideoUnit::from`). Na janela, `sight.rs` dá um **lugar** a cada pessoa que manda imagem (até `SEATS` = 8; quem não cabe é ouvido mas não visto; um lugar sem imagem por 4 s é liberado), e o auxiliar `zapspace-camera` mantém um decodificador por lugar: a ordem `D` leva o lugar acima dos dois bits de giro, a ordem `X` solta o decodificador, e a imagem volta com o lugar a partir do nono bit. Imagens de grupo saem com até 480 pontos de largura (960 numa ligação a dois), porque são desenhadas lado a lado. Ligar para um grupo pede confirmação na janela (`Model::group_call_asked`), já que toca para todos. Verificado só contra o simulado: nenhuma ligação em grupo foi feita com conta real.

Ficaram de fora: passar uma ligação de voz para vídeo no meio dela, chamar mais alguém durante uma ligação em grupo, atender uma ligação em grupo que já tinha começado quando a conta conectou e o registro das ligações na conversa. A rotação da imagem recebida segue os quartos de volta que a biblioteca informa, sem conferência com um celular de verdade.

Reações, status, a consulta de número, silenciar, desafixar no celular, o aviso de ligação, as ligações de voz e de vídeo, o encaminhamento, a lista de participantes e as menções ao escrever só foram exercitados contra o servidor de mentira dos testes: nenhuma ligação real foi feita ou atendida ainda, e a webcam de verdade nunca foi aberta pelos testes (o codificador e o decodificador foram conferidos em laço, com imagens inventadas).

## 5. O motor (`zapspace-core`)

Uma **tarefa por conta**, e ela é a **única que escreve** no arquivo da conta e a **dona da sessão** do backend. Isso elimina travas entre contas e deixa a ordem das gravações evidente.

Regras que o motor decide sozinho, para que toda interface se comporte igual:

- **Todas as contas ficam conectadas** em segundo plano. Só a conta em foco aparece como online; as outras ficam quietas, e por isso os celulares delas continuam recebendo as notificações.
- Mensagem que chega **na conversa aberta** é marcada como lida na hora e não gera aviso. Em qualquer outro lugar, é contada e, se a conversa não está silenciada nem arquivada, vira `Event::Notify`. **Histórico antigo nunca conta como não lido e nunca avisa.**
- **Caixa de saída durável**: todo texto é gravado como pendente antes de qualquer envio. Sai quando a conta estiver online; se esperar mais de 10 minutos, vira "falhou" em vez de ser enviado horas depois. Reenvios usam o mesmo id, então uma tentativa que chegou ao destino sem confirmação não duplica a mensagem.
- **Supervisão**: tarefa de conta que falha é reiniciada com espera exponencial (1 s, 2 s, 4 s… até 5 min, com 20% de variação para contas que caíram juntas não voltarem juntas). A espera só recomeça do zero depois de 30 s online. Se a própria tarefa do ator entra em pânico, a conta aparece como bloqueada com um problema visível, em vez de uma conta morta em silêncio.
- **Desligamento**: cada conta desconecta com calma e o arquivo é consolidado (checkpoint do WAL).

## 6. Armazenamento e segurança

```
~/Library/Application Support/ZapSpace/
  accounts.json            lista de contas (nome, cor)
  accounts/<id>/
    archive.db             nossas mensagens, contatos, fotos de perfil e as pastas da conta: SQLCipher, FTS5 sem diferenciar acento e caixa
    device.db              identidade e sessões do protocolo (whatsapp-rust): SQLCipher
```

Numa conta do Telegram, `device.db` guarda a sessão do protocolo (chaves de autorização, o que se sabe de cada pessoa e conversa, o lugar no fluxo de atualizações) e os valores do aplicativo, no mesmo SQLCipher e com a mesma trava.

- **Chave mestra** de 256 bits no Chaveiro do macOS (item "ZapSpace"). A partir dela, HKDF-SHA256 deriva uma chave independente por conta e por finalidade (`archive`, `device`); vazar uma não diz nada sobre as outras. Chaves cruas (`x'…'`) evitam a derivação por senha, que custaria cerca de um quarto de segundo a cada conexão.
- **Trava contra criptografia que não acontece.** O SQLite comum aceita `PRAGMA key` e **ignora, sem avisar**; o arquivo seria gravado em claro. Isso aconteceu de fato durante o desenvolvimento: compilado sozinho, `zapspace-wa` linkava o SQLite comum que o `diesel` traz, e o teste de criptografia pegou. Hoje existem três defesas: o manifesto fixa SQLCipher para todo o programa, os dois armazenamentos conferem `PRAGMA cipher_version` antes de gravar qualquer coisa (e **se recusam a abrir** se não houver resposta), e há testes que leem o cabeçalho do arquivo.
- Chave errada falha na hora, com mensagem clara, e não danifica o arquivo.
- Pastas de conta com permissão 0700 e `archive.db` com 0600; chaves em memória são zeradas ao sair de uso (`zeroize`); o `Debug` de tudo que carrega número, texto ou chave é censurado, para que um `{:?}` esquecido num log não vaze nada.
- Gravações sempre em lote e em transação (gravar mensagem a mensagem deixa a primeira sincronização de histórico uma ordem de grandeza mais lenta e desgasta o disco).

## 7. Memória: onde ela vai e o que foi medido

Onde o programa gasta, em ordem do que mais pesa para o menos:

1. A **interface** (seção 10): é de longe o maior item. Nos protótipos medidos, só a janela aberta gasta de 37 a 76 MiB, mais do que o motor com 3 contas de histórico comum (7 a 22 MiB, tabela abaixo). A janela real, ligada ao motor e com 3 contas de demonstração, mede perto de 68 MiB visível numa tela Retina, dos quais 28 MiB são os dois buffers em que o Metal a desenha; enquanto não é desenhada na tela são 34 MiB (53 MiB com 36 mil mensagens guardadas). Os detalhes e a armadilha dessa medição estão na seção 10.
2. A **sincronização inicial de histórico**: o `whatsapp-rust` entrega o histórico em fluxo, uma conversa por vez, e o adaptador repassa em lotes de até 500 mensagens e 100 conversas numa thread de bloqueio. O pico fica perto do tamanho da **maior conversa**, não do histórico inteiro.
3. **Caches do SQLite**: 1 MiB de escrita e 512 KiB de leitura por arquivo nosso (eram 4 MiB e 2 MiB; ao trocar, a janela com 3 contas e 36 mil mensagens passou de 62,5 para 54,8 MiB, sem ficar mais lenta; as duas medidas são de uma janela que não estava sendo desenhada na tela, seção 10), e 512 KiB do armazenamento de dispositivo do `whatsapp-rust`, que também mantém um leitor extra de uns 100 KiB.
4. **Pilha do protocolo** por conta: sessões Signal, chaves de estado do app, conexão TLS e WebSocket.
5. **Runtime**: 2 threads de trabalho e no máximo 8 de bloqueio no `zapspace` (a interface decide os dela).

Metas, **a validar com contas reais**: motor sem interface com 3 contas online em repouso, abaixo de 50 MiB de RSS; abaixo de 100 MiB durante a primeira sincronização de histórico; CPU em repouso próxima de zero.

**Medido até agora, o motor com WhatsApp falso.** Build de **release** (binário de 21 MB, Mac com Apple Silicon), `zapspace demo --seconds 8`: 3 contas, 4 contatos por conta, uma mensagem nova a cada 0,7 s em cada conta (de um contato sorteado: bem mais movimento do que uma conta real recebe), uma queda de rede e um envio. O processo vazio, com o runtime pronto, começa com 6,7 MiB de RSS. O *footprint* é o número que o Monitor de Atividade chama de "Memória" (páginas privadas do processo); o RSS do `ps` soma também as páginas do próprio binário, que são compartilhadas e descartáveis.

| histórico por contato | mensagens por conta | arquivo por conta | pico de footprint | RSS ao fim | CPU (usuário + sistema) |
| --- | --- | --- | --- | --- | --- |
| 300 | 1.212 | 0,9 MiB | 7,1 MiB | 14,6 MiB | 0,34 s |
| 2.000 | 8.012 | 2,9 MiB | 21,6 MiB | 29,1 MiB | 1,26 s |
| 10.000 | 40.012 | 15,6 MiB | 57,3 MiB | 64,8 MiB | 6,05 s |

Como ler estes números:

- Foram medidos **antes** de os caches do SQLite passarem de 4 MiB + 2 MiB para 1 MiB + 512 KiB (item 3 acima); hoje devem sair um pouco menores, mas não foram medidos de novo.
- O WhatsApp falso entrega o histórico **de uma vez** (um evento com todas as mensagens da conta) e para as 3 contas ao mesmo tempo. O adaptador real entrega em lotes de até 500 mensagens. Por isso a última linha (120 mil mensagens chegando juntas) é um pico **pessimista**: mostra o custo de engolir um histórico enorme de uma vez, não o de contas em repouso.
- O RSS não volta ao tamanho inicial depois do pico porque o alocador guarda as páginas liberadas; o footprint de pico é o número mais honesto.
- A primeira linha é a que se parece com uma conta pessoal comum. A CPU dela inclui a carga do histórico, o movimento acelerado da conversa simulada e a reconexão: cerca de 4% de um núcleo durante os 9 segundos do teste. É só uma ordem de grandeza do motor: a criptografia e o keep-alive do protocolo real não entram nessa conta.
- Isso mede o motor e o arquivo criptografado, **não** o protocolo real nem uma interface.

**Medido até agora, a pilha real do protocolo.** `zapspace link --ephemeral` conecta de verdade ao servidor do WhatsApp com um aparelho descartável (nada é vinculado), recebe o QR code de pareamento e encerra: 0,85 s no total, 0,05 s de CPU, **5,2 MiB de footprint** e 18,5 MiB de RSS no pico. É o piso de uma conta conectando (TLS, WebSocket, handshake do protocolo e armazenamento do aparelho); faltam as sessões de criptografia por contato, as chaves de grupo e o histórico, que só existem com uma conta vinculada.

**Ainda sem medida, e é o que importa:** `zapspace run` com 3 contas reais em repouso e durante a primeira sincronização de histórico. As metas acima continuam sendo metas, não resultados. Quem vincular o primeiro número pode medir assim, sem tocar em nada:

```bash
ps -o rss= -p $(pgrep -x zapspace)   # RSS em KiB, com o `run` aberto
footprint -p $(pgrep -x zapspace)    # o número do Monitor de Atividade
```

## 8. Testes

Os testes são automatizados, sem rede e sem janela: 173 antes do trabalho de mídia (seção 11), que está acrescentando os seus. Os 122 do motor cobrem tipos de domínio, arquivo (incluindo criptografia, busca, idempotência e chave errada), tradução protocolo ⇄ domínio (todas as formas de texto, mídia, grupos, histórico, recibos, silenciar), armazenamento do aparelho, o motor inteiro contra o WhatsApp falso (vinculação, histórico, mensagem sem perda, queda e volta da rede, caixa de saída, foco e avisos, remoção de conta) e a CLI. Os 51 da janela cobrem a formatação (nomes, horas, prévias, busca sem acento, a frase de cada estado de conta), as cores (o que se escreve é legível sobre cada cor de conta, nos dois temas), a fonte do sistema e os seus pesos, a linha do tempo de uma conversa (dias, remetentes, páginas antigas) e o estado inteiro (a lista de todas as contas e a de uma só, filtros, não lidas, rascunhos, foco, busca, renomear e remover conta, ressincronização) contra o motor com WhatsApp falso. `zapspace demo` repete o essencial do motor como teste de fumaça e sai com erro se algo falhar. **O desenho da janela não tem teste automático**: foi conferido por capturas de tela (`--shot`) nas duas listas (todas as contas e uma só), nos temas escuro e claro, na janela mínima, na tela do QR, na primeira execução e nas janelas de contas (adicionar, editar, remover e gerenciar); a lista completa está na seção 10.

Já verificado contra o servidor real, sem vincular nada: o aparelho descartável conecta, o WhatsApp entrega o QR code de vinculação, e o programa desconecta limpo.

**Só dá para validar com uma conta vinculada**, e é o que vale conferir no primeiro vínculo (use o número pessoal): chegada e gravação de mensagens com o programa fechado e aberto; sincronização do histórico; envio de um texto; recibos de leitura em conversa individual e em grupo; a conta em segundo plano continuar recebendo; reconexão depois de desligar o Wi-Fi; desvincular pelo celular e vincular de novo.

## 9. Riscos e limitações conhecidas

- **Conta restringida ou banida.** O cliente é não oficial. Mitigação por desenho: só envia o que o usuário digita, comporta-se como o WhatsApp Web, presença online só na conta em foco. Nada disso elimina o risco.
- **Telegram não conferido com conta real pelo adaptador.** O que rodou com uma conta de verdade foi o protótipo de risco (`prototypes/telegram-spike`): entrada, lista de conversas, envio, mídia, botões e patrocinadas, com a mesma biblioteca. O `zapspace-tg` foi escrito a partir dele e testado contra um serviço simulado; a lista do que conferir está em [TELEGRAM.md](TELEGRAM.md). A `grammers` é anterior à 1.0 e muda de API a cada versão menor, por isso fica presa numa versão exata e atrás do trait `Backend`. Como no WhatsApp, é um cliente de terceiros: o Telegram pode restringir a conta, e o `api_id` é de quem o criou (nos instaladores, o do projeto, igual para todos).
- **Biblioteca jovem.** O WhatsApp muda o protocolo; o estado `ClientOutdated` existe para isso, e a atualização depende da `whatsapp-rust`.
- **Edições e revogações** (feito em 2026-12-03). O que chega: o backend traduz a mensagem de protocolo em `MessageChange` (quem pediu é o remetente do pacote, nunca o que vem escrito dentro), e o arquivo só obedece ao **autor** da mensagem; quem não é o autor não reescreve nem apaga nada, e por isso a exclusão feita por um administrador de grupo **não é aplicada** (a mensagem continua visível aqui). Editar troca o texto, a busca e a prévia da lista e marca "editada"; apagar deixa só a marca "Mensagem apagada" e remove texto, anexo, miniatura e chaves de download. O que sai: "Editar" (textos, até 14 min) e "Apagar para todos" (até 47 h, com confirmação) no menu de contexto das mensagens enviadas; nada muda aqui até o servidor aceitar, e offline o pedido é recusado na hora em vez de sair atrasado. Edições e exclusões que só existem no histórico sincronizado não são tratadas. Não validado com um WhatsApp de verdade.
- **Ainda não tratado:** unificar a conversa de um contato que aparece por número e por LID; reações; marcador visível para mensagem que não pôde ser decifrada; nome de contato sem nome salvo (usar o nome de perfil da última mensagem); recibos de leitura gerados offline (hoje se perdem); nomes de perfil vindos do histórico; ordenação da busca em arquivos muito grandes.
- **Fora da janela** (feito em 2026-12-03, módulo `desk` da janela, sem `unsafe`): **selo no Dock** com o número de conversas não lidas, **item na barra de menus** ("ZapSpace N", com as não lidas por número) e **banner do macOS** para cada mensagem que o motor considera digna de aviso (conversa não silenciada, não arquivada e que não está na tela). Limites honestos: o item da barra de menus só informa, não tem ações (uma ação exige alvo e seletor, que no AppKit é `unsafe`); o banner é postado por um auxiliar em Swift (`helper/notify.swift`), e o clique volta para a janela como a conversa a abrir (sem `unsafe` no Rust: o auxiliar é quem recebe o clique e o conta por uma linha de texto). O que se aprendeu em 2026-12-03, medindo: o macOS só aceita avisos de um aplicativo iniciado pelo próprio sistema, então um executável solto dentro do pacote recebe `UNErrorDomain 1` (não permitido), e a janela caía sem avisar no `osascript`, cujos avisos pertencem ao Editor de Scripts. Por isso o auxiliar é hoje um mini-aplicativo (`ZapSpace.app/Contents/Helpers/ZapSpace.app`, mesmo nome e ícone, `LSUIElement`, identificador `br.com.asoft.zapspace.avisos`), iniciado com `open` e ligado à janela por dois canos nomeados numa pasta temporária `0700`. Além disso, a API atual (`UserNotifications`) recusa também o mini-aplicativo quando o pacote é assinado ad hoc (sem identidade de desenvolvedor), e nesse caso o auxiliar usa a API antiga (`NSUserNotificationCenter`), que aceita; com uma assinatura de desenvolvedor a atual passa a valer sozinha. O `osascript` só resta para execuções fora de um pacote (pasta de build); não há som; conferido no Mac do autor: o auxiliar responde pronto e entrega o aviso, mas o clique ainda não foi conferido por uma pessoa; o banner diz quem escreveu e em qual número, nunca o texto (escolha minha, por aparecer na tela bloqueada; o dono do projeto pode rever).
- **A janela (seção 10)** ainda não tem: abrir no login, seguir recebendo com a janela fechada e conversas arquivadas.

## 10. Interface: medida e recomendada

**Decisão (2026-12-02): interface em Rust puro, com egui.** A medição recomendava SwiftUI (veja "Recomendação da medição"), mas o dono do projeto escolheu Rust puro: o aplicativo nativo do WhatsApp para macOS, que ele usa todo dia, é lento, pesado e trava, com muita memória e muito swap. O egui medido (71,5 MiB com a conversa aberta) gasta bem menos que os 317 MB daquele aplicativo, então a meta de memória continua de pé.

### Como foi medido

Duas versões da **mesma tela mínima** em [`prototypes/`](../prototypes/README.md): 3 abas de conta, 150 conversas por conta, uma conversa de 5.000 mensagens roláveis e a caixa de texto. Uma é **egui** 0.38 (Rust puro, desenhando com Metal pelo wgpu); a outra é **SwiftUI**, com a lista de mensagens em `LazyVStack` (o jeito comum) e também em `List`. Os dados são sintéticos e iguais nas duas (mesma soma de verificação) e não passam pelo motor.

Builds de release, Apple M2 Pro, macOS 27, janela de 1100 x 720 pontos, memória como o *footprint* do kernel (o "Memória" do Monitor de Atividade). Cada número é a mediana de 3 execuções de 20 s. O script confere de fora, pelo WindowServer, que a janela está descoberta (o macOS não desenha janela coberta) e descarta e repete a execução em que o mouse passou sobre a janela (2 descartes; nenhum por janela coberta). O Mac estava em uso normal, com carga de 1,5 a 7,7. A rolagem foi medida de novo com a janela fixada em cada uma das duas telas da máquina (a externa, de 60 Hz, e a embutida, de 120 Hz), porque a taxa de atualização muda quantos quadros o egui desenha. As outras linhas vêm da rodada completa, em que o macOS pôs a janela numa das telas ao acaso; como a memória depois de rolar saiu igual nas três situações (ver abaixo), a tela não parece afetá-la. Os resultados brutos estão em [`prototypes/resultados/`](../prototypes/resultados/).

| | egui | SwiftUI `LazyVStack` | SwiftUI `List` |
| --- | ---: | ---: | ---: |
| Janela abre (ms) | 180 a 210 | 305 a 380 | 305 a 375 |
| Memória, só abas e lista (MiB) | 69,3 | 38,2 | não medido |
| **Memória, conversa aberta (MiB)** | **71,5** | **43,8** | 65,5 |
| Memória, depois de rolar as 5.000 mensagens (MiB) | 71,8 | 74,9 | 75,4 |
| Pico de memória com a conversa aberta (MiB) | 88,6 | 44,1 | 66,5 |
| Memória com a janela fechada e o processo vivo (MiB) | 69,4 | 39,3 | não medido |
| CPU parado, em 8 s (ms) | 1 | 1 | 1 |
| CPU rolando as 5.000 em 6 s, tela de 60 Hz (% de um núcleo) | 27 | 47 | 71 |
| CPU rolando, tela de 120 Hz (% de um núcleo) | 45 | 46 | 68 |
| Binário (MiB) | 12,1 | 0,4 | 0,4 |

A memória varia pouco entre as 3 execuções de cada linha: de 68,5 a 73,5 MiB no egui, de 38,0 a 44,6 no SwiftUI `LazyVStack` sem rolar e de 74,5 a 75,7 depois de rolar, e de 65,4 a 70,6 no `List` com a conversa aberta. As execuções com a janela fixada em cada tela repetiram a memória depois de rolar: 70,6 / 74,8 / 74,9 MiB a 60 Hz e 69,8 / 75,4 / 76,5 MiB a 120 Hz (egui, `LazyVStack`, `List`).

Para ter uma ideia de escala: o WhatsApp para macOS que está aberto nesta máquina, com uma conta só, tem 317 MB de *footprint* no processo principal e mais 91 MB em duas extensões (um olhar rápido, sem controle de condições). Com o motor no teto da meta da seção 7 (50 MiB), a soma estimada é de uns 94 MiB com SwiftUI e uns 121 MiB com egui, para as 3 contas.

### O que os números dizem

- **Com a conversa aberta, o SwiftUI gasta 28 MiB a menos** (43,8 contra 71,5, 39% menos). Quase tudo é a tela do egui: 25 MiB de texturas do Metal que ficam na conta do processo, enquanto as janelas do AppKit ficam na conta do WindowServer. Pedir ao wgpu um quadro em voo em vez de dois não reduziu as texturas (25 MiB nos dois casos) nem, de forma clara, o total (69,0 contra 71,5 MiB, dentro da variação).
- **Rolando tudo, a diferença some.** O `LazyVStack` guarda o que já mostrou (uns 6 KiB por mensagem) e chega a 75 MiB; o egui desenha só o que está na tela e fica em 72. Na janela real as mensagens virão por páginas, o que limita isso, mas fica o aviso: o `LazyVStack` não devolve o que já criou. O `List` já parte de 66 MiB com a conversa aberta e termina em 75.
- **Parado, os dois gastam praticamente zero.** A mediana é de 1 ms de CPU em 8 s nos dois, e o SwiftUI nunca passou de 2,7 ms em 30 execuções. A desconfiança de que o egui redesenha sem parar não se confirmou: em 20 das 21 execuções ele não desenhou nenhum quadro parado. Houve duas exceções sem causa identificada, de 78 e 95 ms em 8 s (cerca de 1% de um núcleo, uma delas com 3 quadros); o mouse não tinha passado sobre a janela, pelo que o script consegue ver. Em medições anteriores, feitas antes de o script vigiar o mouse, o egui chegou a desenhar 113 e 170 quadros parado; o mais provável é o mouse do usuário sobre a janela (com o mouse quieto, uma execução de teste deu zero quadros), mas as execuções descartadas não foram guardadas, então a ligação não foi confirmada. Hoje o script descarta as execuções em que o mouse se mexeu sobre a janela.
- **Rolagem contínua** (5.000 mensagens em 6 s, muito mais rápido do que alguém rola): a 60 Hz o egui usa 27% de um núcleo contra 47% do `LazyVStack` e 71% do `List`; a 120 Hz o egui sobe para 45%, porque desenha 116 quadros por segundo, e empata com o `LazyVStack`. Para o uso real, nenhum dos dois preocupa.
- **Abertura:** o egui abre em 180 a 210 ms e o SwiftUI em 305 a 380 ms. Os dois abrem em menos de meio segundo.
- **Pico:** o egui sobe a 89 a 103 MiB ao abrir antes de assentar em 70 (provavelmente a compilação dos shaders do Metal e a montagem do atlas de fontes; não investigado). O SwiftUI nunca passa do valor final.
- **Janela fechada, processo vivo:** o SwiftUI volta a 39 MiB, o mesmo da tela sem conversa, e o egui, escondido e com a conversa descartada, fica em 69 MiB. Nenhum dos dois devolve o grosso. **Só encerrar o processo da interface devolve a memória**, e é o que o desenho (b) da recomendação aproveita.

### O que os números não mostram

Os dois protótipos só desenham a tela. O que decide o dia a dia do aplicativo está fora dos números:

| Critério | egui (Rust puro) | SwiftUI + motor em Rust |
| --- | --- | --- |
| Notificações do macOS (banner, som, clicar abre a conversa certa) | Pelo framework `UserNotifications` via `objc2`, e só dentro de um pacote `.app` com identificador | A API normal do sistema |
| Selo de não lidas no Dock e ícone na barra de menus | `objc2` para o `NSDockTile` e para a barra de menus, escritos à mão | `dockTile.badgeLabel` e `MenuBarExtra`, poucas linhas |
| Continuar recebendo com a janela fechada | O eframe termina com a última janela: é preciso esconder a janela em vez de fechá-la, ou separar um processo | O app segue vivo com a janela fechada (medido acima) |
| Abrir no login | `SMAppService` via `objc2` | `SMAppService` |
| Digitar: acentos, ditado, seletor de emojis, corretor ortográfico | Acentos e IME vêm do winit; o resto provavelmente não funciona (**nada disso foi testado**) | Campo de texto nativo, tudo isso já vem |
| Acessibilidade (VoiceOver) | AccessKit, cobertura parcial (**não testada**) | Nativa |
| Aparência | Cores próprias, nos temas claro e escuro; a fonte é a do sistema (São Francisco) e o emoji colorido do sistema aparece, as duas coisas conferidas por captura na janela real | Tema claro e escuro, fonte e emoji do sistema |
| Falar com o motor | Mesmo processo, chamada direta | Ponte (UniFFI) ou processo separado com socket |
| Linguagens | Só Rust | Rust e Swift |
| Outros sistemas | Linux e Windows são possíveis | Só macOS |

### Recomendação da medição (não adotada)

**SwiftUI para a janela, com o motor em Rust**, pelas razões abaixo, em ordem de peso:

1. O que garante "nunca perder uma mensagem" é integração com o macOS: notificação que abre a conversa certa, selo no Dock, ícone na barra de menus, abrir no login, seguir vivo com a janela fechada. No SwiftUI e no AppKit isso é a API normal do sistema; em Rust puro é cola com `objc2` que nós escreveríamos e manteríamos, item por item.
2. No estado em que o aplicativo mais vai estar (janela aberta, lendo as últimas mensagens) o SwiftUI gasta 28 MiB a menos e não tem pico de abertura.
3. Campo de texto e acessibilidade nativos importam num aplicativo de conversa usado o dia todo, em especial para quem dita e digita com acentos.
4. O que o egui leva de vantagem (CPU de rolagem a 60 Hz, abertura uns 120 ms mais rápida, memória que não cresce ao rolar) é pequeno para o uso real.

Custo: duas linguagens e uma fronteira para manter, e só macOS.

**A fronteira** é a que o motor já tem: a interface lê o arquivo, chama `AccountHandle` e escuta `Event`. Há dois desenhos possíveis, e a decisão fica para depois do primeiro vínculo real: (a) o motor dentro do app, por UniFFI, com o app vivo na barra de menus quando a janela fecha, ao custo do que o SwiftUI mantém vivo mesmo sem janela (39 MiB medidos) mais o motor; (b) o motor num processo de fundo (LaunchAgent) e a janela como cliente por um socket local, que devolve esses 39 MiB enquanto a janela está fechada e isola travamentos da interface, ao custo de um protocolo local a manter. Manter a fronteira só em `AccountHandle` e `Event` faz a troca de (a) para (b) mexer na cola, não no motor nem nas telas.

### O que a decisão por Rust puro implica

O que o SwiftUI daria pronto passa a ser trabalho nosso, em ordem de importância para "nunca perder uma mensagem":

1. **Notificações do macOS**: feitas pelo mini-aplicativo auxiliar (seção 9), com nome e ícone do ZapSpace e clique que abre a conversa. Falta som e conferir o clique com conta real.
2. **Selo no Dock e item na barra de menus**: feitos com as funções seguras do `objc2-app-kit` que o eframe já compila (seção 9). Faltam as ações do menu e **abrir no login** (`SMAppService`).
3. **Seguir vivo com a janela fechada.** O eframe termina com a última janela, e o egui escondido fica nos 69 MiB medidos. O desenho (b) acima passa a valer ainda mais: com o motor num processo de fundo e a janela como cliente, fechar a janela devolve esses 69 MiB. Até lá, esconder a janela em vez de fechá-la.
4. **Riscos a derrubar cedo, antes de construir o resto:** digitar com acentos (teclas mortas) e ditado no campo do egui, e VoiceOver. Nada disso foi testado; o emoji colorido já foi conferido e aparece.
5. **Memória:** o grosso do que a janela gasta além do motor são os dois buffers em que o Metal a desenha: 28 MiB na janela de 1180 x 760 pontos em tela Retina (são os "25 MiB de texturas" do protótipo, que tinha uma janela um pouco menor). Dá para tentar um renderizador que não os tenha (o OpenGL do egui ou um por software) e medir com o `prototypes/measure_ui.py`, e soltar a superfície enquanto a janela está minimizada ou coberta, o que o eframe hoje não faz ("A janela", abaixo). Fora isso, devolver ao sistema a memória livre que o alocador guarda depois de um pico, como o da primeira sincronização (no macOS é `malloc_zone_pressure_relief`, que exige `unsafe`: hoje todos os crates têm `#![forbid(unsafe_code)]`, então é uma decisão a tomar junto com as chamadas do `objc2`).
6. ~~Mensagens por páginas do arquivo~~ Feito na janela (abaixo): a conversa abre com 150 mensagens e lê páginas de 100 ao rolar.

### A janela (`zapspace-ui`)

Feita em 2026-12-02, em Rust puro (egui/eframe 0.38) em cima do motor. A primeira versão tinha uma aba por conta; no mesmo dia foi redesenhada para o formato abaixo, em que as conversas de todos os números podem ficar numa lista só.

**O que tem.**

- **Barra de contas**, à esquerda (76 pontos): o mosaico "Todas" e um bloco por conta, com a cor, a inicial, as conversas não lidas (sem contar as silenciadas nem as arquivadas) e um ponto de estado (verde: online; âmbar: conectando ou esperando o vínculo; vermelho: precisa de atenção; apagado: pausada). O botão direito conecta, pausa, edita o nome e a cor ou remove a conta. Embaixo ficam "Adicionar" e "Contas". Com mais contas do que cabem, a barra rola.
- **Lista de conversas** (de 284 a 480 pontos): a de todas as contas, em que cada linha traz uma etiqueta com o nome e a cor da conta, ou a de uma conta só. Tem pesquisa sem diferenciar acento e caixa, os filtros "Tudo", "Não lidas" e "Grupos", e uma faixa de aviso para cada conta que precisa de atenção (por exemplo, a que espera a leitura do QR code).
- **Conversa**: o cabeçalho diz por qual número se escreve ("via Empresa") e a caixa de texto repete ("Escrever como Empresa"); os balões enviados e o botão de enviar têm a cor da conta. Separador de dias, nome de quem escreveu nos grupos, marcas de entrega, páginas antigas ao rolar e um botão para voltar à mensagem mais recente. Enter envia, Shift+Enter quebra a linha, e cada conversa guarda o seu rascunho.
- **Contas**: adicionar (nome, cor e, para quem prefere digitar um código no celular a ler o QR code, o número), editar o nome e a cor (que só existem no ZapSpace), pausar e remover, com a opção de desconectar também o aparelho no celular.
- Tela de vínculo com o QR code ou o código, tela da primeira execução, temas escuro e claro, a fonte do sistema e o modo de demonstração.
- Atalhos: ⌘0 mostra todas as contas, ⌘1 a ⌘9 uma conta, Ctrl+Tab e Ctrl+Shift+Tab percorrem as listas, ⌘F pesquisa e Esc fecha a conversa (com o cursor na caixa de texto, o primeiro Esc sai dela).

**Como é feita.**

- `state.rs`, `thread.rs` e `format.rs` não conhecem o egui: que lista está na tela (todas as contas ou uma), as conversas dela, os filtros, a busca, a conversa aberta, os rascunhos e a formatação. Com as cores (`theme.rs`) e a fonte (`fonts.rs`), é o que os 51 testes exercitam, contra o motor com WhatsApp falso.
- `view/` desenha: `rail.rs` (a barra de contas), `chats.rs` (a lista), `conversation.rs`, `dialogs.rs` (adicionar, editar, remover, contas) e `pairing.rs` (o vínculo). As mensagens são pintadas à mão e só as que aparecem são desenhadas; cada mensagem carregada é medida uma vez (e de novo se a janela muda de largura), então a barra de rolagem é exata e carregar mensagens antigas não faz o texto pular: nos registros, a mesma mensagem fica no mesmo ponto da tela antes e depois de a página antiga entrar.
- **A fonte** é a do sistema (São Francisco, `/System/Library/Fonts/SFNS.ttf`), mapeada em memória pela `fontique`, a biblioteca que o próprio egui usa para achar fontes: o arquivo de 7,8 MB custa endereço, não memória, e serve os quatro pesos (regular, médio, seminegrito e negrito) pelo eixo `wght`. Sem o arquivo, ficam as fontes embutidas do egui e a janela funciona igual.
- **Os menus** saem todos de `view/menu.rs`: o cartão, as linhas com ícone, a linha de ação destrutiva, a de escolha e o separador. O da conversa, o da mensagem, o da conta, o do anexo, o do tema, o do status, o da privacidade e o da figurinha são montados com as mesmas peças, e por isso têm o mesmo visual; nenhum usa os widgets padrão do egui. A regra está em `CONTRIBUTING.md`, em "Identidade visual".
- `engine.rs` liga a janela ao motor: um runtime Tokio de 2 threads, uma tarefa que leva os eventos até a janela e a acorda, e o modo de demonstração.
- **`logic` e `ui`.** O eframe chama `logic` antes de cada quadro e também sozinho, sem quadro nenhum, enquanto a janela está minimizada ou coberta. Em `logic` fica o que não pode esperar a janela aparecer: aplicar os eventos do motor, dizer ao motor o que está em foco e manter no título o total de não lidas. As listas só são relidas do disco quando a janela está à vista; `ui` cuida do que o usuário fez e desenha.
- A janela diz ao motor o que está na tela (`set_focus`): a conversa aberta é marcada como lida na hora, as outras contam e avisam, e só a conta em foco aparece online (a da conversa aberta ou, sem conversa, a da lista que está na tela; na lista de todas as contas sem conversa aberta, nenhuma). Um texto é gravado como pendente antes de qualquer envio.
- O egui só obedece a um deslocamento de rolagem pedido pelo programa se a área não estiver "grudada no fim"; a janela solta o fim quando leva o leitor a outro lugar, e segue a mensagem nova por conta própria quando o leitor está no fim.

**Quando a janela desenha.** A janela não tem relógio: só desenha quando há o que mostrar (evento do motor, mouse, teclado). Um quadro custa cerca de 4 ms de CPU (7 ms quando vem sozinho), dos quais 0,5 ms são o nosso código; o resto é o egui transformando a tela em triângulos, o wgpu e o Metal. Como o quadro não fica muito mais barato que isso, o que importa é não desenhar quadro à toa. Três coisas pediam quadros à toa; foram achadas com `Context::repaint_causes()`, que dá o arquivo e a linha de quem pediu cada quadro, e tiradas:

- **A mola da rolagem.** O egui toma por um puxão elástico qualquer posição além do fim que a área tinha no quadro anterior: volta dela como uma mola e depois desliza, pedindo 60 quadros por segundo durante uns 2,5 s. Toda mensagem nova na conversa aberta caía aí, porque a posição pedida fica além do fim antigo justamente por causa da mensagem que entrou: uns 150 quadros por mensagem, para um tremor de 1 ponto que nem se via. O elástico agora fica desligado no quadro em que o programa move o leitor, e só nele.
- **O cursor de texto.** Com a caixa de texto em foco, o cursor do egui pisca para sempre: 2 a 3 quadros por segundo, de 1,4 a 1,9% de um núcleo com a janela na frente e ninguém digitando. Agora ele pisca enquanto o usuário mexe na janela e fica aceso, parado, 5 s depois da última tecla ou do último movimento do mouse.
- **A espera da lista.** A lista de conversas é relida no máximo a cada 150 ms; enquanto esperava, a janela acordava de 50 em 50 ms para perguntar se já podia. Agora pede para ser acordada na hora exata.

**Medido.** Release, M2 Pro, janela de 1180 x 760 pontos numa tela Retina (2x) de 60 Hz, modo de demonstração (3 contas com 6 conversas cada, 1.440 mensagens, WhatsApp falso) e a conversa aberta na lista de todas as contas. O *footprint* é o "Memória" do Monitor de Atividade, lido a cada segundo pelo [`prototypes/measure_ui.py`](../prototypes/measure_ui.py); a CPU é o tempo de usuário mais o de sistema do processo, dos 6 s em diante.

Com a janela **visível e na frente**, e a caixa de texto em foco:

| situação | CPU antes das três correções | CPU depois | footprint depois (MiB) |
| --- | ---: | ---: | ---: |
| conversa aberta, sem movimento | 1,90% | 0,14% (20 ms em 14 s; nenhum quadro depois que o cursor para) | 74,9 |
| conversa aberta, 1 mensagem nova a cada 4 s em cada conta | 5,66% | 0,70% (98 ms em 14 s) | 76,2 |

De onde vêm os 78 MiB de uma janela visível logo depois de abrir: 28 são os dois buffers em que o Metal desenha a janela (2360 x 1520 pixels cada; `IOSurface`); 27 são heap, dos quais uns 10 são 39 tabelas de cor de 272 KB do ColorSync, que o macOS cria para o aplicativo mesmo com a janela sem desenhar, uns 6 são do runtime do Objective-C e do CoreFoundation e só uns 6 são do nosso código e das bibliotecas Rust (os maiores: o SQLite com 1,75 e o atlas de fontes com 1,0); 8 são memória da GPU na conta do processo; 4 eram a imagem de um ícone; o resto são dados do binário e das bibliotecas do sistema.

**O ícone.** Sem ícone próprio, o eframe põe no Dock, em tempo de execução, o "e" do egui: 1 MB de PNG decodificado, 4 MiB de imagem a 1024 pixels e as conversões de cor. A janela agora pede "nenhum ícone" (o Dock mostra o do pacote `.app`, quando houver um): **6,8 MiB a menos**, medidos com a janela sem desenhar (de 41,6 para 34,8 MiB). Com isso a janela visível deve ficar perto de **68 MiB** (74,9 menos 6,8). Esse número é uma conta, **não uma medida**: a tela do Mac ficou bloqueada antes da medição final (ver a armadilha, abaixo). O mais perto que deu para chegar foi forçar o desenho com uma captura (`--shot`), que cria os buffers mesmo sem a janela aparecer: 65,9 MiB, com pico de 73,4.

Com a janela **sem ser desenhada na tela** (tela bloqueada), no binário final. Mediana, com mínimo e máximo entre parênteses:

| situação | footprint (MiB) | pico (MiB) | CPU |
| --- | ---: | ---: | --- |
| primeira execução, sem conta nenhuma | 31,8 | 32,4 | 0,01% de um núcleo |
| lista de todas as contas, sem conversa aberta | 37,0 (36,9 a 37,0) | 42,0 | 0,02% |
| conversa aberta, sem movimento | 34,1 (34,1 a 34,2) | 35,9 | 0,01% (1 ms em 12 s) |
| conversa aberta, 1 mensagem nova a cada 4 s em cada conta | 36,6 (36,2 a 38,3) | 40,6 | 0,67% (109 ms em 16 s) |
| conversa aberta, 1 mensagem nova a cada 2 s em cada conta | 37,3 (35,1 a 44,3) | 44,4 | 1,32% (292 ms em 22 s); 1,05% numa execução de 70 s |
| 36 mil mensagens guardadas, rolada até a mais antiga já carregada (250 linhas) | 52,8 (51,0 a 54,0) | 54,0 | 0,18% (30 ms em 16 s, com a rolagem dentro) |

Como ler:

- Estas linhas são as que se comparam com os números que este documento trazia para a primeira janela (40,6 MiB parada; 40,6 MiB e 1,2% com uma mensagem a cada 2 s; 54,8 MiB com 36 mil mensagens): aqueles também eram de uma janela sem desenhar, sem que se soubesse. Na mesma condição, a janela redesenhada gasta 34,1 MiB parada, 37 MiB e de 1,1 a 1,3% com uma mensagem a cada 2 s, e 52,8 MiB com 36 mil mensagens.
- Com movimento a memória oscila (de 35 a 44 MiB numa execução, de 35 a 41 em outra de 70 s) e volta; não cresce.
- A tela sem conversa aberta gasta 3 MiB a mais que a com conversa (37,0 contra 34,1). A causa provável são as letras grandes da tela de boas-vindas no atlas de fontes; não foi investigada.
- A diferença para as 36 mil mensagens (19 MiB) vem do que o arquivo e o motor guardam quando há mais dados: os caches do SQLite (hoje no máximo 1,5 MiB por conta) e, provavelmente, memória que o alocador guarda depois do pico da carga; não foi isolada.
- O binário medido já tinha, no motor, o trabalho de mídia que estava em andamento no mesmo dia (seção 11).
- **Com contas reais não foi medido**: cada conexão real acrescenta a pilha do protocolo (5,2 MiB só conectando, seção 7) e o histórico de verdade, e a meta de 3 contas reais continua sendo uma meta.

**A armadilha da medição.** Uma janela que nunca foi desenhada na tela não tem os dois buffers: 34 MiB em vez de 68. É o que acontece com a tela bloqueada, com o monitor dormindo ou com a janela que abre atrás de outra, e foi assim que a primeira janela foi medida em 40,6 MiB. Este documento dizia que era "bem menos que os 71,5 MiB do protótipo, por razões que não foram investigadas": a razão era essa, e os 25 MiB de texturas do protótipo são os mesmos dois buffers numa janela um pouco menor. Para medir a janela que o usuário vê:

- tela desbloqueada e acesa; o `measure_ui.py` avisa quando não está (`CGSSessionScreenIsLocked`) e quando isso muda no meio da execução;
- `--float`, para a janela não nascer coberta. Cobrir a janela depois de desenhada não devolve os buffers (13 s coberta por outra, os mesmos 28 MiB);
- ponteiro do mouse fora da janela: passar o mouse faz redesenhar, e aparece como CPU. A primeira medição da janela redesenhada deu 11,7% parada, que não se repetiu; a causa mais provável é essa, mas não foi confirmada;
- dizer se a janela estava na frente com a caixa de texto em foco: é o caso que mais desenha.

Dois comportamentos do eframe que apareceram no caminho:

- **Minimizada**, a janela não desenha nada: só `logic` roda (2 a 3 chamadas por rajada de eventos), o título continua mostrando as não lidas, e uma mensagem a cada 1,5 s em cada conta custa 0,66% de um núcleo.
- **Com a tela bloqueada**, o eframe não fica sabendo que a janela não aparece e continua montando os quadros pedidos, sem criar os buffers e sem o limite de 60 por segundo durante as animações (385 quadros no sumiço da barra de rolagem ao abrir). Só custa CPU quando há eventos, como mostram as linhas acima.

Soltar os buffers enquanto a janela está minimizada ou coberta devolveria os 28 MiB, mas o eframe não oferece isso; está no roteiro (seção 11).

**Conferido por captura de tela** (`--shot`, no binário final): a lista de todas as contas e a de uma conta, nos temas escuro e claro; conversa individual e de grupo (nome de quem escreveu, "[Foto]" com legenda, mensagem longa com parágrafos e um link comprido, emojis coloridos); os filtros e a pesquisa ("orcamento" acha "orçamento"); a faixa de aviso da conta que espera o QR code; as janelas "Contas", "Adicionar número", "Editar conta" e "Remover"; a tela do QR code; a primeira execução sem conta; a janela no tamanho mínimo (760 x 480); e a conversa de 2.000 mensagens rolada para trás, com o botão de voltar ao fim.

**Não conferido:** digitar com teclas mortas e ditado (o `--draft` só põe texto pronto na caixa), o seletor de emojis do macOS e VoiceOver; o que depende de mouse e teclado de verdade, como redimensionar a lista, o menu do botão direito na barra de contas e os atalhos (o que eles fazem é testado no estado; apertar as teclas, não); o caminho sem quadros com a janela coberta por outra (foi conferido com ela minimizada); a janela visível no binário final; qualquer coisa com conta real (vincular, receber, enviar, histórico); e uma segunda máquina.

### O que não foi medido

- A janela ligada ao motor **com contas reais**: os números da seção acima usam o WhatsApp falso.
- A janela **visível** com o binário final: a tela do Mac ficou bloqueada antes, e os 68 MiB são uma conta (75 medidos menos os 7 do ícone), não uma medida. A medição fica para o fim do desenvolvimento (seção 11, item 9).
- Outras bibliotecas: GPUI, iced e Slint (o Slint com renderizador por software dispensaria os buffers de 25 a 28 MiB que são o grosso do que o egui gasta a mais), Tauri (o WebKit é justamente o que o projeto quer evitar) e TUI (não é o aplicativo que se quer usar o dia todo).
- A ponte entre Swift e Rust (UniFFI ou socket) e o custo de um processo de fundo só com o motor.
- Mídia (imagens, vídeo, áudio, miniaturas): será o próximo grande item de memória e depende da interface.
- Digitar com acentos e ditado, VoiceOver e notificações: nenhum dos protótipos os exercita.
- Uma segunda máquina: tudo foi medido num M2 Pro com duas telas Retina.

## 11. Roteiro

1. ~~Primeira janela real em egui, ligada ao motor, começando pelo modo de demonstração.~~ Feito (seção 10).
2. ~~Redesenho da janela: barra de contas, lista de todas as contas ou de uma só, gerenciamento das contas, fonte do sistema; e a janela parada sem gastar CPU.~~ Feito (seção 10).
3. **Primeiro vínculo real** e a lista de verificação da seção 8, pela janela (`zapspace-ui` sem `--demo`) com o número pessoal. É o que falta para saber se receber, enviar e sincronizar funcionam de verdade, e para medir a memória com contas reais.
4. Derrubar os riscos da seção 10 que dependem do macOS: ~~selo no Dock, item na barra de menus e um banner provisório~~ (feito, seção 9); **notificações definitivas** (`UserNotifications` por `objc2`, num pacote `.app`), seguir recebendo com a janela fechada, abrir no login; e testar acentos digitados, ditado e VoiceOver no campo de texto.
5. ~~**Mídia**~~, pedida pelo dono do projeto em 2026-12-02. Feito: enviar imagens, vídeos e áudios; figurinhas (enviar, inclusive com som, e criar); e, ao enviar uma imagem, recortar e fazer marcações e anotações antes. Receber e mostrar mídia na conversa faz parte do mesmo item. Feito até aqui: envio de foto, vídeo, áudio e documento pela janela, o editor de foto e as figurinhas (criar, biblioteca criptografada única, enviar, com som ainda não validado num celular) e a nota de voz gravada no microfone (Opus em Ogg, com forma de onda; microfone real ainda não testado, com ouvir antes de enviar); abrir os anexos da conversa (foto nítida, áudio, Visualização Rápida, salvar), baixados só a pedido para uma pasta esvaziada a cada sessão; tentar de novo e descartar o que falhou. Nada disso foi validado com um WhatsApp de verdade. Depois (2026-12-03): progresso e cancelamento do envio, GIF animado e nome de documento na busca. O estado detalhado fica em `MIDIA.md`.
6. Fechar os itens "ainda não tratado" da seção 9 por ordem de dor: ~~edições e revogações~~ (feito), mensagens não decifradas, nome de contato, unificação número/LID; e, na janela, arquivadas e seleção de texto.
7. Memória da janela: soltar os buffers enquanto ela está minimizada ou coberta (28 MiB; exige mexer no eframe ou contribuir com ele) e entender os 3 MiB a mais da tela sem conversa aberta.
8. Medição contínua de memória e CPU como teste de regressão, incluindo a janela (`prototypes/measure_ui.py` com `--demo --history N`).
9. **Por último, com todo o desenvolvimento concluído** (decisão do dono do projeto em 2026-12-02): medir a janela visível com o binário final, com a tela desbloqueada, e trocar por essa medida a conta de 68 MiB das seções 7 e 10 e do README.

## 12. Windows e Linux

O motor (`zapspace-model`, `-store`, `-wa`, `-core`) e a janela em egui são os mesmos nos três sistemas. O que é de cada sistema fica atrás de `cfg(target_os = …)` em poucos módulos da janela e da mídia, e a regra de não usar `unsafe` continua valendo. A cada mudança na `main` o GitHub Actions compila, roda todos os testes e o `clippy` com avisos como erro, e monta o instalador: `.github/workflows/windows.yml` (Windows mais novo do runner) e `.github/workflows/linux.yml` (Ubuntu 22.04). O guia de quem usa está em [WINDOWS.md](WINDOWS.md) e [LINUX.md](LINUX.md).

| Parte | macOS | Windows | Linux |
| --- | --- | --- | --- |
| Chave mestra | Chaveiro (item "ZapSpace") | Gerenciador de Credenciais | Secret Service da sessão (GNOME Keyring, KWallet), guardada como texto para o KWallet aceitar |
| Dados | `~/Library/Application Support/ZapSpace` | `%APPDATA%\ZapSpace` | `$XDG_DATA_HOME/zapspace` (`~/.local/share/zapspace`) |
| Log | `~/Library/Logs/ZapSpace` | `%LOCALAPPDATA%\ZapSpace\Logs` | `~/.local/state/zapspace` |
| Som das ligações | `cpal` (Core Audio) | `cpal` (WASAPI) | `cpal` (ALSA) |
| Limpeza do microfone (`clean.rs`) | `sonora` | `sonora` | `sonora` |
| Câmera e H.264 das ligações | Auxiliar em Swift `zapspace-camera` (AVFoundation, VideoToolbox) | `zapspace-webcam`: Media Foundation pelo `nokhwa` (NV12, YUYV ou Motion JPEG) e OpenH264 | `zapspace-webcam`: Video4Linux2 pelo `linuxvideo` (YUYV ou Motion JPEG) e OpenH264 |
| Nota de voz e áudio | `afconvert` | libopus (crate `opus`), em Rust | o mesmo caminho do Windows |
| Enviar vídeo | Convertido pelo `avconvert` | MP4 em H.264 dentro do limite vai como está; o resto, como documento | igual ao Windows |
| Tocar um som (`speaker.rs`) | `afplay` | Decodificado aqui e tocado pelo `cpal`; MP3 e M4A abrem no programa padrão | o mesmo caminho do Windows |
| Filme recebido | Dentro da janela (auxiliar `zapspace-film`) | Player do sistema | Player do sistema (`xdg-open`) |
| Transcrição de áudio (`scribe.rs`) | Auxiliar em Swift `zapspace-transcribe` (`SpeechTranscriber`, macOS 26 ou mais novo); num macOS anterior, o `zapspace-whisper` | `zapspace-whisper`: whisper.cpp no processador, com o modelo de fala baixado uma vez (`speech.rs`) | o mesmo caminho do Windows |
| Documento recebido | Visualização Rápida | Mostrado selecionado no Explorer, sem abrir | Mostrado no gerenciador de arquivos (FileManager1 do D-Bus), sem abrir |
| Escolher arquivos | Painel do macOS | Diálogo do Windows, por PowerShell (`powershell.rs`) | `zenity` ou `kdialog` |
| Salvar como… (`picker.rs`) | Painel de salvar do macOS, pelo `osascript` | `SaveFileDialog`, por PowerShell | `zenity --file-selection --save` ou `kdialog --getsavefilename` (`xdg.rs`) |
| Notificações (`desk.rs`) | Mini-aplicativo auxiliar em Swift; clique abre a conversa | Toasts pela API do sistema via PowerShell, com a identidade `ASOFT.ZapSpace` do atalho instalado; o botão da barra de tarefas pisca | D-Bus, com clique que abre a conversa, contador na dock do Ubuntu e pedido de atenção da janela |
| Fora da janela | Selo no Dock e item na barra de menus | Ícone na barra de tarefas e na barra de título | App id `zapspace`, entrada no menu de aplicativos |
| Atualizar (`updater.rs`) | Troca o `ZapSpace.app` a partir do `.dmg` e reabre | Roda o instalador depois de fechar e reabre | Abre o `.deb` no instalador do sistema e mostra o comando |
| Uma cópia só | O próprio sistema (um aplicativo abre uma vez) | Arquivo de trava na pasta de dados | Arquivo de trava na pasta de dados |
| Pacote | `scripts/package-macos.sh` (`ZapSpace.app`, assinado só para a máquina) | Inno Setup (`packaging/windows/ZapSpace.iss`): por usuário, sem administrador | `.deb` (`packaging/linux/build-deb.sh`): `/usr/bin/zapspace`, `/usr/bin/zapspace-webcam` e `/usr/bin/zapspace-whisper` |

**O auxiliar `zapspace-webcam`** (crate `crates/zapspace-webcam`) fala com a janela o mesmo protocolo de canos do auxiliar em Swift do Mac, então `sight.rs` não muda: só procura `zapspace-webcam` (com `.exe` no Windows, aberto sem console) fora do Mac. Codifica nos parâmetros do VideoToolbox (baseline restrito, cerca de 1 Mbit/s, 30 quadros, quadro inteiro a cada 3 s ou quando pedido, Annex-B) com o OpenH264 compilado do código-fonte (no Linux, com o `nasm` para os caminhos rápidos). Sem o auxiliar, ou com a câmera negada pelo sistema, a ligação segue só com voz e a janela diz o que liberar.

**O que o CI confere e o que não.** Além de compilar, testar e rodar o `clippy`, cada fluxo instala o pacote que montou numa máquina limpa e roda o auxiliar de câmera instalado com imagens inventadas (`scripts/check-webcam.py --pretend`). O do Linux testa ainda o chaveiro de verdade (uma sessão D-Bus com o GNOME Keyring) e a câmera de teste do kernel (`vivid`, em YUYV). Nenhum runner tem microfone, alto-falante, câmera física ou conta de WhatsApp: o som das ligações, a webcam real e tudo o que depende de conta vinculada não são exercitados ali. As medições de memória da seção 7 e da seção 10 são do Mac; no Windows e no Linux nada foi medido.
