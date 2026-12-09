import type { UiLanguage } from "../types";
import type { zhCn } from "./zh-cn.ts";

export type { UiLanguage };
export type MessageKey = keyof typeof zhCn;
export type MessageCatalog = Record<MessageKey, string>;
export type MessageValues = Readonly<Record<string, string | number>>;

export const locales = { zh_cn: "zh-CN", en: "en-US" } as const satisfies Record<UiLanguage, string>;
export const documentLanguages = { zh_cn: "zh-CN", en: "en" } as const satisfies Record<UiLanguage, string>;
