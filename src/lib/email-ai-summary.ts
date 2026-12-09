import { createElement, type ReactNode } from "react";
import type { DigestCategory, DigestDateRange, SummaryItem, UiLanguage } from "./types";
import type { MessageKey } from "./i18n/types.ts";
import { translate } from "./i18n/catalog.ts";

export const digestCategories = {
  important: "summary.important", personal: "summary.personal", notification: "summary.notification",
  newsletter: "summary.newsletter", promotion: "summary.promotion", other: "summary.other",
} satisfies Record<DigestCategory, MessageKey>;

export const digestCategoryOrder = Object.keys(digestCategories) as DigestCategory[];

export type DigestedItem = SummaryItem & { digest: NonNullable<SummaryItem["digest"]> };

export function groupDigests(items: SummaryItem[]) {
  const groups = new Map(digestCategoryOrder.map((category) => [category, [] as DigestedItem[]]));
  for (const item of items) {
    if (item.digest) groups.get(item.digest.category)?.push({ ...item, digest: item.digest });
  }
  return groups;
}

export function todayRange(): DigestDateRange {
  const date = new Date();
  const day = [date.getFullYear(), date.getMonth() + 1, date.getDate()]
    .map((part) => String(part).padStart(2, "0")).join("-");
  return { type: "date_range", start_date: day, end_date: day };
}

export function dateRangeError({ start_date, end_date }: DigestDateRange, language: UiLanguage = "zh_cn"): string | null {
  if (![start_date, end_date].every((date) => {
    if (!/^\d{4}-\d{2}-\d{2}$/.test(date)) return false;
    const value = new Date(date + "T00:00:00Z");
    return Number.isFinite(value.valueOf()) && value.toISOString().startsWith(date);
  })) return translate(language, "summary.invalidDateRange");
  return start_date <= end_date ? null : translate(language, "summary.invalidDateOrder");
}

export function summaryTextNodes(text: string): ReactNode[] {
  const nodes: ReactNode[] = [];
  let start = 0;
  for (const match of text.matchAll(/\*\*(.*?)\*\*/gs)) {
    if (start < match.index) nodes.push(text.slice(start, match.index));
    nodes.push(match[1] ? createElement("strong", { key: match.index }, match[1]) : match[0]);
    start = match.index + match[0].length;
  }
  if (start < text.length) nodes.push(text.slice(start));
  return nodes;
}
