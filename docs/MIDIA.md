# Mídia no ZapSpace: fotos, vídeos, áudios, documentos, figurinhas

Este documento registra como os anexos funcionam, o que cada escolha custa e **o que ainda não foi validado com um WhatsApp de verdade**. Ele é independente de `ARQUITETURA.md` de propósito: descreve o motor, as ferramentas de mídia e o que a janela faz com anexos (seção 8).

As ferramentas citadas aqui (`avconvert`, `afconvert`, `sips`, `afplay`, Visualização Rápida) são as do **macOS**. No Windows e no Linux a mídia segue caminhos em Rust (libopus para notas de voz e áudio, `cpal` para tocar) e é mais restrita: um vídeo só vai como vídeo quando já é MP4 em H.264 dentro do limite, e documentos recebidos são mostrados fora da janela (no Linux, vídeos também). A tabela completa está na seção 12 de [ARQUITETURA.md](ARQUITETURA.md), e o resumo para quem usa, em [WINDOWS.md](WINDOWS.md) e [LINUX.md](LINUX.md).

## 1. Situação

| Parte | Estado |
| --- | --- |
| Enviar foto, vídeo, áudio e documento (motor, arquivo criptografado, fila de saída, WhatsApp real) | feito e testado com o WhatsApp de mentira; **não testado ainda com um celular de verdade** |
| Preparar o arquivo (reduzir foto, converter vídeo e áudio, miniatura, medidas) | feito (`zapspace-media`) |
| Comando `zapspace send-file` para testar com um número real antes de a janela existir | feito |
| Na janela: anexos na conversa (foto, vídeo, áudio, documento, com os estados enviando, enviada e não enviada), botão de anexar, arrastar e soltar, colar imagem, painel de envio com prévia e legenda | feito; conferido por capturas de tela no modo de demonstração (seção 8) |
| Editor de imagem antes de enviar: cortar, girar, espelhar, desenhar, marca-texto, setas, linhas, formas, texto, borrar, desfazer e refazer | feito (`zapspace-editor` e a tela na janela); conferido no modo de demonstração (seção 8) |
| Figurinhas: criar, biblioteca, enviar, animadas prontas, com som | feito no motor, na linha de comando e na janela (seção 9); **o som não foi validado num celular** |
| Nota de voz: gravar no microfone e enviar com a forma de onda | feito no motor, na linha de comando e na janela (seção 10); **o microfone de verdade e o WhatsApp de verdade não foram testados** |
| Abrir o que está na conversa: foto e figurinha nítidas, áudio e nota de voz tocando, vídeo dentro da janela, documento na Visualização Rápida, salvar em Downloads ou onde você escolher ("Salvar como…") | feito no motor e na janela (seção 11); conferido no modo de demonstração; **o download de um WhatsApp de verdade não foi testado** |
| Tentar de novo e descartar o que não foi enviado; ouvir a nota de voz antes de enviar | feito (seções 8 e 10) |
| Progresso do envio em porcentagem e cancelar um envio que já começou | feito no motor e na janela (seção 8); testado contra o WhatsApp de mentira |
| GIF animado enviado como vídeo em loop | feito (`zapspace-media`, seção 3); **não validado num celular** |
| Nome do documento na busca | feito (arquivo, versão 3 do esquema) |

## 2. O caminho de um anexo

```
arquivo do usuário ──► zapspace-media::prepare ──► pasta "outbox" da conta ──► AccountHandle::send_media
 (só é lido)             reduz, converte,            nome aleatório,                 grava como "pendente"
                         tira metadados,             pasta só do usuário             no arquivo criptografado
                         gera a miniatura                                            (linha em `media`)
                                                                                          │
   Event::Accepted ◄── backend: criptografa, envia o arquivo (retoma se cair) ◄───────────┘
        │
        └─► marca "enviada", guarda o registro do backend (`raw`, com as chaves para baixar de novo)
            e APAGA o arquivo preparado
```

Pontos que importam:

- **A janela nunca espera a rede.** `send_media` devolve o identificador na hora. A mensagem aparece como pendente antes de qualquer byte subir, igual a um texto.
- **A fila de saída é o próprio arquivo.** Texto e anexo pendentes ficam no arquivo criptografado e saem **na ordem em que foram escritos** quando a conta fica online, inclusive depois de um travamento do aplicativo. Empate no mesmo milissegundo se resolve pela ordem de gravação.
- **Quem apaga o quê.** O motor só apaga arquivos que estão **diretamente dentro da pasta `outbox` da conta**. Se alguém passar o caminho de um arquivo do usuário (a foto original, por exemplo), ele é só lido. Há teste para isso.
- **Falhou?** A mensagem fica "falhou" e o arquivo preparado é guardado por **7 dias**, para dar para tentar de novo sem preparar tudo outra vez. Depois disso é apagado na próxima vez que a conta inicia.
- **Esperou demais?** Um anexo (ou texto) que ficou mais de 10 minutos na fila sem conseguir sair é marcado como falho em vez de ser enviado atrasado, quando ninguém mais espera por ele.
- **Arquivo sumiu?** Se o arquivo preparado foi apagado por fora, a mensagem falha na hora, sem incomodar o WhatsApp.
- **Faxina ao iniciar.** Ao iniciar uma conta, o motor apaga: arquivos de mensagens que o servidor já tem (uma queda entre "aceitou" e "limpou" deixaria um para trás), de falhas com mais de 7 dias, sobras que nenhuma mensagem referencia (com mais de 10 minutos) e pastas de trabalho (`.work-…`) esquecidas.

## 3. O que cada tipo vira

| Tipo | O que sai | Limite | Observações |
| --- | --- | --- | --- |
| Foto (JPEG, PNG, HEIC, WebP, TIFF…) | JPEG de até **1600 px** no lado maior, qualidade 80, na posição certa | sem limite prático | Nunca aumenta uma foto pequena. PNG com transparência fica sobre fundo branco. **Todos os metadados somem** (lugar, aparelho, data), porque o arquivo é recodificado |
| Vídeo (MP4, MOV, M4V, 3GP) | H.264 + AAC em MP4, no melhor de 720p, 540p ou 480p que caiba em **16 MiB** | 16 MiB | Sempre convertido pelo `avconvert` do macOS (codificador de hardware, rápido); o `avconvert` também tira a localização. Passando de 16 MiB mesmo em 480p, o usuário pode mandar como documento |
| Áudio (M4A, MP3, WAV, AIFF, FLAC, CAF, AAC) | AAC em `.m4a` a 96 kbps | 16 MiB | Vai como arquivo de áudio, **não** como nota de voz (para isso, o microfone da janela ou `--voice`; seção 10) |
| Documento (qualquer outro arquivo) | o arquivo como está, com o nome original | 100 MiB | PDF e documentos do Office ganham a primeira página como prévia, se o macOS conseguir desenhá-la. Hoje o limite fica modesto até ser testado; o WhatsApp aceita mais |

Escolhas por trás da tabela:

- **GIF animado vira vídeo em loop**, como no WhatsApp: os quadros são lidos um a um (biblioteca `gif`, aprovada pelo dono do projeto em 2026-12-03), achatados sobre branco, gravados num QuickTime de quadros JPEG montado por nós e convertidos para MP4 pelo `avconvert` do macOS. A mensagem sai marcada como GIF (toca sozinha, em loop, sem som) e a conversa mostra o selo "GIF". Um GIF de um quadro só vai como foto. Não validado num celular.
- **WebM, MKV e AVI também vão como documento**, porque o `avconvert` não os lê. Quem tiver `ffmpeg` pode converter antes.
- **A miniatura tem 192 px** no lado maior (JPEG de poucos KB: 6 KB numa foto de teste). Ela é a prévia que o outro lado mostra enquanto baixa, e é o que a nossa conversa mostra até você clicar no anexo (seção 11).

