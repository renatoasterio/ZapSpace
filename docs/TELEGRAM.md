# Telegram no ZapSpace

Uma **conta pessoal do Telegram** pode ser uma conta do ZapSpace, ao lado dos números de WhatsApp: as conversas dela entram na mesma lista, com notificação, contador de não lidas, busca e histórico cifrado no computador. Vale para conversas privadas, grupos, supergrupos, canais e bots.

O ZapSpace usa a **API do Telegram**. É um aplicativo independente: não é o Telegram oficial, não é mantido nem endossado pelo Telegram, e o nome e o ícone do aplicativo não usam a marca dele. Dentro da janela, o logotipo do Telegram só marca quais contas são desse serviço.

Este documento diz o que funciona, o que fica de fora, como conectar a conta e o que ainda precisa ser conferido com uma conta de verdade.

![A conta do Telegram no ZapSpace, com um canal aberto: as visualizações de cada postagem e uma mensagem patrocinada](img/zapspace-telegram-canal.png)

<sub>As imagens são do modo de demonstração, com contas e conversas fictícias.</sub>

## O que é e o que não é

- É a API que o próprio Telegram abre para aplicativos de terceiros (MTProto), falada por uma biblioteca em Rust (`grammers`). Não há navegador embutido nem senha guardada: o que fica no computador é a sessão, cifrada.
- É a **sua conta**, com as suas conversas. Não é a API de bots: um bot aparece aqui como alguém com quem você conversa.
- O Telegram exige que cada aplicativo se identifique com um `api_id` e um `api_hash`. Os instaladores do ZapSpace já trazem os do próprio projeto, então **você não precisa criar nada**: entra com o QR code ou com o número de telefone. Quem compila o código por conta própria, sem esses dados, informa os seus (veja "Compilando sem os dados do projeto").
- O ZapSpace **só envia o que você digita**. Não há envio em massa, automação nem coleta de dados de grupos e canais.

## O que funciona

- **Entrar** lendo um QR code com o celular, ou com o número de telefone, o código que o Telegram manda e, se a conta tiver, a senha da verificação em duas etapas.
- **Conversas privadas, grupos e supergrupos**: texto, foto, vídeo, áudio, nota de voz, documento e contato; responder citando (inclusive **no particular**, a uma mensagem de grupo), encaminhar, editar, apagar para todos, reagir; lidas, "digitando…" e não lidas contadas pelo próprio Telegram.
- **Formatação**: negrito, itálico, código, links de texto, menções e spoiler aparecem como foram escritos. Ao escrever, os sinais do WhatsApp (`*negrito*`, `_itálico_`, `~riscado~`, `` `código` ``, bloco entre três crases e `> ` de citação) e os atalhos **⌘B**, **⌘I** e **⌘⇧X** viram a formatação do Telegram na hora de enviar e de editar. As listas vão como texto comum: o Telegram não tem listas. Sublinhado, spoiler e link com texto ainda não podem ser escritos.
- **Histórico sob demanda**: ao conectar, cada conversa traz a sua última mensagem; subir a conversa busca o que é mais antigo, direto do Telegram.
- **Grupos com tópicos** (as comunidades do Telegram) aparecem na lista como uma linha só, com o sinal # e a soma do que não foi lido nos tópicos. Um clique mostra os tópicos do grupo, cada um com a sua conversa; a seta volta para a lista. Silenciar e marcar como lido valem por tópico. Fixar e arquivar um tópico ainda não estão disponíveis, e sair de um tópico não existe: sai-se do grupo.
- **Pastas**: as pastas da conta aparecem como filtros da lista, inclusive as que juntam tipos inteiros de conversa (todos os canais, os contatos, os não lidos…). Criar, renomear e apagar uma pasta, e pôr ou tirar uma conversa dela, muda a pasta também no Telegram. As regras de uma pasta (os tipos que ela junta) só se mudam pelo Telegram.
- **Canais**: ler as postagens com o número de visualizações, entrar e sair. Onde só administradores publicam, a caixa de texto dá lugar a um aviso. As **mensagens patrocinadas** do canal aparecem, marcadas como "Patrocinado", porque os termos da API exigem.
- **Bots**: os botões sob a mensagem, o teclado de respostas prontas sobre a caixa de texto, a lista de comandos ao digitar "/" e o botão **Iniciar** de um bot com quem você nunca falou.
- **Endereços com confirmação**: o botão de um bot, a mensagem patrocinada e o link cujo texto esconde o endereço mostram o site de destino antes de abrir no navegador. Um endereço montado para parecer outro (`banco.com@outro.site`, ou com caracteres invisíveis) não abre.
- **Nova conversa** pelo @nome de usuário, por um endereço `t.me/nome` ou pelo número de telefone de quem permite ser achado por ele.
- **Fixar e silenciar**, apagar a conversa e sair do grupo ou do canal.
- **Lista sem ruído**: os avisos de que alguém "entrou no Telegram" não aparecem, e uma conversa que só tem esse aviso, ou que é com uma conta excluída, fica fora da lista. Isso vale só para o ZapSpace: no Telegram elas continuam lá. Se a pessoa escrever, a conversa aparece.
- **Ligações de voz e de vídeo** com uma pessoa, para quem usa o aplicativo oficial no celular ou no computador: ligar pelo cabeçalho da conversa, atender, recusar, silenciar o microfone e desligar a câmera no meio da ligação. A conversa vai direto entre os dois aparelhos, cifrada de ponta a ponta.

