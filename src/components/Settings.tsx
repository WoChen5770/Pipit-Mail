import { useState } from "react";
import { BellRing, Bot, Check, Filter, LayoutGrid, Mail, Palette, PenLine, Shield, User } from "lucide-react";
import { Dialog } from "./ui/dialog";
import { Button } from "./ui/button";
import { Select } from "./ui/select";
import { useAppStore } from "../lib/app-state";
import { command, native } from "../lib/ipc";
import { cancelPendingCrossfade, cancelSurfaceCrossfade, crossfadeSurface } from "../lib/surface-motion";
import { draftAutosaveIntervals } from "../lib/compose-policy";
import type { Preferences, UiStyle } from "../lib/types";
import { AccountSettingsList } from "./Accounts";
import { Signatures } from "./Signatures";
import { Rules } from "./Rules";
import { EmailAiSettings } from "./EmailAiSettings";

type Tab = "appearance" | "reading" | "compose" | "sync" | "accounts" | "signatures" | "rules" | "ai" | "advanced";
const groups: { label: string; tabs: { id: Tab; label: string; icon: typeof Palette }[] }[] = [
  { label: "界面与习惯", tabs: [{ id: "appearance", label: "外观与主题", icon: Palette }, { id: "reading", label: "阅读与列表", icon: Mail }, { id: "compose", label: "撰写与草稿", icon: PenLine }, { id: "sync", label: "同步与通知", icon: BellRing }] },
  { label: "邮箱与自动化", tabs: [{ id: "accounts", label: "邮箱账户", icon: User }, { id: "signatures", label: "邮件签名", icon: PenLine }, { id: "rules", label: "收信规则", icon: Filter }] },
  { label: "高级", tabs: [{ id: "ai", label: "AI 模型", icon: Bot }, { id: "advanced", label: "OAuth 与高级", icon: Shield }] },
];
const themes: { value: UiStyle; name: string; description: string; default?: boolean }[] = [
  { value: "warm_editorial", name: "温润手账", description: "暖杏纸面 · 陶土红 · 衬线标题", default: true },
  { value: "quiet_paper", name: "原生纸感", description: "亚麻灰 · 矿石深绿 · 极简原生" },
  { value: "floating_island", name: "悬浮岛屿", description: "冷雾画布 · 晴空蓝 · 圆角浮卡" },
  { value: "obsidian_precision", name: "黑曜精密", description: "微光描边 · 高密度 · 极客效率" },
];
const folderSyncMinutes = [1, 3, 5, 10, 15, 30, 60];
const inboxPollSeconds = [15, 30, 45, 60, 120, 300];
function intervalChoices(presets: number[], current: number) { return presets.includes(current) ? presets : [...presets, current].sort((a, b) => a - b); }
function Toggle({ label, description, checked, onChange }: { label: string; description?: string; checked: boolean; onChange: (checked: boolean) => void }) {
  return <label className="settings-toggle"><span><strong>{label}</strong>{description && <small>{description}</small>}</span><input type="checkbox" role="switch" checked={checked} onChange={(event) => onChange(event.target.checked)} /></label>;
}