## 4. Privacidade

O princípio do projeto é "nada em claro no disco". Um anexo a enviar precisa existir em arquivo por um tempo, então o desenho reduz isso ao mínimo:

- A pasta `outbox` é só do usuário (permissão 0700), e cada arquivo tem **nome aleatório**: o nome da foto original não vai para o disco duas vezes. O nome de um documento fica só dentro do arquivo criptografado (`media.file_name`).
- O arquivo é apagado assim que o servidor aceita. Os de falhas somem em 7 dias.
- Documentos são colocados na pasta por **link físico** (o mesmo dado sob outro nome, sem copiar bytes, o que importa para arquivos grandes) e, se isso não for possível, por cópia. Apagar o link nunca apaga o original.
- Para subir, o arquivo é criptografado como o WhatsApp exige. Até 4 MiB isso é feito na memória; acima disso, num arquivo temporário `.enc` na mesma pasta, que some quando o envio termina.
- Miniaturas, medidas e legendas ficam no arquivo criptografado da conta (SQLCipher). A miniatura fica numa coluna à parte, **depois** das outras, e as páginas de histórico nem a leem: milhares de fotos não engordam a lista de mensagens.
- Os tipos `MediaInfo` e `OutgoingMedia` não mostram nome de arquivo, legenda, caminho nem bytes da miniatura quando impressos com `{:?}`. Os erros de `zapspace-media` também não carregam nomes nem caminhos (as mensagens das ferramentas do sistema passam por uma limpeza antes).

## 5. Memória

A foto é o caso que importa, porque uma foto de celular decodificada ocupa muito mais que o arquivo: 12 megapixels viram 36 MiB de pixels, e uma foto grande de 36 megapixels, 108 MiB. Medido com uma foto HEIC de 36 megapixels (6016 × 6016):

| Caminho | Pico de memória do próprio aplicativo |
| --- | --- |
| Decodificar tudo dentro do aplicativo | 275 MB |
| **O `sips` do macOS reduz a foto antes, em outro processo** (o que o código faz acima de 4 megapixels) | **86 MB** (fora o `sips`, que devolve a memória ao sistema ao terminar) |

Os 86 MB incluem a base do programa de teste. O pico dura os poucos décimos de segundo da preparação e a memória volta depois. Fotos de até 4 megapixels são decodificadas no próprio aplicativo (pico de uns 66 MB medidos aos 3,6 megapixels). Se o `sips` não existir ou falhar, o código tenta decodificar dentro do aplicativo, mesmo com o custo.

Vídeo e áudio não passam pela memória do aplicativo: quem converte é o processo do sistema.

## 6. Como testar com o seu celular

O comando abaixo envia **um** arquivo para **uma** conversa pela conta vinculada. Antes de enviar, ele prepara o arquivo, mostra o que vai sair e **pergunta**; só envia o que você mandar aqui.

```bash
cargo run --release -p zapspace-cli -- send-file --to 5511999990000 --file ~/Desktop/foto.jpg --caption "teste do ZapSpace"
```

Opções: `--account NOME` (obrigatória se houver mais de uma conta), `--document` (manda como está, sem reduzir nem converter), `--yes` (não pergunta), `--data PASTA`.

Cuidados, porque este é um cliente **não oficial**:

- **Comece pelo número pessoal e mande para você mesmo** (ou para um contato que sabe do teste). Não mande a muita gente nem repita em sequência: o WhatsApp pode restringir números que se comportam como automação.
- Na primeira execução real o macOS cria o item "ZapSpace" no Chaveiro e pode pedir permissão.

O que conferir no celular que recebeu:

1. **Foto**: chega nítida, **na posição certa** (teste com uma foto vertical tirada no celular), com a legenda, e sem a localização (nas informações da foto).
2. **Vídeo**: toca, com som, na proporção certa (teste com um vídeo gravado em pé) e com a miniatura.
3. **Áudio**: aparece como arquivo de áudio e toca.
4. **Documento**: abre, com o **nome original**; um PDF mostra a primeira página como prévia.
5. **Foto grande de HEIC** (de um iPhone): chega.
6. Tente também uma **legenda longa** e um nome de arquivo com **acento e espaço**.

Se algo falhar, o comando diz que falhou e o arquivo preparado fica guardado. Anote a mensagem (sem o conteúdo do arquivo) que ela ajuda a achar o motivo.

## 7. O que não foi validado e o que fica em aberto

Nada aqui foi enviado a um servidor de verdade por mim: a conta é sua, e quem vincula e testa é você.

**Não validado**

- O WhatsApp aceitar a nossa mensagem exatamente como montamos (a estrutura de foto, vídeo, áudio e documento). Ela é montada pelos mesmos tipos da biblioteca que lê as mensagens que chegam, e os testes fazem a ida e a volta, mas só o celular dirá se tudo aparece como esperado. Em especial: o tamanho e o formato da miniatura de 192 px, a orientação do vídeo gravado em pé e o nome do documento.
- Upload de arquivo grande por uma conexão ruim (a retomada existe, mas foi testada só contra o servidor de mentira).

**Decisões em aberto**

- **Guardar a mídia aberta de uma sessão para a outra.** A implementação atual não guarda (escolha minha ao implementar, que o dono do projeto pode rever): o que é aberto fica numa pasta que é esvaziada (seção 11), e o WhatsApp entrega de novo enquanto tiver o arquivo. O preço é que um anexo antigo, que o servidor já apagou, não abre mais. Um cofre criptografado permanente resolveria isso e continua possível.

**Feito depois (2026-12-03)**

- **Nome de documento na busca**: o nome do arquivo tem um índice próprio; uma mensagem achada pelo texto e pelo nome aparece uma vez só.
- **GIF animado** como vídeo em loop (seção 3).
- **Progresso e cancelamento** do envio (seção 8).

## 8. Na janela

**Anexar.** O clipe ao lado da caixa de texto abre a janela de escolher arquivos do macOS; também dá para **arrastar arquivos** para a conversa ou **colar uma imagem** (⌘V). Em qualquer caso abre o painel "Enviar para …", que diz de qual número sai, mostra a prévia, aceita uma legenda por arquivo, tem "Adicionar" (mais arquivos, com uma tira de miniaturas), "Enviar como documento" (manda como está, sem reduzir nem converter) e "Enviar". O arquivo é preparado e entregue ao motor fora da linha da interface; a janela não trava.

**Na conversa.** Foto e vídeo aparecem pela miniatura (vídeo com a duração), áudio com a forma de onda e a duração, documento com o nome (a extensão nunca é cortada) e o tamanho. Um anexo seu mostra "enviando" enquanto está na fila e "Não enviada" quando falha.

**Editor de foto.** No painel, "Editar" sobre a foto abre o editor em tela cheia:

- **Cortar**: alças nos cantos e nas bordas, proporções Livre, Quadrado, 4:3 e 16:9, "Aplicar corte" e "Tirar o corte".
- **Girar** (um quarto de volta) e **espelhar**; o que já foi anotado acompanha a foto.
- **Caneta**, **marca-texto**, **seta**, **linha**, **retângulo** e **elipse** (vazados ou "Preenchido"), em 8 cores e 3 espessuras.
- **Texto**: clique na foto, escreva, Enter confirma; 3 tamanhos e a opção "Com fundo". O texto quebra a linha na borda da foto.
- **Borrar**: passe por cima do que não deve aparecer (placa, rosto, número). O borrão é feito em blocos grandes, não dá para desfazer no lado de quem recebe.
- **Desfazer e refazer** (botões ou ⌘Z e ⇧⌘Z), "Cancelar" (volta ao que era antes de abrir o editor) e "Concluir" (volta ao painel, com o selo "Editada").

