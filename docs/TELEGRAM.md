# Telegram no ZapSpace

Uma **conta pessoal do Telegram** pode ser uma conta do ZapSpace, ao lado dos números de WhatsApp: as conversas dela entram na mesma lista, com notificação, contador de não lidas, busca e histórico cifrado no computador. Vale para conversas privadas, grupos, supergrupos, canais e bots.

O ZapSpace usa a **API do Telegram**. É um aplicativo independente: não é o Telegram oficial, não é mantido nem endossado pelo Telegram, e não usa o nome nem o logotipo dele.

Este documento diz o que funciona, o que fica de fora, como conectar a conta e o que ainda precisa ser conferido com uma conta de verdade.

## O que é e o que não é

- É a API que o próprio Telegram abre para aplicativos de terceiros (MTProto), falada por uma biblioteca em Rust (`grammers`). Não há navegador embutido nem senha guardada: o que fica no computador é a sessão, cifrada.
- É a **sua conta**, com as suas conversas. Não é a API de bots: um bot aparece aqui como alguém com quem você conversa.
- O Telegram exige que cada aplicativo se identifique com um `api_id` e um `api_hash`. O ZapSpace não traz nenhum embutido: **você cria os seus**, uma vez, em my.telegram.org, e eles ficam cifrados no seu computador.
- O ZapSpace **só envia o que você digita**. Não há envio em massa, automação nem coleta de dados de grupos e canais.

## O que funciona

- **Entrar** lendo um QR code com o celular, ou com o número de telefone, o código que o Telegram manda e, se a conta tiver, a senha da verificação em duas etapas.
- **Conversas privadas, grupos e supergrupos**: texto, foto, vídeo, áudio, nota de voz, documento e contato; responder citando, encaminhar, editar, apagar para todos, reagir; lidas, "digitando…" e não lidas contadas pelo próprio Telegram.
- **Formatação para leitura**: negrito, itálico, código, links de texto, menções e spoiler aparecem como foram escritos.
- **Histórico sob demanda**: ao conectar, cada conversa traz a sua última mensagem; subir a conversa busca o que é mais antigo, direto do Telegram.
- **Supergrupos com tópicos** aparecem numa conversa só, com o nome do tópico em cada mensagem.
- **Canais**: ler as postagens com o número de visualizações, entrar e sair. Onde só administradores publicam, a caixa de texto dá lugar a um aviso. As **mensagens patrocinadas** do canal aparecem, marcadas como "Patrocinado", porque os termos da API exigem.
- **Bots**: os botões sob a mensagem, o teclado de respostas prontas sobre a caixa de texto, a lista de comandos ao digitar "/" e o botão **Iniciar** de um bot com quem você nunca falou.
- **Endereços com confirmação**: o botão de um bot, a mensagem patrocinada e o link cujo texto esconde o endereço mostram o site de destino antes de abrir no navegador. Um endereço montado para parecer outro (`banco.com@outro.site`, ou com caracteres invisíveis) não abre.
- **Nova conversa** pelo @nome de usuário, por um endereço `t.me/nome` ou pelo número de telefone de quem permite ser achado por ele.
- **Fixar e silenciar**, apagar a conversa e sair do grupo ou do canal.

## O que fica de fora

- **Chats secretos** e **ligações**: a biblioteca não tem, e não entram.
- Escrever com formatação, links de convite (`t.me/+…`), mini-aplicativos, jogos e botões de pagamento (aparecem desabilitados).
- Figurinhas animadas: aparecem como o emoji que representam.
- **Conversas arquivadas** no Telegram ficam fora da lista, como as arquivadas do WhatsApp: a janela ainda não tem a vista de arquivadas. O que chega nelas é guardado e aparece quando a conversa sai do arquivo.
- Bloquear usuário, criar grupo ou canal, administrar membros e as configurações de privacidade da conta: isso continua no aplicativo do Telegram.
- Esconder que leu, que está digitando ou que está online. Os termos da API proíbem, então numa conta do Telegram essas opções não existem.

## Privacidade

- O `api_id`, o `api_hash` e a sessão ficam cifrados no computador (SQLCipher, com chave no chaveiro do sistema) e só são enviados ao Telegram. Nada passa por servidor do projeto, que não existe.
- As mensagens do Telegram ficam nos servidores do Telegram e **não são cifradas de ponta a ponta** (só os chats secretos são, e eles não entram aqui). O que o ZapSpace guarda delas fica no mesmo arquivo cifrado das outras contas.
- O código de acesso e a senha da verificação em duas etapas são usados na hora e não são guardados. Nenhum deles, nem o texto das mensagens, vai para o registro de erros.

