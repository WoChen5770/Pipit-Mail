import { ListTodo, LoaderCircle, RefreshCw, Sparkles, X } from "lucide-react";
import { useLayoutEffect, useRef, useState } from "react";
import { useAppStore } from "../lib/app-state";
import { emailAiRoutes, sameEmailAiRoute } from "../lib/email-ai-context";
import { useEmailAiStore } from "../lib/email-ai-store";
import { summaryTextNodes } from "../lib/email-ai-summary";
import { command } from "../lib/ipc";
import { displayDeadline } from "../lib/todos";
import type { EmailAiViewResult } from "../lib/use-email-ai";
import { useWorkspace } from "../store";
import { TodoFormDialog } from "./TodoFields";
import { Button } from "./ui/button";

export function EmailAiSummaryCard({ result, retry, close }: {
  result: EmailAiViewResult; retry: () => void; close: () => void;
}) {
  const openSettings = useAppStore((state) => state.setSettingsOpen);
  const [confirming, setConfirming] = useState(false);
  const generateButton = useRef<HTMLButtonElement>(null);
  const mounted = useRef(false);
  const pending = result.status === "loading";
  const summary = result.status === "success" && result.output.action === "summarize" ? result.output : null;
  useLayoutEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);

  const isCurrent = () =>
    mounted.current && sameEmailAiRoute(result.ticket, emailAiRoutes(useEmailAiStore.getState().settings).summarize);

  return <div className="email-ai-results">
    <section className="email-ai-result" aria-label="AI 总结" aria-busy={pending}>
      <header className="email-ai-result-header">
        <Sparkles size={15} aria-hidden="true" />
        <strong>AI 总结</strong>
        <button type="button" className="reader-tb-btn reader-tb-icon" aria-label="重新总结" title="重新总结" disabled={pending} onClick={retry}>
          <RefreshCw size={13} aria-hidden="true" />
        </button>
        {summary && <Button ref={generateButton} type="button" variant="outline" size="sm"
          aria-haspopup="dialog" onClick={() => { if (isCurrent()) setConfirming(true); }}>
          <ListTodo aria-hidden="true" />生成待办
        </Button>}
        <button type="button" className="reader-tb-btn reader-tb-icon ml-auto" aria-label="关闭AI 总结结果" onClick={close}><X size={13} /></button>
      </header>
      {pending && <p role="status" className="email-ai-result-status"><LoaderCircle size={14} className="animate-spin" aria-hidden="true" />正在总结…</p>}
      {summary?.source_excerpted && <p className="email-ai-result-status">邮件较长，已根据正文片段生成总结。</p>}
      {summary && <dl className="email-ai-summary-fields">
        <dt>标题</dt><dd>{summary.title}</dd>
        <dt>详情</dt><dd>{summary.details ? summaryTextNodes(summary.details) : "无详情"}</dd>
        <dt>截止时间</dt><dd>{displayDeadline(summary)}</dd>
      </dl>}
      {result.status === "error" && <div className="email-ai-result-error"><p role="alert">{result.error}</p><div className="email-ai-form-actions">
        <Button size="sm" variant="ghost" onClick={() => openSettings(true)}>打开偏好设置</Button>
      </div></div>}
    </section>
    {summary && confirming && <TodoFormDialog original={summary} title="确认生成待办" confirmLabel="确认生成"
      description="请核对待办内容和提醒时间。已有待办时会打开已有事项。"
      close={() => setConfirming(false)}
      restoreFocus={() => { if (isCurrent()) generateButton.current?.focus(); }}
      save={async (fields) => {
        if (!isCurrent()) return;
        const id = await command("save_email_todo", { messageId: result.ticket.messageId, fields });
        if (isCurrent()) useWorkspace.getState().openTodo(id);
      }} />}
  </div>;
}

export function EmailAiTranslationStatus({ result, retry, close }: {
  result: Exclude<EmailAiViewResult, { status: "success" }>; retry: () => void; close: () => void;
}) {
  const openSettings = useAppStore((state) => state.setSettingsOpen);
  if (result.status === "loading") return <p className="reader-translation-status" role="status">
    <LoaderCircle size={12} className="animate-spin" aria-hidden="true" />正在翻译…
  </p>;
  return <div className="reader-translation-status">
    <span role="alert">{result.error}</span>
    {result.retryable && <button type="button" className="privacy-link" onClick={retry}>重试</button>}
    <button type="button" className="privacy-link" onClick={() => openSettings(true)}>打开偏好设置</button>
    <button type="button" className="reader-tb-btn reader-tb-icon ml-auto" aria-label="关闭翻译提示" onClick={close}><X size={13} /></button>
  </div>;
}