A foto original nunca é alterada: as anotações são uma lista de operações, aplicadas a uma cópia no tamanho de envio (1600 px) só na hora de enviar.

**Como foi conferido.** O desenho não tem teste automático. A janela aceita um roteiro (`--play ARQUIVO`: mover, clicar, arrastar, digitar, soltar arquivo, capturar a tela) e foi com ele, no modo de demonstração, que cada ferramenta, o corte, o giro, "Concluir", a legenda e o envio da foto editada foram conferidos, nos temas escuro e claro. Enquanto o roteiro roda, o mouse e o teclado de verdade são ignorados. **Nada disso foi enviado a um WhatsApp real.**

**Quando o envio falha.** O botão direito sobre uma mensagem "Não enviada" (texto ou anexo) oferece **Tentar de novo** e **Descartar**. Tentar de novo põe a mensagem no fim da conversa, como se tivesse sido escrita agora, e ela sai na hora ou quando a conexão voltar. Um anexo pode ser tentado de novo enquanto o arquivo preparado existir (7 dias depois da falha). Descartar apaga a mensagem, o arquivo preparado e a entrada dela na busca.

**Progresso e cancelamento.** Enquanto um anexo sobe, a bolha mostra "Enviando… N%" (o número para em 99 até o servidor aceitar a mensagem). O botão direito sobre qualquer mensagem que ainda não saiu, texto ou anexo, oferece **Cancelar o envio**: o upload para, e a mensagem vira "Não enviada", com "Tentar de novo" e "Descartar" como qualquer outra. Se o servidor já tinha aceitado a mensagem quando o cancelamento chegou, ela fica como enviada: o que vale é o que aconteceu. O som que acompanha uma figurinha sobe sem porcentagem (é pequeno).

## 9. Figurinhas

**O que existe.** Qualquer foto vira figurinha: ela é encaixada inteira num quadrado de **512 × 512** (o que sobra fica transparente; corte quadrado no editor para ela preencher tudo) e gravada em WebP de até **100 KiB**, baixando a qualidade aos poucos até caber. Um `.webp` já pronto, inclusive **animado** (512 × 512, até 500 KiB), é aproveitado byte a byte. Nada aqui monta animações: GIF e vídeo ainda não viram figurinha.

**Na janela.** O botão de figurinha, ao lado do clipe, abre a biblioteca: um clique envia, o botão direito tem "Remover da biblioteca" e "Criar" abre o seletor de imagens. No painel de envio, toda foto tem o botão **Figurinha** no canto; ligado, a legenda dá lugar à linha do som ("Escolher um som…"). Vale também para a foto que passou pelo editor: corte, desenhe, escreva e mande como figurinha. Toda figurinha criada entra na biblioteca.

**A biblioteca** é uma só para todas as contas: o arquivo `stickers.db` na pasta do ZapSpace, criptografado (SQLCipher) com uma chave própria derivada da chave mestra. Guarda até 2000 figurinhas, sem repetir a mesma, e nunca sai do computador.

**Figurinha com som.** O som (até 30 s, convertido para AAC) vai dentro da própria figurinha, no campo `audioMessage` da `StickerMessage`, e é enviado como um segundo arquivo cifrado. Na biblioteca ela aparece com uma marquinha de onda. **Isto nunca foi testado contra o WhatsApp de verdade**: pode ser que o celular mostre só a figurinha, sem som. Se o som não puder ser lido na hora do envio, a figurinha vai muda.

**Na linha de comando:**

```bash
zapspace send-file --to DDI+NUMERO --file foto.png --sticker
zapspace send-file --to DDI+NUMERO --file foto.png --sticker --sound risada.m4a
```

`--sticker` não aceita legenda nem `--document`; `--sound` só vale com `--sticker`.

**Limites conhecidos.** Não há remoção de fundo. Uma foto editada ou muito grande perde a transparência ao virar figurinha. A figurinha com som enviada não ganha marca na conversa (só na biblioteca), e o som de uma figurinha recebida ainda não toca. Escolher o som pelo seletor de arquivos não pôde ser conferido por captura de tela (o seletor é do macOS); o resto da janela foi. O WebP trouxe a primeira biblioteca em C embutida no projeto (`libwebp`, compilada do código-fonte pelo crate `webp`); o nosso código segue sem `unsafe`.

## 10. Nota de voz

**Na janela.** Com a caixa de texto vazia, o botão de enviar vira um **microfone**. Um clique começa a gravar: a caixa dá lugar ao tempo e à voz desenhada ao vivo, com a lixeira à esquerda (ou Esc) para descartar e o botão de enviar à direita. Não é preciso segurar o botão. Trocar de conversa descarta a gravação: ela nunca segue você para outro chat. O limite é de 15 minutos (ao chegar nele, a nota é enviada) e menos de 0,3 s é tratado como esbarrão.

**O que é enviado.** Opus dentro de um arquivo Ogg (`audio/ogg; codecs=opus`), mono, a 32 kbps (cerca de 4 KiB por segundo), marcado como nota de voz e com a **forma de onda** de 64 níveis que o WhatsApp desenha. O macOS codifica o Opus (`afconvert`), mas só no formato dele (CAF); o ZapSpace tira os pacotes de lá e monta o Ogg em Rust, sem codec próprio. O arquivo gerado foi conferido com o `ffprobe` e decodifica sem erros.

**Memória e privacidade.** A gravação fica só na memória, já em mono e a cerca de 16 mil amostras por segundo (15 minutos pesam menos de 30 MB). Ela só toca o disco na hora de enviar, dentro da pasta de saída da conta, e o rascunho some assim que a conversão termina. Descartar não deixa nada.

**Permissão do microfone.** Na primeira gravação o macOS pergunta se o ZapSpace pode usar o microfone; a frase da pergunta vai embutida no executável (`crates/zapspace-ui/build.rs`). Rodando pelo Terminal, a permissão pode aparecer em nome do Terminal. Se você negar, o macOS entrega silêncio: o ZapSpace percebe a gravação muda, não envia e avisa para liberar em Ajustes do Sistema › Privacidade e Segurança › Microfone.

**Na linha de comando,** um áudio qualquer vai como nota de voz com `--voice`:

```bash
zapspace send-file --to DDI+NUMERO --file recado.m4a --voice
```

Para ouvir o que seria enviado, sem enviar nada: `cargo run -p zapspace-media --example voice -- recado.wav PASTA`.

**O que não foi validado.** A gravação pelo microfone de verdade: na janela só foi conferido o caminho inteiro com um microfone de mentira (o que o modo `--play` usa, para não pedir o microfone de ninguém), além dos testes do misturador. E, como todo o resto, se o WhatsApp de verdade aceita e toca a nota. O `cpal` é a biblioteca que fala com o Core Audio; só a janela a usa.

**Ouvir antes de enviar.** Durante a gravação, o botão quadrado dentro da caixa **para** e guarda o que foi dito: a caixa passa a mostrar a nota inteira, com um botão de tocar, a lixeira e o enviar. Para ser tocada, a gravação vira um arquivo WAV na pasta de saída da conta (só do usuário), que é apagado ao enviar, ao descartar ou ao trocar de conversa.

