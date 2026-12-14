# Guia de uso do ZapSpace

Tudo o que a janela faz, tela por tela. Para instalar e vincular um número, veja o [README](../README.md).

Este guia foi escrito no Mac. No **Windows** e no **Linux** a janela é a mesma: use **Ctrl** onde o guia diz **⌘**, e leia "o sistema" onde ele diz "o macOS". O que é diferente em cada um (vídeos, documentos recebidos, notificações, permissões de câmera e microfone) está em [WINDOWS.md](WINDOWS.md) e [LINUX.md](LINUX.md).

![A busca dentro de uma conversa](img/zapspace-busca-na-conversa.png)

A janela tem três partes, da esquerda para a direita:

- **Barra de contas.** O mosaico **Todas** e um bloco por número, com a cor da conta, o total de conversas não lidas e um ponto de estado (verde: online; âmbar: conectando ou esperando o QR code; vermelho: precisa de você). O botão direito num bloco conecta ou pausa a conta, edita o nome, a cor e o som, ou a remove. Embaixo ficam **Adicionar** (dê um nome e uma cor, e a janela mostra o QR code ou o código para digitar no celular) e **Contas** (a lista dos números vinculados, com editar, pausar e remover).
- **Lista de conversas.** Em **Todas**, as conversas de todos os números aparecem juntas, das fixadas e mais recentes para as mais antigas, e cada linha traz uma etiqueta com o nome e a cor do número a que pertence. Clicando num número, a lista mostra só as conversas dele. Os filtros **Tudo**, **Não lidas** e **Grupos** e a pesquisa (sem diferenciar acento nem caixa) valem para a lista que estiver na tela.
- **Conversa.** O cabeçalho diz de qual número você escreve ("via Empresa"), a caixa de texto repete ("Escrever como Empresa"), e os balões que você envia e o botão de enviar têm a cor da conta. Não dá para responder pelo número errado sem perceber.

**Temas.** O botão **Tema**, embaixo na barra de contas, troca a aparência da janela: **Igual ao sistema** (claro ou escuro, acompanhando o macOS), **Claro**, **Escuro** e **Futurista**. O futurista é um tema escuro em azul profundo, com luzes de neon que se movem devagar atrás das mensagens, um brilho que pulsa na conta selecionada e um feixe de luz sob o cabeçalho. A escolha fica guardada para as próximas vezes. As animações só rodam com a janela em primeiro plano e a poucos quadros por segundo; ainda assim, o tema futurista gasta mais processador do que os outros, que ficam parados quando nada acontece.

![O aviso de versão nova, no alto da janela](img/zapspace-atualizacao.png)

**Atualizações.** Quando sai uma versão nova do ZapSpace, uma faixa aparece no alto da janela: "ZapSpace 0.3.0 disponível", com uma linha das novidades e três botões. **Atualizar** baixa a versão (a faixa mostra quanto falta, e **Cancelar** desiste), confere o arquivo e instala: no macOS o aplicativo é trocado e abre de novo sozinho; no Windows o ZapSpace fecha, o instalador roda e o ZapSpace volta; no Linux o pacote `.deb` vai para a pasta Downloads e abre no instalador do sistema, que pede a sua senha (a faixa também traz o comando para o terminal, com **Copiar comando**). **Agora não** tira a faixa e não pergunta de novo por aquela versão; a seguinte volta a avisar. **Novidades** abre as notas da versão no navegador. Nada é baixado sem você clicar em **Atualizar**. O ZapSpace confere ao abrir e uma vez por dia; para conferir na hora, abra **Contas** e clique em **Procurar atualização** (ao lado está a versão instalada). Sem rede, nada aparece. Se você estiver numa ligação, espere terminar antes de atualizar: o aplicativo fecha.

