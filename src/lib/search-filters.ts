export type AttachmentFilter = "include" | "exclude" | null;
export type ReadFilter = "unread" | "read" | null;
export type StarredFilter = "starred" | "unstarred" | null;

export type SearchFilterState = {
  attachment: AttachmentFilter;
  read: ReadFilter;
  starred: StarredFilter;
  after: string | null;
  before: string | null;
  account: string | null;
};

type FilterCategory = "attachment" | "read" | "starred" | "date" | "account" | "invalid";

type FilterToken = {
  category: FilterCategory;
  field: string;
  value: string;
  negated: boolean;
  valid: boolean;
};

type TokenSpan = { start: number; end: number; raw: string };

const DATE_PATTERN = /^(\d{4})-(\d{2})-(\d{2})$/;

function tokenizeQuery(query: string): TokenSpan[] {
  const tokens: TokenSpan[] = [];
  let start: number | null = null;
  let quoted = false;
  let escaped = false;
  let offset = 0;
  for (const character of query) {
    if (start === null) {
      if (/\s/u.test(character)) {
        offset += character.length;
        continue;
      }
      start = offset;
    }
    if (escaped) {
      escaped = false;
    } else if (character === "\\") {
      escaped = true;
    } else if (character === "\"") {
      quoted = !quoted;
    } else if (/\s/u.test(character) && !quoted) {
      tokens.push({ start, end: offset, raw: query.slice(start, offset) });
      start = null;
    }
    offset += character.length;
  }
  if (start !== null) tokens.push({ start, end: query.length, raw: query.slice(start) });
  return tokens;
}

