import { useI18n } from "../lib/i18n";
import type { MessageKey } from "../lib/i18n/types";
import { useCallback, useEffect, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { BellRing, Bot, Check, FileText, Filter, Languages, Mail, Palette, PenLine, User, X } from "lucide-react";
import { Dialog } from "./ui/dialog";
import { Select } from "./ui/select";
import { useAppStore } from "../lib/app-state";
import { command, native } from "../lib/ipc";
import { cancelPendingCrossfade, cancelSurfaceCrossfade, crossfadeSurface } from "../lib/surface-motion";
import { draftAutosaveIntervals, undoSendDelays } from "../lib/compose-policy";
import type { Preferences, UiStyle } from "../lib/types";
import { configurableUnifiedViews, type UnifiedView } from "../lib/unified-views";
import { viewLabel } from "../store";
import { AccountSettingsList } from "./Accounts";
import { Signatures } from "./Signatures";
import { Rules } from "./Rules";
import { EmailAiSettings, type EmailAiSettingsPage } from "./EmailAiSettings";
import { UpdateVersionButton } from "./UpdateVersionButton";

type Tab = "appearance" | "reading" | "sync" | "accounts" | "signatures" | "rules" | EmailAiSettingsPage;
const groups: { label: MessageKey; tabs: { id: Tab; label: MessageKey; icon: typeof Palette }[] }[] = [
  { label: "settings.groupInterface", tabs: [{ id: "appearance", label: "settings.appearance", icon: Palette }, { id: "reading", label: "settings.reading", icon: Mail }, { id: "sync", label: "settings.sync", icon: BellRing }] },
  { label: "settings.groupAccounts", tabs: [{ id: "accounts", label: "settings.accounts", icon: User }, { id: "signatures", label: "settings.signatures", icon: PenLine }, { id: "rules", label: "settings.rules", icon: Filter }] },
  { label: "settings.groupTools", tabs: [
    { id: "models", label: "settings.models", icon: Bot },
    { id: "translation", label: "settings.translation", icon: Languages },
    { id: "summary", label: "settings.summary", icon: FileText },
  ] },
];
const themes: { value: UiStyle; name: MessageKey; description: MessageKey; default?: boolean }[] = [
  { value: "quiet_paper", name: "settings.quietPaper", description: "settings.quietPaperDescription", default: true },
  { value: "warm_editorial", name: "settings.warmEditorial", description: "settings.warmEditorialDescription" },
  { value: "floating_island", name: "settings.floatingIsland", description: "settings.floatingIslandDescription" },
  { value: "obsidian_precision", name: "settings.obsidianPrecision", description: "settings.obsidianPrecisionDescription" },
];
const folderSyncMinutes = [1, 3, 5, 10, 15, 30, 60];
const inboxPollSeconds = [15, 30, 45, 60, 120, 300];
function intervalChoices(presets: number[], current: number) { return presets.includes(current) ? presets : [...presets, current].sort((a, b) => a - b); }
function Toggle({ label, description, checked, disabled, onChange }: { label: string; description?: string; checked: boolean; disabled?: boolean; onChange: (checked: boolean) => void }) {
  return <label className="settings-toggle"><span><strong>{label}</strong>{description && <small>{description}</small>}</span><input type="checkbox" role="switch" checked={checked} disabled={disabled} onChange={(event) => onChange(event.target.checked)} /></label>;
}

function AutostartToggle() {
  const { t } = useI18n();
  const setError = useAppStore((state) => state.setError);
  const [enabled, setEnabled] = useState<boolean | null>(null);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    if (!native) return;
    let disposed = false;
    void command("get_autostart_enabled").then((value) => {
      if (!disposed) setEnabled(value);
    }).catch((error: Error) => {
      if (!disposed) setError(error.message);
    });
    return () => { disposed = true; };
  }, [setError]);

  const change = async (checked: boolean) => {
    if (!native || enabled === null || saving) return;
    setSaving(true);
    try {
      setEnabled(await command("set_autostart_enabled", { enabled: checked }));
    } catch (error) {
      setError((error as Error).message);
    } finally {
      setSaving(false);
    }
  };

  return <Toggle label={t("settings.autostart")} description={native ? t("settings.autostartDescription") : t("common.desktopOnly")}
    checked={enabled ?? false} disabled={!native || enabled === null || saving} onChange={(checked) => { void change(checked); }} />;
}

