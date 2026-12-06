import { ListTodo, LoaderCircle } from "lucide-react";
import { useLayoutEffect, useRef, useState } from "react";
import { emailAiRoutes, endpointHost, sameEmailAiRoute, type EmailAiTicket } from "../lib/email-ai-context";
import { useEmailAiStore } from "../lib/email-ai-store";
import { command } from "../lib/ipc";
import { displayDeadline, displayMoment, draftFrom, getTodoFields, nowSeconds, type TodoDraft, type TodoSuggestion } from "../lib/todos";
import { TodoFields, useTodoClock } from "./TodoFields";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";

type State = { status: "idle" | "loading" | "empty" } | { status: "error"; error: string } | { status: "saved"; count: number };
type ReviewRow = { suggestion: TodoSuggestion; draft: TodoDraft; selected: boolean };

export function TodoSuggestions({ ticket }: { ticket: EmailAiTicket }) {
  const [state, setState] = useState<State>({ status: "idle" });
  const [review, setReview] = useState<TodoSuggestion[] | null>(null);
  const generation = useRef(0);
  const trigger = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => () => { ++generation.current; }, []);
  const isCurrent = () => sameEmailAiRoute(ticket, emailAiRoutes(useEmailAiStore.getState().settings).summarize);
  async function suggest() {
    if (!isCurrent()) return;
    const request = ++generation.current;
    setState({ status: "loading" });
    try {
      const output = await command("run_email_ai", {
        messageId: ticket.messageId, action: "suggest_todos", configurationVersion: ticket.version,
      });
      if (request !== generation.current || !isCurrent()) return;
      if (output.action !== "suggest_todos" || output.message_id !== ticket.messageId ||
        output.configuration_version !== ticket.version || output.provider_id !== ticket.provider_id ||
        output.model !== ticket.model || output.endpoint_host !== endpointHost(ticket.endpoint)) {
        throw new Error("待办建议与当前邮件或设置不匹配，请重试");
      }
      setState({ status: output.suggestions.length ? "idle" : "empty" });
      if (output.suggestions.length) setReview(output.suggestions);
    } catch (error) {
      if (request === generation.current && isCurrent()) setState({ status: "error", error: (error as Error).message });
    }
  }
  return <div className="todo-suggestion-actions">
    <Button ref={trigger} type="button" size="sm" variant="outline" disabled={state.status === "loading"}
      onClick={() => void suggest()}>
      {state.status === "loading" ? <LoaderCircle className="animate-spin" /> : <ListTodo />}
      {state.status === "loading" ? "正在生成待办…" : state.status === "error" ? "重试生成待办" : "生成待办"}
    </Button>
    {state.status === "loading" && <span role="status" className="sr-only">正在生成待办</span>}
    {state.status === "empty" && <span role="status">没有找到可添加的事项</span>}
    {state.status === "error" && <span role="alert" className="todo-overdue">{state.error}</span>}
    {state.status === "saved" && <span role="status">已确认 {state.count} 项待办</span>}
    {review && <Review restoreFocus={() => trigger.current?.focus()} suggestions={review} messageId={ticket.messageId} isCurrent={isCurrent}
      close={() => setReview(null)} saved={(count) => { setReview(null); setState({ status: "saved", count }); }} />}
  </div>;
}

function Review({ suggestions, messageId, isCurrent, close, saved, restoreFocus }: {
  suggestions: TodoSuggestion[]; messageId: string; isCurrent: () => boolean; close: () => void; saved: (count: number) => void; restoreFocus: () => void;
}) {
  const now = useTodoClock();
  const [rows, setRows] = useState<ReviewRow[]>(() => suggestions.map((suggestion) => ({
    suggestion, draft: draftFrom(suggestion, now), selected: !suggestion.already_added,
  })));
  const [busy, setBusy] = useState(false);
  const [attempted, setAttempted] = useState(false);
  const [failure, setFailure] = useState("");
  const count = rows.filter((row) => row.selected).length;
  const update = (index: number, row: ReviewRow) => setRows((previous) => previous.map((item, i) => i === index ? row : item));
  async function save() {
    if (busy || count === 0 || !isCurrent()) return;
    setAttempted(true);
    setFailure("");
    const at = nowSeconds();
    const selected = rows.filter((row) => row.selected).map(({ suggestion, draft }) => ({
      action_excerpt: suggestion.action_excerpt, ...getTodoFields(draft, suggestion, at),
    }));
    if (selected.some((entry) => entry.error)) return;
    setBusy(true);
    try {
      await command("save_email_todos", {
        messageId, selection: selected.map(({ fields, action_excerpt }) => ({ ...fields, action_excerpt })),
      });
    } catch (error) {
      setFailure((error as Error).message);
      setBusy(false);
      return;
    }
    if (isCurrent()) saved(count);
  }
  return <Dialog open onOpenChange={(open) => { if (!open && !busy) close(); }} title="审核邮件待办"
    onCloseAutoFocus={(event) => { event.preventDefault(); restoreFocus(); }}
    description="核对行动原文，勾选并编辑要保存的事项。" wide>
    <form onSubmit={(event) => { event.preventDefault(); void save(); }}>
      <fieldset disabled={busy} className="todo-review">
        {rows.map((row, index) => {
          const { suggestion, draft, selected } = row;
          const { fields, effective, immediate } = getTodoFields(draft, suggestion, now);
          return <section className="todo-review-row" key={suggestion.action_excerpt}>
            <div className="todo-review-heading">
              <label className="todo-checkbox-label">
                <input type="checkbox" checked={selected} disabled={suggestion.already_added}
                  onChange={(event) => update(index, { ...row, selected: event.target.checked })} />
                <strong>{draft.title || suggestion.title}</strong>
              </label>
              {suggestion.already_added && <span className="todo-muted">已添加</span>}
            </div>
            <blockquote>{suggestion.action_excerpt}</blockquote>
            {suggestion.deadline_excerpt && <p className="todo-muted">截止原文 · {suggestion.deadline_excerpt}</p>}
            {suggestion.deadline_unresolved && <p className="todo-muted">有些截止信息无法确定，请核对原文补充。</p>}
            {!suggestion.already_added && <details className="todo-review-edit">
              <summary>编辑 · {displayDeadline(fields)} · {immediate ? "立即提醒" : effective == null ? "提醒关闭" : `提醒 ${displayMoment(effective)}`}</summary>
              <TodoFields draft={draft} original={suggestion} now={now} showError={attempted && selected}
                change={(draft) => update(index, { ...row, draft })} />
            </details>}
          </section>;
        })}
      </fieldset>
      {failure && <p className="todo-overdue" role="alert">{failure}</p>}
      {attempted && rows.some((row) => row.selected && getTodoFields(row.draft, row.suggestion, now).error) &&
        <p className="todo-overdue" role="alert">请展开并检查已选事项的标题、截止时间和提醒。</p>}
      <div className="todo-dialog-actions">
        <Button type="button" variant="outline" onClick={close} disabled={busy}>取消</Button>
        <Button type="submit" disabled={busy || !count}>{busy ? "正在添加…" : `添加 ${count} 项`}</Button>
      </div>
    </form>
  </Dialog>;
}
