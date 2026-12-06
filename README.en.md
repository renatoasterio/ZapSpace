<div align="center">

<img src="crates/zapspace-ui/assets/icon-1024.png" width="112" alt="ZapSpace icon">

# ZapSpace

**Multiple WhatsApp accounts in one native macOS app.**

Your business number, a client's number and your personal one in the same window, in one list or one at a time.
Written in Rust, with no Electron and no browser: it opens fast and uses little memory.

[Português](README.md) · [English](README.en.md)

![macOS](https://img.shields.io/badge/macOS-Apple%20Silicon-000000?logo=apple&logoColor=white)
![Rust](https://img.shields.io/badge/Rust-1.95%2B-B7410E?logo=rust&logoColor=white)
![UI](https://img.shields.io/badge/UI-egui-2E7D6B)
![Tests](https://img.shields.io/badge/tests-470%20offline-2E7D32)
![License](https://img.shields.io/badge/license-MIT-3B82F6)

</div>

![ZapSpace showing three WhatsApp accounts in one window, dark theme](docs/img/zapspace-todas-as-contas.png)

<sub>Every picture on this page comes from the demo mode, with made-up accounts and chats. The interface is in Brazilian Portuguese.</sub>

## What it is

ZapSpace is a WhatsApp client for Mac made for people who answer on more than one number. Instead of one browser per account, or switching profiles all day, every number stays connected at the same time in a single app:

- **All accounts in one list.** Chats from every number appear together, each tagged with its account's name and color. One click narrows the list to a single number.
- **You cannot answer from the wrong number without noticing.** The header says which account you are writing from, the text box repeats it, and your bubbles take the account's color.
- **Native and light.** One Rust process. In demo mode, with three accounts and a chat open, the window uses about 68 MiB of memory and no CPU while idle.
- **Your data stays on your Mac, encrypted.** Messages and keys go into a SQLCipher archive; the master key lives in the macOS Keychain.

## Features

| | |
| --- | --- |
| **Accounts** | Several accounts connected at once, linked by QR code or pairing code; a name and color per account; pause, reconnect, remove |
| **Chats** | Unified list that **shrinks to faces only** (privacy while sharing your screen), All / Unread / Groups filters, unlimited pins, mute, a draft per chat, start a chat from a phone number |
| **Search** | Search the chat list, and **search inside a chat (⌘F)** through its whole history, ignoring accents and case |
| **Messages** | Text, **reply quoting a message** (double-click or drag it to the right), emoji reactions (full searchable list), edit, forward or **delete for everyone, several at once**, **@** mentions in groups (in an attachment's caption too), **send a contact card**, see **who read** a message you sent, clickable links |
| **Media** | Photos, videos, audio and documents, with drag-and-drop and paste; a viewer that **steps through a chat's media with the arrow keys**; a **photo editor** (crop, rotate, draw, arrows, text, blur); a media gallery per chat |
| **Voice and video** | Voice notes recorded from the microphone, with a listen-before-sending step; audio and video play inside the window, and video has **pause and a timeline** to jump to any point |
| **Stickers** | One library for all accounts, make a sticker from any picture, keep the ones you receive |
| **Calls** | Voice and video calls through the Mac's webcam and microphone, one at a time, **group calls included** (up to eight videos side by side) |
| **Status** | See your contacts' status (what you have seen leaves the row), **reply to or like** a status, post a photo, video or text with a link preview, remove what you posted |
| **Settings** | Account privacy (last seen, online, photo, about, groups, read receipts, calls), name, about and blocked contacts |
| **macOS** | Unread badge on the Dock, menu bar item, system notifications that open the chat when clicked |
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
</table>

![ZapSpace in the futuristic theme](docs/img/zapspace-tema-futurista.png)

<sub>Futuristic theme, with lights drifting behind the messages</sub>

## Read this before linking a number

ZapSpace talks to WhatsApp through [`whatsapp-rust`](https://crates.io/crates/whatsapp-rust), an **unofficial** client library. WhatsApp may restrict or ban numbers that use unofficial clients, and this project has no control over that.

- Start with a number you can afford to risk, not your business one.
- ZapSpace only sends what **you** type. There is no bulk sending and no automation, and there should never be.
- If your work cannot take that risk, use the official API (WhatsApp Business Platform).

ZapSpace is an independent project. It is not affiliated with, endorsed by or maintained by WhatsApp or Meta. "WhatsApp" is a trademark of its owners.

## Try it in a minute, without any account

Demo mode opens the window with three made-up accounts, fake history and messages arriving. It uses no network and does not touch your data.

```bash
cargo run --release -p zapspace-ui -- --demo
```

The first build takes a few minutes.

## Install

There is no prebuilt installer yet: the app is built on your Mac. It was developed and used on Apple Silicon Macs; Intel Macs are untested.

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

### Link a number

Open ZapSpace, click **Adicionar**, give the account a name and a color, and scan the QR code with your phone: WhatsApp > Settings > Linked devices > Link a device. You can also type a pairing code on the phone instead.

The first time, macOS creates a **"ZapSpace"** item in the Keychain and may ask for permission. Data is kept in `~/Library/Application Support/ZapSpace`.

## Shortcuts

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

- Everything written to disk is encrypted with SQLCipher: messages, contacts, profile pictures and the linked device's keys. The master key is kept in the macOS Keychain, and each account uses a derived key.
- The app **refuses to write** if the SQLite it was built with is not SQLCipher, rather than silently storing plain text.
- Logs never contain message text. They live in `~/Library/Logs/ZapSpace/zapspace.log`, readable only by your user.
- No telemetry and no project server: the app talks to WhatsApp and, when you ask for a link preview, to the linked site.

To report a security problem, see [SECURITY.md](SECURITY.md).

## What has not been verified yet

The author uses the app with real accounts every day, but not everything has been through that test:

- **Voice calls** work with a real account. **Video** calls connect with a real account; the fix for the rotation of the received picture and sending at 30 frames per second have not been checked on a real call yet. **Group calls** were tested only against the simulation, never with a real account. The microphone's sound goes through echo cancellation, noise suppression and level control (WebRTC's voice processing, in Rust); how well it works on a real call over loudspeakers still has to be checked.
- **Quoted replies**, **replying to a status** and **clicking a notification** were tested only against the simulation. A quoted reply is text only: an attachment still goes out without the quote. Liking a status sends a 💚 reply in the chat with that person, not WhatsApp's own like, which the library does not offer yet.
- **Sending a contact card**, **mentions in an attachment's caption**, **message info** (who read it), the **admins-only group** notice and clearing **unread when you answer from the phone** were tested only against the simulation.
- The **account settings** (privacy, blocked contacts, name and about) were tested only against the simulation. Deleting a chat on WhatsApp works with a real account.
- **Intel Macs** and older macOS versions are untested.
- Search inside a chat matches whole words or the start of the last word, not text in the middle of a word.

## How it is built

A Cargo workspace of eight crates. The engine does not depend on the interface, and everything is tested against an in-memory fake WhatsApp, with no network.

| Crate | Role |
| --- | --- |
| `zapspace-model` | Domain types: account, chat, message |
| `zapspace-store` | One account's encrypted archive: SQLCipher, full-text search (FTS5), outbox, stickers |
| `zapspace-wa` | The boundary with WhatsApp: the `Backend` trait, a fake WhatsApp for tests and the `whatsapp-rust` adapter |
| `zapspace-core` | The engine: accounts, connection supervision, notifications, keys |
| `zapspace-media` | Prepares attachments: photos, video, audio, thumbnails, stickers |
| `zapspace-editor` | The photo editor, without an interface |
| `zapspace-cli` | The `zapspace` command line tool (demo, link, run) |
| `zapspace-ui` | The window, drawn with egui |

The in-depth documents are in Portuguese: [architecture](docs/ARQUITETURA.md), [media](docs/MIDIA.md) and the [user guide](docs/GUIA.md).

## Development

```bash
cargo test --workspace
```

```bash
cargo clippy --workspace --all-targets
```

About 470 tests, all without network and without a window. `cargo build` without `-p zapspace-ui` leaves the window out and builds just the engine in seconds. The development `target/` directory takes several GB.

Want to contribute? Read [CONTRIBUTING.md](CONTRIBUTING.md).

## License

[MIT](LICENSE). Dependencies carry their own licenses.
