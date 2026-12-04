# ZapSpace no Windows

O ZapSpace roda no Windows 10 e no Windows 11, em computadores Intel ou AMD de 64 bits.

## Instalar

1. Baixe o arquivo `ZapSpace-<versão>-setup.exe`.
2. Dê dois cliques nele e siga o instalador. Ele instala só para o seu usuário e não pede senha de administrador.
3. Abra o **ZapSpace** pelo menu Iniciar.

Para remover, use **Configurações › Aplicativos**. As contas continuam guardadas em `%APPDATA%\ZapSpace`. Apague essa pasta para removê-las também.

## Onde fica cada coisa

| O quê | Onde |
|---|---|
| Programa | `%LOCALAPPDATA%\Programs\ZapSpace` |
| Contas e conversas (cifradas) | `%APPDATA%\ZapSpace` |
| Chave que abre as contas | Gerenciador de Credenciais do Windows |
| Registro de erros | `%LOCALAPPDATA%\ZapSpace\Logs\zapspace.log` |

## Diferenças em relação ao Mac

- **Chamadas.** Chamadas de voz e de vídeo funcionam, com a webcam do computador (a embutida do notebook ou uma USB). O vídeo é codificado em H.264, como no Mac. Se a câmera não abrir, o ZapSpace avisa e a ligação segue com voz.
- **Vídeos.** Vão como vídeo quando já são MP4 (H.264) e cabem no limite do WhatsApp. Os outros vão como documento.
- **Notificações.** Aparecem como as de qualquer aplicativo do Windows. Quando chega mensagem com a janela em segundo plano, o botão do ZapSpace pisca na barra de tarefas.

## Se algo não funcionar

- **A câmera não abre numa chamada de vídeo:** feche outros programas que estejam usando a câmera (navegador, Teams, Zoom). Se o aviso disser que o Windows não deixou usar a câmera, abra **Configurações › Privacidade e segurança › Câmera** (no Windows 10, **Configurações › Privacidade › Câmera**) e ligue o acesso à câmera e o acesso dos aplicativos da área de trabalho.
- **A janela não abre:** o arquivo de registro (`%LOCALAPPDATA%\ZapSpace\Logs\zapspace.log`) costuma dizer o motivo.