function unquote(value: string) {
  if (value.length >= 2 && value.startsWith("\"") && value.endsWith("\"")) {
    return value.slice(1, -1).replace(/\\(["\\])/g, "$1");
  }
  return value;
}

function isDateString(value: string) {
  const match = DATE_PATTERN.exec(value);
  if (!match) return false;
  const year = Number(match[1]);
  const month = Number(match[2]);
  const day = Number(match[3]);
  const date = new Date(year, month - 1, day);
  return date.getFullYear() === year && date.getMonth() === month - 1 && date.getDate() === day;
}

function parseFilterToken(raw: string): FilterToken | null {
  const negated = raw.startsWith("-");
  const body = negated ? raw.slice(1) : raw;
  const separator = body.indexOf(":");
  if (separator <= 0) return null;
  const field = body.slice(0, separator).toLowerCase();
  const value = body.slice(separator + 1);
  const lowerValue = value.toLowerCase();
  if (field === "has") {
    return { category: "attachment", field, value: lowerValue, negated, valid: lowerValue === "attachment" };
  }
  if (field === "is") {
    if (lowerValue === "unread" || lowerValue === "read") {
      return { category: "read", field, value: lowerValue, negated, valid: true };
    }
    if (lowerValue === "starred") {
      return { category: "starred", field, value: lowerValue, negated, valid: true };
    }
    return { category: "invalid", field, value: lowerValue, negated, valid: false };
  }
  if (field === "before" || field === "after") {
    return { category: "date", field, value, negated, valid: !negated && isDateString(value) };
  }
  if (field === "account") {
    const account = unquote(value);
    return { category: "account", field, value: account, negated, valid: !negated && account.length > 0 };
  }
  return null;
}

export function parseSearchFilters(query: string): SearchFilterState {
  const state: SearchFilterState = {
    attachment: null,
    read: null,
    starred: null,
    after: null,
    before: null,
    account: null,
  };
  for (const token of tokenizeQuery(query)) {
    const filter = parseFilterToken(token.raw);
    if (!filter?.valid) continue;
    if (filter.category === "attachment") {
      state.attachment = filter.negated ? "exclude" : "include";
    } else if (filter.category === "read") {
      if (filter.value === "unread") state.read = filter.negated ? "read" : "unread";
      else state.read = filter.negated ? "unread" : "read";
    } else if (filter.category === "starred") {
      state.starred = filter.negated ? "unstarred" : "starred";
    } else if (filter.category === "date") {
      if (filter.field === "after") state.after = filter.value;
      else state.before = filter.value;
    } else if (filter.category === "account") {
      state.account = filter.value;
    }
  }
  return state;
}

function replaceFilterTokens(
  query: string,
  shouldRemove: (token: FilterToken) => boolean,
  additions: string[],
) {
  let output = "";
  let cursor = 0;
  for (const span of tokenizeQuery(query)) {
    const filter = parseFilterToken(span.raw);
    if (!filter || !shouldRemove(filter)) continue;
    output += query.slice(cursor, span.start);
    cursor = span.end;
  }
  output += query.slice(cursor);
  return [output.trim(), ...additions].filter(Boolean).join(" ");
}

function encodeAccount(account: string) {
  if (!/[\s"\\]/u.test(account)) return account;
  return `"${account.replace(/[\\"]/g, "\\$&")}"`;
}

export function setAttachmentFilter(query: string, value: AttachmentFilter) {
  return replaceFilterTokens(
    query,
    (token) => token.category === "attachment",
    value === "include" ? ["has:attachment"] : value === "exclude" ? ["-has:attachment"] : [],
  );
}

export function setReadFilter(query: string, value: ReadFilter) {
  return replaceFilterTokens(
    query,
    (token) => token.category === "read",
    value ? [`is:${value}`] : [],
  );
}

export function setStarredFilter(query: string, value: StarredFilter) {
  return replaceFilterTokens(
    query,
    (token) => token.category === "starred",
    value === "starred" ? ["is:starred"] : value === "unstarred" ? ["-is:starred"] : [],
  );
}

export function setAccountFilter(query: string, account: string | null) {
  return replaceFilterTokens(
    query,
    (token) => token.category === "account",
    account ? [`account:${encodeAccount(account)}`] : [],
  );
}

function formatLocalDate(date: Date) {
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, "0")}-${String(date.getDate()).padStart(2, "0")}`;
}

function localCalendarDate(today: Date) {
  return new Date(today.getFullYear(), today.getMonth(), today.getDate());
}

function shiftDate(value: string, days: number) {
  const match = DATE_PATTERN.exec(value);
  if (!match) return value;
  const date = new Date(Number(match[1]), Number(match[2]) - 1, Number(match[3]) + days);
  return formatLocalDate(date);
}

export function presetStartDate(days: number, today = new Date()) {
  const start = localCalendarDate(today);
  start.setDate(start.getDate() - (days - 1));
  return formatLocalDate(start);
}

export function activeDatePreset(filters: SearchFilterState, today = new Date()) {
  const tomorrow = shiftDate(formatLocalDate(today), 1);
  for (const days of [7, 30, 365]) {
    if (filters.after === presetStartDate(days, today) && (filters.before === null || filters.before === tomorrow)) {
      return days;
    }
  }
  return null;
}

export function dateRangeLabel(filters: SearchFilterState) {
  const end = filters.before ? shiftDate(filters.before, -1) : null;
  if (filters.after && end) return `${filters.after} – ${end}`;
  if (filters.after) return `${filters.after} –`;
  if (end) return `– ${end}`;
  return "";
}

export function dateRangeDraft(filters: SearchFilterState) {
  return {
    after: filters.after ?? "",
    before: filters.before ? shiftDate(filters.before, -1) : "",
  };
}

export function setDatePreset(query: string, days: number | null, today = new Date()) {
  const tomorrow = shiftDate(formatLocalDate(today), 1);
  return replaceFilterTokens(
    query,
    (token) => token.category === "date",
    days ? [`after:${presetStartDate(days, today)}`, `before:${tomorrow}`] : [],
  );
}

export function setDateRange(query: string, after: string, beforeInclusive: string) {
  if (after && !isDateString(after)) return query;
  if (beforeInclusive && !isDateString(beforeInclusive)) return query;
  if (after && beforeInclusive && after > beforeInclusive) return query;
  const additions: string[] = [];
  if (after) additions.push(`after:${after}`);
  if (beforeInclusive) additions.push(`before:${shiftDate(beforeInclusive, 1)}`);
  return replaceFilterTokens(query, (token) => token.category === "date", additions);
}

export function clearSearchFilters(query: string) {
  return replaceFilterTokens(query, (token) => token.category !== "invalid", []);
}
