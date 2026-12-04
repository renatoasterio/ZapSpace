# Protótipos de interface

Duas versões da **mesma tela mínima**, feitas só para medir antes de escolher a interface do ZapSpace. Não usam o motor nem uma conta real: os dados são sintéticos. Os resultados e a recomendação estão na seção 10 de [../docs/ARQUITETURA.md](../docs/ARQUITETURA.md).

| pasta | o que é |
| --- | --- |
| `ui-egui/` | Rust puro: egui/eframe 0.38, desenhando com Metal (wgpu) |
| `ui-swiftui/` | SwiftUI, como pacote Swift (não precisa de projeto do Xcode) |
| `measure.py` | roda cada protótipo nos mesmos cenários e junta os números |
| `ppm2png.py` | converte o screenshot que o protótipo egui grava (`--shot`) para PNG |
| `measure_ui.py` | mede a janela de verdade (`zapspace-ui`, que faz parte do workspace): memória e CPU a cada segundo, e avisa se a tela está bloqueada |
| `resultados/` | os JSON brutos das medições citadas na seção 10 da arquitetura |

Não fazem parte do workspace do ZapSpace: compilar o motor nunca compila uma biblioteca de interface.

## A tela

Janela de 1100 x 720 pontos:

- **Abas de conta** no alto: Empresa, Cliente e Pessoal, cada uma com a cor, o número e o selo de não lidas (3, 0 e 12).
- **Lista de conversas** à esquerda (340 pontos): campo de busca e 150 conversas por conta, com avatar, nome, prévia de uma linha, hora e selo de não lidas.
- **Conversa** à direita: cabeçalho, **5.000 mensagens** em balões de largura variável (máximo de 62% do painel), com separadores de dia a cada 40 mensagens, e a caixa de texto embaixo. Abre na mensagem mais recente.

Os dados vêm de um gerador determinístico (xorshift32 e uma lista de palavras em português, com acentos e alguns emojis) escrito duas vezes, em `ui-egui/src/data.rs` e `ui-swiftui/Sources/UiSwiftUI/Data.swift`, na mesma ordem de sorteios. Cada programa imprime uma soma de verificação (FNV-1a) das mensagens que abriu, e o `measure.py` acusa se forem diferentes. Em Swift o texto é cortado por escalares Unicode, e não por `Character`, para casar com o `char` do Rust.

No egui a lista de mensagens é desenhada à mão: só as bolhas que aparecem na tela são medidas e pintadas, e a altura das demais é estimada até que apareçam uma vez. No SwiftUI há duas versões (`--messages lazy`, o padrão, e `--messages list`; veja abaixo).

## Cenários e linha do tempo

Cada programa recebe `--scenario list|chat|scroll` e `--exit-after SEGUNDOS`:

| cenário | o que mostra |
| --- | --- |
| `list` | abas e lista de conversas; nenhuma conversa aberta |
| `chat` | a conversa de 5.000 mensagens aberta na última mensagem |
| `scroll` | como `chat`, e as 5.000 mensagens passam pela tela uma vez (de 2 s a 8 s) |
| `closed` | só no `measure.py`: como `chat`, e aos 4 s a janela é fechada (SwiftUI, `--close-at 4`) ou escondida com a conversa descartada (egui, `--hide-at 4`); o processo continua vivo, como um aplicativo de chat que segue recebendo em segundo plano. Mede o que sobra na memória |

Linha do tempo de uma execução, em segundos desde que o processo nasceu: rolagem de 2 a 8; janela "parado" de 10 a 18 (nada se mexe e nada pede redesenho); a memória é lida aos 18; o programa se encerra aos 20. Os programas imprimem linhas JSON (`first_frame`, `opened`, `cpu`) com o tempo de CPU nos pontos 2, 8, 10 e 18.

Opções de cada programa, além das acima:

| opção | programa | efeito |
| --- | --- | --- |
| `--float` | os dois | janela sempre por cima das outras (veja "Janela descoberta") |
| `--at X,Y` | os dois | onde a janela abre, em pontos a partir do canto superior esquerdo da tela principal (a tela da esquerda tem X negativo); fixa a tela, e com ela a taxa de atualização |
| `--shot ARQUIVO` | os dois | grava a janela aos 9 s (egui: PPM, converta com `ppm2png.py`; SwiftUI: PNG, mas o texto dos campos sai vazio por limitação do `cacheDisplay`, então não serve para ver a aparência) |
| `--messages lazy\|list` | SwiftUI | a lista de mensagens como `ScrollView` + `LazyVStack` (o jeito comum) ou como `List` (apoiada na tabela do AppKit, que recicla linhas) |
| `--hide-at S` | egui | esconde a janela e descarta a conversa aos S segundos |
| `--close-at S` | SwiftUI | fecha a janela aos S segundos; o app não encerra com a última janela |
| `--low-latency` | egui | um quadro em voo em vez de dois (menos *drawables* do Metal, em teoria) |
| `--why` | egui | escreve em stderr, para cada quadro depois da rolagem, o motivo do redesenho; serve para achar redesenho à toa |

