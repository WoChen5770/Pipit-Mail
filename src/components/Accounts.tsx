import { useEffect, useState, type FormEvent } from "react";
import { Plus } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { command, native } from "../lib/ipc";
import type { Account, AccountSettings, Endpoint, Provider, ProviderPreset } from "../lib/types";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";
import { Select } from "./ui/select";

export const providerLabels: Record<Provider, string> = {
  qq: "QQ 邮箱", generic: "企业邮箱 / IMAP", gmail: "Gmail", outlook: "Outlook / Microsoft 365",
};

function EndpointFields({ protocol, value, update, locked, disabled }: {
  protocol: string;
  value: Endpoint;
  update: (value: Endpoint) => void;
  locked?: boolean;
  disabled?: boolean;
}) {
  return <fieldset className="grid grid-cols-[1fr_5rem_7rem] gap-2">
    <label className="field-label">{protocol} 服务器
      <input required className="field-input" autoCapitalize="none" spellCheck={false} disabled={locked || disabled} value={value.host} onChange={(event) => update({ ...value, host: event.target.value })} />
    </label>
    <label className="field-label">端口
      <input required className="field-input" type="number" min={1} max={65535} disabled={disabled} value={value.port || ""} onChange={(event) => update({ ...value, port: Number(event.target.value) })} />
    </label>
    <div className="field-label"><span>加密</span>
      <Select ariaLabel={protocol + " 加密"} value={value.tls} disabled={disabled} onValueChange={(tls) => update({ ...value, tls: tls as Endpoint["tls"] })} options={[{ value: "tls", label: "TLS" }, { value: "starttls", label: "STARTTLS" }]} />
    </div>
  </fieldset>;
}

export function AccountSettingsList() {
  const accounts = useAppStore((state) => state.accounts);
  const open = useAppStore((state) => state.setAccountForm);
  return <section className="settings-section">
    <div className="settings-section-heading"><div><h2>邮箱账户</h2><p>管理邮箱连接、同步状态和账户标识。</p></div>
      <Button size="sm" variant="outline" onClick={() => open("new")}><Plus />添加</Button>
    </div>
    {accounts.length === 0 && <p className="text-xs text-muted-foreground">尚未添加邮箱账户。</p>}
    <div className="space-y-2.5">
      {accounts.map((account) => <button key={account.id} className="account-settings-card" onClick={() => open(account)}>
        <span className="account-settings-dot" style={{ background: account.color }} aria-hidden="true" />
        <span className="min-w-0 flex-1"><span className="block truncate font-medium">{account.display_name}</span><span className="block truncate text-xs text-muted-foreground">{account.email}</span></span>
        {account.auth_state === "reauth_required" && <span className="text-xs text-destructive">需要重新授权</span>}
        {!account.enabled && <span className="text-xs text-muted-foreground">已暂停</span>}
        <span className="text-xs text-muted-foreground">编辑</span>
      </button>)}
    </div>
  </section>;
}

export function AccountDialog() {
  const form = useAppStore((state) => state.accountForm);
  const close = useAppStore((state) => state.setAccountForm);
  return <Dialog open={form !== null} onOpenChange={(open) => { if (!open) close(null); }} title={form === "new" ? "添加邮箱" : "编辑邮箱账户"}>
    {form && <AccountForm key={form === "new" ? form : form.id} original={form === "new" ? null : form} />}
  </Dialog>;
}