**Limites conhecidos.** Não dá para pausar e continuar a mesma gravação. O microfone é sempre o padrão do sistema.

## 11. Abrir o que está na conversa

A conversa guarda só a miniatura. O arquivo de verdade é buscado **quando você clica**, nunca antes. A única exceção são as **figurinhas**: elas chegam sem miniatura, então o arquivo da figurinha que está na tela (alguns KiB) é trazido sozinho para a conversa poder desenhá-la, e a miniatura feita dele fica guardada no arquivo da conta.

| Anexo | Um clique | Botão direito |
| --- | --- | --- |
| Foto, figurinha | abre nítida, dentro da janela (Esc, "Fechar" ou um clique ao lado fecham) | Abrir, Salvar em Downloads, Salvar como… |
| Figurinha com som | toca o som (o selo no canto mostra a duração) | Tocar, Ver a figurinha, Salvar em Downloads, Salvar como… |
| Áudio, nota de voz | toca; outro clique para. As barras se colorem conforme toca | Tocar, Salvar em Downloads, Salvar como… |
| Vídeo | toca dentro da janela (no Linux, no player do sistema) | Abrir, Salvar em Downloads, Salvar como… |
| Documento | abre na **Visualização Rápida** do macOS | Abrir, Salvar em Downloads, Salvar como… |

**Como chega.** O motor pede o arquivo ao WhatsApp com as chaves que vieram na mensagem (`AccountHandle::fetch_media`), confere e grava numa pasta da conta chamada `viewing`. Um arquivo já trazido é respondido na hora, sem rede. O que você acabou de enviar vai direto para essa pasta, então abre sem baixar. O WhatsApp só guarda os anexos por um tempo. Quando o servidor não tem mais o arquivo de algo que **você pediu para abrir**, o ZapSpace pede ao celular que o envie de novo (o mesmo que o WhatsApp Web faz) e baixa do novo endereço; isso exige o celular ligado e com a mensagem, e pode levar até um minuto e meio. Se o celular não responder, a janela avisa. O que é trazido sem pedido (figurinhas na tela) nunca aciona o celular.

**Privacidade: a exceção ao "nada em claro no disco".** Para o macOS mostrar ou tocar um arquivo, ele precisa existir decifrado. O desenho limita isso: a pasta `viewing` é só do usuário (0700), os nomes dos arquivos são códigos (não o nome do documento nem o contato), ela é **esvaziada toda vez que a conta inicia e quando encerra**, e tem um teto de 512 MiB (os mais antigos saem primeiro). Se o aplicativo for morto à força, o que estava aberto fica lá até a próxima abertura. "Salvar em Downloads" (de um arquivo ou dos selecionados) e "Salvar como…" são as únicas formas de um anexo sair dessa pasta, e só por pedido seu. "Salvar em Downloads" nunca sobrescreve um arquivo existente (vira "nome (2)").

**Salvar vários de uma vez.** No modo de seleção, **Salvar** copia para a pasta Downloads os arquivos de todas as mensagens escolhidas; as que só têm texto são puladas. Os arquivos vêm até quatro por vez (`haul.rs`) e são copiados na ordem da conversa, então "Foto do ZapSpace (2)" é a segunda foto. Uma linha no alto conta o andamento e, no fim, diz quantos foram salvos; um que não pôde ser baixado não impede os outros. **Salvar como…**, ao lado, na janela do grupo de fotos e no menu do grupo, pergunta antes em qual pasta (`picker::choose_folder`: `choose folder` no macOS, `FolderBrowserDialog` no Windows, `zenity --directory` ou `kdialog --getexistingdirectory` no Linux) e grava lá do mesmo jeito, sem substituir nada. Com um arquivo só, é a janela de salvar comum. A pasta escolhida passa a ser a de partida da próxima vez, e cancelar mantém a seleção. As janelas do Windows e do Linux só foram conferidas pelos testes do comando montado.

**Fotos agrupadas.** Quem decide o grupo é a janela (`Thread::gather_albums`), pelo que as mensagens têm em comum: remetente, dia, tópico, encaminhamento e até dez minutos entre uma e a seguinte, com quatro ou mais. No arquivo cada foto continua sendo a sua mensagem, então vale também para o que já tinha chegado, em qualquer serviço. A primeira linha do grupo ocupa o lugar de todas (`Album::First`) e as outras não têm altura (`Album::Inside`). A janela com todas é `view/album.rs`: só desenha e só busca a prévia das que estão à vista. O WhatsApp manda, antes das fotos, uma mensagem que só diz quantas são (`albumMessage`); ela aparecia como "Mensagem que este aplicativo ainda não exibe", agora não é guardada, e as antigas são retiradas do arquivo quando a conta abre.

**Salvar como….** Abre a janela de salvar do próprio sistema, já com o nome e a extensão do arquivo e na pasta Downloads (depois, na última pasta usada enquanto o aplicativo estiver aberto). No macOS é o painel de salvar, aberto pelo `osascript`; no Windows, o diálogo do Explorer (`SaveFileDialog`), por PowerShell; no Linux, o `zenity` ou, no KDE, o `kdialog`: os mesmos caminhos da janela de escolher anexos, sem biblioteca nova. A janela é outro processo e uma thread própria espera por ela, então o ZapSpace continua funcionando enquanto ela está aberta; só uma abre por vez. Cancelar não faz nada e não mostra aviso. Se o nome escolhido já existe, quem pergunta se é para substituir é a janela do sistema, e só então o arquivo é trocado (a cópia é escrita ao lado e renomeada, então uma falha no meio não estraga o que estava lá). Se você apagar a extensão do nome, ela é posta de volta; como esse nome final a janela não conferiu, ele nunca substitui nada (vira "nome (2)"). O arquivo que ainda não foi baixado é baixado antes de a janela abrir. Se a gravação falhar (pasta sem permissão, disco cheio), a faixa de avisos diz em qual pasta não foi possível gravar. Com a foto ou o vídeo aberto no visualizador, as duas opções estão no alto e no botão direito sobre a imagem. Conferido no macOS; **no Windows e no Linux só os testes automáticos conferem o comando montado: as janelas em si ainda não foram vistas numa máquina de verdade**.

**Documentos não são executados.** São mostrados pelo `qlmanage -p` (Visualização Rápida), que só exibe; no Windows e no Linux, selecionados no gerenciador de arquivos. No macOS e no Windows o ZapSpace nunca "abre" um arquivo recebido com o aplicativo padrão; no Linux, só vídeo, MP3 e M4A.

**Som.** O áudio de uma mensagem é tocado pela própria janela, pelo `cpal`, para que dê para avançar e voltar: um clique nas barras do áudio leva o som àquele ponto (ou começa dali, se estava parado), e o clique no disco toca e para. Para isso o som vira um WAV ao lado do original: a nota de voz (Opus em Ogg) é decodificada pela libopus, e os outros formatos (MP3, `.m4a`) passam pelo `afconvert` do sistema, em um canal só. O que o `afconvert` não converte ainda toca pelo `afplay`, do começo e sem avançar. No Windows quem converte MP3, `.m4a` e outros é o `zapspace-player --sound`, com os decodificadores do sistema; o que ele não converte não toca, e a janela avisa em vez de abrir outro programa. Trocar de conversa não para o som: uma faixa no alto da janela diz de quem é o áudio, mostra o quanto já tocou e tem os botões para voltar à conversa e para parar. Começar ou atender uma ligação para o áudio. Os sons de aviso e a prévia da gravação continuam no `afplay`.