<table>
<tr>
<td width="50%"><img src="img/zapspace-telegram-topicos.png" alt="Um grupo com tópicos: a lista dos tópicos e a conversa de um deles"></td>
<td width="50%"><img src="img/zapspace-telegram-bot.png" alt="Conversa com um bot, com os botões sob a mensagem e o teclado de respostas"></td>
</tr>
<tr>
<td align="center"><sub>Um grupo com tópicos, cada tópico com a sua conversa</sub></td>
<td align="center"><sub>Um bot, com os botões e o teclado de respostas</sub></td>
</tr>
</table>

## O que fica de fora

- **Chats secretos** e **ligações em grupo** (os "chats de voz" de grupos e canais).
- Uma ligação só conecta quando os dois aparelhos conseguem se alcançar pela internet: os servidores de retransmissão do Telegram (TURN e refletores) ainda não são usados. Em redes muito fechadas, como algumas corporativas, a ligação pode não completar.
- No Linux e no Windows a imagem vai só em H.264. Alguns celulares só recebem VP8, e com eles a ligação fica só de voz; no Mac o ZapSpace manda VP8 quando é o que o outro lado aceita.
- Links de convite (`t.me/+…`), mini-aplicativos, jogos e botões de pagamento (aparecem desabilitados).
- Figurinhas animadas: aparecem como o emoji que representam.
- **Conversas arquivadas** no Telegram ficam fora da lista, como as arquivadas do WhatsApp: a janela ainda não tem a vista de arquivadas. O que chega nelas é guardado e aparece quando a conversa sai do arquivo.
- Bloquear usuário, criar grupo ou canal, administrar membros e as configurações de privacidade da conta: isso continua no aplicativo do Telegram.
- Esconder que leu, que está digitando ou que está online. Os termos da API proíbem, então numa conta do Telegram essas opções não existem.

## Privacidade

- A sessão fica cifrada no computador (SQLCipher, com chave no chaveiro do sistema), junto com o `api_id` e o `api_hash` quando são os seus. Tudo isso só é enviado ao Telegram. Nada passa por servidor do projeto, que não existe.
- O `api_id` do projeto identifica o aplicativo ZapSpace para o Telegram, não você: a sua conta, as suas conversas e a sua sessão não passam por quem mantém o projeto.
- As mensagens do Telegram ficam nos servidores do Telegram e **não são cifradas de ponta a ponta** (só os chats secretos são, e eles não entram aqui). O que o ZapSpace guarda delas fica no mesmo arquivo cifrado das outras contas.
- Numa ligação, o som e a imagem vão direto entre os dois aparelhos, cifrados (DTLS-SRTP). O que os dois combinam para isso passa pelo Telegram já cifrado com uma chave que só eles calculam (Diffie-Hellman), então o servidor não consegue se pôr no meio. Por ir direto, **a outra pessoa fica sabendo o endereço IP do seu computador**, como acontece no aplicativo oficial com a opção "ponto a ponto" ligada.
- O código de acesso e a senha da verificação em duas etapas são usados na hora e não são guardados. Nenhum deles, nem o texto das mensagens, vai para o registro de erros.