**Buscar dentro da conversa.** **⌘F** (ou a lupa no cabeçalho) abre uma caixinha no canto das mensagens. A busca olha o histórico inteiro daquela conversa, inclusive o que ainda não foi carregado na tela e os nomes dos arquivos, sem diferenciar acentos nem maiúsculas. O contador mostra em qual ocorrência você está ("2 de 9"); **Enter** vai para a mais antiga, **Shift+Enter** para a mais recente, e as setas fazem o mesmo. A mensagem encontrada vai para o meio da tela, com um contorno. **Esc** fecha. A busca acha palavras inteiras ou o começo da última palavra digitada, e guarda as 200 ocorrências mais recentes.

**O menu da mensagem.** O botão direito numa mensagem abre o menu dela: no alto, os emojis para reagir com um clique, e no fim da fileira um **+** que abre a lista completa de emojis; embaixo, **Responder**, **Encaminhar…**, **Copiar texto**, **Selecionar** e, conforme a mensagem, abrir ou salvar o anexo, **Editar** e **Apagar para todos…**, que abre uma confirmação antes de apagar: não dá para desfazer. Numa mensagem sua já enviada, **Dados da mensagem** mostra quem leu e a quem ela foi entregue, com a hora de cada um (num grupo, pessoa por pessoa). As confirmações são guardadas quando chegam com o ZapSpace aberto, então mensagens antigas podem aparecer sem nenhuma; quem desligou as confirmações de leitura aparece só como entregue.

**Responder uma mensagem.** Há três jeitos além do menu: **dois cliques** no balão (fora do texto), **segurar o clique e arrastar a mensagem para a direita** (uma seta aparece; solte quando ela acender) ou **deslizar dois dedos para a direita** no trackpad, em cima da mensagem. A mensagem escolhida aparece acima da caixa de texto; o que você enviar em seguida sai como resposta a ela, com a citação, como no WhatsApp do celular. **Esc** ou **Cancelar** desiste da resposta. Numa resposta, sua ou dos outros, um clique na citação leva até a mensagem original, mesmo que ela esteja lá atrás no histórico. A citação vale para texto: um anexo ainda sai sem ela.

**Selecionar várias mensagens: encaminhar ou apagar para todos.** Com o ponteiro numa mensagem, aparece um **círculo na margem esquerda** da linha: um clique nele (ou **Selecionar**, no menu da mensagem) entra no modo de seleção: cada clique numa mensagem a marca ou desmarca, e a barra embaixo mostra quantas estão marcadas. **Encaminhar…** abre a lista de conversas (até cinco por vez) e manda todas, na ordem da conversa. **Apagar para todos…** apaga de uma vez todas as marcadas, depois de uma confirmação; o botão só fica disponível quando todas são mensagens suas, já enviadas e com menos de dois dias (o limite do WhatsApp), e aceita até 50 por vez. **Esc** ou **Cancelar** sai da seleção.

**Notificações.** O aviso do macOS diz quem escreveu e em qual número, nunca o texto. No aplicativo instalado, o aviso é do próprio ZapSpace, com o nome e o ícone dele, e um clique traz a janela para a frente, já na conversa. Em Ajustes do Sistema > Notificações ele aparece como **ZapSpace**; é ali que se liga, desliga ou escolhe o estilo dos avisos. **Som.** Cada número tem o seu som de mensagem nova, escolhido em **Editar nome, cor e som…** (botão direito no bloco da conta, ou **Contas** > editar): Gota (o padrão), Duas notas, Sino, Cristal, Estalo, Suave ou Nenhum; um clique num som toca para você ouvir. Mensagens que chegam juntas tocam uma vez só, no máximo uma vez por segundo, e conversas silenciadas não tocam. No Windows, o som do aviso do sistema fica desligado para não tocar dois sons.

**Encolher a lista de conversas.** A seta **‹** no alto da lista, ao lado do **+**, encolhe a lista: ficam só as fotos, sem nomes nem mensagens, e o nome completo aparece ao deixar o ponteiro sobre uma foto. Serve para compartilhar a tela numa chamada sem mostrar com quem você conversa. A seta **›** no alto volta ao normal, e a escolha vale para as próximas vezes que abrir o ZapSpace.

