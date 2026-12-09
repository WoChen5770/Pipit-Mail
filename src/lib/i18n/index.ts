import { useAppStore } from "../app-state";
import { translate, translatePlural } from "./catalog.ts";
import { formatters } from "./format.ts";
import type { MessageKey, MessageValues, UiLanguage } from "./types.ts";

export function getUiLanguage() {
  return useAppStore.getState().preferences.ui_language;
}

export function t(key: MessageKey, values?: MessageValues, language = getUiLanguage()) {
  return translate(language, key, values);
}

function bindLanguage(language: UiLanguage) {
  return {
    language,
    t: (key: MessageKey, values?: MessageValues) => translate(language, key, values),
    plural: (count: number, one: MessageKey, other: MessageKey, values?: MessageValues) =>
      translatePlural(language, count, one, other, values),
    ...formatters[language],
  };
}

const i18n = { zh_cn: bindLanguage("zh_cn"), en: bindLanguage("en") };

export function getI18n(language = getUiLanguage()) {
  return i18n[language];
}

export function useI18n() {
  return getI18n(useAppStore((state) => state.preferences.ui_language));
}