function AccountForm({ original }: { original: Account | null }) {
  const [presets, setPresets] = useState<ProviderPreset[]>([]);
  const [settings, setSettings] = useState<AccountSettings | null>(original);
  const [password, setPassword] = useState("");
  const [clientSecret, setClientSecret] = useState("");
  const [busy, setBusy] = useState("");
  const [notice, setNotice] = useState<{ text: string; error: boolean } | null>(null);
  const [remove, setRemove] = useState(false);
  const preferences = useAppStore((state) => state.preferences);
  const updatePreferences = useAppStore((state) => state.updatePreferences);
  const [gmailClientId, setGmailClientId] = useState(preferences.gmail_client_id);
  const [outlookClientId, setOutlookClientId] = useState(preferences.outlook_client_id);

  useEffect(() => {
    if (!native) return;
    let disposed = false;
    void command("provider_presets").then((values) => {
      if (disposed) return;
      setPresets(values);
      if (!original && values[0]) {
        const first = values[0];
        setSettings({
          display_name: "", email: "", username: "", provider: first.provider, auth_type: first.auth_types[0],
          imap: first.imap, smtp: first.smtp, auto_saves_sent: first.auto_saves_sent,
          sync_window_days: 90, color: "#286557", enabled: true, muted: false,
        });
      }
    }).catch((error: Error) => { if (!disposed) setNotice({ text: error.message, error: true }); });
    return () => { disposed = true; };
  }, [original]);

  if (!native) return <p className="py-4 text-sm text-muted-foreground">请在桌面应用中添加邮箱。</p>;
  if (!settings) return <p role={notice ? "alert" : "status"} className="py-4 text-sm text-muted-foreground">{notice?.text ?? "正在载入邮箱服务商…"}</p>;

  const preset = presets.find((entry) => entry.provider === settings.provider);
  const generic = settings.provider === "generic";
  const oauth = settings.auth_type === "oauth2";
  const canReuse = original?.auth_type === settings.auth_type;
  const clientId = settings.provider === "gmail" ? gmailClientId : outlookClientId;
  const update = (patch: Partial<AccountSettings>) => { setSettings({ ...settings, ...patch }); setNotice(null); };
  const selectProvider = (value: Provider) => {
    const chosen = presets.find((entry) => entry.provider === value);
    if (!chosen) return;
    setPassword("");
    setClientSecret("");
    update({ provider: value, auth_type: chosen.auth_types[0], imap: chosen.imap, smtp: chosen.smtp, auto_saves_sent: chosen.auto_saves_sent });
  };

  const run = async (mode: "save" | "test" | "authorize" | "delete", event?: FormEvent<HTMLFormElement>) => {
    event?.preventDefault();
    if (busy) return;
    if (mode === "test" || mode === "authorize") {
      if (!document.querySelector<HTMLFormElement>("#account-form")?.reportValidity()) return;
    }
    setNotice(null);
    setBusy(mode);
    const args = { id: original?.id, settings, password: password || undefined };
    try {
      if (mode === "test") {
        await command("test_account", args);
        setNotice({ text: "IMAP 和 SMTP 验证通过。", error: false });
        return;
      }
      if (mode === "authorize") {
        const current = useAppStore.getState().preferences;
        const key = settings.provider === "gmail" ? "gmail_client_id" : "outlook_client_id";
        if (clientId.trim() !== current[key]) await updatePreferences({ ...current, [key]: clientId.trim() });
        await command("authorize_account", { id: original?.id, settings, clientSecret: clientSecret || undefined });
      } else if (mode === "delete" && original) {
        await command("delete_account", { id: original.id });
      } else {
        await command("save_account", args);
      }
      const store = useAppStore.getState();
      store.setAccountForm(null);
      await store.refreshAccounts().catch((error: Error) => store.setError(error.message));
    } catch (error) {
      setNotice({ text: (error as Error).message, error: true });
    } finally {
      setBusy("");
    }
  };

  const passwordLabel = settings.provider === "qq" ? "IMAP/SMTP 授权码" : settings.provider === "gmail" ? "应用专用密码" : "密码";
  return <form id="account-form" className="mt-4 space-y-4" onSubmit={(event) => void run(oauth && !canReuse ? "authorize" : "save", event)}>
    <fieldset disabled={Boolean(busy)} className="space-y-4">
      <div className="field-label"><span>服务商</span>
        <Select ariaLabel="服务商" value={settings.provider} disabled={Boolean(original) || Boolean(busy)} onValueChange={(provider) => selectProvider(provider as Provider)} options={(presets.length ? presets.map((entry) => entry.provider) : [settings.provider]).map((provider) => ({ value: provider, label: providerLabels[provider] }))} />
      </div>
      <div className="grid grid-cols-2 gap-3">
        <label className="field-label">邮箱地址<input className="field-input" type="email" required autoCapitalize="none" spellCheck={false} value={settings.email} disabled={Boolean(original)} onChange={(event) => update({ email: event.target.value })} /></label>
        <label className="field-label">显示名称<input className="field-input" value={settings.display_name} onChange={(event) => update({ display_name: event.target.value })} /></label>
      </div>
      {generic ? <>
        <label className="field-label">登录名<input className="field-input" value={settings.username} placeholder="默认使用邮箱地址" autoCapitalize="none" spellCheck={false} disabled={Boolean(original)} onChange={(event) => update({ username: event.target.value })} /></label>
        <EndpointFields protocol="IMAP" value={settings.imap} update={(imap) => update({ imap })} locked={Boolean(original)} disabled={Boolean(busy)} />
        <EndpointFields protocol="SMTP" value={settings.smtp} update={(smtp) => update({ smtp })} disabled={Boolean(busy)} />
      </> : <p className="text-xs text-muted-foreground">IMAP {settings.imap.host}:{settings.imap.port} · SMTP {settings.smtp.host}:{settings.smtp.port}</p>}
      {preset && preset.auth_types.length > 1 && <div className="field-label"><span>登录方式</span>
        <Select ariaLabel="登录方式" value={settings.auth_type} disabled={Boolean(busy)} onValueChange={(auth_type) => update({ auth_type: auth_type as AccountSettings["auth_type"] })} options={[{ value: "oauth2", label: "使用浏览器授权" }, { value: "password", label: "应用专用密码" }]} />
      </div>}
      {oauth ? <>
        <label className="field-label">
          桌面应用 Client ID
          <input
            className="field-input"
            value={clientId}
            placeholder="留空使用 Pipit Mail 默认 Client ID"
            onChange={(event) => (settings.provider === "gmail" ? setGmailClientId : setOutlookClientId)(event.target.value)}
            autoComplete="off"
          />
        </label>
        {settings.provider === "gmail" && <label className="field-label">App Client Secret（服务商要求时）<input className="field-input" type="password" value={clientSecret} onChange={(event) => setClientSecret(event.target.value)} autoComplete="new-password" /></label>}
      </> : <label className="field-label">{passwordLabel}<input className="field-input" type="password" autoComplete="new-password" required={!canReuse} placeholder={canReuse ? "留空以使用已保存的凭据" : ""} value={password} onChange={(event) => setPassword(event.target.value)} /></label>}
      <div className="grid grid-cols-2 gap-3">
        <div className="field-label"><span>同步范围</span><Select ariaLabel="同步范围" value={String(settings.sync_window_days)} disabled={Boolean(busy)} onValueChange={(days) => update({ sync_window_days: Number(days) })} options={[{ value: "30", label: "最近 30 天" }, { value: "90", label: "最近 90 天" }, { value: "365", label: "最近一年" }, { value: "0", label: "全部邮件" }]} /></div>
        <label className="field-label">账户颜色<input className="field-input field-color" type="color" value={settings.color} onChange={(event) => update({ color: event.target.value })} /></label>
      </div>
      <div className="flex flex-wrap gap-x-5 gap-y-2 text-xs">
        <label className="flex items-center gap-2"><input type="checkbox" checked={settings.enabled} onChange={(event) => update({ enabled: event.target.checked })} />启用同步</label>
        <label className="flex items-center gap-2"><input type="checkbox" checked={settings.muted} onChange={(event) => update({ muted: event.target.checked })} />静音此账户</label>
        {generic && <label className="flex items-center gap-2"><input type="checkbox" checked={settings.auto_saves_sent} onChange={(event) => update({ auto_saves_sent: event.target.checked })} />服务商自动保存已发送邮件</label>}
      </div>
    </fieldset>
    {notice && <p role={notice.error ? "alert" : "status"} className={notice.error ? "text-sm text-destructive" : "text-sm text-primary"}>{notice.text}</p>}
    {remove && <section className="rounded-lg border border-destructive/30 p-3 text-sm">
      <p>从 Pipit Mail 移除 {original?.email} 及该账户的本地邮件和凭据？</p>
      <div className="mt-2 flex gap-2"><Button type="button" variant="outline" size="sm" disabled={Boolean(busy)} onClick={() => setRemove(false)}>取消</Button><Button type="button" variant="destructive" size="sm" disabled={Boolean(busy)} onClick={() => void run("delete")}>确认移除</Button></div>
    </section>}
    <div className="flex items-center justify-end gap-2 border-t border-border pt-4">
      {original && <Button type="button" className="mr-auto" variant="ghost" disabled={Boolean(busy)} onClick={() => setRemove(true)}>移除账户</Button>}
      {(!oauth || canReuse) && <Button type="button" variant="outline" disabled={Boolean(busy)} onClick={() => void run("test")}>验证连接</Button>}
      {oauth && canReuse && <Button type="button" variant="outline" disabled={Boolean(busy)} onClick={() => void run("authorize")}>重新授权</Button>}
      <Button type="submit" disabled={Boolean(busy)}>{oauth && !canReuse ? "在浏览器中授权" : "验证并保存"}</Button>
    </div>
    {busy && <p role="status" className="text-right text-xs text-muted-foreground">{busy === "authorize" ? "请在系统浏览器中完成授权…" : busy === "delete" ? "正在移除账户…" : "正在验证 IMAP 和 SMTP…"}</p>}
  </form>;
}