## Como conectar a conta

1. No ZapSpace, clique em **Adicionar**, escolha **Telegram**, dê um nome e uma cor e clique em **Continuar**.
2. Leia o QR code com o celular: Telegram > Configurações > Dispositivos > Conectar dispositivo. Ou clique em **Entrar com o número de telefone** e digite o número, o código que o Telegram mandar e, se pedir, a senha da verificação em duas etapas.

Se o Telegram pedir para esperar (tentativas demais), a tela mostra a contagem e não tenta de novo sozinha.

### Compilando sem os dados do projeto

O `api_id` e o `api_hash` do projeto não ficam no repositório: entram na hora de compilar, pelas variáveis `ZAPSPACE_TELEGRAM_API_ID` e `ZAPSPACE_TELEGRAM_API_HASH`. Uma compilação feita sem elas pede os dados a quem usa, e o mesmo acontece se um dia o Telegram deixar de aceitar os do projeto:

1. Abra https://my.telegram.org e entre com o número da sua conta (o Telegram manda um código pelo próprio aplicativo).
2. Clique em **API development tools**.
3. Preencha **App title** e **Short name** com o que quiser (por exemplo, "Meu ZapSpace") e crie o aplicativo.
4. Informe no ZapSpace o **App api_id** (um número) e o **App api_hash** (32 letras e números). Eles são seus: não publique nem empreste. Ficam cifrados no computador, e uma segunda conta do Telegram pode usar os mesmos da primeira.

Para sair, remova a conta no ZapSpace ou encerre a sessão pelo celular, em Configurações > Dispositivos: a conta aparece como desvinculada e pede para entrar de novo.

## Riscos

- Como no WhatsApp, é um cliente de terceiros. O Telegram observa contas que entram por aplicativos não oficiais e pode restringi-las, e isso está fora do controle deste projeto.
- O `api_id` é de quem o criou, e é quem responde por ele perante os termos da API do Telegram. Nos instaladores ele é do projeto e é o mesmo para todos: se o Telegram o restringir, as contas de todos param de entrar até que cada um informe um `api_id` próprio ou o projeto troque o seu.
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
- [ ] Encerrar a sessão pelo celular: a conta aparece como desvinculada; entrar de novo vai direto ao QR code.
- [ ] Num grupo: quem escreveu, menções, entradas e saídas.
- [ ] Num grupo com tópicos: a linha do grupo soma os tópicos; cada tópico tem a sua conversa, com o que se envia, responde, lê e apaga ficando nele; o tópico General abre e fica lido.
- [ ] Num canal: postagens, visualizações, a mensagem patrocinada, entrar e sair, e um canal aberto sem estar inscrito.
- [ ] Num bot: **Iniciar**, um botão com resposta, um botão de link, o teclado de respostas e a lista de comandos.
- [ ] Memória e CPU com a conta parada.

## Linha de comando

```bash
cargo run --release -p zapspace-cli -- link --telegram --label Pessoal
```

Vincula uma conta do Telegram pelo terminal: mostra o QR code (numa compilação sem os dados do projeto, pede antes o `api_id` e o `api_hash`). Com `--phone` e o número completo, pede o código e a senha no lugar do QR code. O que é segredo é digitado sem aparecer na tela.

## Para quem mexe no código

O desenho está em [ARQUITETURA.md](ARQUITETURA.md), na parte do `TelegramBackend`: endereços, ids, a nota de cada mensagem, a entrega sem perda e o que os testes cobrem. O crate é o `zapspace-tg`; o protótipo que respondeu às dúvidas de risco está em `prototypes/telegram-spike`.
