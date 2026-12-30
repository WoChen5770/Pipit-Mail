<div align="center">

<img src="assets/pipit.svg" width="84" height="84" alt="PipitMail" />

<h1>PipitMail</h1>

<p><strong>克制、本地优先的桌面邮件客户端 —— 把收件箱读成一份每日邮报。</strong></p>

<p>
  <a href="README.md">English</a> · <strong>简体中文</strong>
</p>

<p>
  <a href="https://github.com/WoChen5770/PipitMail/actions/workflows/ci.yml?query=branch%3Amain"><img src="https://img.shields.io/github/actions/workflow/status/WoChen5770/PipitMail/ci.yml?branch=main&style=flat-square&label=CI&color=236455" alt="CI" /></a>
  <a href="https://github.com/WoChen5770/PipitMail/stargazers"><img src="https://img.shields.io/github/stars/WoChen5770/PipitMail?style=flat-square&label=Stars&color=236455" alt="GitHub Stars" /></a>
  <a href="https://github.com/WoChen5770/PipitMail/commits/main"><img src="https://img.shields.io/github/last-commit/WoChen5770/PipitMail?style=flat-square&label=Updated&color=475569" alt="Last Commit" /></a>
  <img src="https://img.shields.io/badge/Platform-macOS%20%7C%20Windows-475569?style=flat-square" alt="支持平台：macOS | Windows" />
  <a href="LICENSE"><img src="https://img.shields.io/github/license/WoChen5770/PipitMail?style=flat-square&label=License&color=b85332" alt="GPL-3.0 协议" /></a>
</p>

<p>
  <a href="#邮报">邮报</a> ·
  <a href="#核心特性">核心特性</a> ·
  <a href="#下载安装">下载安装</a> ·
  <a href="#数据与隐私">数据与隐私</a> ·
  <a href="#本地开发">本地开发</a> ·
  <a href="https://pipit.jaycq.com/">官网</a>
</p>

<br />

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/digest-dark-zh.jpg" />
  <source media="(prefers-color-scheme: light)" srcset="assets/digest-zh.jpg" />
  <img src="assets/digest-zh.jpg" alt="PipitMail 邮报工作台，展示今日邮报总览卡片与分类摘要行动卡片" width="100%" />
</picture>

</div>

<br />

## 邮报

不必再一封接一封地翻检冗长的收件箱。**邮报（Mail Digest）** 是 PipitMail 首推的核心工作台，将每天涌入的邮件提炼为一份结构清晰、可随时行动的每日简报。

- **结构化每日总览** — 按「今天」「近 3 天」「近 7 天」或自定义日期段筛选，自动按 **重要、私人、通知、订阅** 归类，并一键生成「今日邮报」核心要点。
- **从阅读直达行动** — 自动提取邮件截止时间，一键转为带提醒的 **待办事项**，随时跳转原文，或按分类批量标为已读与清理。
- **按需触发，隐私前置** — 支持任意 OpenAI 兼容模型（云端或本地部署）。默认开启 **隐私保护模式**，在请求发出前先于本地自动脱敏敏感字段，返回结果后再在本地还原。

<br />

## 核心特性

| | |
| --- | --- |
| **多账户统一收件箱**<br/>聚合 Gmail、Google Workspace、Outlook.com、Microsoft 365、QQ 邮箱、网易邮箱、iCloud、Yahoo 及企业自定义 IMAP/SMTP 邮箱，支持 DNS 自动探测与邮箱别名管理。 | **本地归档与离线全文检索**<br/>邮件与索引完全存储在本地（SQLite + Zstd + Tantivy + `jieba-rs` 中英文分词），断网亦可毫秒级搜索，并支持导出标准 `.eml` 原始邮件。 |
| **顺手的桌面邮件工作流**<br/>富文本写信与自动保存草稿、多账户签名、**撤回发送**、发前防错检查、自动化收信规则，内置 **待办事项**、**联系人** 与跨账户 **附件中心**。 | **四套主题与按需翻译**<br/>内置四套独立设计语言（原生纸感、温润手账、悬浮岛屿、黑曜精密），支持中英文界面即时切换，以及微软、Yandex、Azure、DeepL 与 AI 模型按需翻译。 |

<br />

