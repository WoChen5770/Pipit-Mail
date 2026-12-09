import { useEffect, useId, useState } from "react";
import { useAppStore } from "../lib/app-state";
import { dateRangeError, todayRange } from "../lib/email-ai-summary";
import { useEmailAiStore } from "../lib/email-ai-store";
import { command, onCoreEvent } from "../lib/ipc";
import type { AutoDigestPreview, AutoDigestScope, AutoDigestSelection, DigestDateRange, ReaderContent } from "../lib/types";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";
import { Select } from "./ui/select";

const scopes = [
  { value: "new_only", label: "仅新收到的邮件" },
  { value: "1", label: "最近 1 天" },
  { value: "3", label: "最近 3 天" },
  { value: "7", label: "最近 7 天" },
  { value: "date_range", label: "自定义日期段" },
];
const readerOptions: { value: ReaderContent; label: string }[] = [
  { value: "summary", label: "摘要" },
  { value: "body", label: "正文" },
];

export function DigestDateInputs({ range, onChange, disabled }: {
  range: DigestDateRange;
  onChange: (range: DigestDateRange) => void;
  disabled?: boolean;
}) {
  return <div className="digest-date-inputs">
    <label>开始日期<input type="date" value={range.start_date} disabled={disabled}
      onChange={(event) => onChange({ ...range, start_date: event.target.value })} /></label>
    <label>结束日期<input type="date" value={range.end_date} disabled={disabled}
      onChange={(event) => onChange({ ...range, end_date: event.target.value })} /></label>
  </div>;
}

export function EmailAutoDigestSettings({ disabled, canEnable }: { disabled: boolean; canEnable: boolean }) {
  const { settings, accept, refresh } = useEmailAiStore();
  const readerContent = useAppStore((state) => state.preferences.reader_default_content);
  const readerContentLabelId = useId();
  const savedScope = settings.auto_digest_scope;
  const savedEnabled = settings.auto_digest_enabled;
  const [draft, setDraft] = useState<AutoDigestSelection | null>(null);
  const [preview, setPreview] = useState<{ scope: AutoDigestScope; data?: AutoDigestPreview; error?: string } | null>(null);
  const [previewRetry, setPreviewRetry] = useState(0);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState("");
  const enabled = canEnable && (draft?.enabled ?? savedEnabled);
  const scope = draft?.scope ?? savedScope;
  const scopeValue = scope.type === "recent_days" ? String(scope.days) : scope.type;
  const validation = scope.type === "date_range" ? dateRangeError(scope) : null;
  const previewScope = enabled && draft?.scope.type !== "new_only" ? draft?.scope : undefined;
  const currentPreview = preview?.scope === previewScope ? preview : null;

  useEffect(() => {
    if (!canEnable) setDraft(null);
  }, [canEnable]);
  useEffect(() => {
    if (!previewScope || validation) return;
    let live = true;
    void command("preview_auto_digest_scope", { scope: previewScope }).then((data) => {
      if (live) setPreview({ scope: previewScope, data });
    }).catch((error: Error) => {
      if (live) setPreview({ scope: previewScope, error: error.message });
    });
    return () => { live = false; };
  }, [previewScope, validation, previewRetry]);

  const update = async (selection: AutoDigestSelection) => {
    setBusy(true);
    setNotice("");
    try {
      accept(await command("select_auto_digest_scope", { selection }));
      setDraft(null);
    } catch (error) {
      setNotice((error as Error).message);
      await refresh();
    } finally {
      setBusy(false);
    }
  };
  const choose = (next: AutoDigestScope) => {
    setNotice("");
    const selection = { enabled: true, scope: next };
    if (next.type === "new_only") void update(selection);
    else setDraft(selection);
  };
  const resume = async () => {
    setBusy(true);
    setNotice("");
    try { accept(await command("resume_auto_digests")); }
    catch (error) { setNotice((error as Error).message); }
    finally { setBusy(false); }
  };

  return <section className="settings-card settings-card-padded email-auto-digest" aria-label="收信自动 AI 摘要">
    <label className="settings-toggle">
      <span><strong>收信自动 AI 摘要</strong><small>开启后，符合范围的收件箱邮件会在规则执行且正文缓存后，将主题和可读正文发送给当前模型。</small></span>
      <input type="checkbox" role="switch" checked={enabled} disabled={disabled || busy || !canEnable}
        onChange={(event) => {
          if (event.target.checked) choose(savedScope);
          else if (savedEnabled) void update({ enabled: false, scope: savedScope });
          else setDraft(null);
        }} />
    </label>
    <div className="settings-field-row email-reader-default">
      <strong id={readerContentLabelId}>默认显示</strong>
      <div className="email-ai-actions" role="radiogroup" aria-labelledby={readerContentLabelId}>
        {readerOptions.map(({ value, label }) => <label key={value} className="email-ai-model-choice">
          <input type="radio" name={readerContentLabelId} value={value} checked={readerContent === value} onChange={() => {
            const { preferences, updatePreferences } = useAppStore.getState();
            void updatePreferences({ ...preferences, reader_default_content: value }).catch(() => {});
          }} />{label}
        </label>)}
      </div>
    </div>
    <div className="settings-field-row">
      <strong>自动摘要范围</strong>
      <Select className="settings-select" ariaLabel="自动摘要范围" align="end"
        value={scopeValue} options={scopes} disabled={disabled || busy || !enabled}
        onValueChange={(value) => choose(value === "new_only" ? { type: "new_only" }
          : value === "date_range" ? todayRange() : { type: "recent_days", days: Number(value) as 1 | 3 | 7 })} />
    </div>
    {enabled && scope.type === "date_range" && <DigestDateInputs range={scope} onChange={choose} disabled={disabled || busy} />}
    {enabled && scope.type !== "new_only" && <p className="settings-help">开启后新收到的邮件也会继续自动生成摘要。</p>}
    {!canEnable && <p className="settings-help">请先选择模型并启用「摘要总结」。</p>}
    {enabled && validation && <p className="email-ai-notice" role="alert">{validation}</p>}
    {previewScope && <div className="email-auto-digest-preview">
      {!validation && (currentPreview?.error ? <p role="alert" className="settings-help">{currentPreview.error}
        <button type="button" className="privacy-link ml-2" onClick={() => { setPreview(null); setPreviewRetry((value) => value + 1); }}>重试预览</button>
      </p> : <p role="status" className="settings-help">{currentPreview?.data
        ? `预计 ${currentPreview.data.pending} 封待处理，其中 ${currentPreview.data.without_body} 封尚未缓存正文。` : "正在统计待处理邮件…"}</p>)}
      <p className="settings-help"><strong>处理历史邮件可能消耗大量 Token。</strong>确认后开始后台处理。</p>
      <div className="email-ai-actions">
        <Button type="button" variant="outline" size="sm" disabled={busy} onClick={() => setDraft(null)}>取消</Button>
        <Button type="button" size="sm" disabled={disabled || busy || Boolean(validation) || !currentPreview?.data}
          onClick={() => void update({ enabled: true, scope: previewScope, confirmed: true })}>确认应用</Button>
      </div>
    </div>}
    {savedEnabled && settings.auto_digest_error && <div className="email-ai-notice">
      <p role="alert">后台自动摘要已暂停。{settings.auto_digest_error}</p>
      <Button type="button" size="sm" variant="outline" disabled={disabled || busy} onClick={() => void resume()}>恢复自动摘要</Button>
    </div>}
    {notice && <p className="email-ai-notice" role="alert">{notice}</p>}
  </section>;
}