**Anexos.** O clipe ao lado da caixa de texto abre um menu com **Fotos, vídeos e arquivos…** e **Contato…**. Arquivos escolhidos ali, arrastados para a conversa ou uma imagem colada (⌘V) abrem o painel de envio, com prévia, legenda e "Enviar como documento". Num grupo, digitar **@** na legenda abre a mesma lista de pessoas da caixa de texto, e a menção vai junto com a foto, o vídeo ou o documento. **Contato…** abre a lista de contatos da conta (agenda do celular e pessoas com quem ela conversa), com busca por nome ou número: escolha até cinco e cada um vai como um cartão de contato. Num cartão que você recebe, o botão direito oferece **Conversar com o contato**. Numa foto, **Editar** abre o editor: cortar, girar, espelhar, caneta, marca-texto, seta, linha, retângulo, elipse, texto e borrar, com desfazer e refazer. A foto original não é alterada. O botão de **figurinha** ao lado do clipe abre a biblioteca (uma só para todas as contas): um clique envia, "Criar" faz uma figurinha de qualquer imagem, e no painel de envio toda foto pode ir como figurinha, com som se quiser. Com a caixa de texto vazia, o botão de enviar vira um **microfone**: um clique grava uma nota de voz, outro envia, e o botão quadrado para a gravação para você ouvir antes (o macOS pede a permissão do microfone na primeira vez). **Um clique num anexo da conversa abre**: foto e figurinha nítidas dentro da janela, áudio e nota de voz tocando, vídeo tocando dentro da janela (um clique no vídeo pausa ou continua; depois do fim, toca de novo) e documento na Visualização Rápida; o botão direito salva em Downloads e, numa mensagem que não foi enviada, oferece tentar de novo ou descartar. Figurinhas animadas se mexem na conversa. O botão direito numa figurinha que alguém mandou a guarda na sua biblioteca. Num texto, os endereços da web abrem no navegador com um clique, e arrastar sobre a mensagem seleciona um trecho para copiar (⌘C). O botão direito numa mensagem também deixa **reagir** com um emoji (seis à mão e "Mais emojis…", que abre a lista completa com busca por nome, como "check", "bloqueado" ou "coração") e **encaminhar** a mensagem para até cinco conversas ou grupos da mesma conta. Num grupo, digitar **@** abre a lista de quem está no grupo: as setas e o Enter (ou um clique) escolhem a pessoa, e a menção aparece destacada na conversa. Os detalhes estão em [docs/MIDIA.md](docs/MIDIA.md).

**Ligações de voz e de vídeo.** Quando alguém liga para uma das contas, aparece uma faixa no alto da janela com **Atender**, **Recusar** e **Dispensar** (numa ligação de vídeo, **Atender com vídeo** ou **Atender sem vídeo**). No cabeçalho de uma conversa, o telefone liga só com voz e a câmera liga com vídeo, pela webcam do computador. Durante a ligação a faixa mostra o tempo e os botões **Fechar microfone**, **Fechar câmera** e **Desligar**; numa ligação de vídeo a imagem da outra pessoa aparece logo abaixo, com a sua num canto. É uma ligação por vez.

**Ligações em grupo.** Dentro de um grupo, os mesmos botões do cabeçalho ligam para o grupo inteiro. Como toca para todos, o ZapSpace pergunta antes: **Ligar para o grupo** ou **Cancelar** (Esc também cancela). Uma ligação em grupo que chega é atendida do mesmo jeito que as outras. Durante a ligação a faixa diz quantas pessoas entraram; deixe o mouse em cima para ver quem está na ligação e quem ainda está sendo chamado. Com vídeo, as imagens aparecem lado a lado, cada uma com o nome da pessoa, até oito ao mesmo tempo (as demais continuam sendo ouvidas), e a sua fica no canto. Ainda não dá para chamar mais alguém no meio da ligação. As ligações em grupo foram testadas só com o simulado, não com contas de verdade. Na primeira ligação de vídeo o macOS pede permissão para a câmera. O som do microfone passa por cancelamento de eco, redução de ruído e controle de volume antes de sair, então dá para falar pelas caixas de som do computador; com fone de ouvido o resultado ainda é o melhor. Se o seu microfone estiver no volume máximo nos ajustes do sistema, baixe um pouco: um microfone que satura distorce antes de o ZapSpace receber o som. Na primeira vez o macOS pede permissão para o microfone.

