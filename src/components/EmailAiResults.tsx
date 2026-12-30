import { useI18n } from "../lib/i18n";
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

export function EmailAiSummaryCard({ messageId, digest, pending, error, retry, showBody }: {
  messageId: string; digest: StoredEmailDigest | null; pending: boolean; error: string | null;
  retry: () => void; showBody: () => void;
}) {
  const { t, language } = useI18n();
  const openSettings = useAppStore((state) => state.setSettingsOpen);
  const [confirming, setConfirming] = useState(false);
  const generateButton = useRef<HTMLButtonElement>(null);
  const mounted = useRef(false);
  useLayoutEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);

  return <div className="email-ai-results">
    <section className="email-ai-result" aria-label={t("reader.aiSummary")} aria-busy={pending}>
      <header className="email-ai-result-header">
        <Sparkles size={15} aria-hidden="true" />
        <strong>{t("reader.aiSummary")}</strong>
        {digest && <span className="digest-category" data-category={digest.category}>{t(digestCategories[digest.category])}</span>}
        <button type="button" className="reader-tb-btn reader-tb-icon" aria-label={t("summary.regenerate")} title={t("summary.regenerate")} disabled={pending} onClick={retry}>
          <RefreshCw size={13} aria-hidden="true" />
        </button>
        {digest && <Button ref={generateButton} type="button" variant="outline" size="sm"
          aria-haspopup={digest.todo_id ? undefined : "dialog"} onClick={() => {
            if (digest.todo_id) useWorkspace.getState().openTodo(digest.todo_id);
            else setConfirming(true);
          }}>
          <ListTodo aria-hidden="true" />{digest.todo_id ? t("summary.viewTodo") : t("summary.createTodo")}
        </Button>}
        <button type="button" className="reader-tb-btn ml-auto" onClick={showBody}>{t("reader.showBody")}</button>
      </header>
      {pending && <p role="status" className="email-ai-result-status"><LoaderCircle size={14} className="animate-spin" aria-hidden="true" />{t("summary.generatingSummary")}</p>}
      {digest?.source_excerpted && <p className="email-ai-result-status">{t("summary.partialSummary")}</p>}
      {digest && <dl className="email-ai-summary-fields">
        <dt>{t("todos.title")}</dt><dd>{digest.title}</dd>
        <dt>{t("todos.details")}</dt><dd>{digest.details ? summaryTextNodes(digest.details) : t("todos.noDetails")}</dd>
        <dt>{t("todos.deadline")}</dt><dd>{displayDeadline(digest, language)}</dd>
      </dl>}
      {error && <div className="email-ai-result-error"><p role="alert">{error}</p><div className="email-ai-form-actions">
        <Button size="sm" variant="ghost" onClick={() => openSettings(true, "summary")}>{t("summary.openSettings")}</Button>
      </div></div>}
    </section>
    {digest && confirming && <TodoFormDialog original={digest} title={t("summary.confirmTodo")} confirmLabel={t("summary.createTodoConfirm")}
      description={t("summary.confirmTodoHint")}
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
  const { t } = useI18n();
  const openSettings = useAppStore((state) => state.setSettingsOpen);
  if (result.status === "loading") return <p className="reader-translation-status" role="status">
    <LoaderCircle size={12} className="animate-spin" aria-hidden="true" />{t("summary.translating")}
  </p>;
  return <div className="reader-translation-status">
    <span role="alert">{result.error}</span>
    {result.retryable && <button type="button" className="privacy-link" onClick={retry}>{t("common.retry")}</button>}
    <button type="button" className="privacy-link" onClick={() => openSettings(true, "translation")}>{t("summary.openSettings")}</button>
    <button type="button" className="reader-tb-btn reader-tb-icon ml-auto" aria-label={t("summary.closeTranslation")} onClick={close}><X size={13} /></button>
  </div>;
}