## O que é medido

- **Memória**: `phys_footprint` do kernel (`proc_pid_rusage`), o mesmo número que o Monitor de Atividade chama de "Memória" e que o `footprint` mostra; mais o pico e o RSS. O RSS soma páginas compartilhadas do sistema, por isso o *footprint* é o número que importa. As janelas do AppKit têm o *backing store* na conta do WindowServer; o egui, que desenha com wgpu numa `CAMetalLayer`, paga as texturas da tela (uns 25 MiB) na conta dele.
- **CPU**: tempo de CPU do próprio processo (`getrusage`) entre dois pontos da linha do tempo. Em repouso é o total em milissegundos nos 8 s da janela "parado"; rolando é a porcentagem de um núcleo entre 2 s e 8 s. (Os contadores de energia e de "acordadas" do kernel não servem no Apple Silicon: ficam zerados ou instáveis.)
- **Abertura**: milissegundos entre o nascimento do processo (lido do kernel) e a primeira passada de layout da janela. É uma aproximação do "janela aparece", igual nos dois lados. A primeira execução depois de compilar é mais lenta (o Metal compila shaders), por isso há uma execução de aquecimento descartada por programa.
- **Binário**: tamanho do executável. O do SwiftUI é pequeno porque o Swift e o SwiftUI já fazem parte do macOS; o do egui leva a biblioteca junto.

## Janela descoberta e mouse em paz

O macOS **para de desenhar uma janela totalmente coberta**, o que favoreceria os números, e, desde o macOS 14, um programa aberto em segundo plano não consegue vir para a frente sozinho. Por isso:

1. Os programas abrem com `--float` (janela sempre por cima das outras).
2. Em cada ponto da linha do tempo o `measure.py` pergunta ao WindowServer (`CGWindowListCopyWindowInfo`), de fora, quanto da janela está descoberto. Uma execução em que a janela fica menos de 85% visível é **descartada e repetida**. (Janelas de camada 20 ou mais, como a janela invisível de tela cheia do Dock, não contam como cobertura.)
3. O ponteiro do mouse é amostrado 10 vezes por segundo. Qualquer toolkit redesenha uma janela quando o mouse passa por cima, o que não é o que a janela "parado" quer medir; a execução em que o ponteiro se mexeu sobre a janela (ou cruzou a borda) entre 10 s e 18 s, ou entre 2 s e 8 s no cenário de rolagem, também é descartada e repetida. Parado em cima da janela não conta.
4. Cada repetição tem até 4 tentativas; se nenhuma serve, ela fica de fora e a tabela diz "N de 3 execuções".

**A tela importa.** Este Mac tem uma tela externa de 60 Hz e a embutida de 120 Hz, e uma janela sem posição marcada pode cair numa ou na outra. O egui desenha um quadro por atualização da tela enquanto rola (116 quadros por segundo na de 120 Hz, 60 na outra), então a CPU da rolagem quase dobra (27% contra 45% nas medições). Por isso o `measure.py` passa `--at 200,100` (tela principal) e registra a taxa da tela onde a janela caiu (coluna "tela (Hz)"); para medir na outra tela use, por exemplo, `--at=-1300,300`.

Na prática: **as janelas aparecem na tela por 20 s de cada vez** (13 minutos para tudo), e convém deixar o mouse longe delas e o Mac sem nenhuma tarefa pesada. O Mac não precisa estar ocioso, mas a carga dele varia de uma execução para outra; o JSON guarda a carga (média de 1 minuto) no início de cada execução.

## Como repetir

```bash
(cd ui-egui && cargo build --release)
(cd ui-swiftui && swift build -c release)
python3 measure.py            # 3 repetições por configuração, mediana; grava results.json
python3 measure.py --only egui --reps 5 --json /tmp/egui.json
python3 measure.py --scenarios scroll --at=-1300,300   # só a rolagem, na tela de 120 Hz
```

`--only` escolhe um programa pelo nome exato (`egui`, `egui, 1 quadro em voo`, `SwiftUI, LazyVStack`, `SwiftUI, List`) e `--scenarios` uma lista de cenários separados por vírgula.

Para ver uma janela só, com o screenshot aos 9 s:

```bash
./ui-egui/target/release/ui-egui --scenario scroll --exit-after 11 --shot /tmp/egui.ppm && python3 ppm2png.py /tmp/egui.ppm /tmp/egui.png
```

Cada protótipo guarda os binários na própria pasta `target/` ou `.build/`, de uns 700 MB (egui) e uns 90 MB (Swift); `cargo clean` e `swift package clean` limpam.