**Velocidade.** O áudio e o vídeo tocam em 1×, 1,2×, 1,5×, 2× ou 2,5×, e a voz não fica mais aguda por isso. No áudio, o botão aparece no cartão enquanto ele toca (e na faixa do alto, quando a conversa é outra): cada clique passa para a velocidade seguinte e, depois da maior, volta a 1×. A aceleração é feita pelo programa, em pedaços curtos emendados onde o som mais se parece (WSOLA), igual nos três sistemas. No vídeo, o botão fica ao lado do tempo, no visualizador; quem acelera é o AVFoundation, pelo auxiliar `zapspace-film` (ordem `v`), no Mac, e o próprio `zapspace-player` (o mesmo WSOLA), no Windows. A velocidade escolhida vale para os próximos áudios ou vídeos enquanto a janela estiver aberta; ao abrir o programa de novo, volta a 1×. O vídeo de um status toca sempre em 1×.

**Tom de chamada.** Ao ligar para alguém, ouve-se o tom de chamada (425 Hz, um segundo a cada cinco, como na telefonia do Brasil) até a pessoa atender ou a ligação acabar. Ele é feito pelo programa e tocado em laço pelo `cpal`, igual no Mac, no Windows e no Linux.

**Figurinhas animadas.** Uma figurinha que se mexe (WebP animado) toca sozinha na conversa, em loop. O arquivo é lido de `viewing` e decodificado **um quadro por vez** sobre uma única tela de 512 × 512 (`sticker::Player`), então uma animação longa não custa mais memória do que uma curta: cerca de 1 MiB por figurinha em movimento, mais a textura. No máximo 4 se mexem ao mesmo tempo (as outras ficam paradas), só as que estão na tela, e só com a janela em foco; quando a figurinha sai da tela, tudo é solto. Como `viewing` é esvaziada a cada sessão, o arquivo de uma figurinha animada é baixado de novo quando ela aparece (sem nunca pedir reenvio ao celular). Na biblioteca e no visualizador ela continua parada, no primeiro quadro. Figurinhas Lottie (`.was`) não são tocadas.

**Links e seleção de texto.** Endereços que começam com `http://`, `https://` ou `www.` aparecem sublinhados; um clique abre no navegador padrão, e passar o mouse mostra o endereço inteiro. Nenhum outro esquema é aberto (`file:`, `javascript:` e semelhantes são texto comum). Arrastar sobre o texto de uma mensagem seleciona um trecho, e ⌘C copia.

**Memória.** A foto aberta é uma textura só, de no máximo 2560 px de lado, solta ao fechar. Tocar e a Visualização Rápida rodam em processos do sistema, fora da memória do ZapSpace.

**O que não foi validado.** O download de um WhatsApp de verdade (testado contra o servidor de mentira, que entrega, recusa e "esquece" arquivos), o pedido de reenvio ao celular (escrito sobre a API da biblioteca, sem servidor de mentira que o imite), e a animação das figurinhas com arquivos de verdade (testada com animações montadas aqui: se algum aparelho mandar um WebP animado fora do padrão, a figurinha fica parada). No roteiro de testes o som sai mudo e a Visualização Rápida não é aberta.

### Status, reações e fotos sem miniatura (2026-12-03)

- **Status como stories.** Acima da lista de conversas aparece uma faixa com quem publicou nas últimas 24 horas, com o anel na cor da conta que recebeu. Um clique abre o status em tela cheia: texto num cartão colorido, foto primeiro pela miniatura e depois nítida, vídeo, áudio e documento com um botão que abre como os anexos da conversa. Clique à direita ou seta avança, à esquerda volta, Esc fecha. Foto e texto passam sozinhos depois de 10 segundos; vídeo e áudio tocam sozinhos e passam quando terminam. Não há resposta nem reação a status, e ninguém é avisado de que você viu.
- **Reações.** O botão direito numa mensagem oferece seis emojis, "Mais emojis…" (a lista completa, em grupos, com busca por nome em português) e "Tirar a reação"; as reações aparecem numa pílula sob o balão, com a contagem.
- **Foto sem miniatura.** Algumas fotos chegam sem a miniatura embutida e apareciam só como um ícone. Agora a janela baixa a foto quando ela é desenhada e faz a miniatura na hora, como já fazia com as figurinhas.

### Vídeo toca dentro da janela (2026-12-03)

O visualizador passa de uma foto ou vídeo para o vizinho na conversa com as setas ou os botões laterais (`Model::step_viewer` → `Archive::picture_beside`, que anda pela ordem da conversa só entre fotos e vídeos e diz a posição e o total). O arquivo seguinte é pedido como num clique; enquanto não chega, o atual continua na tela, e um que chegue depois de o usuário já ter seguido adiante não é mostrado (`Opened::stepped`). Dentro de um vídeo, as setas sozinhas trocam de mídia e Shift+setas andam 5 segundos.

No macOS 27.2 a Visualização Rápida (`qlmanage -p`) encerra sozinha ao abrir um vídeo, e abrir o QuickTime Player tirava a pessoa do aplicativo. Agora os vídeos (`mp4`, `m4v`, `mov`, `3gp`) tocam dentro da janela: no visualizador, quando abertos de uma conversa (um clique pausa ou continua; depois do fim, um clique toca de novo; "Salvar em Downloads" e "Salvar como…" continuam lá), e dentro do próprio cartão, no status. Quem decodifica é o macOS, por um ajudante próprio (`zapspace-film`, AVFoundation) que entrega os quadros à janela; os detalhes estão em [ARQUITETURA.md](ARQUITETURA.md), em "Filmes". Documentos continuam na Visualização Rápida, que só mostra e nunca executa o que o arquivo traz. O visualizador tem uma barra com pausa, linha do tempo (clique ou arrasto leva a qualquer ponto; ← e → andam 5 segundos) e o tempo atual e total. Ainda não há controle de volume, e o vídeo dentro do status não tem linha do tempo.

**No Windows** (2026-12-24) o vídeo recebido abria no player do sistema. Agora toca no mesmo visualizador e no status, com os mesmos controles: muda só o ajudante, que é o `zapspace-player` (Rust e Media Foundation; detalhes em [ARQUITETURA.md](ARQUITETURA.md), em "O auxiliar `zapspace-player`"). Os formatos são os que o Windows decodifica: H.264 com AAC, que é o que o WhatsApp e o Telegram mandam, vem com ele. **HEVC (H.265)** só toca se o computador tiver as Extensões de Vídeo HEVC da Microsoft, que muitos não trazem e que a Microsoft Store pode cobrar; o ZapSpace não depende delas. Sem o decodificador, a janela diz por que o vídeo não toca e deixa salvá-lo, sem abrir outro programa. Nas edições N do Windows, que vêm sem os recursos de mídia, a janela diz qual recurso opcional instalar.

### Publicar foto e vídeo no status (2026-12-03)

O círculo "Meu status" abre o painel de anexos apontado para o status da conta. Fotos passam pelo mesmo preparo das fotos de conversa (e pelo editor); vídeos são convertidos como os de conversa e, acima de 59 segundos, cortados em partes de até 59 s (`prepare_video_parts`), publicadas em ordem com a legenda na primeira. Cada parte respeita o limite de 16 MB de um vídeo. Documentos, áudios e figurinhas são recusados no painel ("O status aceita só fotos e vídeos."). Quem recebe e as ressalvas de privacidade estão em [ARQUITETURA.md](ARQUITETURA.md), em "Publicar status".

### Status de texto, link com prévia e remover status (2026-12-03)

