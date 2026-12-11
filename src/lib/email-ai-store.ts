import { create } from "zustand";
import { command, native } from "./ipc";
import type { EmailAiSettings } from "./types";

const defaults: EmailAiSettings = {
  privacy_mode: true, custom_rules: [], allowlist: [],
  providers: [], translation_enabled: false, summarization_enabled: false, target_language: "zh_cn",
  translation_service: "ai_model",
  azure_translation: { name: "Azure Translator", endpoint: "https://api.cognitive.microsofttranslator.com/translate", region: "", has_api_key: false },
  deepl_translation: { name: "DeepL", endpoint: "https://api.deepl.com/v2/translate", region: "", has_api_key: false },
  translation_version: "initial", summarization_version: "initial", cleanup_pending: 0,
  request_mode: "concurrent", max_concurrency: 3, auto_digest_enabled: false,
  auto_digest_scope: { type: "new_only" }, auto_digest_since: null, auto_digest_error: null,
};
let refreshGeneration = 0;

interface EmailAiStore {
  settings: EmailAiSettings;
  error: string | null;
  loaded: boolean;
  accept: (settings: EmailAiSettings) => void;
  refresh: () => Promise<void>;
}

export const useEmailAiStore = create<EmailAiStore>((set) => ({
  settings: defaults, error: null, loaded: !native,
  accept: (settings) => { ++refreshGeneration; set({ settings, loaded: true, error: null }); },
  refresh: async () => {
    if (!native) return;
    const generation = ++refreshGeneration;
    try {
      const settings = await command("get_email_ai_settings");
      if (generation === refreshGeneration) set({ settings, loaded: true, error: null });
    } catch (error) {
      if (generation === refreshGeneration) set({ error: (error as Error).message, loaded: true });
    }
  },
}));
