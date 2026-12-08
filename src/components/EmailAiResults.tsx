import { ListTodo, LoaderCircle, RefreshCw, Sparkles, X } from "lucide-react";
import { useLayoutEffect, useRef, useState } from "react";
import { useAppStore } from "../lib/app-state";
import { digestCategories, summaryTextNodes } from "../lib/email-ai-summary";
import { command } from "../lib/ipc";
import { displayDeadline } from "../lib/todos";
import type { StoredEmailDigest } from "../lib/types";
import type { EmailAiViewResult } from "../lib/use-email-ai";
import { useWorkspace } from "../store";
import { TodoFormDialog } from "./TodoFields";
import { Button } from "./ui/button";

export function EmailAiSummaryCard({ messageId, digest, pending, error, retry, close }: {
  messageId: string; digest: StoredEmailDigest | null; pending: boolean; error: string | null;
  retry: () => void; close: () => void;
}) {
  const openSettings = useAppStore((state) => state.setSettingsOpen);
  const [confirming, setConfirming] = useState(false);
  const generateButton = useRef<HTMLButtonElement>(null);
  const mounted = useRef(false);
  useLayoutEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);

  return <div className="email-ai-results">
    <section className="email-ai-result" aria-label="AI 摘要" aria-busy={pending}>
      <header className="email-ai-result-header">
        <Sparkles size={15} aria-hidden="true" />
        <strong>AI 摘要</strong>
        {digest && <span className="digest-category" data-category={digest.category}>{digestCategories[digest.category]}</span>}
        <button type="button" className="reader-tb-btn reader-tb-icon" aria-label="重新生成" title="重新生成" disabled={pending} onClick={retry}>
          <RefreshCw size={13} aria-hidden="true" />
        </button>
        {digest && <Button ref={generateButton} type="button" variant="outline" size="sm"
          aria-haspopup={digest.todo_id ? undefined : "dialog"} onClick={() => {
            if (digest.todo_id) useWorkspace.getState().openTodo(digest.todo_id);
            else setConfirming(true);
          }}>
          <ListTodo aria-hidden="true" />{digest.todo_id ? "查看待办" : "生成待办"}
        </Button>}
        <button type="button" className="reader-tb-btn reader-tb-icon ml-auto" aria-label="收起摘要卡片" onClick={close}><X size={13} /></button>
      </header>
      {pending && <p role="status" className="email-ai-result-status"><LoaderCircle size={14} className="animate-spin" aria-hidden="true" />正在生成摘要…</p>}
      {digest?.source_excerpted && <p className="email-ai-result-status">邮件较长，已根据正文片段生成摘要。</p>}
      {digest && <dl className="email-ai-summary-fields">
        <dt>标题</dt><dd>{digest.title}</dd>
        <dt>详情</dt><dd>{digest.details ? summaryTextNodes(digest.details) : "无详情"}</dd>
        <dt>截止时间</dt><dd>{displayDeadline(digest)}</dd>
      </dl>}
      {error && <div className="email-ai-result-error"><p role="alert">{error}</p><div className="email-ai-form-actions">
        <Button size="sm" variant="ghost" onClick={() => openSettings(true, "summary")}>打开偏好设置</Button>
      </div></div>}
    </section>
    {digest && confirming && <TodoFormDialog original={digest} title="确认生成待办" confirmLabel="确认生成"
      description="请核对待办内容和提醒时间。已有待办时会打开已有事项。"
      close={() => setConfirming(false)}
      restoreFocus={() => { if (mounted.current) generateButton.current?.focus(); }}
      save={async (fields) => {
        const id = await command("save_email_todo", { messageId, fields });
        if (mounted.current) useWorkspace.getState().openTodo(id);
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
