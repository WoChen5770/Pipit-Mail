<div align="center">

<img src="assets/pipit.svg" width="84" height="84" alt="PipitMail" />

<h1>PipitMail</h1>

<p><strong>A calm, local-first desktop mail client — read your inbox like a daily Mail Digest.</strong></p>

<p>
  <strong>English</strong> · <a href="README.zh-CN.md">简体中文</a>
</p>

<p>
  <a href="https://github.com/WoChen5770/PipitMail/actions/workflows/ci.yml?query=branch%3Amain"><img src="https://img.shields.io/github/actions/workflow/status/WoChen5770/PipitMail/ci.yml?branch=main&style=flat-square&label=CI&color=236455" alt="CI" /></a>
  <a href="https://github.com/WoChen5770/PipitMail/stargazers"><img src="https://img.shields.io/github/stars/WoChen5770/PipitMail?style=flat-square&label=Stars&color=236455" alt="GitHub Stars" /></a>
  <a href="https://github.com/WoChen5770/PipitMail/commits/main"><img src="https://img.shields.io/github/last-commit/WoChen5770/PipitMail?style=flat-square&label=Updated&color=475569" alt="Last Commit" /></a>
  <img src="https://img.shields.io/badge/Platform-macOS%20%7C%20Windows-475569?style=flat-square" alt="Platform: macOS | Windows" />
  <a href="LICENSE"><img src="https://img.shields.io/github/license/WoChen5770/PipitMail?style=flat-square&label=License&color=b85332" alt="GPL-3.0 License" /></a>
</p>

<p>
  <a href="#mail-digest">Mail Digest</a> ·
  <a href="#highlights">Highlights</a> ·
  <a href="#install">Download</a> ·
  <a href="#privacy--security">Privacy</a> ·
  <a href="#development">Development</a> ·
  <a href="https://pipit.jaycq.com/">Website</a>
</p>

<br />

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/digest-dark.jpg" />
  <source media="(prefers-color-scheme: light)" srcset="assets/digest.jpg" />
  <img src="assets/digest.jpg" alt="PipitMail's Mail Digest workspace with categorized Daily Mail Digest overview and actionable summary cards" width="100%" />
</picture>

</div>

<br />

## Mail Digest

Stop triaging dozens of threads one by one. **Mail Digest** is PipitMail's flagship workspace—distilling your inbox into a structured briefing you can scan in seconds.

- **Structured daily briefings** — Filter by *Today*, *Past 3 Days*, *Past 7 Days*, or a custom date range, then generate a categorized **Daily Mail Digest** across *Important*, *Personal*, *Notifications*, and *Newsletters*.
- **One-click action** — Extract deadlines automatically, turn any digest card into a tracked **Todo** with reminders, jump straight to the original email, or bulk-mark categories as read.
- **On-demand & privacy-first** — Works with any OpenAI-compatible model (cloud or local). **Privacy Mode** is enabled by default to redact sensitive fields locally before requests leave your device, and restores them locally on arrival.

<br />

## Highlights

| | |
| --- | --- |
| **Unified Multi-Account Inbox**<br/>Bring Gmail, Google Workspace, Outlook.com, Microsoft 365, QQ Mail, NetEase, iCloud, Yahoo, and custom IMAP/SMTP accounts into one workspace with automatic DNS server discovery and alias support. | **Offline Full-Text Search**<br/>Synced mail and indexes live locally in SQLite + Zstd and Tantivy with Chinese & English tokenization (`jieba-rs`). Search instantly offline and export any message as standard `.eml`. |
| **Thoughtful Desktop Workflows**<br/>Rich-text composer with autosave drafts, per-account signatures, **Undo Send**, pre-send safety checks, inbox automation rules, built-in **Todos**, **Contacts**, and a unified **Attachments Hub**. | **Crafted Interface & Translation**<br/>Four distinct visual themes (*Quiet Paper*, *Warm Editorial*, *Floating Island*, *Obsidian Precision*), instant English/Chinese UI switching, and on-demand translation via Microsoft, Yandex, Azure, DeepL, or an AI model. |

<br />

