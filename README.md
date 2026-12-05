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
- **Optional translation and summaries.** Translate open messages with Microsoft, Yandex, Azure Translator, DeepL, or an OpenAI-compatible model. Use an OpenAI-compatible model to summarize.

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

1. Choose **添加邮箱** (Add Email) in the sidebar, empty mailbox, or Settings. Enter your email address and choose **继续** (Continue).
2. Review the IMAP and SMTP settings and choose a sign-in method. You can leave the display name blank to use the full address. Pipit Mail saves the account after both logins pass verification.

For a custom domain, Pipit Mail tries DNS service records and common mail server names. Choose **手动设置** (Manual setup) to skip discovery. You can edit any suggested settings in the details step. Enter the IMAP and SMTP hostnames, ports, and TLS or STARTTLS for each, plus a login name if your provider uses a different one. Confirm any server suggested outside your email domain before using it. If your organization uses Google Workspace or Microsoft 365, choose it under **选择服务商** (Select provider).

- **QQ Mail** uses an IMAP/SMTP authorization code. Enable IMAP/SMTP in QQ Mail and generate the code there. **NetEase Mail** uses a client authorization code from the webmail POP/SMTP/IMAP settings. [QQ Mail setup](https://service.mail.qq.com/detail/123/141) · [NetEase authorization codes](https://help.mail.163.com/faqDetail.do?code=d7a5dc8471cd0c0e8b4b8f4f8e49998b374173cfe9171305fa1ce630d7f67ac2f4d4bd43fa3aaee0)
- **Gmail and Google Workspace** use browser OAuth by default. You can choose an app password if 2-Step Verification is enabled and your account and organization allow app passwords. For Workspace, your administrator can control IMAP and OAuth app access. [Google app passwords](https://support.google.com/accounts/answer/185833?hl=en) · [Workspace IMAP settings](https://support.google.com/a/answer/105694?hl=en)
- **Personal Outlook.com**, including Hotmail, Live, and MSN, and **Microsoft 365 work or school** use browser OAuth. Enable IMAP in Outlook.com settings for personal accounts. For work or school accounts, the administrator must allow IMAP and authenticated SMTP for the mailbox. Microsoft Entra security defaults disable SMTP AUTH in Exchange Online. [Outlook.com settings](https://support.microsoft.com/en-us/outlook/pop-imap-and-smtp-settings-for-outlook-com) · [Microsoft 365 SMTP AUTH](https://learn.microsoft.com/en-us/exchange/clients-and-mobile-in-exchange-online/authenticated-client-smtp-submission)
- **iCloud Mail and Yahoo Mail** use app passwords. If an iCloud alias fails, try your primary iCloud address as the login name. [iCloud Mail settings](https://support.apple.com/en-us/102525) · [Yahoo app passwords](https://help.yahoo.com/kb/SLN15241.html)

Pipit Mail supplies default OAuth Client IDs. To use your own, open **高级设置** (Advanced settings) in the account dialog. Google desktop clients may also require the Client Secret. A Microsoft Entra public client needs a `http://127.0.0.1/callback` loopback redirect, delegated Exchange Online IMAP and SMTP permissions, and an app registration whose supported account types include the mailbox you are connecting. [Google desktop OAuth](https://developers.google.com/identity/protocols/oauth2/native-app) · [Microsoft redirect setup](https://learn.microsoft.com/en-us/entra/identity-platform/reply-url#prefer-127001-over-localhost) · [Exchange OAuth permissions](https://learn.microsoft.com/en-us/exchange/client-developer/legacy-protocols/how-to-authenticate-an-imap-pop-smtp-application-by-using-oauth) · [Microsoft account types](https://learn.microsoft.com/en-us/entra/identity-platform/v2-supported-account-types)

</details>

## Data & privacy

Synced mail and the search index live on your device. Passwords, OAuth tokens, and API keys are stored in macOS Keychain or Windows Credential Manager. The reader blocks remote images by default.

Translation and summaries start disabled. In **Settings → 邮件翻译**, choose a translation service and enable translation. Configure Azure Translator or DeepL on that page using your own API Key. **测试连接** sends a fixed sample. Select an OpenAI-compatible model in **模型配置** to use it for translation or enable summaries in **邮件总结**. Invoking an action sends the open message's subject and readable body to the selected service. Attachments and separate address fields are excluded.

## Development

Install Node.js 22.12 or later, stable Rust, and the [Tauri platform prerequisites](https://v2.tauri.app/start/prerequisites/).

```sh
npm ci
npm run tauri dev
```

The desktop shell uses [Tauri](src-tauri), the interface uses [React](src), and the [Rust mail engine](crates/pipit-core) handles sync, storage, search, and rules. Run `npm run test:email-ai` and `cargo test -p pipit-core` for the application tests.

## License

Pipit Mail is available under the [GNU General Public License v3.0](LICENSE).