export function Settings() {
  const { settingsOpen, setSettingsOpen, preferences, updatePreferences } = useAppStore();
  const [tab, setTab] = useState<Tab>("appearance");
  const [testingNotification, setTestingNotification] = useState(false);
  const [notificationNotice, setNotificationNotice] = useState("");
  const testNotification = async () => {
    setTestingNotification(true); setNotificationNotice("");
    try { const banners = await command("test_desktop_notification"); setNotificationNotice(banners ? "macOS 已接收测试通知。" : "macOS 已接收测试通知。可在系统设置的「通知」里为 Pipit Mail 开启横幅。"); }
    catch (error) { setNotificationNotice((error as Error).message); }
    finally { setTestingNotification(false); }
  };
  const update = (patch: Partial<Preferences>) => { void updatePreferences({ ...useAppStore.getState().preferences, ...patch }).catch(() => {}); };
  const switchTab = (next: Tab) => {
    if (next === tab) cancelPendingCrossfade("settings");
    else crossfadeSurface("settings", () => setTab(next));
  };
  return <Dialog open={settingsOpen} onOpenChange={(open) => {
    if (!open) cancelSurfaceCrossfade("settings");
    setSettingsOpen(open);
  }} title="偏好设置" variant="settings">
    <div className="settings-layout">
      <aside className="settings-nav">
        <div className="settings-nav-title">偏好设置</div>
        <div className="settings-nav-scroll">
          {groups.map((group) => <div key={group.label} className="settings-nav-group">
            <span>{group.label}</span>
            {group.tabs.map(({ id, label, icon: Icon }) => <button key={id} aria-current={tab === id ? "page" : undefined} onClick={() => switchTab(id)}><Icon size={16} />{label}</button>)}
          </div>)}
        </div>
        <div className="settings-nav-foot">
          <span>Pipit Mail</span>
          <span>v0.1.0</span>
        </div>
      </aside>
      <div className="settings-content" data-crossfade-surface="settings">
        <div key={tab} className="settings-tab-panel">
        {tab === "appearance" && <section className="settings-section">
          <div className="settings-section-heading"><div><h2>外观与主题</h2><p>选择界面设计风格与侧栏展示细节，所有修改实时生效并自动保存。</p></div></div>
          <div className="settings-card settings-presets-card">
            <div className="settings-card-title">
              <span>视觉风格预设</span>
              <span className="settings-card-sub">4 套独立设计语言</span>
            </div>
            <div className="theme-grid">
              {themes.map((theme) => {
                const selected = preferences.ui_style === theme.value;
                return <button key={theme.value} type="button" className="theme-card" aria-pressed={selected} onClick={() => update({ ui_style: theme.value })}>
                  {selected && <span className="theme-card-check" aria-hidden="true"><Check size={11} strokeWidth={3} /></span>}
                  <div className="theme-preview" data-preview={theme.value}>
                    <div className="mini-sb" />
                    <div className="mini-ls"><div className="mini-bar" style={{ width: "85%" }} /><div className="mini-line" style={{ width: "70%" }} /><div className="mini-line" style={{ width: "88%" }} /></div>
                    <div className="mini-rd"><div className="mini-bar" style={{ width: "55%" }} /><div className="mini-line" style={{ width: "100%" }} /><div className="mini-line" style={{ width: "80%" }} /></div>
                  </div>
                  <div className="theme-card-label"><strong>{theme.name}</strong>{theme.default && <span className="default-tag">默认</span>}</div>
                  <p>{theme.description}</p>
                </button>;
              })}
            </div>
          </div>
          <div className="settings-card">
            <div className="settings-field-row">
              <span><strong>侧边栏计数方式</strong><small>控制统一收件箱与各账户文件夹右侧显示的数字含义</small></span>
              <Select className="settings-select" ariaLabel="侧边栏计数方式" align="end" value={preferences.sidebar_count_mode} onValueChange={(value) => update({ sidebar_count_mode: value as Preferences["sidebar_count_mode"] })} options={[{ value: "unread", label: "未读邮件数" }, { value: "all", label: "全部邮件数" }]} />
            </div>
            <Toggle label="列表显示发件人头像" description="在邮件列表左侧展示发件人首字柔色头像" checked={preferences.show_list_avatars} onChange={(checked) => update({ show_list_avatars: checked })} />
          </div>
        </section>}
        {tab === "reading" && <section className="settings-section"><div className="settings-section-heading"><div><h2>阅读与列表</h2><p>专注正文，控制邮件如何呈现。</p></div></div><div className="settings-card"><Toggle label="自动聚合相关邮件" description="合并相同发件人和主题的邮件，以及两人持续往来回复的对话邮件。" checked={preferences.group_matching_messages} onChange={(checked) => update({ group_matching_messages: checked })} /><Toggle label="默认加载远程图片" description="开启后，打开邮件时会连接图片所在的网站。" checked={preferences.load_remote_images} onChange={(checked) => update({ load_remote_images: checked })} /></div></section>}
        {tab === "sync" && <section className="settings-section"><div className="settings-section-heading"><div><h2>同步与通知</h2><p>保持邮件及时更新，也保留安静时刻。</p></div></div><div className="settings-card settings-form-grid"><div className="field-label"><span>所有文件夹检查间隔</span><Select ariaLabel="所有文件夹检查间隔" value={String(preferences.full_sync_interval_minutes)} onValueChange={(value) => update({ full_sync_interval_minutes: Number(value) })} options={intervalChoices(folderSyncMinutes, preferences.full_sync_interval_minutes).map((minutes) => ({ value: String(minutes), label: `${minutes} 分钟` }))} /></div><div className="field-label"><span>备用轮询间隔</span><Select ariaLabel="备用轮询间隔" value={String(preferences.fallback_poll_interval_seconds)} onValueChange={(value) => update({ fallback_poll_interval_seconds: Number(value) })} options={intervalChoices(inboxPollSeconds, preferences.fallback_poll_interval_seconds).map((seconds) => ({ value: String(seconds), label: seconds % 60 === 0 ? `${seconds / 60} 分钟` : `${seconds} 秒` }))} /></div><p className="settings-help">收件箱优先使用 IMAP IDLE 接收变化。服务器无法使用 IDLE 时，按备用间隔检查。</p></div><div className="settings-card"><Toggle label="关闭窗口时留在系统托盘" checked={preferences.close_to_tray} onChange={(checked) => update({ close_to_tray: checked })} /><Toggle label="静音所有新邮件通知" checked={preferences.notifications_muted} onChange={(checked) => update({ notifications_muted: checked })} />{native && navigator.platform.startsWith("Mac") && <div className="settings-test"><Button type="button" variant="outline" size="sm" disabled={testingNotification} onClick={() => void testNotification()}>{testingNotification ? "正在测试…" : "发送测试通知"}</Button>{notificationNotice && <p role="status">{notificationNotice}</p>}</div>}</div></section>}
        {tab === "accounts" && <AccountSettingsList />}
        {tab === "compose" && <section className="settings-section">
          <div className="settings-section-heading"><div><h2>撰写与草稿</h2><p>选择撰写时的草稿保存方式。</p></div></div>
          <div className="settings-card">
            <Toggle label="是否定时保存草稿" description="开启并设置间隔后，只对本次编辑过标题或正文的邮件定时保存。" checked={preferences.draft_autosave_enabled} onChange={(checked) => update({ draft_autosave_enabled: checked })} />
            <div className="settings-field-row">
              <span><strong>定时间隔</strong><small>{preferences.draft_autosave_enabled && preferences.draft_autosave_interval_seconds === null ? "请选择定时间隔" : "没有新的修改时，不会重复保存。"}</small></span>
              <Select className="settings-select" ariaLabel="定时间隔" disabled={!preferences.draft_autosave_enabled} value={String(preferences.draft_autosave_interval_seconds ?? "unset")}
                onValueChange={(value) => update({ draft_autosave_interval_seconds: value === "unset" ? null : Number(value) })}
                options={[{ value: "unset", label: "未设置" }, ...draftAutosaveIntervals.map((seconds) => ({ value: String(seconds), label: seconds < 60 ? `${seconds} 秒` : `${seconds / 60} 分钟` }))]} />
            </div>
          </div>
        </section>}
        {tab === "signatures" && <Signatures />}
        {tab === "rules" && <Rules />}
        {tab === "ai" && <EmailAiSettings />}
        {tab === "advanced" && <section className="settings-section">
          <div className="settings-section-heading"><div><h2>OAuth 与高级</h2><p>管理邮箱授权使用的 Client ID。</p></div></div>
          <div className="settings-card settings-card-padded">
            <label className="field-label">
              Gmail Client ID
              <input
                className="field-input"
                value={preferences.gmail_client_id}
                placeholder="留空使用 Pipit Mail 默认 Client ID"
                onChange={(event) => update({ gmail_client_id: event.target.value.trim() })}
                autoComplete="off"
              />
            </label>
            <label className="field-label">
              Outlook Client ID
              <input
                className="field-input"
                value={preferences.outlook_client_id}
                placeholder="留空使用 Pipit Mail 默认 Client ID"
                onChange={(event) => update({ outlook_client_id: event.target.value.trim() })}
                autoComplete="off"
              />
            </label>
            <div className="settings-local-note"><LayoutGrid size={19} /><span>所有邮件与主题偏好均保存在本地。</span></div>
          </div>
        </section>}
        </div>
      </div>
    </div>
  </Dialog>;
}
