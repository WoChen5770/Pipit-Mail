import type { MessageKey } from "../lib/i18n/types";
import { useI18n } from "../lib/i18n";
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
  { value: "new_only", label: "emailAi.onlyNew" },
  { value: "1", label: "emailAi.lastDay" },
  { value: "3", label: "emailAi.lastThree" },
  { value: "7", label: "emailAi.lastSeven" },
  { value: "date_range", label: "summary.customRange" },
] as const;
const readerOptions: { value: ReaderContent; label: MessageKey }[] = [
  { value: "summary", label: "emailAi.readerSummary" },
  { value: "body", label: "emailAi.readerBody" },
];

export function DigestDateInputs({ range, onChange, disabled }: {
  range: DigestDateRange;
  onChange: (range: DigestDateRange) => void;
  disabled?: boolean;
}) {
  const { t } = useI18n();
  return <div className="digest-date-inputs">
    <label>{t("emailAi.startDate")}<input type="date" value={range.start_date} disabled={disabled}
      onChange={(event) => onChange({ ...range, start_date: event.target.value })} /></label>
    <label>{t("emailAi.endDate")}<input type="date" value={range.end_date} disabled={disabled}
      onChange={(event) => onChange({ ...range, end_date: event.target.value })} /></label>
  </div>;
}

export function EmailAutoDigestSettings({ disabled, canEnable }: { disabled: boolean; canEnable: boolean }) {
  const { t, language, formatNumber } = useI18n();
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
  const validation = scope.type === "date_range" ? dateRangeError(scope, language) : null;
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

  return <section className="settings-card settings-card-padded email-auto-digest" aria-label={t("emailAi.automatic")}>
    <label className="settings-toggle">
      <span><strong>{t("emailAi.automatic")}</strong><small>{t("emailAi.automaticHint")}</small></span>
      <input type="checkbox" role="switch" checked={enabled} disabled={disabled || busy || !canEnable}
        onChange={(event) => {
          if (event.target.checked) choose(savedScope);
          else if (savedEnabled) void update({ enabled: false, scope: savedScope });
          else setDraft(null);
        }} />
    </label>
    <div className="settings-field-row email-reader-default">
      <strong id={readerContentLabelId}>{t("emailAi.readerDefault")}</strong>
      <div className="email-ai-actions" role="radiogroup" aria-labelledby={readerContentLabelId}>
        {readerOptions.map(({ value, label }) => <label key={value} className="email-ai-model-choice">
          <input type="radio" name={readerContentLabelId} value={value} checked={readerContent === value} onChange={() => {
            const { updatePreferences } = useAppStore.getState();
            void updatePreferences({ reader_default_content: value }).catch(() => {});
          }} />{t(label)}
        </label>)}
      </div>
    </div>
    <div className="settings-field-row">
      <strong>{t("emailAi.automaticScope")}</strong>
      <Select className="settings-select" ariaLabel={t("emailAi.automaticScope")} align="end"
        value={scopeValue} options={scopes.map(({ value, label }) => ({ value, label: t(label) }))} disabled={disabled || busy || !enabled}
        onValueChange={(value) => choose(value === "new_only" ? { type: "new_only" }
          : value === "date_range" ? todayRange() : { type: "recent_days", days: Number(value) as 1 | 3 | 7 })} />
    </div>
    {enabled && scope.type === "date_range" && <DigestDateInputs range={scope} onChange={choose} disabled={disabled || busy} />}
    {enabled && scope.type !== "new_only" && <p className="settings-help">{t("emailAi.automaticFuture")}</p>}
    {!canEnable && <p className="settings-help">{t("emailAi.automaticNeedsModel")}</p>}
    {enabled && validation && <p className="email-ai-notice" role="alert">{validation}</p>}
    {previewScope && <div className="email-auto-digest-preview">
      {!validation && (currentPreview?.error ? <p role="alert" className="settings-help">{currentPreview.error}
        <button type="button" className="privacy-link ml-2" onClick={() => { setPreview(null); setPreviewRetry((value) => value + 1); }}>{t("drafts.retryPreview")}</button>
      </p> : <p role="status" className="settings-help">{currentPreview?.data
        ? t("emailAi.estimate", { pending: formatNumber(currentPreview.data.pending), withoutBody: formatNumber(currentPreview.data.without_body) }) : t("emailAi.estimating")}</p>)}
      <p className="settings-help"><strong>{t("emailAi.historicalCost")}</strong> {t("emailAi.confirmBackground")}</p>
      <div className="email-ai-actions">
        <Button type="button" variant="outline" size="sm" disabled={busy} onClick={() => setDraft(null)}>{t("common.cancel")}</Button>
        <Button type="button" size="sm" disabled={disabled || busy || Boolean(validation) || !currentPreview?.data}
          onClick={() => void update({ enabled: true, scope: previewScope, confirmed: true })}>{t("emailAi.confirmApply")}</Button>
      </div>
    </div>}
    {savedEnabled && settings.auto_digest_error && <div className="email-ai-notice">
      <p role="alert">{t("emailAi.automaticPaused")} {settings.auto_digest_error}</p>
      <Button type="button" size="sm" variant="outline" disabled={disabled || busy} onClick={() => void resume()}>{t("emailAi.resumeAutomatic")}</Button>
    </div>}
    {notice && <p className="email-ai-notice" role="alert">{notice}</p>}
  </section>;
}

export function EmailDigestCacheSettings({ disabled }: { disabled: boolean }) {
  const { t, formatNumber, plural } = useI18n();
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
  return <section className="settings-card settings-card-padded" aria-label={t("emailAi.digestCache")}>
    <div className="email-ai-section-bar">
      <div><h3>{t("emailAi.digestCache")}</h3><p className="settings-help">{count === null ? t("emailAi.readingCache") : plural(count, "emailAi.cachedCountOne", "emailAi.cachedCount", { count: formatNumber(count) })}</p></div>
      <Button type="button" variant="outline" size="sm" disabled={disabled || !count} onClick={() => setConfirming(true)}>{t("emailAi.clearCache")}</Button>
    </div>
    {!confirming && error && <p role="alert" className="email-ai-notice">{error}</p>}
    {confirming && <Dialog open onOpenChange={(open) => { if (!open && !busy) setConfirming(false); }}
      title={t("emailAi.clearCache")} description={plural(count ?? 0, "emailAi.confirmCacheOne", "emailAi.confirmCache", { count: formatNumber(count ?? 0) })}>
      {error && <p role="alert" className="email-ai-notice">{error}</p>}
      <div className="email-ai-form-actions">
        <Button type="button" variant="outline" disabled={busy} onClick={() => setConfirming(false)}>{t("common.cancel")}</Button>
        <Button type="button" variant="destructive" disabled={busy} onClick={() => void clear()}>{t("emailAi.confirmClearCache")}</Button>
      </div>
    </Dialog>}
  </section>;
}
