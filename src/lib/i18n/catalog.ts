import { en } from "./en.ts";
import { locales, type MessageKey, type MessageValues, type UiLanguage } from "./types.ts";
import { zhCn } from "./zh-cn.ts";

export const messages = { zh_cn: zhCn, en };
const pluralRules = {
  zh_cn: new Intl.PluralRules(locales.zh_cn),
  en: new Intl.PluralRules(locales.en),
};

export function translate(language: UiLanguage, key: MessageKey, values?: MessageValues) {
  const message = messages[language][key];
  return values ? message.replace(/\{(\w+)\}/g, (placeholder, name: string) => String(values[name] ?? placeholder)) : message;
}

export function translatePlural(language: UiLanguage, count: number, one: MessageKey, other: MessageKey, values?: MessageValues) {
  return translate(language, pluralRules[language].select(count) === "one" ? one : other, values);
}
