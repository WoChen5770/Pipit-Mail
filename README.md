<div align="center">
  <img src="src-tauri/icons/128x128.png" width="80" height="80" alt="">
  <h1>Pipit Mail</h1>
  <p>A lightweight, local-first email client for macOS and Windows.</p>
  <p><a href="#install"><strong>Download</strong></a> · <a href="#development">Build from source</a> · <a href="LICENSE">GPL-3.0</a></p>
</div>

<img src="assets/workspace.webp" alt="Pipit Mail's three-pane workspace with two accounts, a unified inbox, and a message open in the reader">

## A unified inbox, backed by a local archive

- **Multiple accounts.** Bring Gmail, Outlook, QQ Mail, and other IMAP/SMTP accounts into one inbox. Manage folders and find attachments across accounts.
- **Offline search.** Search synced mail locally, including Chinese text, and export original messages as standard `.eml` files.
- **Desktop workflows.** Compose rich-text mail, save drafts and signatures, automate inbox actions with rules, and get native notifications.
- **Optional translation and summaries.** Connect an OpenAI-compatible model and run it on individual messages from the reader.

## Install

Open the latest successful [CI run](https://github.com/WoChen5770/pipit-mail/actions/workflows/ci.yml?query=branch%3Amain), then download and unzip the artifact for your device.

| Platform | Artifact | Installer |
| --- | --- | --- |
| macOS · Apple silicon | `pipit-mail-macos-arm64` | `.dmg` |
| macOS · Intel | `pipit-mail-macos-x64` | `.dmg` |
| Windows · x64 | `pipit-mail-windows-x64` | `.exe` |

CI builds are ad-hoc signed on macOS and unsigned on Windows.

<details>
<summary>Connect a mail account</summary>

- **Gmail** supports an app password or OAuth. OAuth uses Pipit Mail's built-in desktop Client ID by default. To use your own Google desktop client, enter its Client ID and supply its Client Secret if required. [Google desktop OAuth setup](https://developers.google.com/identity/protocols/oauth2/native-app)
- **Outlook** uses Pipit Mail's built-in desktop Client ID by default. To use your own, register a Microsoft Entra public client with the `http://127.0.0.1/callback` loopback redirect and delegated Exchange Online IMAP and SMTP permissions, then enter its Client ID. [Redirect setup](https://learn.microsoft.com/en-us/entra/identity-platform/reply-url#prefer-127001-over-localhost) · [Exchange OAuth permissions](https://learn.microsoft.com/en-us/exchange/client-developer/legacy-protocols/how-to-authenticate-an-imap-pop-smtp-application-by-using-oauth)
- **QQ Mail** uses an IMAP/SMTP authorization code. For other providers, enter the IMAP and SMTP endpoints, encryption modes, and credentials.

</details>

## Data & privacy

Synced mail and the search index live on your device. Passwords, OAuth tokens, and model API keys are stored in macOS Keychain or Windows Credential Manager. The reader blocks remote images by default.

Translation and summaries start disabled. In **Settings → AI 模型**, add an OpenAI-compatible endpoint, select a model, and enable the actions you want. An action sends the selected message's subject and readable body to that endpoint. Attachments and separate address fields are excluded.

## Development

Install Node.js 22.12 or later, stable Rust, and the [Tauri platform prerequisites](https://v2.tauri.app/start/prerequisites/).

```sh
npm ci
npm run tauri dev
```

The desktop shell uses [Tauri](src-tauri), the interface uses [React](src), and the [Rust mail engine](crates/pipit-core) handles sync, storage, search, and rules. Run `npm run test:email-ai` and `cargo test -p pipit-core` for the application tests.

## License

Pipit Mail is available under the [GNU General Public License v3.0](LICENSE).
