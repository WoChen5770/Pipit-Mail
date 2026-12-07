import { useEffect, useId, useState } from "react";
import {
  DEFAULT_DEADLINE_TIME, displayMoment, draftFrom, getTodoFields, nowSeconds, reminderStatus, todoOverdue,
  type ReminderMode, type Todo, type TodoDraft, type TodoFields as TodoValues,
} from "../lib/todos";
import type { EmailSummary } from "../lib/types";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";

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

export function TodoFormDialog({ original, title, description, confirmLabel, close, save, restoreFocus }: {
  original: EmailSummary | Todo;
  title: string;
  description?: string;
  confirmLabel: string;
  close: () => void;
  save: (fields: TodoValues) => Promise<void>;
  restoreFocus: () => void;
}) {
  const now = useTodoClock();
  const [draft, setDraft] = useState(() => draftFrom(original));
  const [attempted, setAttempted] = useState(false);
  const [saveError, setSaveError] = useState("");
  const [saving, setSaving] = useState(false);

  async function submit() {
    if (saving) return;
    setAttempted(true);
    setSaveError("");
    const { fields, error } = getTodoFields(draft, original, nowSeconds());
    if (error) return;
    setSaving(true);
    try {
      await save(fields);
    } catch (reason) {
      setSaveError((reason as Error).message);
    } finally {
      setSaving(false);
    }
  }

  return <Dialog open title={title} description={description}
    onOpenChange={(open) => { if (!open && !saving) close(); }}
    onCloseAutoFocus={(event) => { event.preventDefault(); restoreFocus(); }}>
    <form aria-busy={saving} onSubmit={(event) => { event.preventDefault(); void submit(); }}>
      <fieldset disabled={saving}><TodoFields draft={draft} original={original} now={now} change={setDraft} showError={attempted} /></fieldset>
      {saveError && <p className="todo-overdue" role="alert">{saveError}</p>}
      <div className="todo-dialog-actions">
        <Button type="button" variant="outline" onClick={close} disabled={saving}>取消</Button>
        <Button type="submit" disabled={saving}>{saving ? "正在保存…" : confirmLabel}</Button>
      </div>
    </form>
  </Dialog>;
}

function TodoFields({ draft, original, now, change, showError }: {
  draft: TodoDraft; original: EmailSummary | Todo; now: number; change: (draft: TodoDraft) => void; showError: boolean;
}) {
  const titleId = useId();
  const detailsId = useId();
  const dateId = useId();
  const timeId = useId();
  const reminderId = useId();
  const reminderDateId = useId();
  const reminderTimeId = useId();
  const { fields, error, effective, immediate } = getTodoFields(draft, original, now);
  const previous = "reminder_mode" in original ? original : null;
  const status = previous && draft.reminder === previous.reminder_mode &&
    (draft.reminder === "relative" ? fields.deadline_at === previous.deadline_at : fields.custom_reminder_at === previous.reminder_at)
    ? reminderStatus(previous.reminder_status) : null;

  return <div className="todo-fields">
    <label htmlFor={titleId}>标题</label>
    <input id={titleId} className="field-input" value={draft.title} onChange={(event) => change({ ...draft, title: event.target.value })} />
    <label htmlFor={detailsId}>详情</label>
    <textarea id={detailsId} className="field-input" rows={3} value={draft.details}
      onChange={(event) => change({ ...draft, details: event.target.value })} />
    <div className="todo-date-fields">
      <label htmlFor={dateId}>截止日期<input id={dateId} className="field-input" type="date" value={draft.date} onChange={(event) => {
        const date = event.target.value;
        change({ ...draft, date, time: date ? draft.time || DEFAULT_DEADLINE_TIME : "", reminder: !date && draft.reminder === "relative" ? "off" : draft.reminder });
      }} /></label>
      <label htmlFor={timeId}>截止时刻<input id={timeId} className="field-input" type="time" value={draft.time} disabled={!draft.date}
        onChange={(event) => change({ ...draft, time: event.target.value })}
        onBlur={() => { if (draft.date && !draft.time) change({ ...draft, time: DEFAULT_DEADLINE_TIME }); }} /></label>
    </div>
    {todoOverdue(fields, now) && <p className="todo-overdue">逾期</p>}
    <label htmlFor={reminderId}>提醒时间</label>
    <select id={reminderId} className="field-input" value={draft.reminder} onChange={(event) =>
      change({ ...draft, reminder: event.target.value as ReminderMode, rearm: false })}>
      <option value="off">关闭</option>
      <option value="relative" disabled={!draft.date}>提前 6 小时</option>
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
