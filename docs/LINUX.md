# ZapSpace no Linux

O ZapSpace roda no Ubuntu 22.04 ou mais novo, no Debian 12 e no Linux Mint 21 ou mais novo, em computadores Intel ou AMD de 64 bits (x86_64). Funciona com GNOME ou KDE, no Wayland ou no X11.

## Instalar

1. Baixe o arquivo `zapspace_<versão>_amd64.deb`. Ainda não há uma versão publicada em Releases: o pacote sai do fluxo **Linux** do GitHub Actions do repositório, no artefato `zapspace-linux-deb` de cada mudança na `main` (fica guardado por 14 dias e pede uma conta do GitHub). Para compilar você mesmo, veja o [README](../README.md#linux).
2. Dê dois cliques nele e escolha **Instalar**. Pelo terminal, o comando é este:

   ```bash
   sudo apt install ./zapspace_*_amd64.deb
   ```

3. Abra o **ZapSpace** pelo menu de aplicativos. Para deixá-lo na dock, clique com o botão direito no ícone e escolha **Adicionar aos favoritos**.

Para remover, use `sudo apt remove zapspace`. As contas continuam guardadas em `~/.local/share/zapspace`. Apague essa pasta para removê-las também.

## Onde fica cada coisa

| O quê | Onde |
|---|---|
| Contas e conversas (cifradas) | `~/.local/share/zapspace` |
| Chave que abre as contas | Chaveiro da sessão: "Senhas e chaves" no GNOME, KWallet no KDE |
| Modelo de fala da transcrição (baixado quando você pede) | `~/.local/share/zapspace/fala` |
| Registro de erros | `~/.local/state/zapspace/zapspace.log` |

A chave fica no chaveiro do sistema, e não junto com as conversas. Sem o chaveiro, o ZapSpace não consegue abrir as contas. No Ubuntu, o chaveiro já vem instalado e abre sozinho quando você entra na sessão.

## Diferenças em relação ao Mac

- **Vídeos.** Vão como vídeo quando já são MP4 (H.264) e cabem no limite do WhatsApp. Os outros vão como documento. Um vídeo recebido abre no player do sistema.
- **Áudios.** MP3, M4A e AAC vão como estão, e um WAV vira áudio do WhatsApp. Outros formatos vão como documento.
- **Transcrição de áudio.** Funciona como no Mac, com outro motor: o próprio ZapSpace transcreve, com um modelo de fala (Whisper) de 547 MB. Na primeira vez que você pede uma transcrição, ou liga **Transcrever áudios ao chegar** numa conta, ele pergunta se pode baixar esse modelo; depois disso tudo acontece no computador, sem rede. Cada áudio leva alguns segundos (mais num computador antigo) e ocupa perto de 1 GB de memória enquanto é transcrito. Precisa de um processador com AVX2 (de 2013 em diante). Quem já tinha o modelo de uma versão anterior (181 MB) é perguntado de novo: o novo erra a metade, e o antigo é apagado quando ele chega.
- **Documentos recebidos.** O ZapSpace mostra o arquivo selecionado no gerenciador de arquivos, sem abrir. Abrir fica por sua conta.
- **Chamadas.** Chamadas de voz e de vídeo funcionam, com a webcam do computador (a embutida do notebook ou uma USB). O vídeo é codificado em H.264, como no Mac. Se a câmera não abrir, o ZapSpace avisa e a ligação segue com voz. O microfone passa pelo mesmo cancelamento de eco, redução de ruído e controle de volume do Mac.
- **Atalhos.** Use **Ctrl** onde o [guia de uso](GUIA.md) diz **⌘**.
- **Notificações.** Aparecem como as de qualquer aplicativo, e clicar numa delas abre a conversa. Na dock do Ubuntu, o ícone mostra quantas conversas têm mensagem não lida.
- **Escolher arquivos e salvar.** A janela de escolher anexos e a de **Salvar como…** usam o `zenity`, que vem no Ubuntu (no KDE, o `kdialog`). Se ela não abrir, instale o zenity com `sudo apt install zenity`.

## Se algo não funcionar

- **A câmera não abre numa chamada de vídeo:** feche outros programas que estejam usando a câmera (navegador, Zoom). Se o aviso disser que o sistema não deixou abrir a câmera, rode `sudo usermod -aG video $USER` e entre de novo na sessão.
- **"Não consegui abrir o ZapSpace" com erro de chaveiro:** confira se o aplicativo "Senhas e chaves" (`seahorse`) mostra um chaveiro "Login" desbloqueado.
- **A janela não abre:** rode `zapspace` no terminal para ver a mensagem. O arquivo de registro também ajuda: `~/.local/state/zapspace/zapspace.log`.
