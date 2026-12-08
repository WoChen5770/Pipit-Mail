import { createElement, type ReactNode } from "react";
import type { DigestCategory, DigestDateRange, SummaryItem } from "./types";

export const digestCategories = {
  important: "重要", personal: "私人", notification: "通知",
  newsletter: "订阅", promotion: "促销", other: "其他",
} satisfies Record<DigestCategory, string>;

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

export function dateRangeError({ start_date, end_date }: DigestDateRange): string | null {
  if (![start_date, end_date].every((date) => {
    if (!/^\d{4}-\d{2}-\d{2}$/.test(date)) return false;
    const value = new Date(date + "T00:00:00Z");
    return Number.isFinite(value.valueOf()) && value.toISOString().startsWith(date);
  })) return "请选择有效的开始和结束日期。";
  return start_date <= end_date ? null : "开始日期不能晚于结束日期。";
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