**Pessoas e status.** O **+** no alto da lista começa uma conversa por número de telefone (com código do país e DDD; espaços, traços e o + são ignorados) pela conta que você escolher. Um clique no nome, no alto da conversa, abre os detalhes do contato: foto, número, nome na agenda, quantos anexos a conversa tem (um clique em **Fotos e vídeos**, **Áudios** ou **Documentos** abre a lista de tudo o que a conversa guarda daquele tipo, do mais novo ao mais antigo, e um clique num item o abre), **Apagar conversa** (apaga a conversa no WhatsApp, em todos os seus aparelhos, e as mensagens e os arquivos dela neste Mac; a conta precisa estar conectada, e para a outra pessoa nada muda), e os botões de **silenciar** (8 horas, 1 semana ou sempre), **fixar** no topo e copiar o número. Silenciar vale para todos os aparelhos da conta. **Fixar** é só do ZapSpace e não tem limite (o WhatsApp permite três); também está no botão direito de uma conversa da lista. **O botão direito numa conversa ou num grupo da lista** abre um menu com o que dá para fazer sem abri-la: **Marcar como lida** (quando há mensagens novas), **Fixar no topo** ou **Desafixar**, **Silenciar** por 8 horas, 1 semana ou sempre (ou **Reativar som**), **Dados do contato** ou **Dados do grupo**, e **Apagar conversa…**, que abre a conversa e pede confirmação antes de apagar. Num grupo há também **Sair e excluir grupo…** (também nos dados do grupo): depois da confirmação, numa ação só, se você for admin todos os participantes são removidos e o grupo deixa de existir para eles; em seguida você sai do grupo e a conversa e os arquivos dela são apagados no WhatsApp, em todos os seus aparelhos, e neste Mac. Quem não é admin só pode sair: o grupo continua para os outros, e o aviso no alto da janela diz o que foi feito. A conta precisa estar conectada; se o WhatsApp não deixar sair, nada é apagado. O que os contatos publicam no **status** aparece numa faixa acima das conversas e abre em tela cheia; fica guardado por 24 horas e ninguém é avisado de que você viu. **Um status que você já viu sai da faixa**; ele volta quando a pessoa publica algo novo (e abre direto no que é novo). Para rever um status já visto, digite o nome da pessoa na pesquisa da lista: a faixa mostra o status de quem a pesquisa encontra, com o anel apagado. No visualizador de status, foto e texto ficam **10 segundos** e passam sozinhos para o próximo (a barrinha no alto vai enchendo); **vídeo e áudio começam a tocar sozinhos** e ficam pelo tempo que duram. Segurar o clique na publicação a mantém na tela. O vídeo toca dentro do próprio status, sem abrir outro programa, e passa para o próximo quando termina. Embaixo do status de outra pessoa há uma caixa **Responder a …**: escreva e aperte **Enter**, e a resposta vai para a conversa com ela, citando o status, como no WhatsApp. O **💚** ao lado manda uma curtida, que chega do mesmo jeito, como uma resposta com o coração (a curtida própria do WhatsApp ainda não existe na biblioteca que o ZapSpace usa). Enquanto você escreve, o status espera na tela.

**Passar de uma mídia para outra.** Com uma foto ou um vídeo aberto, as setas **←** e **→** do teclado (ou os botões redondos nas laterais) vão para a foto ou o vídeo anterior e seguinte da mesma conversa, sem fechar o visualizador. No alto aparece a posição, como "3 de 27". Áudios, documentos e figurinhas ficam de fora dessa sequência.

**Vídeos.** Um vídeo aberto de uma conversa toca dentro da janela, com uma barra embaixo: o botão **pausa e continua** (a barra de espaço também, e um clique no vídeo), a **linha do tempo** mostra onde a reprodução está e aceita clique ou arrasto para ir a qualquer ponto, e ao lado ficam o tempo atual e o total. Com **Shift**, as setas **←** e **→** voltam e avançam 5 segundos. Depois do fim, um clique na linha do tempo toca a partir dali.

