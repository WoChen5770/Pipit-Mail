import type { EmailSummary } from "./types";

export type ReminderMode = "off" | "relative" | "custom";
export type ReminderStatus = "processed" | "missed" | "denied" | "failed";

type Deadline = Pick<EmailSummary, "deadline_date" | "deadline_at">;
export type TodoContent = Pick<EmailSummary, "title" | "details" | "deadline_date" | "deadline_at">;
export type Todo = TodoContent & {
  id: string;
  message_id: string;
  source_subject: string;
  action_excerpt: string;
  reminder_mode: ReminderMode;
  reminder_at: number | null;
  reminder_status: ReminderStatus | null;
  created_at: number;
  completed_at: number | null;
};

export type TodoFields = TodoContent & {
  reminder_mode: ReminderMode;
  custom_reminder_at: number | null;
  rearm_reminder: boolean;
};
export type TodoSource = { message_id: string; folder_id: string };

export type TodoDraft = {
  title: string;
  details: string;
  date: string;
  time: string;
  reminder: ReminderMode;
  reminderDate: string;
  reminderTime: string;
  rearm: boolean;
};

export type TodoScope = "pending" | "completed";
export const DEFAULT_DEADLINE_TIME = "18:00";
const SIX_HOURS = 6 * 60 * 60;
export const nowSeconds = () => Math.floor(Date.now() / 1000);

export function localDate(timestamp: number) {
  const date = new Date(timestamp * 1000);
  const pad = (value: number) => String(value).padStart(2, "0");
  return [String(date.getFullYear()).padStart(4, "0"), pad(date.getMonth() + 1), pad(date.getDate())].join("-");
}

function localTime(timestamp: number) {
  const date = new Date(timestamp * 1000);
  return [date.getHours(), date.getMinutes()].map((value) => String(value).padStart(2, "0")).join(":");
}

function validDate(value: string) {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(value) || value.startsWith("0000")) return false;
  const date = new Date(value + "T00:00:00Z");
  return Number.isFinite(date.valueOf()) && date.toISOString().slice(0, 10) === value;
}

function inputTime(date: string, time: string, previous?: number | null) {
  if (previous != null && localDate(previous) === date && localTime(previous) === time) return previous;
  if (!validDate(date) || !/^\d{2}:\d{2}$/.test(time)) return null;
  const value = new Date(date + "T" + time).valueOf() / 1000;
  return Number.isFinite(value) && localDate(value) === date && localTime(value) === time ? value : null;
}

export function draftFrom(item: TodoContent | Todo, now = nowSeconds()): TodoDraft {
  const exact = item.deadline_at;
  const date = exact == null ? item.deadline_date ?? "" : localDate(exact);
  const previous = "reminder_mode" in item ? item : null;
  const reminder = previous?.reminder_mode ?? (exact != null && exact > now ? "relative" : "off");
  const custom = reminder === "custom" ? previous?.reminder_at : null;
  return {
    title: item.title,
    details: item.details ?? "",
    date,
    time: exact == null ? (date ? DEFAULT_DEADLINE_TIME : "") : localTime(exact),
    reminder,
    reminderDate: custom == null ? "" : localDate(custom),
    reminderTime: custom == null ? "" : localTime(custom),
    rearm: false,
  };
}

export function getTodoFields(draft: TodoDraft, original: TodoContent | Todo, now: number) {
  const previous = "reminder_mode" in original ? original : null;
  const title = draft.title.trim();
  const time = draft.time || (draft.date ? DEFAULT_DEADLINE_TIME : "");
  const exact = time ? inputTime(draft.date, time, original.deadline_at) : null;
  const custom = draft.reminder === "custom" ? inputTime(draft.reminderDate, draft.reminderTime, previous?.reminder_at) : null;
  const unchanged = previous != null && !draft.rearm && draft.reminder === previous.reminder_mode && (
    draft.reminder === "off" || (draft.reminder === "relative" ? exact === previous.deadline_at : custom === previous.reminder_at)
  );
  let error = "";
  if (!title || Array.from(title).length > 500) error = "标题须为 1–500 个字符";
  else if (draft.date && !validDate(draft.date)) error = "请选择有效的截止日期";
  else if (time && exact == null) error = "请选择有效的截止日期和时刻";
  else if (draft.reminder === "relative" && exact == null) error = "提前 6 小时提醒需要具体截止时间";
  else if (draft.reminder === "custom" && !unchanged && (custom == null || custom <= now)) error = "自定义提醒须选择未来的日期和时刻";
  const relativeAt = draft.reminder === "relative" && exact != null && exact > now ? Math.max(now, exact - SIX_HOURS) : null;
  const effective = unchanged ? previous.reminder_at : draft.reminder === "custom" ? custom : relativeAt;
  const fields: TodoFields = {
    title,
    details: draft.details.trim() || null,
    deadline_date: null,
    deadline_at: exact,
    reminder_mode: draft.reminder === "relative" && !unchanged && relativeAt == null ? "off" : draft.reminder,
    custom_reminder_at: custom,
    rearm_reminder: draft.rearm,
  };
  return { fields, error, effective, immediate: !unchanged && relativeAt === now };
}

export function todoDate(item: Deadline) {
  return item.deadline_at == null ? item.deadline_date : localDate(item.deadline_at);
}

export function todoOverdue(item: Deadline, now: number) {
  return item.deadline_at == null
    ? item.deadline_date != null && item.deadline_date < localDate(now)
    : item.deadline_at <= now;
}

export function displayDeadline(item: Deadline) {
  return item.deadline_at == null ? item.deadline_date ?? "无截止时间" : displayMoment(item.deadline_at);
}

export function displayMoment(value: number) {
  return new Date(value * 1000).toLocaleString([], { dateStyle: "medium", timeStyle: "short" });
}

export function reminderStatus(status: ReminderStatus | null) {
  if (status === "processed") return "已处理";
  if (status === "missed") return "提醒已过期";
  if (status === "denied") return "系统通知已关闭。请在系统设置的「通知」中允许 Pipit Mail 发送通知，再设置新的提醒。";
  if (status === "failed") return "系统未能接收提醒。请检查系统通知后重新设置提醒。";
  return null;
}

export function todoGroups(todos: Todo[], scope: TodoScope, query: string, now: number) {
  const search = query.trim().toLocaleLowerCase();
  const items = todos.filter((todo) => (todo.completed_at == null) === (scope === "pending") &&
    (!search || todo.title.toLocaleLowerCase().includes(search) || todo.source_subject.toLocaleLowerCase().includes(search)));
  if (scope === "completed") {
    items.sort((left, right) => right.completed_at! - left.completed_at!);
    return [{ name: "", items }].filter((group) => group.items.length);
  }
  const groups = [
    { name: "逾期", items: [] as Todo[] },
    { name: "今天", items: [] as Todo[] },
    { name: "之后", items: [] as Todo[] },
    { name: "无截止时间", items: [] as Todo[] },
  ];
  items.sort((left, right) => {
    const a = todoDate(left);
    const b = todoDate(right);
    if (a == null || b == null) return a == null && b == null ? right.created_at - left.created_at : a == null ? 1 : -1;
    return a.localeCompare(b) || (left.deadline_at ?? Infinity) - (right.deadline_at ?? Infinity);
  });
  for (const item of items) {
    const date = todoDate(item);
    const index = date == null ? 3 : todoOverdue(item, now) ? 0 : date === localDate(now) ? 1 : 2;
    groups[index].items.push(item);
  }
  return groups.filter((group) => group.items.length);
}
