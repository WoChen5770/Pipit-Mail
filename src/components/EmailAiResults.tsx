import { LoaderCircle, RefreshCw, Sparkles, X } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { summaryTextNodes } from "../lib/email-ai-summary";
import type { EmailAiViewResult } from "../lib/use-email-ai";
import { TodoSuggestions } from "./TodoSuggestions";
import { Button } from "./ui/button";

export function EmailAiSummaryCard({ result, retry, close }: {
  result: EmailAiViewResult; retry: () => void; close: () => void;
}) {
  const openSettings = useAppStore((state) => state.setSettingsOpen);
  const pending = result.status === "loading";

  return <div className="email-ai-results">
    <section className="email-ai-result" aria-label="AI 总结" aria-busy={pending}>
      <header className="email-ai-result-header">
        <Sparkles size={15} aria-hidden="true" />
        <strong>AI 总结</strong>
        <button type="button" className="reader-tb-btn reader-tb-icon" aria-label="重新总结" title="重新总结" disabled={pending} onClick={retry}>
          <RefreshCw size={13} aria-hidden="true" />
        </button>
        <button type="button" className="reader-tb-btn reader-tb-icon ml-auto" aria-label="关闭AI 总结结果" onClick={close}><X size={13} /></button>
      </header>
      {pending && <p role="status" className="email-ai-result-status"><LoaderCircle size={14} className="animate-spin" aria-hidden="true" />正在总结…</p>}
      {result.status === "success" && result.output.action === "summarize" && <>
        <pre className="email-ai-result-text">{summaryTextNodes(result.output.text)}</pre>
        <TodoSuggestions key={JSON.stringify([result.ticket.messageId, result.ticket.version, result.ticket.generation])} ticket={result.ticket} />
      </>}
      {result.status === "error" && <div className="email-ai-result-error"><p role="alert">{result.error}</p><div className="email-ai-form-actions">
        <Button size="sm" variant="ghost" onClick={() => openSettings(true)}>打开偏好设置</Button>
      </div></div>}
    </section>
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