"Meu status" agora abre um menu: **Foto ou vídeo** (o painel de anexos) ou **Texto**. O texto (até 700 caracteres) é escrito num cartão da cor da conta e publicado com ⌘ Enter ou pelo botão. Um endereço da web no texto ganha prévia: `zapspace_media::fetch_link_preview` busca a página com o `curl` do sistema (só `http`/`https`, 12 s, tamanho limitado, nunca endereços do computador ou da rede local), lê título, descrição e imagem, e a miniatura passa pelo mesmo decodificador com limites das fotos. O × da prévia publica sem ela. No visualizador, o seu status tem uma **lixeira**: com a confirmação, o status publicado é removido para quem recebeu, e o que ainda está saindo ou falhou é descartado. Nada disso foi exercitado numa conta real; os detalhes e as ressalvas estão em [ARQUITETURA.md](ARQUITETURA.md), em "Status de texto, prévia de link e remoção".

### Miniatura nítida e figurinhas dos contatos (2026-12-03)

- **Miniatura nítida.** A miniatura que vem dentro da mensagem de uma foto tem poucas dezenas de pixels e fica borrada ao encher o balão. Quando uma foto recebida aparece na tela com uma miniatura menor que 160 px, a janela baixa o arquivo uma vez e guarda no lugar uma prévia de até 320 px (`sharp_preview`, `Archive::replace_thumbnail`). Isso significa baixar toda foto que passa pela tela, como o WhatsApp faz por padrão; os arquivos ficam na pasta esvaziada a cada sessão. Vídeos continuam com a miniatura que chegou.
- **Guardar figurinha recebida.** O botão direito numa figurinha oferece "Guardar nas minhas figurinhas": o arquivo vai para a biblioteca como chegou (a animada continua animada) e passa a aparecer no painel de figurinhas. A mesma figurinha não entra duas vezes; o som de uma figurinha com som não é guardado.

### Prévia de link nas conversas (2026-12-15)

Um endereço da web na caixa de texto de uma conversa ganha a prévia da página em cima da caixa, com um × para dispensar; a mensagem enviada e a recebida mostram o cartão da página no balão, e um clique nele abre o endereço no navegador. É o mesmo código da prévia do status de texto: a faixa (`view/linkcard.rs`) serve aos dois lugares.

**De onde vem a prévia.**

| Serviço | Ao escrever | No balão |
| --- | --- | --- |
| WhatsApp | `zapspace_media::fetch_link_preview` lê a página do site, daqui | o que foi mostrado ao escrever (enviadas) ou o que veio na mensagem (recebidas) |
| Telegram | o servidor do Telegram é quem lê a página; pede-se a ele a que iria com a mensagem (`messages.getWebPagePreview`) | a página que o servidor pôs na mensagem; a imagem é pedida ao Telegram quando o cartão entra na tela |

No WhatsApp a mensagem sai como texto estendido com `matched_text`, `title`, `description` e `jpeg_thumbnail`, que é o que o aplicativo oficial desenha. No Telegram não se manda prévia nenhuma: o × vira `no_webpage` no envio.

**Privacidade.** A regra é não fazer pela pessoa um pedido que ela não fez.

- Só endereços `http` e `https`, só o **primeiro** do texto, e só os que a pessoa escreveu ou colou. **A prévia de um link recebido nunca é buscada no site**: o cartão de uma mensagem que chegou mostra o que veio nela.
- O pedido só parte 0,9 s depois de a digitação parar, um por vez; trocar o endereço cancela o que estava a caminho.
- Nada do computador ou da rede local é pedido: `localhost`, nomes sem ponto, `.local`, `.lan`, `.internal`, `.home.arpa` e parecidos, `127.x`, `10.x`, `172.16–31.x`, `192.168.x`, `169.254.x` (link-local), CGNAT `100.64–127.x`, `::1`, `fc00::/7`, `fe80::/10` e os endereços IPv4 escritos como IPv6. O nome é resolvido aqui e o `curl` é preso a essa resposta (`--resolve`), para o nome não apontar para um lugar na conferência e outro no pedido.
- Redirecionamentos são seguidos um a um (no máximo cinco), cada destino passando pela mesma conferência; o `curl` não os segue sozinho.
- Sem cookies, sem ler a configuração de `curl` da pessoa (`--disable`), com o agente de um navegador comum.
- Limites: 12 s por pedido, 768 KB de página (só as marcas `<meta>` e o `<title>` são lidos, como texto), 6 MB de imagem, decodificada com teto de memória.
- No WhatsApp o site vê o endereço IP de quem escreve o link, mesmo que a mensagem não seja enviada. É o que o aplicativo oficial faz. No Telegram o site vê o servidor do Telegram, e o Telegram fica sabendo o endereço antes do envio.

**Peso.** A imagem do cartão é reduzida antes de ser guardada e enviada: JPEG de até 320 px no lado maior e 16 KB (`photo::card_picture`). O cartão fica com a mensagem no arquivo da conta, dentro do texto de extras que ela já tinha (sem mudança de esquema), e o que passa de 48 KB de imagem é descartado. Na tela, a imagem usa o mesmo cache de miniaturas das fotos (32 texturas, as menos usadas saem). Nenhuma dependência nova: a busca usa o `curl` do sistema, como a do status.

Medido num Mac com Apple Silicon (2026-12-15), com a busca compilada em modo otimizado e quatro sites públicos: de 0,2 a 3,1 s de espera pela rede, fora da thread da janela, e de 30 a 100 ms de processador somando o `curl`; ler os 768 KB de página leva 0,05 ms e reduzir uma capa de 1200×630 leva 12 ms; o pico de memória da busca fica de 3 a 11 MiB acima do repouso (a imagem do site aberta para ser reduzida) e é devolvido ao terminar. O cartão guardado com a mensagem pesou de 8 a 17 KB. Um endereço da rede local é recusado em menos de 1 ms, sem nenhum pedido. Na janela (demonstração, compilação de desenvolvimento), a conversa com quatro cartões na tela ficou em 101 a 105 MiB e 1,3 a 1,8% de um núcleo em repouso, contra 100 a 102 MiB e 1,2 a 1,4% em conversas sem cartão: a diferença está dentro da variação entre uma abertura e outra. Cada imagem de cartão na tela ocupa no máximo 320×320 pixels (0,4 MiB).

**Falha silenciosa.** Site fora do ar, lento, sem título, com erro 4xx/5xx ou sem imagem: não há prévia (ou há sem imagem) e nenhum aviso; a mensagem sai só com o texto. Enviar antes de a prévia chegar também manda só o texto no WhatsApp; no Telegram o servidor faz a prévia de qualquer jeito e o balão mostra a que ele devolver na resposta do envio.

**Limites conhecidos.** O envio real não foi exercitado com contas de verdade, nem no WhatsApp nem no Telegram: só com os adaptadores de teste e na demonstração. No WhatsApp vai só a miniatura pequena, sem a imagem em alta que o aplicativo oficial também sobe. Uma página que o Telegram ainda está montando na hora do envio chega depois por um aviso que o ZapSpace não trata: o balão fica sem cartão. Editar uma mensagem não refaz a prévia; se o endereço sai do texto, o cartão sai junto. A busca precisa do `curl` (parte do macOS, do Windows 10 em diante e de praticamente toda distribuição Linux); sem ele não há prévia no WhatsApp, e nada mais muda.

## 12. Transcrição de áudio