export function EmailDigestCacheSettings({ disabled }: { disabled: boolean }) {
  const [count, setCount] = useState<number | null>(null);
  const [confirming, setConfirming] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => {
    let live = true;
    let generation = 0;
    let release: (() => void) | undefined;
    const load = () => {
      const request = ++generation;
      void command("count_email_ai_digests").then((count) => {
        if (live && request === generation) setCount(count);
      }).catch((error: Error) => { if (live && request === generation) setError(error.message); });
    };
    load();
    void onCoreEvent((event) => {
      if (event.type === "email_ai_digest_changed" || event.type === "email_ai_digest_cache_cleared" || event.type === "mail_changed") load();
    }).then((stop) => { if (live) { release = stop; load(); } else stop(); })
      .catch((error: Error) => { if (live) setError(error.message); });
    return () => { live = false; release?.(); };
  }, []);
  const clear = async () => {
    setBusy(true);
    setError("");
    try {
      await command("clear_email_ai_digests");
      setConfirming(false);
    } catch (error) {
      setError((error as Error).message);
    } finally {
      setBusy(false);
    }
  };
  return <section className="settings-card settings-card-padded" aria-label="本地摘要缓存">
    <div className="email-ai-section-bar">
      <div><h3>本地摘要缓存</h3><p className="settings-help">{count === null ? "正在读取缓存数量…" : `已缓存 ${count} 封邮件的摘要`}</p></div>
      <Button type="button" variant="outline" size="sm" disabled={disabled || !count} onClick={() => setConfirming(true)}>清空本地摘要缓存</Button>
    </div>
    {!confirming && error && <p role="alert" className="email-ai-notice">{error}</p>}
    {confirming && <Dialog open onOpenChange={(open) => { if (!open && !busy) setConfirming(false); }}
      title="清空本地摘要缓存" description={`将删除本机已缓存的 ${count ?? 0} 封邮件摘要。`}>
      {error && <p role="alert" className="email-ai-notice">{error}</p>}
      <div className="email-ai-form-actions">
        <Button type="button" variant="outline" disabled={busy} onClick={() => setConfirming(false)}>取消</Button>
        <Button type="button" variant="destructive" disabled={busy} onClick={() => void clear()}>确认清空</Button>
      </div>
    </Dialog>}
  </section>;
}
