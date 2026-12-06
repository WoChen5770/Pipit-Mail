import { useEffect, useId, useState } from "react";
import { displayMoment, getTodoFields, nowSeconds, reminderStatus, todoOverdue, type ReminderMode, type Todo, type TodoDraft, type TodoSuggestion } from "../lib/todos";

export function useTodoClock() {
  const [now, setNow] = useState(nowSeconds);
  useEffect(() => {
    const update = () => setNow(nowSeconds());
    const timer = window.setInterval(update, 1000);
    document.addEventListener("visibilitychange", update);
    window.addEventListener("focus", update);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", update);
      window.removeEventListener("focus", update);
    };
  }, []);
  return now;
}

export function TodoFields({ draft, original, now, change, showError }: {
  draft: TodoDraft; original: Todo | TodoSuggestion; now: number; change: (draft: TodoDraft) => void; showError: boolean;
}) {
  const titleId = useId();
  const dateId = useId();
  const timeId = useId();
  const reminderId = useId();
  const reminderDateId = useId();
  const reminderTimeId = useId();
  const { fields, error, effective, immediate } = getTodoFields(draft, original, now);
  const status = "reminder_status" in original &&
    (draft.reminder === "relative" ? fields.deadline_at === original.deadline_at : fields.custom_reminder_at === original.reminder_at)
    && draft.reminder === original.reminder_mode ? reminderStatus(original.reminder_status) : null;

  return <div className="todo-fields">
    <label htmlFor={titleId}>待办标题</label>
    <input id={titleId} className="field-input" value={draft.title} onChange={(event) => change({ ...draft, title: event.target.value })} />
    <div className="todo-date-fields">
      <label htmlFor={dateId}>截止日期<input id={dateId} className="field-input" type="date" value={draft.date} onChange={(event) => {
        const date = event.target.value;
        change({ ...draft, date, time: date ? draft.time : "", reminder: !date && draft.reminder === "relative" ? "off" : draft.reminder });
      }} /></label>
      <label htmlFor={timeId}>截止时刻<input id={timeId} className="field-input" type="time" value={draft.time} disabled={!draft.date} onChange={(event) => {
        const time = event.target.value;
        change({ ...draft, time, reminder: !time && draft.reminder === "relative" ? "off" : draft.reminder });
      }} /></label>
    </div>
    {todoOverdue(fields, now) && <p className="todo-overdue">逾期</p>}
    <label htmlFor={reminderId}>提醒</label>
    <select id={reminderId} className="field-input" value={draft.reminder} onChange={(event) =>
      change({ ...draft, reminder: event.target.value as ReminderMode, rearm: false })}>
      <option value="off">关闭</option>
      <option value="relative" disabled={!draft.date || !draft.time}>提前 6 小时</option>
      <option value="custom">自定义</option>
    </select>
    {draft.reminder === "custom" && <div className="todo-date-fields">
      <label htmlFor={reminderDateId}>提醒日期<input id={reminderDateId} className="field-input" type="date" value={draft.reminderDate}
        onChange={(event) => change({ ...draft, reminderDate: event.target.value })} /></label>
      <label htmlFor={reminderTimeId}>提醒时刻<input id={reminderTimeId} className="field-input" type="time" value={draft.reminderTime}
        onChange={(event) => change({ ...draft, reminderTime: event.target.value })} /></label>
    </div>}
    {effective != null && <p className="todo-muted">{immediate ? "立即提醒" : displayMoment(effective)}</p>}
    {status && !draft.rearm && <p className="todo-muted">{status}</p>}
    {status && draft.reminder === "relative" && fields.deadline_at != null && fields.deadline_at > now &&
      <label className="todo-checkbox-label"><input type="checkbox" checked={draft.rearm}
        onChange={(event) => change({ ...draft, rearm: event.target.checked })} />重新设置提前提醒</label>}
    {showError && error && <p className="todo-overdue" role="alert">{error}</p>}
  </div>;
}