**Na janela.** O cartão de uma nota de voz ou de um áudio tem um botão com linhas de texto, ao lado da duração; o botão direito na mensagem oferece o mesmo, como **Transcrever áudio**. O que foi dito aparece embaixo do cartão, sob a palavra "Transcrição", e fica guardado: da próxima vez já está lá. O botão direito passa a oferecer **Copiar transcrição** e **Transcrever de novo**. Serve para ler um áudio quando não dá para ouvir (numa reunião, por exemplo), e a pessoa que mandou **não é avisada**: transcrever não toca o áudio nem marca a mensagem como ouvida.

**Sozinha, ao chegar.** Cada conta tem a opção **Transcrever áudios ao chegar**, desligada de início. Ela aparece ao adicionar a conta e em **Editar nome, cor e som…** (botão direito no bloco da conta, ou **Contas** > editar), fica guardada com o nome e a cor, e vale para aquela conta só. Ligada, toda nota de voz ou áudio sem legenda que chega de outra pessoa é baixado e transcrito sem clique, inclusive em conversa silenciada, arquivada ou que não está na tela; o que o celular entrega como histórico ao vincular a conta fica de fora, assim como os áudios que já estavam na conversa antes de ligar (esses continuam a um clique). São dois por vez, na ordem em que chegaram, para que uma manhã de áudios entregues de uma vez não vire dezenas de downloads juntos. O que dá errado nesse caminho não vira aviso (ninguém pediu aquele áudio): o cartão fica com o botão, e um clique tenta de novo e diz o motivo. Num sistema sem o reconhecedor, a primeira recusa desliga as tentativas automáticas até o ZapSpace ser aberto de novo.

**Idiomas.** Português do Brasil e inglês. O áudio não diz em que idioma está, e o português é o esperado: o inglês só fica quando o reconhecedor o ouve com clareza (certeza de 0,8 ou mais, de 0 a 1) e com mais certeza que o português (o do macOS transcreve nos dois e compara; o Whisper ouve o começo do áudio e decide antes de transcrever). Sem essa preferência, um "é" curto ou uma fala com ruído ao fundo saía em inglês ("Yeah.", "That's awesome."), porque o reconhecedor de um idioma faz palavras desse idioma com qualquer som. Num Mac com Apple Silicon, um áudio de 12 segundos leva menos de um segundo com o reconhecedor do sistema, e um de 15 segundos leva cerca de 2 segundos com o Whisper.

**Como é feito.** O reconhecimento roda **no computador**, nos três sistemas: nem o áudio nem o texto saem da máquina. Quem faz é um auxiliar pequeno ao lado do executável, que recebe o arquivo, escreve o texto e termina assim que acaba; o ZapSpace não carrega modelo nenhum na memória dele. São dois auxiliares, que respondem do mesmo jeito (o idioma na primeira linha, depois o texto; nada, se ninguém fala; uma palavra e um código de saída quando não dá), e a janela (`scribe.rs`) tenta o primeiro que existir:

| Sistema | Auxiliar | Reconhecedor |
| --- | --- | --- |
| macOS 26 ou mais novo | `zapspace-transcribe` (`crates/zapspace-ui/helper/transcribe.swift`) | O do sistema (`SpeechTranscriber`, do framework Speech), que não pede permissão |
| Windows, Linux e macOS anterior ao 26 | `zapspace-whisper` (`crates/zapspace-whisper`, em Rust) | whisper.cpp, compilado junto, no processador |

No Mac os dois vão no pacote: quando o do sistema responde que não há reconhecedor (macOS anterior ao 26), o áudio passa para o `zapspace-whisper`. O caminho até eles é o de tocar: a conta traz o arquivo para a pasta de visualização (só do usuário), a nota de voz (Opus em Ogg, que nenhum dos dois lê) vira WAV, e o auxiliar lê esse WAV. MP3, M4A e os outros áudios o `zapspace-whisper` lê sozinho (crate `symphonia`), e leva tudo para um canal a 16 kHz. As transcrições têm uma fila própria, para que uma foto a abrir nunca espere por elas.

**Os modelos.** No macOS 26 ou mais novo são do sistema, não do ZapSpace: na primeira vez que um idioma é usado, o macOS pode precisar baixar o modelo dele (dezenas de megabytes, dos servidores da Apple); essa primeira transcrição demora mais, e sem internet ela falha com um aviso. Com o `zapspace-whisper` o modelo é um arquivo só, para os dois idiomas: o "large-v3-turbo" do Whisper em 5 bits (`ggml-large-v3-turbo-q5_0.bin`, 547 MB), grande demais para ir no instalador. A janela **pergunta antes de baixar** ("Baixar o modelo de fala?"), na primeira vez que alguém pede uma transcrição ou liga a opção de uma conta, dizendo o tamanho e de onde vem; mostra o andamento, deixa continuar em segundo plano ou cancelar, e os áudios pedidos são transcritos quando ele chega. O arquivo vem por HTTPS de `huggingface.co` (onde os autores do whisper.cpp publicam os modelos), numa revisão fixa, e só é guardado se tiver o tamanho e o SHA-256 que estão em `speech.rs`; o pedido não leva nada do usuário. Ele fica na pasta `fala` dos dados do ZapSpace, uma vez para todas as contas, e depois disso tudo funciona sem rede. Até a versão 1.1.1 o modelo era o "small" (181 MB): quem o tinha é perguntado de novo, e o arquivo antigo é apagado dessa pasta quando o novo chega. Enquanto o modelo não chega, os áudios que chegam numa conta com a transcrição automática esperam por ele.

**Texto inventado.** Diante de música, ruído ou silêncio, o Whisper nem sempre fica quieto: descreve o som entre colchetes, escreve créditos de legenda ou um "Thank you." sobre um quarto de minuto em que ninguém falou. O `zapspace-whisper` descarta isso (`words.rs`): o que o reconhecedor marca como sem fala, o que está entre colchetes, parênteses ou notas musicais, os créditos de legenda e os trechos longos com quase nenhuma palavra quando o idioma não foi ouvido com clareza. Um som abaixo de -54 dB nem chega ao reconhecedor. O "large-v3-turbo" nunca marca um trecho como sem fala, e sobre chiado, zumbido ou um tom escreve um "Obrigado." com a mesma confiança de uma fala de verdade; por isso um som de um segundo e meio ou mais cujo volume não varia nem 4 dB do começo ao fim (`sound.rs`), e em que nenhum idioma foi ouvido com clareza, também não é transcrito: fala tem sílabas e pausas, e variou pelo menos 8 dB em todas as gravações medidas, mesmo com ruído por cima. O que sobra vazio responde "Nenhuma fala foi reconhecida".

**Onde fica guardado.** Na tabela `transcript` do arquivo criptografado da conta (SQLCipher), uma linha por áudio transcrito, com o idioma reconhecido. É uma tabela à parte, e não uma coluna de `media`, para que as páginas de histórico não passem pela miniatura para chegar nela. O texto entra na **busca**: procurar uma palavra encontra também os áudios em que ela foi dita. Se quem mandou apaga a mensagem para todos, a transcrição some junto, da conversa e da busca. Como o resto, o texto nunca aparece em log.

**Memória e tempo: o que foi medido.** Num Mac com Apple Silicon, com um áudio de 15 segundos. O modelo e a busca foram escolhidos por estes números, e por gravações de pessoas lendo em português (LibriVox, domínio público), limpas e com ruído de rua por cima:

| Modelo e busca | Download | Pico de memória | Tempo | Em voz real com ruído |
| --- | --- | --- | --- | --- |
| "small", feixe de 5 | 181 MB | 584 MB | 2,6 s | Legível |
| "small", um palpite por vez (o usado até a versão 1.1.1) | 181 MB | 465 MB | 2,0 s | Legível, o mesmo texto |
| "base", um palpite por vez | 57 MB | 222 MB | 0,75 s | Troca palavras a ponto de perder o sentido |
| **"large-v3-turbo", um palpite por vez (o que é usado)** | 547 MB | 931 MB | 7,9 s | Erra a metade do "small" em conversa de verdade (veja "Quanto erra") |