export function Settings() {
  const { language, t, formatInterval } = useI18n();
  const { settingsOpen, settingsMailPage, setSettingsOpen, preferences, updatePreferences, error, setError, appVersion } = useAppStore(useShallow((state) => ({
    settingsOpen: state.settingsOpen,
    settingsMailPage: state.settingsMailPage,
    setSettingsOpen: state.setSettingsOpen,
    preferences: state.preferences,
    updatePreferences: state.updatePreferences,
    error: state.error,
    setError: state.setError,
    appVersion: state.bootstrap?.version,
  })));
  const [tab, setTab] = useState<Tab>("appearance");
  const [scrollTarget, setScrollTarget] = useState<{ page: EmailAiSettingsPage; section: "privacy"; nonce: number } | null>(null);
  const contentRef = useRef<HTMLDivElement>(null);
  const scrollNonce = useRef(0);
  useEffect(() => {
    if (settingsMailPage) setTab(settingsMailPage);
  }, [settingsMailPage]);
  const emailPage = tab === "models" || tab === "translation" || tab === "summary" ? tab : null;
  const resetContentScroll = useCallback(() => {
    if (contentRef.current) contentRef.current.scrollTop = 0;
  }, []);
  const clearScrollTarget = useCallback(() => {
    setScrollTarget(null);
  }, []);
  const update = (patch: Partial<Preferences>) => { void updatePreferences(patch).catch(() => {}); };
  const setUnifiedViewVisible = (id: UnifiedView, visible: boolean) => {
    const hidden = useAppStore.getState().preferences.hidden_unified_views;
    update({ hidden_unified_views: visible ? hidden.filter((entry) => entry !== id) : hidden.includes(id) ? hidden : [...hidden, id] });
  };
  const switchTab = (next: Tab, keepScrollTarget = false) => {
    if (!keepScrollTarget) setScrollTarget(null);
    if (next === tab) {
      cancelPendingCrossfade("settings");
      if (!keepScrollTarget) resetContentScroll();
    } else {
      crossfadeSurface("settings", () => {
        setTab(next);
        if (!keepScrollTarget) resetContentScroll();
      });
    }
  };
  const navigateEmailAi = useCallback((next: EmailAiSettingsPage, section?: "privacy") => {
    if (section) setScrollTarget({ page: next, section, nonce: ++scrollNonce.current });
    else setScrollTarget(null);
    if (next === tab) {
      cancelPendingCrossfade("settings");
      if (!section) resetContentScroll();
    } else {
      crossfadeSurface("settings", () => {
        setTab(next);
        if (!section) resetContentScroll();
      });
    }
  }, [tab, resetContentScroll]);
  return <Dialog open={settingsOpen} onOpenChange={(open) => {
    if (!open) cancelSurfaceCrossfade("settings");
    setSettingsOpen(open);
  }} title={t("settings.title")} variant="settings">
    <div className="settings-layout">
      <aside className="settings-nav">
        <div className="settings-nav-title">{t("settings.title")}</div>
        <div className="settings-nav-scroll">
          {groups.map((group) => <div key={group.label} className="settings-nav-group">
            <span>{t(group.label)}</span>
            {group.tabs.map(({ id, label, icon: Icon }) => <button key={id} aria-current={tab === id ? "page" : undefined} onClick={() => switchTab(id)}><Icon size={16} /><span>{t(label)}</span></button>)}
          </div>)}
        </div>
        <div className="settings-nav-foot">
          <span>PipitMail</span>
          <UpdateVersionButton version={appVersion ?? ""} />
        </div>
      </aside>
      <div ref={contentRef} className="settings-content" data-crossfade-surface="settings">
        {error && <div role="alert" className="mb-4 flex items-start gap-2 text-sm text-destructive">
          <p className="min-w-0 flex-1 break-words">{error}</p>
          <button type="button" aria-label={t("workspace.dismissNotice")} onClick={() => setError(null)}><X size={16} /></button>
        </div>}
        <div key={emailPage ? "email-tools" : tab} className="settings-tab-panel">
        {tab === "appearance" && <section className="settings-section settings-appearance">
          <div className="settings-section-heading"><h2>{t("settings.appearance")}</h2></div>
          <section className="space-y-2">
            <div className="flex items-baseline justify-between gap-3">
              <h3 className="text-sm font-semibold">{t("settings.themePresets")}</h3>
              <span className="settings-card-sub">{t("settings.themeCount")}</span>
            </div>
            <div className="settings-card settings-presets-card">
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
                    <div className="theme-card-label"><strong>{t(theme.name)}</strong>{theme.default && <span className="default-tag">{t("settings.defaultTheme")}</span>}</div>
                    <p>{t(theme.description)}</p>
                  </button>;
                })}
              </div>
            </div>
          </section>
          <section className="space-y-2">
            <h3 className="text-sm font-semibold">{t("settings.interfaceSection")}</h3>
            <div className="settings-card">
              <div className="settings-field-row">
                <span><strong>{t("settings.interfaceLanguage")}</strong><small>{t("settings.interfaceLanguageDescription")}</small></span>
                <Select className="settings-select" ariaLabel={t("settings.interfaceLanguage")} align="end" value={language}
                  onValueChange={(value) => { if (value === "zh_cn" || value === "en") update({ ui_language: value }); }}
                  options={[{ value: "zh_cn", label: "简体中文", lang: "zh-CN" }, { value: "en", label: "English", lang: "en" }]} />
              </div>
              <div className="settings-field-row">
                <span><strong>{t("settings.countMode")}</strong><small>{t("settings.countModeDescription")}</small></span>
                <Select className="settings-select" ariaLabel={t("settings.countMode")} align="end" value={preferences.sidebar_count_mode} onValueChange={(value) => update({ sidebar_count_mode: value as Preferences["sidebar_count_mode"] })} options={[{ value: "unread", label: t("settings.unreadCount") }, { value: "all", label: t("settings.totalCount") }]} />
              </div>
              <Toggle label={t("settings.showAvatars")} description={t("settings.showAvatarsDescription")} checked={preferences.show_list_avatars} onChange={(checked) => update({ show_list_avatars: checked })} />
            </div>
          </section>
          <section className="space-y-2" aria-labelledby="settings-unified-views-title">
            <div>
              <h3 id="settings-unified-views-title" className="text-sm font-semibold">{t("settings.unifiedViews")}</h3>
              <p className="settings-help">{t("settings.unifiedViewsDescription")}</p>
            </div>
            <div className="settings-card settings-unified-views">
              <div className="settings-unified-view-options">
                {configurableUnifiedViews.map(({ id }) => <Toggle key={id} label={viewLabel(id, language)}
                  checked={!preferences.hidden_unified_views.includes(id)} onChange={(visible) => setUnifiedViewVisible(id, visible)} />)}
              </div>
            </div>
          </section>
        </section>}
        {tab === "reading" && <section className="settings-section">
          <div className="settings-section-heading"><div><h2>{t("settings.reading")}</h2><p>{t("settings.readingDescription")}</p></div></div>
          <section className="space-y-2">
            <h3 className="text-sm font-semibold">{t("settings.readingSection")}</h3>
            <div className="settings-card">
              <Toggle label={t("settings.groupMail")} description={t("settings.groupMailDescription")} checked={preferences.group_matching_messages} onChange={(checked) => update({ group_matching_messages: checked })} />
              <Toggle label={t("settings.remoteImages")} description={t("settings.remoteImagesDescription")} checked={preferences.load_remote_images} onChange={(checked) => update({ load_remote_images: checked })} />
            </div>
          </section>
          <section className="space-y-2">
            <h3 className="text-sm font-semibold">{t("settings.draftSection")}</h3>
            <div className="settings-card">
              <Toggle label={t("settings.autosave")} description={t("settings.autosaveDescription")} checked={preferences.draft_autosave_enabled} onChange={(checked) => update({ draft_autosave_enabled: checked })} />
              <div className="settings-field-row">
                <span><strong>{t("settings.autosaveInterval")}</strong><small>{preferences.draft_autosave_enabled && preferences.draft_autosave_interval_seconds === null ? t("settings.chooseInterval") : t("settings.autosaveHint")}</small></span>
                <Select className="settings-select" ariaLabel={t("settings.autosaveInterval")} disabled={!preferences.draft_autosave_enabled} value={String(preferences.draft_autosave_interval_seconds ?? "unset")}
                  onValueChange={(value) => update({ draft_autosave_interval_seconds: value === "unset" ? null : Number(value) })}
                  options={[{ value: "unset", label: t("settings.intervalUnset") }, ...draftAutosaveIntervals.map((seconds) => ({ value: String(seconds), label: seconds < 60 ? formatInterval(seconds, "second") : formatInterval(seconds / 60, "minute") }))]} />
              </div>
            </div>
          </section>
          <section className="space-y-2">
            <h3 className="text-sm font-semibold">{t("settings.sendingSection")}</h3>
            <div className="settings-card">
              <div className="settings-field-row">
                <span><strong>{t("settings.undoSendDelay")}</strong><small>{t("settings.undoSendDelayDescription")}</small></span>
                <Select className="settings-select" ariaLabel={t("settings.undoSendDelay")} value={String(preferences.undo_send_seconds)}
                  onValueChange={(value) => update({ undo_send_seconds: Number(value) })}
                  options={undoSendDelays.map((seconds) => ({ value: String(seconds), label: seconds === 0 ? t("settings.undoSendOff") : formatInterval(seconds, "second") }))} />
              </div>
              <Toggle label={t("settings.preSendChecks")} description={t("settings.preSendChecksDescription")} checked={preferences.pre_send_checks_enabled} onChange={(checked) => update({ pre_send_checks_enabled: checked })} />
            </div>
          </section>
        </section>}
        {tab === "sync" && <section className="settings-section">
          <div className="settings-section-heading"><div><h2>{t("settings.sync")}</h2><p>{t("settings.syncDescription")}</p></div></div>
          <section className="space-y-2">
            <h3 className="text-sm font-semibold">{t("settings.syncSection")}</h3>
            <div className="settings-card settings-form-grid">
              <div className="field-label"><span>{t("settings.folderSync")}</span><Select ariaLabel={t("settings.folderSync")} value={String(preferences.full_sync_interval_minutes)} onValueChange={(value) => update({ full_sync_interval_minutes: Number(value) })} options={intervalChoices(folderSyncMinutes, preferences.full_sync_interval_minutes).map((minutes) => ({ value: String(minutes), label: formatInterval(minutes, "minute") }))} /></div>
              <div className="field-label"><span>{t("settings.inboxPoll")}</span><Select ariaLabel={t("settings.inboxPoll")} value={String(preferences.fallback_poll_interval_seconds)} onValueChange={(value) => update({ fallback_poll_interval_seconds: Number(value) })} options={intervalChoices(inboxPollSeconds, preferences.fallback_poll_interval_seconds).map((seconds) => ({ value: String(seconds), label: seconds % 60 === 0 ? formatInterval(seconds / 60, "minute") : formatInterval(seconds, "second") }))} /></div>
              <p className="settings-help">{t("settings.idleHint")}</p>
            </div>
          </section>
          <section className="space-y-2">
            <h3 className="text-sm font-semibold">{t("settings.traySection")}</h3>
            <div className="settings-card">
              <AutostartToggle />
              <Toggle label={t("settings.closeToTray")} checked={preferences.close_to_tray} onChange={(checked) => update({ close_to_tray: checked })} />
              <Toggle label={t("settings.muteMail")} checked={preferences.notifications_muted} onChange={(checked) => update({ notifications_muted: checked })} />
            </div>
          </section>
        </section>}
        {tab === "accounts" && <AccountSettingsList />}
        {tab === "signatures" && <Signatures />}
        {tab === "rules" && <Rules />}
        {emailPage && <EmailAiSettings page={emailPage} onNavigate={navigateEmailAi}
          scrollTarget={scrollTarget} onScrollTargetHandled={clearScrollTarget} onResetScroll={resetContentScroll} />}
        </div>
      </div>
    </div>
  </Dialog>;
}
