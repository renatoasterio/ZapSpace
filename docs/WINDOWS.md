# ZapSpace no Windows

O ZapSpace roda no Windows 10 e no Windows 11, em computadores Intel ou AMD de 64 bits.

## Instalar

1. Baixe o arquivo `ZapSpace-<versão>-setup.exe`. Ainda não há uma versão publicada em Releases: o instalador sai do fluxo **Windows** do GitHub Actions do repositório, no artefato `zapspace-windows-setup` de cada mudança na `main` (fica guardado por 14 dias e pede uma conta do GitHub). Para compilar você mesmo, veja o [README](../README.md#windows).
2. Dê dois cliques nele e siga o instalador. Ele instala só para o seu usuário e não pede senha de administrador.
3. Abra o **ZapSpace** pelo menu Iniciar.

Para remover, use **Configurações › Aplicativos**. As contas continuam guardadas em `%APPDATA%\ZapSpace`. Apague essa pasta para removê-las também.

## Onde fica cada coisa

| O quê | Onde |
|---|---|
| Programa | `%LOCALAPPDATA%\Programs\ZapSpace` |
| Contas e conversas (cifradas) | `%APPDATA%\ZapSpace` |
| Chave que abre as contas | Gerenciador de Credenciais do Windows |
| Modelo de fala da transcrição (baixado quando você pede) | `%APPDATA%\ZapSpace\fala` |
| Registro de erros | `%LOCALAPPDATA%\ZapSpace\Logs\zapspace.log` |

## Diferenças em relação ao Mac

- **Chamadas.** Chamadas de voz e de vídeo funcionam, com a webcam do computador (a embutida do notebook ou uma USB). O vídeo é codificado em H.264, como no Mac. Se a câmera não abrir, o ZapSpace avisa e a ligação segue com voz. O microfone passa pelo mesmo cancelamento de eco, redução de ruído e controle de volume do Mac.
- **Atalhos.** Use **Ctrl** onde o [guia de uso](GUIA.md) diz **⌘**.
- **Vídeos.** Vão como vídeo quando já são MP4 (H.264) e cabem no limite do WhatsApp. Os outros vão como documento. Um vídeo recebido toca dentro da janela, como no Mac.
- **Vídeos em HEVC (H.265).** Alguns celulares gravam nesse formato, e muitos Windows não têm o decodificador. Quando falta, o ZapSpace avisa no lugar do vídeo e você pode salvá-lo; as **Extensões de Vídeo HEVC**, da Microsoft Store, acrescentam o decodificador (podem ser pagas). Os vídeos que o WhatsApp converte ao enviar são H.264 e não precisam delas.
- **Transcrição de áudio.** Funciona como no Mac, com outro motor: o próprio ZapSpace transcreve, com um modelo de fala (Whisper) de 547 MB. Na primeira vez que você pede uma transcrição, ou liga **Transcrever áudios ao chegar** numa conta, ele pergunta se pode baixar esse modelo; depois disso tudo acontece no computador, sem rede. Cada áudio leva alguns segundos (mais num computador antigo) e ocupa perto de 1 GB de memória enquanto é transcrito. Precisa de um processador com AVX2 (de 2013 em diante). Quem já tinha o modelo de uma versão anterior (181 MB) é perguntado de novo: o novo erra a metade, e o antigo é apagado quando ele chega.
- **Documentos recebidos.** O ZapSpace mostra o arquivo selecionado no Explorer, sem abrir. Abrir fica por sua conta.
- **Notificações.** Aparecem como as de qualquer aplicativo do Windows. Quando chega mensagem com a janela em segundo plano, o botão do ZapSpace pisca na barra de tarefas. Cada número pode ter o seu som de mensagem; o som do aviso do Windows fica desligado para não tocar dois.

## Se algo não funcionar

- **A câmera não abre numa chamada de vídeo:** feche outros programas que estejam usando a câmera (navegador, Teams, Zoom). Se o aviso disser que o Windows não deixou usar a câmera, abra **Configurações › Privacidade e segurança › Câmera** (no Windows 10, **Configurações › Privacidade › Câmera**) e ligue o acesso à câmera e o acesso dos aplicativos da área de trabalho.
- **A janela não abre:** o arquivo de registro (`%LOCALAPPDATA%\ZapSpace\Logs\zapspace.log`) costuma dizer o motivo.
