<div align="center">

<img src="crates/zapspace-ui/assets/icon-1024.png" width="112" alt="ZapSpace icon">

# ZapSpace

**WhatsApp and Telegram, with multiple accounts, in one native app for macOS, Windows and Linux.**

Your business number, a client's number, your personal one and your Telegram account in the same window, in one list or one at a time.
Written in Rust, with no Electron and no browser: it opens fast and uses little memory.

[Português](README.md) · [English](README.en.md)

![macOS](https://img.shields.io/badge/macOS-Apple%20Silicon-000000?logo=apple&logoColor=white)
![Windows](https://img.shields.io/badge/Windows-10%20and%2011%20(x64)-0078D4)
![Linux](https://img.shields.io/badge/Linux-Ubuntu%20·%20Debian%20·%20Mint%20(x86__64)-E95420?logo=linux&logoColor=white)
![Rust](https://img.shields.io/badge/Rust-1.95%2B-B7410E?logo=rust&logoColor=white)
![UI](https://img.shields.io/badge/UI-egui-2E7D6B)
![Tests](https://img.shields.io/badge/tests-530%20offline-2E7D32)
![License](https://img.shields.io/badge/license-MIT-3B82F6)

</div>

![ZapSpace showing three WhatsApp numbers and a Telegram account in one window, dark theme, with a Telegram chat open](docs/img/zapspace-todas-as-contas.png)

<sub>Every picture on this page comes from the demo mode, with made-up accounts and chats. The interface is in Brazilian Portuguese.</sub>

## What it is

ZapSpace is a desktop WhatsApp and Telegram client (macOS, Windows and Linux) made for people who answer on more than one number and on more than one service. Instead of one browser per account, one app per service, or switching profiles all day, every account stays connected at the same time in a single app:

- **WhatsApp and Telegram side by side.** Several WhatsApp numbers, each linked as a linked device, and personal Telegram accounts, through the Telegram API: private chats, groups, channels and bots in the same list, with voice and video calls on both. Each account carries the logo of its service. What comes in from Telegram and what stays out is in [Telegram](docs/TELEGRAM.md) (in Portuguese).
- **All accounts in one list.** Chats from every account appear together, each tagged with its account's name and color. One click narrows the list to a single account.
- **You cannot answer from the wrong number without noticing.** The header says which account you are writing from, the text box repeats it, and your bubbles take the account's color.
- **Native and light.** One Rust process. In demo mode, with three accounts and a chat open, the window uses about 68 MiB of memory and no CPU while idle.
- **Your data stays on your computer, encrypted.** Messages and keys go into a SQLCipher archive; the master key lives in the system's keyring (macOS Keychain, Windows Credential Manager, the session keyring on Linux).
- **The same app on all three systems.** The window and the engine are the same; only what belongs to the system changes (notifications, keyring, camera, installer). The differences are in [Platforms](#platforms).

## Features

| | |
| --- | --- |
| **Accounts** | Several **WhatsApp and Telegram** accounts connected at once, each with the logo of its service; a name, a color and a **message sound** per account; pause, reconnect, remove |
| **WhatsApp** | Several **WhatsApp numbers**, each linked as a linked device, by QR code or pairing code: chats, groups, **status**, stickers, **group calls**, **communities**, **group management** (members with their photos, add and remove people, name and description), catalog products as a card in the chat and, on a business account, **the company's own catalog**, notices from stores and companies and the account's **privacy settings** |
| **Telegram** | **Personal Telegram accounts**, through the Telegram API: sign in by QR code or by phone number, code and password; private chats, groups, groups with topics (each topic a chat of its own), **channels** (with view counts and sponsored messages) and **bots** (buttons, reply keyboard and commands); history on demand; **voice and video calls** with one person; a list without the "joined Telegram" notices or deleted accounts. What stays out and the step by step are in [Telegram](docs/TELEGRAM.md) (in Portuguese) |
| **Chats** | Unified list that **shrinks to faces only** (privacy while sharing your screen), All / Unread / Groups / Communities filters, **Telegram folders and WhatsApp lists** (kept in sync with the phone), unlimited pins, mute, a draft per chat, start a chat from a phone number or, on Telegram, from a @username; **wa.me and t.me links** open the chat in ZapSpace; a **right-click menu** on the list (mark as read, pin, mute, info, delete) and, on a group, **leave and delete the group** |
| **Search** | Search the chat list, and **search inside a chat (⌘F)** through its whole history, ignoring accents and case |
| **Messages** | Text **with formatting** (bold, italic, strikethrough, code, lists and quotes, with WhatsApp's signs or ⌘B, ⌘I and ⌘⇧X), **reply quoting a message** (double-click or drag it to the right), **reply privately** to a message of a group, emoji reactions (full searchable list), edit, forward or **delete for everyone, several at once**, **@** mentions in groups (in an attachment's caption too), **send a contact card**, see **who read** a message you sent, clickable links; **notices from stores and companies** (order, shipping, tracking, with the links of their buttons) and the company's verified name in place of its number |
| **Media** | Photos, videos, audio and documents, with drag-and-drop and paste; a viewer that **steps through a chat's media with the arrow keys** and, on a right click, does with the open picture **what the message's menu does** (react, reply, forward, go to the message, delete), besides copying, saving and **editing** it; a **photo editor** (crop, rotate, draw, arrows, text, blur); a media gallery per chat |
| **Voice and video** | Voice notes recorded from the microphone, with a listen-before-sending step; audio and video play inside the window, and video has **pause and a timeline** to jump to any point; **audio transcription** in Brazilian Portuguese and English, done on the computer itself, on macOS, Windows and Linux, to read what you cannot listen to; per account, it can be **automatic on arrival** |
| **Stickers** | One library for all accounts, make a sticker from any picture, keep the ones you receive, and the **favourites of WhatsApp on the phone** arrive by themselves |
| **Calls** | Voice and video calls through the computer's webcam and microphone, one at a time, on WhatsApp and on Telegram; on WhatsApp, **group calls too** (up to eight videos side by side); a **call history** per account, with missed calls standing out and a button to call back; **echo cancellation**, noise suppression and level control on the microphone |
| **Status** | On WhatsApp: see your contacts' status (what you have seen leaves the row), **reply to or like** a status, post a photo, video or text with a link preview, remove what you posted |
| **Settings** | On WhatsApp: account privacy (last seen, online, photo, about, groups, read receipts, calls), name, about and blocked contacts, with their photo, name and number |
| **In the system** | System notifications on all three; on macOS, an unread badge on the Dock and a menu bar item; on Windows, the taskbar button flashes; on Linux, an unread count on the Ubuntu dock |
| **Themes** | Light, dark, follow the system, and a **futuristic** one with animated neon lights |

<table>
<tr>
<td width="50%"><img src="docs/img/zapspace-busca-na-conversa.png" alt="Searching for text inside a chat with ⌘F"></td>
<td width="50%"><img src="docs/img/zapspace-tema-claro.png" alt="A chat open in the light theme"></td>
</tr>
<tr>
<td align="center"><sub>Search inside a chat with ⌘F</sub></td>
<td align="center"><sub>Light theme, answering from the business account</sub></td>
</tr>
<tr>
<td width="50%"><img src="docs/img/zapspace-telegram-canal.png" alt="A Telegram channel open, with the view count of each post and a sponsored message"></td>
<td width="50%"><img src="docs/img/zapspace-telegram-bot.png" alt="A chat with a Telegram bot, with the buttons under the message and the reply keyboard"></td>
</tr>
<tr>
<td align="center"><sub>A Telegram channel, with view counts and the sponsored message</sub></td>
<td align="center"><sub>A Telegram bot, with its buttons and reply keyboard</sub></td>
</tr>
</table>

![ZapSpace in the futuristic theme](docs/img/zapspace-tema-futurista.png)

<sub>Futuristic theme, with lights drifting behind the messages</sub>

## Platforms

| System | Where it runs | How to install | Details |
| --- | --- | --- | --- |
| **macOS** | Apple Silicon (Intel is untested) | Built on your Mac with `scripts/package-macos.sh` | [Install](#install) |
| **Windows** | Windows 10 and 11, 64-bit Intel or AMD | Installer `ZapSpace-<version>-setup.exe`, for your user only, no administrator password | [docs/WINDOWS.md](docs/WINDOWS.md) (in Portuguese) |
| **Linux** | Ubuntu 22.04+, Debian 12, Linux Mint 21+, x86_64, GNOME or KDE, Wayland or X11 | Package `zapspace_<version>_amd64.deb` | [docs/LINUX.md](docs/LINUX.md) (in Portuguese) |

The Mac is where the app started and is the most complete. What changes on the others:

| | macOS | Windows | Linux |
| --- | --- | --- | --- |
| **Key of the accounts** | Keychain | Credential Manager | Session keyring (GNOME "Passwords and Keys", KWallet) |
| **Voice and video calls** | Yes | Yes | Yes |
| **Camera and H.264 of calls** | AVFoundation and VideoToolbox | `zapspace-webcam` helper (Media Foundation and OpenH264) | `zapspace-webcam` helper (Video4Linux2 and OpenH264) |
| **Sending a video** | Converted to WhatsApp's format | Goes as a video when it is already MP4 (H.264) and fits the limit; otherwise as a document | Same as Windows |
| **A video received** | Plays inside the window | Plays inside the window | Opens in the system's player |
| **Audio transcription** | Speech recognition of macOS 26 or later; on an earlier macOS, as on Windows | `zapspace-whisper` helper (whisper.cpp), with a 547 MB speech model downloaded once | Same as Windows |
| **Notifications** | ZapSpace's own; a click opens the chat | Windows'; the taskbar button flashes | The system's; a click opens the chat |
| **Shortcuts** | **⌘** | **Ctrl** in place of **⌘** | **Ctrl** in place of **⌘** |

## Read this before connecting an account

ZapSpace talks to WhatsApp through [`whatsapp-rust`](https://crates.io/crates/whatsapp-rust), an **unofficial** client library. WhatsApp may restrict or ban numbers that use unofficial clients, and this project has no control over that.

- Start with a number you can afford to risk, not your business one.
- ZapSpace only sends what **you** type. There is no bulk sending and no automation, and there should never be.
- If your work cannot take that risk, use the official API (WhatsApp Business Platform).

A Telegram account uses the **Telegram API**, with the project's own application values (`api_id` and `api_hash`), which come with the installers. There too ZapSpace is a third-party client, and Telegram may restrict accounts that sign in through one. Details are in [Telegram](docs/TELEGRAM.md) (in Portuguese).

ZapSpace is an independent project. It is not affiliated with, endorsed by or maintained by WhatsApp, Meta or Telegram. "WhatsApp" and "Telegram" are trademarks of their owners.

## Try it in a minute, without any account

Demo mode opens the window with four made-up accounts (three WhatsApp numbers and a Telegram account), fake history and messages arriving. It uses no network and does not touch your data.

```bash
cargo run --release -p zapspace-ui -- --demo
```

The first build takes a few minutes.

## Install

The installers of each version are on the [Releases](https://github.com/renatoasterio/ZapSpace/releases/latest) page: the `.dmg` for macOS, the `-setup.exe` for Windows and the `.deb` for Linux. The [ZapSpace page](https://renatoasterio.github.io/ZapSpace/) (in Portuguese) leads straight to the one for your system. You can also build it, as described below.

None of the installers is signed yet. On macOS, the first time, the system says it could not verify the app: open System Settings, Privacy & Security, and click "Open Anyway". On Windows, if SmartScreen shows up, click "More info" and then "Run anyway".

### macOS

It was developed and used on Apple Silicon Macs; Intel Macs are untested.

You need:

- macOS with the Xcode command line tools (`xcode-select --install`)
- [Rust](https://rustup.rs) 1.95 or newer
- CMake (`brew install cmake`)

After cloning the repository, inside its folder:

```bash
cargo fetch
```

```bash
scripts/package-macos.sh --install
```

The first command downloads the dependencies; the second builds, assembles `ZapSpace.app` and copies it to `/Applications` (it never overwrites an app that is already there). The bundle is signed only for the Mac that built it.

### Windows

The installer `ZapSpace-<version>-setup.exe` comes out of the **Windows** workflow on GitHub Actions, as the artifact `zapspace-windows-setup` (kept for 14 days; downloading it needs a GitHub account). Double-click it and open ZapSpace from the Start menu. The steps, the folders and what to do when something fails are in [docs/WINDOWS.md](docs/WINDOWS.md) (in Portuguese).

To build it: Rust 1.95 or newer with the Visual Studio build tools (MSVC), CMake, Perl and LLVM (`winget install LLVM.LLVM`; audio transcription uses its `libclang` while building).

```bash
cargo build --release --locked -p zapspace-ui -p zapspace-webcam -p zapspace-player -p zapspace-whisper
```

The installer is put together by Inno Setup from `packaging/windows/ZapSpace.iss`, the way `.github/workflows/windows.yml` does it.

### Linux

The package `zapspace_<version>_amd64.deb` comes out of the **Linux** workflow on GitHub Actions, as the artifact `zapspace-linux-deb` (also for 14 days).

```bash
sudo apt install ./zapspace_*_amd64.deb
```

The steps, the folders and what to do when something fails are in [docs/LINUX.md](docs/LINUX.md) (in Portuguese).

To build it on Ubuntu or Debian, install Rust 1.95 or newer, CMake and these packages:

```bash
sudo apt install pkg-config libdbus-1-dev libasound2-dev libxkbcommon-dev libwayland-dev libx11-dev libxcursor-dev libxrandr-dev libxi-dev nasm libclang-dev
```

```bash
cargo build --release --locked -p zapspace-ui -p zapspace-webcam -p zapspace-whisper
```

```bash
packaging/linux/build-deb.sh 1.5.0 target/release target/installer
```

### Link a WhatsApp number

Open ZapSpace, click **Adicionar**, pick **WhatsApp** (it is already selected), give the account a name and a color, and scan the QR code with your phone: WhatsApp > Settings > Linked devices > Link a device. You can also type a pairing code on the phone instead.

### Connect a Telegram account

Click **Adicionar**, pick **Telegram**, give the account a name and a color, and scan the QR code with your phone (Telegram > Settings > Devices > Link Desktop Device), or sign in with your phone number, the code and, if the account has one, the two-step verification password. The step by step is in [Telegram](docs/TELEGRAM.md) (in Portuguese).

### Where the data lives

The first time, macOS creates a **"ZapSpace"** item in the Keychain and may ask for permission. Data is kept in:

| System | Accounts and chats (encrypted) | Log |
| --- | --- | --- |
| macOS | `~/Library/Application Support/ZapSpace` | `~/Library/Logs/ZapSpace/zapspace.log` |
| Windows | `%APPDATA%\ZapSpace` | `%LOCALAPPDATA%\ZapSpace\Logs\zapspace.log` |
| Linux | `~/.local/share/zapspace` | `~/.local/state/zapspace/zapspace.log` |

## Updates

ZapSpace checks by itself whether a new version is out: shortly after it opens and once a day, on the project's Releases page. When there is one, a band at the top of the window names the version and asks. **Nothing is downloaded before you click Atualizar (Update).** **Agora não** (Not now) takes the notice away and does not ask again about that version; **Novidades** opens the release notes in the browser. To check right away: **Contas** > **Procurar atualização**.

The downloaded file is checked against the size and the SHA-256 that GitHub reports for the release before anything is installed. Then each system does what can be done without asking for a password:

| System | What Update does |
| --- | --- |
| macOS | Downloads the `.dmg`, replaces `ZapSpace.app` where it is and opens ZapSpace again. If the app is in a folder that cannot be written to, the `.dmg` is opened for you to drag. |
| Windows | Downloads the installer, closes ZapSpace, installs (no administrator, with the installer's progress bar) and opens it again. |
| Linux | Downloads the `.deb` to the Downloads folder and opens it with the system's installer, which asks for your password. The band also shows the `sudo apt install` command for the terminal. |

Accounts and chats are not touched. On macOS, since the app is not yet signed with an Apple certificate, the system may ask again for the microphone, camera and Keychain permissions after an update.

## Shortcuts

On Windows and Linux, use **Ctrl** where the table says **⌘**.

| Shortcut | What it does |
| --- | --- |
| **⌘0** | All accounts |
| **⌘1** to **⌘9** | One account |
| **Ctrl+Tab** | Cycle through the lists |
| **⌘F** | Search inside the open chat |
| **⌘⇧F** | Search the chat list |
| **Enter** / **Shift+Enter** | Send / new line |
| **⌘V** | Paste a picture as an attachment |
| **Esc** | Close the search, leave the text box or close the chat |

## Privacy and security

- Everything written to disk is encrypted with SQLCipher: messages, contacts, profile pictures, the keys of the device linked to WhatsApp and the Telegram session. The master key is kept in the system's keyring (macOS Keychain, Windows Credential Manager, the session keyring on Linux), and each account uses a derived key.
- The app **refuses to write** if the SQLite it was built with is not SQLCipher, rather than silently storing plain text.
- Logs never contain message text. On the Mac they live in `~/Library/Logs/ZapSpace/zapspace.log`, readable only by your user; the Windows and Linux paths are in the table under [Where the data lives](#where-the-data-lives).
- No telemetry and no project server: the app talks to WhatsApp, to Telegram when one of its accounts is connected and, when you ask for a link preview, to the linked site.
- For a Telegram account, the session is stored encrypted on the computer and is only ever sent to Telegram. Telegram messages live on Telegram's servers and are not end-to-end encrypted; secret chats are not supported. There is no option to hide read marks, typing or presence on a Telegram account, because the API terms forbid it.

To report a security problem, see [SECURITY.md](SECURITY.md).

## What has not been verified yet

The author uses the app with real accounts every day, on the Mac, but not everything has been through that test:

- **Windows and Linux.** What is checked is what continuous integration runs on every change: the build, every test, `clippy` with no warnings, the installer installed on a clean machine and the camera helper with made-up pictures (on Linux, also with the kernel's test camera and a real keyring). Use with a real account on those systems is not on record here the way the Mac's is.
- **Telegram calls**: voice and video (in VP8, for a phone that takes no H.264) were checked on a real call against the official app, through the prototype; inside ZapSpace, only by the tests. They do not use Telegram's relay servers yet.
- **Voice calls** work with a real account. **Video** calls connect with a real account; the fix for the rotation of the received picture and sending at 30 frames per second have not been checked on a real call yet. **Group calls** were tested only against the simulation, never with a real account. The microphone's sound goes through echo cancellation, noise suppression and level control (WebRTC's voice processing, in Rust), checked on a real call on the Mac; on Windows and Linux the same code has not been heard on a call yet.
- **Quoted replies**, **replying privately**, **replying to a status** and **clicking a notification** were tested only against the simulation. A quoted reply is text only: an attachment still goes out without the quote. Liking a status sends a 💚 reply in the chat with that person, not WhatsApp's own like, which the library does not offer yet.
- The **right-click menu** of the list, **leave and delete a group** and the **sound per number** were checked on the Mac with a real account.
- **Sending a contact card**, **mentions in an attachment's caption**, **message info** (who read it), the **admins-only group** notice and clearing **unread when you answer from the phone** were tested only against the simulation.
- The **account settings** (privacy, blocked contacts, name and about) were tested only against the simulation. Deleting a chat on WhatsApp works with a real account.
- **Group management**, **communities**, **product cards** and the **call history** were tested only against the simulation. The **business account's own catalog** has not been read from a real account yet, and the history still has to show that the phone sends older calls.
- The **open picture's menu** (react, reply, go to the message, edit and delete) was checked in demo mode; editing a received picture and sending it has not been done with a real account yet.
- **Telegram** was tested against a simulated service. With a real account, only the prototype that came before the adapter has run, with the same library. The list of what to check when you link your first account is in [Telegram](docs/TELEGRAM.md) (in Portuguese).
- **Intel Macs** and older macOS versions are untested.
- Search inside a chat matches whole words or the start of the last word, not text in the middle of a word.

## How it is built

A Cargo workspace of ten crates. The engine does not depend on the interface, and everything is tested against an in-memory fake WhatsApp and a fake Telegram, with no network. The same code builds on all three systems; what belongs to each one sits behind `cfg`.

| Crate | Role |
| --- | --- |
| `zapspace-model` | Domain types: account, chat, message |
| `zapspace-store` | One account's encrypted archive: SQLCipher, full-text search (FTS5), outbox, stickers |
| `zapspace-wa` | The boundary with WhatsApp: the `Backend` trait, a fake WhatsApp for tests and the `whatsapp-rust` adapter |
| `zapspace-tg` | A Telegram account, through the Telegram API (the `grammers` library): the same `Backend` trait, with its session in SQLCipher |
| `zapspace-core` | The engine: accounts, connection supervision, notifications, keys |
| `zapspace-media` | Prepares attachments: photos, video, audio, thumbnails, stickers |
| `zapspace-editor` | The photo editor, without an interface |
| `zapspace-cli` | The `zapspace` command line tool (demo, link, link --telegram, run) |
| `zapspace-ui` | The window, drawn with egui |
| `zapspace-webcam` | Helper for video calls on Windows and Linux: opens the webcam and encodes and decodes H.264 |
| `zapspace-player` | Helper that plays received videos on Windows, with the decoders of the system (Media Foundation) |
| `zapspace-whisper` | Helper for audio transcription on Windows, on Linux and on Macs older than macOS 26: whisper.cpp, on the computer itself |

The in-depth documents are in Portuguese: [architecture](docs/ARQUITETURA.md), [media](docs/MIDIA.md) and the [user guide](docs/GUIA.md).

## Development

```bash
cargo test --workspace
```

```bash
cargo clippy --workspace --all-targets
```

About 530 tests, all without network and without a window. On every change to `main`, GitHub Actions builds, tests, runs `clippy` with warnings as errors and makes the installer on Windows (`.github/workflows/windows.yml`) and on Ubuntu 22.04 (`.github/workflows/linux.yml`). `cargo build` without `-p zapspace-ui` leaves the window out and builds just the engine in seconds. The development `target/` directory takes several GB.

Want to contribute? Read [CONTRIBUTING.md](CONTRIBUTING.md).

## License

[MIT](LICENSE). Dependencies carry their own licenses.