## Como conectar a conta

**1. Crie os dados do aplicativo (só na primeira vez).**

1. Abra https://my.telegram.org e entre com o número da sua conta (o Telegram manda um código pelo próprio aplicativo).
2. Clique em **API development tools**.
3. Preencha **App title** e **Short name** com o que quiser (por exemplo, "Meu ZapSpace") e crie o aplicativo.
4. Guarde o **App api_id** (um número) e o **App api_hash** (32 letras e números). Eles são seus: não publique nem empreste.

**2. Adicione a conta.**

1. No ZapSpace, clique em **Adicionar**, escolha **Telegram**, dê um nome e uma cor e clique em **Continuar**.
2. Informe o `api_id` e o `api_hash`.
3. Leia o QR code com o celular: Telegram > Configurações > Dispositivos > Conectar dispositivo. Ou clique em **Entrar com o número de telefone** e digite o número, o código que o Telegram mandar e, se pedir, a senha da verificação em duas etapas.

Uma segunda conta do Telegram pode usar os mesmos dados da primeira: a opção já vem marcada. Se o Telegram pedir para esperar (tentativas demais), a tela mostra a contagem e não tenta de novo sozinha.

Para sair, remova a conta no ZapSpace ou encerre a sessão pelo celular, em Configurações > Dispositivos: a conta aparece como desvinculada e pede para entrar de novo.

## Riscos

- Como no WhatsApp, é um cliente de terceiros. O Telegram observa contas que entram por aplicativos não oficiais e pode restringi-las, e isso está fora do controle deste projeto.
- O `api_id` é de quem o criou, e é quem responde por ele perante os termos da API do Telegram.
- A biblioteca é anterior à versão 1.0 e acompanha um protocolo que muda. Uma mudança do Telegram pode parar a conta até o ZapSpace ser atualizado.

## Antes de confiar: o que conferir com a conta de verdade

O adaptador foi testado contra um Telegram simulado, sem rede. Com uma conta de verdade só rodou o protótipo que veio antes dele, com a mesma biblioteca. Ao vincular a primeira conta, vale conferir:

- [ ] Entrar por QR code, inclusive numa conta com verificação em duas etapas.
- [ ] Entrar por telefone e código, com e sem a senha.
- [ ] A lista de conversas confere com a do celular: nomes, não lidas, fixadas e silenciadas; as arquivadas ficam de fora.
- [ ] Mensagem recebida com o ZapSpace aberto chega com aviso; com ele fechado, aparece ao abrir, contada como não lida e sem aviso atrasado.
- [ ] Texto enviado aparece uma vez só (sem duplicata do eco) e fica como lido quando a outra pessoa lê.
- [ ] Foto, vídeo, documento e nota de voz: enviar com progresso, cancelar no meio, receber e abrir depois de reiniciar o aplicativo.
- [ ] Responder citando, encaminhar, editar, apagar para todos e reagir, nos dois sentidos.
- [ ] Subir uma conversa longa traz o histórico antigo, página a página.
- [ ] Desligar e ligar o Wi-Fi: a conta volta sozinha e não perde o que chegou no intervalo.
- [ ] Encerrar a sessão pelo celular: a conta aparece como desvinculada; entrar de novo não pede o `api_id`.
- [ ] Num grupo: quem escreveu, menções, entradas e saídas, e tópicos de um supergrupo.
- [ ] Num canal: postagens, visualizações, a mensagem patrocinada, entrar e sair, e um canal aberto sem estar inscrito.
- [ ] Num bot: **Iniciar**, um botão com resposta, um botão de link, o teclado de respostas e a lista de comandos.
- [ ] Memória e CPU com a conta parada.

## Linha de comando

```bash
cargo run --release -p zapspace-cli -- link --telegram --label Pessoal
```

Vincula uma conta do Telegram pelo terminal: pede o `api_id` e o `api_hash` na primeira vez e mostra o QR code. Com `--phone` e o número completo, pede o código e a senha no lugar do QR code. O que é segredo é digitado sem aparecer na tela.

## Para quem mexe no código

O desenho está em [ARQUITETURA.md](ARQUITETURA.md), na parte do `TelegramBackend`: endereços, ids, a nota de cada mensagem, a entrega sem perda e o que os testes cobrem. O crate é o `zapspace-tg`; o protótipo que respondeu às dúvidas de risco está em `prototypes/telegram-spike`.