**Configurações da conta no WhatsApp.** O botão direito num bloco da barra de contas traz **Configurações do WhatsApp…**, e a lista **Contas** tem o botão **Configurações** em cada número. A janela lê do WhatsApp o que a conta tem hoje e deixa mudar, valendo em todos os aparelhos:

- **Perfil:** o nome que as pessoas veem e o recado.
- **Privacidade:** quem vê o visto por último, o online, a foto do perfil e o recado; quem pode adicionar você a grupos; as confirmações de leitura; e silenciar ligações de desconhecidos.
- **Bloqueados:** a lista de quem a conta bloqueou, com **Desbloquear**. Para bloquear alguém, abra os detalhes do contato (um clique no nome, no alto da conversa) e use **Bloquear contato**.

A conta precisa estar conectada. Se o WhatsApp recusar uma mudança, um aviso diz isso e nada muda. A opção "Meus contatos, exceto…" aparece quando foi escolhida no celular, mas a lista de exceções só é editada lá. Trocar a foto do perfil, as mensagens temporárias e a verificação em duas etapas continuam no celular.

**Grupos em que só administradores enviam.** Num grupo configurado assim, se a conta não é administradora, a caixa de texto dá lugar ao aviso "Só os administradores podem enviar mensagens neste grupo", e anexos, contatos e notas de voz ficam indisponíveis ali. O ZapSpace pergunta ao WhatsApp ao abrir o grupo, então o aviso aparece um instante depois, com a conta conectada.

**Lidas no celular.** Quando você responde ou lê uma conversa no celular (ou em outro aparelho da conta), ela deixa de contar como não lida no ZapSpace.

**Publicar no status.** O círculo **Meu status**, no começo da faixa de status, abre um menu com **Foto ou vídeo** e **Texto** (com todas as contas na tela, o menu traz as duas opções para cada conta). O painel é o mesmo dos anexos: prévia, legenda e o editor de fotos. Antes de publicar ele diz **quantos contatos vão ver** e por qual regra de privacidade do celular (Meus contatos, exceto…, somente com…). **Vídeo com mais de 59 segundos é cortado sozinho em partes de até 59 s**, publicadas em ordem; a legenda vai na primeira. O que você publicou aparece como "Meu status". Áudios, documentos e figurinhas não entram no status.

**Status de texto e link com prévia.** Em **Texto** você escreve até 700 caracteres num cartão da cor da conta, do jeito que as pessoas vão ver; **⌘ Enter** publica. Se o texto tiver um endereço da web (`https://…` ou `www.…`), o ZapSpace busca a página quando você para de digitar e mostra a **prévia** (título, descrição e imagem) embaixo do cartão; ela vai junto com o status. O **×** da prévia publica só o texto. A página é buscada do seu computador, então o site vê o seu endereço IP, como acontece no WhatsApp; só entram endereços `http` e `https`.

**Remover um status.** Abra o seu status e clique na **lixeira**, ao lado do fechar: depois da confirmação ele some para quem recebeu (quem já viu, viu). Um status que ainda não saiu, ou que falhou, é só descartado. É preciso estar conectado. Ainda não dá para ver quem visualizou um status, nem escolher a cor ou a fonte do cartão.

Atalhos: **⌘0** mostra todas as contas, **⌘1 a ⌘9** uma conta, **Ctrl+Tab** percorre as listas, **⌘F** busca dentro da conversa aberta (sem conversa aberta, ou com **⌘⇧F**, pesquisa na lista), **Enter** envia, **Shift+Enter** quebra a linha, **Esc** fecha a conversa (com o cursor na caixa de texto, o primeiro Esc sai dela). Cada lista lembra a conversa que estava aberta, e cada conversa guarda o seu rascunho.

