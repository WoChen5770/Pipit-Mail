import type { MessageKey } from "../lib/i18n/types";
import { t, useI18n } from "../lib/i18n";
import { useLayoutEffect, useRef, useState, type FormEvent } from "react";
import { useAppStore } from "../lib/app-state";
import { command } from "../lib/ipc";
import type { Account, AccountSettings, AuthType, DiscoveredEndpoint, DomainDiscovery, Endpoint, Provider, SetupMatch, SetupProfile } from "../lib/types";
import { AccountAliases } from "./AccountAliases";
import { Button } from "./ui/button";
import { Select } from "./ui/select";

export interface SetupDetails {
  match: SetupMatch;
  profile: SetupProfile | null;
  discovery?: DomainDiscovery;
  discoveryError?: string;
}

type Protocol = "imap" | "smtp";
const protocols = ["imap", "smtp"] as const;
const protocolLabels = { imap: "IMAP", smtp: "SMTP" };
const tlsLabels = { tls: "TLS", starttls: "STARTTLS" };
const providerLabels: Record<Provider, MessageKey> = {
  qq: "accounts.qq", generic: "accounts.generic", gmail: "accounts.gmail", outlook: "accounts.outlook",
};
const accountColors = [
  "#286557", "#297a95", "#315eb0", "#6651b2", "#934392", "#ab3b63", "#b3443e",
  "#b85e2b", "#966217", "#6d761f", "#4e7c39", "#2f815f", "#5f6e88", "#84583c",
];

function randomAccountColor(accounts: Account[]) {
  const used = new Set(accounts.map(({ color }) => color.toLowerCase()));
  const unused = accountColors.filter((color) => !used.has(color));
  const choices = unused.length > 0 ? unused : accountColors;
  return choices[Math.floor(Math.random() * choices.length)];
}

function endpointLabel(endpoint: Endpoint) {
  return endpoint.host + ":" + endpoint.port + " · " + tlsLabels[endpoint.tls];
}

function sameHost(left: string, right: string) {
  const entered = left.trim().replace(/\.+$/, "");
  try {
    return new URL("https://" + entered).hostname === right;
  } catch {
    return false;
  }
}

function discoveryMessage(result: DiscoveredEndpoint, endpoint: Endpoint, confirmed: boolean) {
  if (result.status === "detected"
    && result.endpoint.host === endpoint.host && result.endpoint.port === endpoint.port && result.endpoint.tls === endpoint.tls) {
    return result.source === "dns_published" ? t("accounts.discoveryDns") : t("accounts.discoveryCommon");
  }
  if (result.status === "external" && confirmed && sameHost(endpoint.host, result.endpoint.host)) return t("accounts.discoveryExternal");
  if (endpoint.host.trim()) return t("accounts.manual");
  if (result.status === "timed_out") return t("accounts.discoveryTimeout");
  if (result.status === "missing") return t("accounts.discoveryMissing");
  return "";
}

function EndpointFields({ protocol, value, update, locked, disabled, result, confirmed, onConfirm }: {
  protocol: string;
  value: Endpoint;
  update: (value: Endpoint) => void;
  locked?: boolean;
  disabled: boolean;
  result?: DiscoveredEndpoint;
  confirmed: boolean;
  onConfirm: (endpoint: Endpoint) => void;
}) {
  const { t } = useI18n();
  const message = result && discoveryMessage(result, value, confirmed);
  return <fieldset aria-label={t("accounts.endpointSettings", { protocol })} className="account-endpoint">
    <div className="account-endpoint-fields">
      <label className="field-label">{t("accounts.endpointHost", { protocol })}
        <input required className="field-input" autoCapitalize="none" spellCheck={false}
          disabled={disabled} readOnly={locked} value={value.host} onChange={(event) => update({ ...value, host: event.target.value })} />
      </label>
      <label className="field-label">{t("accounts.port")}
        <input required className="field-input" type="number" min={1} max={65535} aria-label={t("accounts.endpointPort", { protocol })}
          disabled={disabled} value={value.port || ""} onChange={(event) => update({ ...value, port: Number(event.target.value) })} />
      </label>
      <div className="field-label"><span>{t("accounts.encryption")}</span>
        <Select ariaLabel={t("accounts.endpointEncryption", { protocol })} value={value.tls} disabled={disabled}
          onValueChange={(tls) => update({ ...value, tls: tls as Endpoint["tls"] })}
          options={[{ value: "tls", label: "TLS" }, { value: "starttls", label: "STARTTLS" }]} />
      </div>
    </div>
    {message && <p className="text-xs text-muted-foreground">{message}</p>}
    {result?.status === "external" && !confirmed && <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border px-2.5 py-1.5 text-xs">
      <div className="min-w-0">
        <p className="text-muted-foreground">{t("accounts.externalPending")}</p>
        <p className="break-all">{endpointLabel(result.endpoint)}</p>
      </div>
      <Button type="button" variant="outline" size="sm" disabled={disabled}
        aria-label={t("accounts.useExternalServer", { protocol, host: result.endpoint.host })}
        onClick={() => onConfirm(result.endpoint)}>{t("accounts.useServer")}</Button>
    </div>}
  </fieldset>;
}