O "base" gasta menos da metade do "small" e é quase três vezes mais rápido, e com voz limpa acerta tanto quanto; com ruído, que é como chega uma nota de voz gravada na rua, ele deixa de servir para ler no lugar de ouvir. O "small" lia bem gravações de pessoas lendo, mas em conversa espontânea, que é o que chega numa nota de voz, trocava quase uma palavra em cada três; o "large-v3-turbo" custa o triplo do download, o dobro da memória e quatro vezes o tempo, e erra a metade. Dos 931 MB, 547 são o modelo e o resto são as áreas de trabalho que o whisper.cpp reserva de uma vez.

**Licenças.** Tudo é de código aberto e gratuito, sem conta, chave nem cota: o whisper.cpp (MIT), o modelo Whisper (MIT, publicado pela OpenAI e convertido pelos autores do whisper.cpp), a `whisper-rs` (Unlicense) e a `symphonia`, que lê os arquivos de áudio (MPL-2.0: é a única dependência do projeto fora das licenças permissivas; usada sem alteração, só pede que se diga onde está o código dela, o crates.io). O reconhecedor do macOS 26 é do sistema, como os outros frameworks da Apple que o ZapSpace usa no Mac: gratuito, mas de código fechado.

**Requisitos e limites.** Funciona no macOS, no Windows e no Linux. Com o `zapspace-whisper`, precisa do modelo baixado (547 MB em disco), de um processador com AVX2, FMA e F16C no PC (de 2013 em diante; num mais antigo o ZapSpace avisa que não dá) e de memória enquanto transcreve: o auxiliar chega a cerca de 930 MB, por uns oito segundos a cada áudio num Mac com Apple Silicon (o tempo quase não depende da duração até meio minuto, e num PC antigo é maior), e os devolve ao terminar; a janela em si não ganha nada, porque não carrega o modelo. Só um áudio é transcrito por vez, então esse é o teto, mesmo com uma manhã de áudios na fila. Ele usa metade dos núcleos, até oito, para a janela não travar. Sem a opção da conta ligada, nada é transcrito sozinho: é um clique por áudio. Um áudio sem fala (música, ruído) responde "Nenhuma fala foi reconhecida". Um áudio que veio com legenda não ganha o botão. Num áudio que mistura os dois idiomas, vale o que predomina. Nomes próprios e gírias podem sair errados, como em qualquer reconhecimento de fala; o Whisper erra mais que o reconhecedor do macOS em áudios curtos e com ruído.

**O que foi conferido.** O caminho inteiro com o reconhecedor do sistema num Mac com macOS 27, com falas sintetizadas pelo próprio sistema (`say`) em português e em inglês, transformadas em nota de voz como as que chegam (Opus em Ogg): o teste `a_voice_note_is_written_down_in_the_language_it_is_spoken_in` faz isso e confere o idioma escolhido e o texto. Na janela, o botão, o texto na bolha e o menu foram conferidos no modo de demonstração. Da transcrição ao chegar, os testes cobrem cada trecho: o aviso do motor para um áudio novo numa conta com a opção ligada (`a_sound_that_arrives_is_told_of_on_an_account_set_to_write_them_down`), o download e a entrega ao transcritor sem clique (`a_sound_that_arrives_is_brought_and_written_down_by_itself_where_the_account_says_so`) e a fila (`scribe.rs`); a opção nas janelas de adicionar e de editar conta foi conferida no modo de demonstração, nos três temas.

O `zapspace-whisper` foi conferido **no mesmo Mac**, que é onde o projeto é desenvolvido: as mesmas notas de voz, decodificadas como fora do Mac, saem no idioma e com o texto certos (`the_recognizer_that_comes_with_the_program_writes_a_voice_note_down`, com `ZAPSPACE_WHISPER_MODEL` apontando para o modelo); WAV, MP3 e M4A são lidos; tom, zumbido, chiado em vários volumes, melodia e quase silêncio (19 sons) não geram texto; os trechos de conversa de "Quanto erra" saem em português; a passagem de um auxiliar para o outro e o pedido do modelo têm testes (`a_helper_that_cannot_do_it_here_leaves_the_sound_to_the_next`, `where_the_recognizer_reads_a_model_it_is_offered_first_and_the_sounds_wait_for_it`). Na janela, com o auxiliar do sistema desligado (`ZAPSPACE_TRANSCRIBE_HELPER` apontando para nada), o clique abriu a pergunta, o modelo foi baixado de verdade, conferido pelo SHA-256, e o áudio que esperava foi transcrito em seguida (isso com o "small"; do "large-v3-turbo" foram conferidos o endereço, o tamanho e o SHA-256 contra o que o servidor anuncia, e o download pela janela fica para a CI e para o primeiro uso). **No Windows e no Linux** quem confere é a CI: os dois fluxos compilam o auxiliar, rodam os testes dele, instalam o pacote e fazem `scripts/check-whisper.py` com o auxiliar instalado: baixa o modelo do endereço que a janela usa e exige que uma gravação de fala em inglês saia transcrita, no idioma certo, que um tom não gere texto e que a falta do modelo seja dita.

**Quanto erra.** Medido em 240 trechos de conversa espontânea em português do Brasil (do corpus público CORAA, 11 minutos, 2.145 palavras), comprimidos como uma nota de voz (Opus a 16 kbit/s), num Mac com Apple Silicon: o reconhecedor do macOS erra 10% das palavras e o Whisper "large-v3-turbo" 15%; o "small", que era o modelo até a versão 1.1.1, errava 29%. Foi por essa diferença que o modelo mudou. Em 80 desses trechos, com o auxiliar como ele é distribuído (no processador), o "large-v3-turbo" erra 13,5% e o "small" 29,2%; com outras vozes e chiado ao fundo, 45% e 61%. Com esse ruído o do macOS vai a 35% nos 240 trechos; em áudios de 25 segundos ele e o "large-v3-turbo" empatam (11% e 10% limpos, 33% e 31% com ruído). A compressão da nota de voz não custa nada (8,8% contra 8,7% na gravação original). Filtrar o ruído antes de reconhecer piora (35% vira 41% com um filtro de espectro e 53% com o isolamento de voz do sistema), e dar nomes próprios como contexto ao reconhecedor do macOS não muda o que ele escreve. A escolha do idioma dava inglês em 10 dos 240 trechos (21 com ruído) no macOS e passou a não dar em nenhum; com o "large-v3-turbo" sobra 1 em 80, limpo ou com ruído. Falas em inglês sintetizadas pelo sistema continuam saindo em inglês (19 de 20 no macOS, 20 de 20 no Whisper).

**Não foi conferido**: a janela em si num Windows ou num Linux de verdade (a pergunta, o download e a transcrição ali), fala em português nesses dois sistemas (o código é o mesmo), um Mac anterior ao macOS 26, um Mac com Intel, nem áudios de pessoas de verdade numa conta real (sotaques, ruído de rua, áudios longos).

## 13. Próximas etapas

1. Validar tudo com um celular de verdade (seção 6), agora incluindo um GIF e o cancelamento de um vídeo grande.
2. GIF e vídeo virarem figurinha animada.
3. Tocar o vídeo dentro da janela; animar as figurinhas também na biblioteca e no visualizador.