Sem `--demo`, a janela abre os seus dados de verdade, os mesmos da ferramenta de linha de comando (`~/Library/Application Support/ZapSpace`). Na primeira vez o macOS cria o item **"ZapSpace"** no Chaveiro e pode pedir permissão. `--help` lista as opções para experimentar sem ninguém na frente da janela: `--open`, `--shot` (grava uma imagem), `--theme`, `--history`, `--demo-qr`, `--demo-vazio`, `--demo-atualizacao` (finge que saiu uma versão nova, sem baixar nada), `--play` (segue um roteiro de cliques e teclas, para conferir telas) e outras.

## Telegram: a sua conta junto dos números

Em **Adicionar**, escolha **Telegram**, dê um nome e uma cor e clique em **Continuar**. O ZapSpace mostra um QR code para ler no celular (Telegram > Configurações > Dispositivos > Conectar dispositivo). **Entrar com o número de telefone** troca o QR code pelo número, pelo código que o Telegram manda e, se a conta tiver, pela senha da verificação em duas etapas. O passo a passo está em [Telegram](TELEGRAM.md).

A conta aparece na barra de contas como qualquer número, com um **@** no canto do bloco; em **Todas**, as conversas dela trazem a mesma marca. O que muda numa conversa do Telegram:

- Não há ligações, status nem as configurações de privacidade do WhatsApp: o que a conta não faz não aparece.
- **Nova conversa** é pelo @nome de usuário (também serve um endereço `t.me/nome`) ou pelo número de quem permite ser achado por ele.
- **O histórico vem quando você pede.** Cada conversa chega com a última mensagem; subir a conversa busca o que é mais antigo.
- **Canais.** Onde só administradores publicam, a caixa de texto dá lugar a um aviso. Cada postagem mostra quantas pessoas viram, e as mensagens marcadas como **Patrocinado** são as que o próprio Telegram exibe no canal. Um canal aberto sem estar inscrito traz o botão **Entrar no canal**.
- **Bots.** Os botões ficam sob a mensagem e o teclado de respostas prontas, sobre a caixa de texto. Digitar **/** lista os comandos do bot. Um bot com quem você nunca falou traz o botão **Iniciar**.
- **Grupos com tópicos** (as comunidades do Telegram) aparecem na lista como uma linha só, com o sinal # e a soma do que não foi lido nos tópicos. Um clique mostra os tópicos do grupo, cada um com a sua conversa; a seta volta para a lista. Silenciar e marcar como lido valem por tópico.
- **Leitura, "digitando" e presença** seguem as regras do Telegram: não há como escondê-las numa conta dele.

## Linha de comando

A ferramenta `zapspace` usa os mesmos dados da janela e serve para testar o motor sem interface.

```bash
cargo run -p zapspace-cli -- demo
```

Sobe 3 contas simuladas com histórico falso, recebe mensagens, escreve uma, derruba a rede de uma conta e confere que ela volta sozinha. Não usa rede, e sai com erro se algo não se comportar como deveria.

```bash
cargo run --release -p zapspace-cli -- link --label Pessoal
```

Vincula um número mostrando o QR code no terminal. Para digitar um código no celular, use `--phone` com o número completo (código do país e DDD). Em terminal de fundo claro, acrescente `--light-background`.

```bash
cargo run --release -p zapspace-cli -- link --telegram --label Pessoal
```

Vincula uma conta do Telegram: mostra o QR code. Com `--phone` e o número completo, pede no terminal o código que o Telegram manda e, se a conta tiver, a senha da verificação em duas etapas. O que é segredo é digitado sem aparecer na tela.

```bash
cargo run --release -p zapspace-cli -- run
```

Mantém as contas vinculadas conectadas e mostra o que acontece. Só escuta: não envia nada e nenhuma conta aparece como online.

## Medir memória e CPU

```bash
python3 prototypes/measure_ui.py target/release/zapspace-ui 20 --demo --open 0:1 --float
```

Meça com a tela desbloqueada e o mouse fora da janela. Os números medidos e como ler cada um estão nas seções 7 e 10 de [ARQUITETURA.md](ARQUITETURA.md).