function manualSettings(discovery?: DomainDiscovery) {
  const imap = discovery?.imap;
  const smtp = discovery?.smtp;
  return {
    username: "",
    imap: imap?.status === "detected" ? imap.endpoint : { host: "", port: 993, tls: "tls" } as const,
    smtp: smtp?.status === "detected" ? smtp.endpoint : { host: "", port: 587, tls: "starttls" } as const,
    auto_saves_sent: false,
  };
}

function configuredSettings(profile: SetupProfile) {
  return {
    provider: profile.provider,
    auth_type: profile.sign_in[0].auth_type,
    imap: profile.imap,
    smtp: profile.smtp,
    username: "",
    auto_saves_sent: profile.provider !== "generic",
  };
}

type Mode = "save" | "test" | "authorize" | "delete";
type Submission = { mode: Mode; attemptId?: string; cancelled?: boolean };
type Props = { original: Account; setup?: never; onBack?: never } | { original?: never; setup: SetupDetails; onBack: () => void };

export function AccountDetails({ original, setup, onBack }: Props) {
  const { t, language } = useI18n();
  const [profile, setProfile] = useState(setup?.profile ?? null);
  const [manual, setManual] = useState(() => manualSettings(setup?.discovery));
  const [settings, setSettings] = useState<AccountSettings>(() => original ?? {
    ...manual,
    display_name: "", email: setup!.match.email, provider: "generic", auth_type: "password",
    sync_window_days: 90, color: randomAccountColor(useAppStore.getState().accounts), enabled: true, muted: false,
    ...(profile && configuredSettings(profile)),
  });
  const [confirmed, setConfirmed] = useState<Partial<Record<Protocol, boolean>>>({});
  const [password, setPassword] = useState("");
  const [clientSecret, setClientSecret] = useState("");
  const [busy, setBusy] = useState<Mode | null>(null);
  const [cancelling, setCancelling] = useState(false);
  const [notice, setNotice] = useState<{ text: string; error: boolean } | { key: MessageKey; error: boolean; protocol?: string } | null>(null);
  const [remove, setRemove] = useState(false);
  const preferences = useAppStore((state) => state.preferences);
  const updatePreferences = useAppStore((state) => state.updatePreferences);
  const [gmailClientId, setGmailClientId] = useState(preferences.gmail_client_id);
  const [outlookClientId, setOutlookClientId] = useState(preferences.outlook_client_id);
  const form = useRef<HTMLFormElement>(null);
  const name = useRef<HTMLInputElement>(null);
  const currentSubmission = useRef<Submission | null>(null);
  const mounted = useRef(false);

  useLayoutEffect(() => {
    mounted.current = true;
    name.current?.focus();
    return () => {
      mounted.current = false;
      const submission = currentSubmission.current;
      if (submission?.mode === "authorize") {
        submission.cancelled = true;
        if (submission.attemptId) {
          void command("cancel_account_authorization", { attemptId: submission.attemptId }).catch(() => {});
        }
      }
    };
  }, []);

  const oauth = settings.auth_type === "oauth2";
  const isGoogle = settings.provider === "gmail";
  const canReuse = original?.auth_type === settings.auth_type;
  const editableServers = !profile && settings.provider === "generic";
  const profileOptions = profile?.localized?.[language].sign_in ?? profile?.sign_in;
  const signIn = profileOptions?.find((option) => option.auth_type === settings.auth_type);
  const profiles = setup?.match.hosted_profiles ?? [];
  const update = (patch: Partial<AccountSettings>) => {
    setSettings((current) => ({ ...current, ...patch }));
    setNotice(null);
  };
  const clearCredentials = () => {
    setPassword("");
    setClientSecret("");
  };

  function selectProfile(value: string) {
    const selected = profiles.find((entry) => entry.id === value) ?? null;
    if (!profile) {
      const { imap, smtp, username, auto_saves_sent } = settings;
      setManual({ imap, smtp, username, auto_saves_sent });
    }
    setProfile(selected);
    clearCredentials();
    update(selected ? configuredSettings(selected) : { ...manual, provider: "generic", auth_type: "password" });
  }

  async function cancelAuthorization() {
    const submission = currentSubmission.current;
    if (submission?.mode !== "authorize" || submission.cancelled || cancelling) return;
    setCancelling(true);
    try {
      if (!submission.attemptId || await command("cancel_account_authorization", { attemptId: submission.attemptId })) {
        submission.cancelled = true;
        if (mounted.current && (!currentSubmission.current || currentSubmission.current === submission)) {
          setNotice({ key: "accounts.authCancelled", error: false });
        }
      }
    } catch (error) {
      if (mounted.current) setNotice({ text: (error as Error).message, error: true });
    } finally {
      if (mounted.current) setCancelling(false);
    }
  }

  async function run(mode: Mode, event?: FormEvent<HTMLFormElement>) {
    event?.preventDefault();
    if (currentSubmission.current || (mode !== "delete" && !form.current?.reportValidity())) return;
    if (editableServers && mode !== "delete") {
      const unconfirmed = protocols.find((protocol) => {
        const result = setup?.discovery?.[protocol];
        return result?.status === "external" && sameHost(settings[protocol].host, result.endpoint.host) && !confirmed[protocol];
      });
      if (unconfirmed) {
        setNotice({ key: "accounts.confirmExternal", protocol: protocolLabels[unconfirmed], error: true });
        return;
      }
    }
    const submission: Submission = { mode };
    currentSubmission.current = submission;
    setNotice(null);
    setBusy(mode);
    const args = { id: original?.id, settings, profile: profile?.id };
    try {
      if (mode === "test") {
        await command("test_account", { ...args, password: password || undefined });
        if (mounted.current) setNotice({ key: "accounts.testSuccess", error: false });
        return;
      }
      if (mode === "authorize" || (mode === "save" && oauth)) {
        const current = useAppStore.getState().preferences;
        const key = isGoogle ? "gmail_client_id" : "outlook_client_id";
        const clientId = (isGoogle ? gmailClientId : outlookClientId).trim();
        if (clientId !== current[key]) await updatePreferences({ [key]: clientId });
      }
      if (mode === "authorize") {
        if (submission.cancelled) return;
        const attemptId = await command("begin_account_authorization");
        submission.attemptId = attemptId;
        if (submission.cancelled) {
          await command("cancel_account_authorization", { attemptId });
          return;
        }
        await command("authorize_account", { ...args, attemptId, clientSecret: clientSecret || undefined });
      } else if (mode === "delete" && original) {
        await command("delete_account", { id: original.id });
      } else {
        await command("save_account", { ...args, password: password || undefined });
      }
      const store = useAppStore.getState();
      if (mounted.current) store.setAccountForm(null);
      await store.refreshAccounts().catch((error: Error) => store.setError(error.message));
    } catch (error) {
      if (mounted.current && !submission.cancelled) setNotice({ text: (error as Error).message, error: true });
    } finally {
      currentSubmission.current = null;
      if (mounted.current) setBusy(null);
    }
  }

  const passwordLabel = signIn?.label ?? (settings.provider === "qq" ? t("accounts.authCode") : isGoogle ? t("accounts.appPassword") : t("accounts.mailPassword"));
  const signInChoices = profileOptions
    ? profileOptions.map((option) => ({ value: option.auth_type, label: option.label }))
    : isGoogle ? [{ value: "oauth2", label: t("accounts.browserAuth") }, { value: "password", label: t("accounts.appPassword") }] : [];
  const disabled = Boolean(busy);
  return <div className="space-y-4">
  <form ref={form} className="account-details" onSubmit={(event) => void run(oauth && !canReuse ? "authorize" : "save", event)}>
    <fieldset disabled={disabled} className="account-detail-sections">
      <div className="account-detail-address">
        <div className="account-detail-identity">
          <dl className="min-w-0">
            <dt className="sr-only">{t("contacts.email")}</dt>
            <dd className="break-words text-sm font-medium">{settings.email}</dd>
          </dl>
          {!profiles.length && (profile || original) && <span className="text-xs text-muted-foreground">{profile?.localized?.[language].name ?? profile?.name ?? t(providerLabels[settings.provider])}</span>}
        </div>
        {onBack && <Button type="button" variant="ghost" size="sm" onClick={onBack}>{t("accounts.back")}</Button>}
      </div>
      <div className="account-detail-grid">
        <label className="field-label">{t("contacts.displayName")}
          <input ref={name} className="field-input" value={settings.display_name} placeholder={settings.email}
            onChange={(event) => update({ display_name: event.target.value })} />
        </label>
        {profiles.length > 0 && <div className="field-label"><span>{t("accounts.provider")}</span>
          <Select ariaLabel={t("accounts.provider")} value={profile?.id ?? "custom"} disabled={disabled} onValueChange={selectProfile}
            options={[{ value: "custom", label: setup?.discovery ? t("accounts.custom") : t("accounts.manual") }, ...profiles.map((entry) => ({ value: entry.id, label: entry.localized?.[language].name ?? entry.name }))]} />
        </div>}
        {(editableServers || profile?.allow_username_override) && <label className="field-label">{t("accounts.username")}
          <input className="field-input" value={settings.username} placeholder={t("accounts.usernameHint")} autoCapitalize="none"
            autoComplete="username" spellCheck={false} readOnly={Boolean(original)} onChange={(event) => update({ username: event.target.value })} />
        </label>}
        {signInChoices.length > 1 && <div className="field-label"><span>{t("accounts.signIn")}</span>
          <Select ariaLabel={t("accounts.signIn")} value={settings.auth_type} disabled={disabled} options={signInChoices}
            onValueChange={(auth_type) => {
              clearCredentials();
              update({ auth_type: auth_type as AuthType });
            }} />
        </div>}
        {!oauth && <label className="field-label">{passwordLabel}
          <input className="field-input" type="password" autoComplete="new-password" required={!canReuse}
            placeholder={canReuse ? t("accounts.keepCredential") : ""} value={password} onChange={(event) => setPassword(event.target.value)} />
        </label>}
      </div>
      {signIn && <p className="text-xs leading-relaxed text-muted-foreground">
        {signIn.guidance} <a href={signIn.help_url} target="_blank" rel="noreferrer" className="text-primary underline underline-offset-2">{t("accounts.help")}</a>
      </p>}
      {editableServers ? <div className="account-detail-servers">
        {setup?.discoveryError && <p role="status" className="text-xs text-muted-foreground">{setup.discoveryError}</p>}
        {protocols.map((protocol) => <EndpointFields key={protocol} protocol={protocolLabels[protocol]} value={settings[protocol]}
          locked={protocol === "imap" && Boolean(original)} disabled={disabled}
          result={setup?.discovery?.[protocol]} confirmed={Boolean(confirmed[protocol])}
          update={(endpoint) => update({ [protocol]: endpoint })}
          onConfirm={(endpoint) => {
            setConfirmed((current) => ({ ...current, [protocol]: true }));
            update({ [protocol]: endpoint });
          }} />)}
      </div> : <dl aria-label={profile ? t("accounts.presetServers") : t("accounts.savedServers")} className="account-detail-grid account-detail-servers text-xs">
        {protocols.map((protocol) => <div key={protocol} className="min-w-0">
          <dt className="text-muted-foreground">{protocolLabels[protocol]} · {tlsLabels[settings[protocol].tls]}</dt>
          <dd className="mt-0.5 break-all font-medium">{settings[protocol].host}:{settings[protocol].port}</dd>
        </div>)}
      </dl>}
      <details className="account-detail-advanced" open={original ? true : undefined}>
        <summary>{t("accounts.advanced")}</summary>
        <div className="account-detail-grid">
          {oauth && <>
            <label className="field-label">{t("accounts.desktopClientId")}
              <input className="field-input" value={isGoogle ? gmailClientId : outlookClientId}
                placeholder={t("accounts.defaultClientId")} autoComplete="off"
                onChange={(event) => (isGoogle ? setGmailClientId : setOutlookClientId)(event.target.value)} />
            </label>
            {isGoogle && <label className="field-label">{t("accounts.clientSecret")}
              <input className="field-input" type="password" value={clientSecret}
                onChange={(event) => setClientSecret(event.target.value)} autoComplete="new-password" />
            </label>}
          </>}
          <div className="field-label"><span>{t("accounts.syncRange")}</span>
            <Select ariaLabel={t("accounts.syncRange")} value={String(settings.sync_window_days)} disabled={disabled}
              onValueChange={(days) => update({ sync_window_days: Number(days) })}
              options={[{ value: "30", label: t("accounts.pastThirty") }, { value: "90", label: t("accounts.pastNinety") }, { value: "365", label: t("accounts.pastYear") }, { value: "0", label: t("navigation.all") }]} />
          </div>
          <label className="field-label">{t("accounts.color")}
            <input className="field-input field-color" type="color" value={settings.color} onChange={(event) => update({ color: event.target.value })} />
          </label>
          <div className="col-span-full flex flex-wrap gap-x-4 gap-y-1.5 text-xs">
            <label className="flex items-center gap-2"><input type="checkbox" checked={settings.enabled} onChange={(event) => update({ enabled: event.target.checked })} />{t("accounts.enableSync")}</label>
            <label className="flex items-center gap-2"><input type="checkbox" checked={settings.muted} onChange={(event) => update({ muted: event.target.checked })} />{t("accounts.mute")}</label>
            {settings.provider === "generic" && <label className="flex items-center gap-2">
              <input type="checkbox" checked={settings.auto_saves_sent} onChange={(event) => update({ auto_saves_sent: event.target.checked })} />{t("accounts.autoSent")}
            </label>}
          </div>
        </div>
      </details>
    </fieldset>
    {notice && <p role={notice.error ? "alert" : "status"} className={notice.error ? "text-sm text-destructive" : "text-sm text-primary"}>{"key" in notice ? t(notice.key, notice.protocol ? { protocol: notice.protocol } : undefined) : notice.text}</p>}
    {remove && <section className="rounded-lg border border-destructive/30 p-3 text-sm">
      <p>{t("accounts.removeConfirm", { email: original?.email ?? "" })}</p>
      <div className="mt-2 flex gap-2">
        <Button type="button" variant="outline" size="sm" disabled={disabled} onClick={() => setRemove(false)}>{t("common.cancel")}</Button>
        <Button type="button" variant="destructive" size="sm" disabled={disabled} onClick={() => void run("delete")}>{t("accounts.confirmRemove")}</Button>
      </div>
    </section>}
    <div className="flex flex-wrap items-center justify-end gap-2 border-t border-border pt-2.5">
      {original && <Button type="button" className="mr-auto" variant="ghost" disabled={disabled} onClick={() => setRemove(true)}>{t("accounts.remove")}</Button>}
      {busy === "authorize" && <Button type="button" variant="outline" disabled={cancelling} onClick={() => void cancelAuthorization()}>{t("accounts.cancelAuth")}</Button>}
      {(!oauth || canReuse) && <Button type="button" variant="outline" disabled={disabled} onClick={() => void run("test")}>{t("accounts.verify")}</Button>}
      {oauth && canReuse && <Button type="button" variant="outline" disabled={disabled} onClick={() => void run("authorize")}>{t("accounts.reauthorize")}</Button>}
      <Button type="submit" disabled={disabled}>{oauth && !canReuse ? t("accounts.authorizeBrowser") : t("accounts.verifySave")}</Button>
    </div>
    {busy && <p role="status" className="text-right text-xs text-muted-foreground">
      {busy === "authorize" ? t("accounts.authorizing") : busy === "delete" ? t("accounts.removing") : t("accounts.verifying")}
    </p>}
  </form>
  {original && <AccountAliases account={original} disabled={disabled} />}
  </div>;
}
