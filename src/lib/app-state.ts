import { create } from "zustand";
import { useEffect, useLayoutEffect } from "react";
import { command, native, onCoreEvent } from "./ipc";
import { listenForComposeQuit } from "./compose-quit";
import type { Account, AccountAlias, Bootstrap, Preferences } from "./types";
import { useEmailAiStore } from "./email-ai-store";
import { documentLanguages } from "./i18n/types";

const defaultPreferences: Preferences = {
  ui_style: "quiet_paper",
  ui_language: "zh_cn",
  show_list_avatars: true,
  hidden_unified_views: [],
  sidebar_count_mode: "unread",
  group_matching_messages: false,
  reader_default_content: "body",
  full_sync_interval_minutes: 5,
  fallback_poll_interval_seconds: 45,
  draft_autosave_enabled: false,
  draft_autosave_interval_seconds: null,
  undo_send_seconds: 5,
  pre_send_checks_enabled: true,
  load_remote_images: false,
  close_to_tray: true,
  close_to_tray_hint_shown: false,
  notifications_muted: false,
  auto_check_updates: true,
  auto_download_updates: true,
  gmail_client_id: "",
  outlook_client_id: "",
  sidebar_width: 232,
  list_width: 360,
};

interface AppStore {
  bootstrap: Bootstrap | null;
  preferences: Preferences;
  error: string | null;
  settingsOpen: boolean;
  settingsMailPage: "models" | "translation" | "summary" | null;
  accounts: Account[];
  aliases: AccountAlias[];
  accountForm: "new" | Account | null;
  setAccountForm: (accountForm: "new" | Account | null) => void;
  refreshAccounts: () => Promise<void>;
  setBootstrap: (bootstrap: Bootstrap) => void;
  setError: (error: string | null) => void;
  setSettingsOpen: (open: boolean, page?: "models" | "translation" | "summary") => void;
  updatePreferences: (patch: Partial<Preferences>) => Promise<void>;
}

let savedPreferences = defaultPreferences;
let bootstrapLoaded = false;
let preferenceWrites = Promise.resolve();
let preferencesRevision = 0;
let accountsRequest = 0;
const pendingPreferences: Partial<Preferences>[] = [];

export const useAppStore = create<AppStore>((set) => ({
  bootstrap: null, preferences: defaultPreferences, error: null, settingsOpen: false, settingsMailPage: null, accounts: [], aliases: [], accountForm: null,
  setAccountForm: (accountForm) => set({ accountForm }),
  refreshAccounts: async () => {
    if (!native) return;
    const request = ++accountsRequest;
    const [accounts, aliases] = await Promise.all([command("list_accounts"), command("list_account_aliases")]);
    if (request === accountsRequest) set({ accounts, aliases });
  },
  setBootstrap: (bootstrap) => {
    savedPreferences = { ...defaultPreferences, ...bootstrap.preferences };
    bootstrapLoaded = true;
    const merged = pendingPreferences.length
      ? Object.assign({}, savedPreferences, ...pendingPreferences)
      : savedPreferences;
    set({ bootstrap: { ...bootstrap, preferences: savedPreferences }, preferences: merged });
  },
  setError: (error) => set({ error }),
  setSettingsOpen: (settingsOpen, settingsMailPage) => set({ settingsOpen, settingsMailPage: settingsMailPage ?? null }),
  updatePreferences: async (patch) => {
    set((state) => ({ preferences: { ...state.preferences, ...patch } }));
    if (!native) return;

    preferencesRevision++;
    pendingPreferences.push(patch);
    const write = preferenceWrites.then(async () => {
      try {
        if (!bootstrapLoaded) {
          const bootstrap = await command("get_bootstrap");
          savedPreferences = { ...defaultPreferences, ...bootstrap.preferences };
          bootstrapLoaded = true;
          set({ bootstrap: { ...bootstrap, preferences: savedPreferences } });
        }
        const preferences = { ...savedPreferences, ...patch };
        await command("save_preferences", { preferences });
        savedPreferences = preferences;
        set((state) => ({ bootstrap: state.bootstrap && { ...state.bootstrap, preferences } }));
      } catch (error) {
        set({ error: (error as Error).message });
        throw error;
      } finally {
        pendingPreferences.shift();
        set({ preferences: Object.assign({}, savedPreferences, ...pendingPreferences) });
      }
    });
    preferenceWrites = write.catch(() => {});
    return write;
  },
}));

export function useAppLifecycle() {
  const uiStyle = useAppStore((state) => state.preferences.ui_style);
  const language = useAppStore((state) => state.preferences.ui_language);
  useLayoutEffect(() => {
    document.documentElement.lang = documentLanguages[language];
  }, [language]);
  useEffect(() => listenForComposeQuit((message) => useAppStore.getState().setError(message)), []);
  useEffect(() => {
    let disposed = false;
    let stop: (() => void) | undefined;
    let bootstrapRequest = 0;
    const refresh = async () => {
      const request = ++bootstrapRequest;
      const revision = preferencesRevision;
      await preferenceWrites;
      if (disposed || request !== bootstrapRequest || revision !== preferencesRevision) return;
      try {
        const bootstrap = await command("get_bootstrap");
        if (!disposed && request === bootstrapRequest && revision === preferencesRevision) useAppStore.getState().setBootstrap(bootstrap);
      }
      catch (error) { if (!disposed) useAppStore.getState().setError((error as Error).message); }
    };
    const fail = (error: unknown) => { if (!disposed) useAppStore.getState().setError((error as Error).message); };
    const refreshAccounts = () => { void useAppStore.getState().refreshAccounts().catch(fail); };
    if (native) {
      if (!bootstrapLoaded) void refresh();
      refreshAccounts();
      void useEmailAiStore.getState().refresh();
      void onCoreEvent((event) => {
        if (event.type === "preferences_changed") void refresh();
        if (event.type === "accounts_changed") refreshAccounts();
        if (event.type === "email_ai_settings_changed") void useEmailAiStore.getState().refresh();
      }).then((unlisten) => {
        if (disposed) unlisten();
        else stop = unlisten;
      }).catch(fail);
    }
    return () => { disposed = true; stop?.(); };
  }, []);
  useLayoutEffect(() => {
    const dark = uiStyle === "obsidian_precision";
    document.documentElement.dataset.uiStyle = uiStyle;
    document.documentElement.classList.toggle("dark", dark);
    const colors = { warm_editorial: "#f4efe7", quiet_paper: "#f3f2ed", floating_island: "#e7eef7", obsidian_precision: "#0f1117" };
    document.querySelector('meta[name="theme-color"]')?.setAttribute("content", colors[uiStyle]);
  }, [uiStyle]);
}