<img src="assets/workspace-zh.jpg" alt="PipitMail 三栏主工作台，包含收件箱、账户侧边栏与正文阅读器" width="100%" />

<br />

<table>
  <tr>
    <td width="50%" align="center">
      <img src="assets/workspace-dark-zh.jpg" alt="黑曜精密深色主题" />
      <br />
      <sub><strong>黑曜精密</strong> — 低眩光深色工作台</sub>
    </td>
    <td width="50%" align="center">
      <img src="assets/themes-zh.jpg" alt="四套视觉风格预设与中英文语言切换" />
      <br />
      <sub><strong>四套设计语言</strong> — 主题与界面语言即时切换</sub>
    </td>
  </tr>
</table>

<br />

## 下载安装

前往 [GitHub Releases](https://github.com/WoChen5770/PipitMail/releases/latest) 下载对应平台的最新安装包。

Windows 应用程序名为 `PipitMail.exe`，macOS 应用程序名为 `PipitMail.app`。发行文件保留现有版本及架构命名规则：`PipitMail_<version>_x64-setup.exe`、`PipitMail_<version>_aarch64.dmg` 和 `PipitMail_<version>_x64.dmg`。

| 平台 | 安装包格式 |
| --- | --- |
| macOS · Apple Silicon | `.dmg` |
| macOS · Intel | `.dmg` |
| Windows · x64 | `.exe` |

在 **偏好设置 → 同步与通知** 中开启 **允许开机自启动**，即可在登录电脑后自动启动 PipitMail；关闭开关即可取消。默认不注册自启动。

> [!NOTE]
> macOS 安装包为临时签名（ad-hoc）且未经公证：首次打开请右键 PipitMail 选择 **打开**，或在 **系统设置 → 隐私与安全性** 中允许。Windows 安装包未签名，可能出现 SmartScreen 提示。

### 自动更新

PipitMail 会在启动后检查稳定版本更新（默认最多每 24 小时一次），发现新版本后默认在后台自动下载并验证更新包签名。在 **更新详情** 中可以分别控制 **自动检查更新** 和 **自动下载更新**。更新包下载并通过签名验证后会在后台自动准备就绪，点击 **重启并更新** 只会重启进入新版本，不会再次安装；重启前仍会保存草稿和待发送邮件，避免丢失未保存内容。

<details>
<summary><strong>邮箱账户连接说明（Gmail / Outlook / QQ / 网易 / iCloud / 自定义 IMAP）</strong></summary>

<br />

1. 在侧边栏或偏好设置中点击 **添加邮箱**，输入邮箱地址后点击 **继续**。
2. 核对自动识别的 IMAP / SMTP 服务器参数与登录方式，验证通过后即可保存。

对于自定义域名邮箱，PipitMail 会自动查询 DNS SRV 记录并探测常见服务器地址，也可点击 **手动设置** 自行填写主机名、端口、TLS/STARTTLS 加密方式及独立登录名。若自动探测到域外服务器，请核实后再确认使用。

- **QQ 邮箱与网易邮箱** — 使用网页端开启 IMAP/SMTP 后生成的客户端授权码登录。（[QQ 邮箱帮助](https://service.mail.qq.com/detail/123/141) · [网易授权码说明](https://help.mail.163.com/faqDetail.do?code=d7a5dc8471cd0c0e8b4b8f4f8e49998b374173cfe9171305fa1ce630d7f67ac2f4d4bd43fa3aaee0)）
- **Gmail 与 Google Workspace** — 默认使用浏览器 OAuth 授权，开启两步验证后亦可使用应用专用密码；企业 Workspace 需管理员允许 IMAP 与 OAuth 访问。（[应用专用密码](https://support.google.com/accounts/answer/185833?hl=zh-Hans) · [Workspace IMAP 设置](https://support.google.com/a/answer/105694?hl=zh-Hans)）
- **Outlook.com 与 Microsoft 365** — 使用浏览器 OAuth 授权。个人版需在网页端开启 IMAP；工作或学校账户需管理员为邮箱启用 IMAP 与 SMTP AUTH。（[Outlook.com 设置](https://support.microsoft.com/zh-cn/outlook/pop-imap-and-smtp-settings-for-outlook-com) · [Exchange SMTP AUTH](https://learn.microsoft.com/zh-cn/exchange/clients-and-mobile-in-exchange-online/authenticated-client-smtp-submission)）
- **iCloud 邮箱与 Yahoo 邮箱** — 使用应用专用密码登录；若 iCloud 别名登录失败，请将登录名改为主 iCloud 地址。（[iCloud 邮件设置](https://support.apple.com/zh-cn/102525) · [Yahoo 应用密码](https://help.yahoo.com/kb/SLN15241.html)）

**自定义 OAuth Client ID：** 客户端已内置默认 Client ID；如需使用自建应用，可在添加账户弹窗中展开 **高级设置**。Microsoft Entra 公共客户端需配置 `http://127.0.0.1/callback` 回环回调地址并授予 Exchange Online 的 IMAP / SMTP 委托权限。（[Google 桌面端 OAuth](https://developers.google.com/identity/protocols/oauth2/native-app) · [Entra 回调地址](https://learn.microsoft.com/en-us/entra/identity-platform/reply-url#prefer-127001-over-localhost) · [Exchange OAuth 权限](https://learn.microsoft.com/en-us/exchange/client-developer/legacy-protocols/how-to-authenticate-an-imap-pop-smtp-application-by-using-oauth)）

</details>

<br />

## 数据与隐私

- **完全本地优先** — 已同步的邮件正文、附件缓存与全文搜索索引全部保存在你的设备本地。
- **系统级凭据托管** — 邮箱密码、OAuth 令牌与 API Key 均交由 **macOS 钥匙串** 或 **Windows 凭据管理器** 安全存储。
- **默认拦截追踪** — 阅读器默认阻止远程图片加载，并在本地对邮件 HTML 进行安全净化。
- **AI 功能默认关闭且支持本地脱敏** — 邮件翻译与 **邮报** 均默认关闭，仅在手动触发或明确配置后运行；请求仅发送主题与纯文本正文（不含附件及独立地址头），且默认开启的 **隐私保护模式** 会在本地先对手机号、邮箱、证件号、卡号、IP 及自定义规则内容进行脱敏替换。

<br />

## 本地开发

需安装 **Node.js 22.12+**、**稳定版 Rust** 以及 [Tauri v2 平台依赖](https://v2.tauri.app/start/prerequisites/)。

```sh
git clone https://github.com/WoChen5770/PipitMail.git
cd PipitMail
npm ci
npm run tauri dev
```

| 模块 | 目录 | 技术栈 |
| --- | --- | --- |
| 桌面宿主 | [`src-tauri`](src-tauri) | Tauri v2、系统钥匙串 / 托盘 / 原生通知 |
| 前端界面 | [`src`](src) | React 19、TypeScript、Tailwind CSS v4、TipTap、Zustand |
| 邮件引擎 | [`crates/pipit-core`](crates/pipit-core) | Rust、`async-imap`、`lettre`、SQLite + Zstd、Tantivy + `jieba-rs` |

运行测试：`cargo test -p pipit-core`。

发布由 `.github/workflows/release.yml` 在推送 `v*` 标签时触发。发布前需在仓库 Secrets 中配置 `TAURI_SIGNING_PRIVATE_KEY`（以及可选的 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`）；工作流会为各平台生成签名更新包，并在校验 `latest.json` 后发布 Release。更新签名（Minisign）与 Windows/macOS 安装包代码签名相互独立。

更新清单位于 `https://github.com/WoChen5770/PipitMail/releases/latest/download/latest.json`。发布时会严格校验 `PipitMail_<version>_<architecture>` 产物及签名文件名；macOS 签名更新包保留 `.app.tar.gz` 格式。

<br />

## 代码签名策略（Code signing policy）

Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

- 提交者与审核者：[WoChen5770](https://github.com/WoChen5770)
- 签名批准者：[WoChen5770](https://github.com/WoChen5770)
- 隐私政策：[pipit.jaycq.com/privacy](https://pipit.jaycq.com/privacy/)

详见 [CODE_SIGNING_POLICY.md](CODE_SIGNING_POLICY.md)。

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

## 贡献者与开源协议

<a href="https://github.com/WoChen5770/PipitMail/graphs/contributors">
  <img src="https://contrib.rocks/image?repo=WoChen5770/PipitMail" alt="Contributors" />
</a>

PipitMail 基于 [GNU General Public License v3.0](LICENSE) 协议开源。
