import { create } from "zustand";
import { useEffect } from "react";
import { command, native, onCoreEvent } from "./ipc";
import { listenForComposeQuit } from "./compose-quit";
import type { Account, AccountAlias, Bootstrap, Preferences } from "./types";
import { useEmailAiStore } from "./email-ai-store";

const defaultPreferences: Preferences = {
  ui_style: "warm_editorial",
  show_list_avatars: true,
  hidden_unified_views: [],
  sidebar_count_mode: "unread",
  group_matching_messages: false,
  reader_default_content: "body",
  full_sync_interval_minutes: 5,
  fallback_poll_interval_seconds: 45,
  draft_autosave_enabled: false,
  draft_autosave_interval_seconds: null,
  load_remote_images: false,
  close_to_tray: true,
  close_to_tray_hint_shown: false,
  notifications_muted: false,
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
  settingsMailPage: "summary" | null;
  accounts: Account[];
  aliases: AccountAlias[];
  accountForm: "new" | Account | null;
  setAccountForm: (accountForm: "new" | Account | null) => void;
  refreshAccounts: () => Promise<void>;
  setBootstrap: (bootstrap: Bootstrap) => void;
  setError: (error: string | null) => void;
  setSettingsOpen: (open: boolean, page?: "summary") => void;
  updatePreferences: (preferences: Preferences) => Promise<void>;
}

export const useAppStore = create<AppStore>((set) => ({
  bootstrap: null, preferences: defaultPreferences, error: null, settingsOpen: false, settingsMailPage: null, accounts: [], aliases: [], accountForm: null,
  setAccountForm: (accountForm) => set({ accountForm }),
  refreshAccounts: async () => {
    if (!native) return;
    const [accounts, aliases] = await Promise.all([command("list_accounts"), command("list_account_aliases")]);
    set({ accounts, aliases });
  },
  setBootstrap: (bootstrap) => set({ bootstrap, preferences: bootstrap.preferences }),
  setError: (error) => set({ error }),
  setSettingsOpen: (settingsOpen, settingsMailPage) => set({ settingsOpen, settingsMailPage: settingsMailPage ?? null }),
  updatePreferences: async (preferences) => {
    const previous = useAppStore.getState().preferences;
    set({ preferences });
    try {
      if (native) await command("save_preferences", { preferences });
    } catch (error) {
      if (useAppStore.getState().preferences === preferences) set({ preferences: previous });
      set({ error: (error as Error).message }); throw error;
    }
  },
}));

export function useAppLifecycle() {
  const uiStyle = useAppStore((state) => state.preferences.ui_style);
  useEffect(() => listenForComposeQuit((message) => useAppStore.getState().setError(message)), []);
  useEffect(() => {
    let disposed = false;
    let stop: (() => void) | undefined;
    const refresh = async () => {
      try { const bootstrap = await command("get_bootstrap"); if (!disposed) useAppStore.getState().setBootstrap(bootstrap); }
      catch (error) { if (!disposed) useAppStore.getState().setError((error as Error).message); }
    };
    const fail = (error: unknown) => { if (!disposed) useAppStore.getState().setError((error as Error).message); };
    const refreshAccounts = () => { void useAppStore.getState().refreshAccounts().catch(fail); };
    if (native) void onCoreEvent((event) => {
      if (event.type === "preferences_changed") void refresh();
      if (event.type === "accounts_changed") refreshAccounts();
      if (event.type === "email_ai_settings_changed") void useEmailAiStore.getState().refresh();
    }).then((unlisten) => {
      if (disposed) unlisten();
      else { stop = unlisten; void refresh(); refreshAccounts(); void useEmailAiStore.getState().refresh(); }
    }).catch(fail);
    return () => { disposed = true; stop?.(); };
  }, []);
  useEffect(() => {
    const dark = uiStyle === "obsidian_precision";
    document.documentElement.dataset.uiStyle = uiStyle;
    document.documentElement.classList.toggle("dark", dark);
    const colors = { warm_editorial: "#f4efe7", quiet_paper: "#f3f2ed", floating_island: "#e7eef7", obsidian_precision: "#0f1117" };
    document.querySelector('meta[name="theme-color"]')?.setAttribute("content", colors[uiStyle]);
  }, [uiStyle]);
}