<img src="assets/workspace.jpg" alt="PipitMail three-pane workspace showing inbox, account sidebar, and message reader" width="100%" />

<br />

<table>
  <tr>
    <td width="50%" align="center">
      <img src="assets/workspace-dark.jpg" alt="Obsidian Precision dark theme" />
      <br />
      <sub><strong>Obsidian Precision</strong> — Low-glare dark workspace</sub>
    </td>
    <td width="50%" align="center">
      <img src="assets/themes.jpg" alt="Four curated themes and bilingual interface settings" />
      <br />
      <sub><strong>Four Curated Themes</strong> — Instant theme & language switching</sub>
    </td>
  </tr>
</table>

<br />

## Install

Download the latest installer for your platform from [GitHub Releases](https://github.com/WoChen5770/PipitMail/releases/latest).

The application is named `PipitMail.exe` on Windows and `PipitMail.app` on macOS. Release filenames retain the version and architecture convention: `PipitMail_<version>_x64-setup.exe`, `PipitMail_<version>_aarch64.dmg`, and `PipitMail_<version>_x64.dmg`.

| Platform | Package |
| --- | --- |
| macOS · Apple Silicon | `.dmg` |
| macOS · Intel | `.dmg` |
| Windows · x64 | `.exe` |

Enable **Launch at Startup** under **Settings → Sync & Notifications** to start PipitMail automatically when you sign in. Turn the switch off to remove it from startup. Startup is disabled by default.

> [!NOTE]
> macOS builds are ad-hoc signed and not notarized: on first launch, right-click PipitMail and choose **Open**, or allow it in **System Settings → Privacy & Security**. Windows builds are unsigned, so SmartScreen may show a warning.

### Automatic updates

PipitMail checks for stable releases after launch (at most once every 24 hours by default), downloads new update packages in the background by default, and verifies their signatures. In **Update Details**, you can control **Check for Updates Automatically** and **Download Updates Automatically**. Once a package is downloaded and verified, the update is prepared in the background, and **Restart to Update** simply relaunches PipitMail into the new version without installing it again. Restarting still saves drafts and held sends first, so unsaved work is not lost.

<details>
<summary><strong>Account setup guide (Gmail, Outlook, QQ, NetEase, iCloud, Custom IMAP)</strong></summary>

<br />

1. Click **Add Account** in the sidebar or Settings, enter your email address, and choose **Continue**.
2. Review the detected IMAP/SMTP settings and sign-in method. PipitMail verifies both connections before saving the account.

For custom domains, PipitMail probes DNS SRV records and standard mail hostnames automatically (or choose **Manual Setup** to enter hostnames, ports, TLS/STARTTLS, and custom login names directly). Confirm any discovered server outside your domain before proceeding.

- **Gmail & Google Workspace** — Browser OAuth by default, or an App Password when 2-Step Verification is enabled. Workspace admins control IMAP and OAuth access. ([App Passwords](https://support.google.com/accounts/answer/185833?hl=en) · [Workspace IMAP](https://support.google.com/a/answer/105694?hl=en))
- **Outlook.com & Microsoft 365** — Browser OAuth. Enable IMAP in Outlook.com settings for personal accounts; Microsoft 365 work/school mailboxes require administrator-enabled IMAP and authenticated SMTP. ([Outlook.com IMAP](https://support.microsoft.com/en-us/outlook/pop-imap-and-smtp-settings-for-outlook-com) · [Exchange SMTP AUTH](https://learn.microsoft.com/en-us/exchange/clients-and-mobile-in-exchange-online/authenticated-client-smtp-submission))
- **QQ Mail & NetEase Mail** — Use an IMAP/SMTP client authorization code generated in webmail settings. ([QQ Mail](https://service.mail.qq.com/detail/123/141) · [NetEase Mail](https://help.mail.163.com/faqDetail.do?code=d7a5dc8471cd0c0e8b4b8f4f8e49998b374173cfe9171305fa1ce630d7f67ac2f4d4bd43fa3aaee0))
- **iCloud Mail & Yahoo Mail** — Use an app-specific password. For iCloud aliases, use your primary iCloud address as the login name if needed. ([iCloud](https://support.apple.com/en-us/102525) · [Yahoo](https://help.yahoo.com/kb/SLN15241.html))

**Custom OAuth Client IDs:** Default Client IDs are bundled. To bring your own, open **Advanced** in the account dialog. Microsoft Entra public clients require a `http://127.0.0.1/callback` loopback redirect and delegated Exchange Online IMAP/SMTP permissions. ([Google Native OAuth](https://developers.google.com/identity/protocols/oauth2/native-app) · [Entra Redirect URI](https://learn.microsoft.com/en-us/entra/identity-platform/reply-url#prefer-127001-over-localhost) · [Exchange OAuth](https://learn.microsoft.com/en-us/exchange/client-developer/legacy-protocols/how-to-authenticate-an-imap-pop-smtp-application-by-using-oauth))

</details>

<br />

## Privacy & Security

- **Local-first storage** — Synced messages, attachments, and the search index stay strictly on your machine.
- **OS-level secret storage** — Passwords, OAuth tokens, and API keys are stored in **macOS Keychain** or **Windows Credential Manager**.
- **Safe reader defaults** — Remote tracking images are blocked by default and HTML bodies are sanitized locally.
- **Opt-in AI with local redaction** — Translation and **Mail Digest** start disabled. When invoked, only the message subject and readable text are sent (never attachments or separate address headers), and **Privacy Mode** masks sensitive entities (emails, phone numbers, IDs, cards, IPs, custom rules) locally before transmission.

<br />

## Development

Requires **Node.js 22.12+**, **stable Rust**, and the [Tauri v2 platform prerequisites](https://v2.tauri.app/start/prerequisites/).

```sh
git clone https://github.com/WoChen5770/PipitMail.git
cd PipitMail
npm ci
npm run tauri dev
```

| Layer | Directory | Stack |
| --- | --- | --- |
| Desktop Shell | [`src-tauri`](src-tauri) | Tauri v2, Native Keychain / Tray / Notifications |
| User Interface | [`src`](src) | React 19, TypeScript, Tailwind CSS v4, TipTap, Zustand |
| Mail Engine | [`crates/pipit-core`](crates/pipit-core) | Rust, `async-imap`, `lettre`, SQLite + Zstd, Tantivy + `jieba-rs` |

Run Rust tests with `cargo test -p pipit-core`.

Releases are built by `.github/workflows/release.yml` when a `v*` tag is pushed. Configure the `TAURI_SIGNING_PRIVATE_KEY` repository secret (and optionally `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`) before publishing; the workflow creates signed updater artifacts for each platform and publishes the GitHub Release only after `latest.json` contains every platform entry. Updater signing (Minisign) is separate from Windows/macOS installer code signing.

The updater manifest is hosted at `https://github.com/WoChen5770/PipitMail/releases/latest/download/latest.json`. Publishing requires the exact `PipitMail_<version>_<architecture>` assets and their signatures; signed macOS updater archives retain the `.app.tar.gz` format.

<br />

## Code signing policy

Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

- Committers and reviewers: [WoChen5770](https://github.com/WoChen5770)
- Approvers: [WoChen5770](https://github.com/WoChen5770)
- Privacy policy: [pipit.jaycq.com/privacy](https://pipit.jaycq.com/privacy/)

See [CODE_SIGNING_POLICY.md](CODE_SIGNING_POLICY.md) for the full signing process.

<br />

## Star History

<a href="https://www.star-history.com/#WoChen5770/PipitMail&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=WoChen5770/PipitMail&type=Date&theme=dark" />
    <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/svg?repos=WoChen5770/PipitMail&type=Date" />
    <img alt="Star History Chart" src="https://api.star-history.com/svg?repos=WoChen5770/PipitMail&type=Date" width="100%" />
  </picture>
</a>

<br />

## Contributors & License

<a href="https://github.com/WoChen5770/PipitMail/graphs/contributors">
  <img src="https://contrib.rocks/image?repo=WoChen5770/PipitMail" alt="Contributors" />
</a>

PipitMail is open-source software licensed under the [GNU General Public License v3.0](LICENSE).
