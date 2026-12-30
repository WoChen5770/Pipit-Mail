import { useId, useRef, useState } from "react";
import { editRules, formatRules, saveRules, useRuleEditor } from "../lib/privacy-rule-editor";
import { command } from "../lib/ipc";
import { useEmailAiStore } from "../lib/email-ai-store";
import { useI18n } from "../lib/i18n";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";

const noticeKey = "pipit-email-ai-privacy-default-notice-v1";
export function EmailAiPrivacySettings({ disabled }: { disabled: boolean }) {
  const { t } = useI18n();
  const { settings, accept } = useEmailAiStore();
  const id = useId();
  const switchRef = useRef<HTMLInputElement>(null);
  const pending = useRef(false);
  const [busy, setBusy] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const [error, setError] = useState("");
  const editor = useRuleEditor();
  const composing = useRef(false);
  const privacyEnabled = settings.privacy_mode ?? true;
  const [noticeSeen, setNoticeSeen] = useState(() => {
    try { return localStorage.getItem(noticeKey) === "seen"; } catch { return false; }
  });
  const changePrivacy = async (privacy_mode: boolean, confirmed = false) => {
    if (pending.current || disabled) return;
    pending.current = true;
    setBusy(true);
    setError("");
    try {
      accept(await command("select_email_ai_privacy", { selection: { privacy_mode, confirmed } }));
      setConfirming(false);
    } catch (error) { setError((error as Error).message); }
    finally { pending.current = false; setBusy(false); }
  };
  const closeConfirmation = () => { if (!busy) { setConfirming(false); setError(""); } };
  return <section className="settings-card email-ai-privacy" aria-label={t("emailAi.privacyProtection")}>
    <label className="settings-toggle">
      <span><strong>{t("emailAi.privacyMode")}</strong><small id={`${id}-hint`}>{t("emailAi.privacyHint")}</small></span>
      <input ref={switchRef} type="checkbox" role="switch" checked={privacyEnabled} disabled={disabled || busy}
        aria-describedby={`${id}-hint`} onChange={(event) => {
          setError("");
          if (event.target.checked) void changePrivacy(true);
          else setConfirming(true);
        }} />
    </label>
    <div className="email-ai-privacy-content">
      {privacyEnabled && !noticeSeen && <div className="email-ai-privacy-notice">
        <p role="status" className="settings-help">{t("emailAi.privacyDefaultNotice")}</p>
        <Button type="button" size="sm" variant="ghost" onClick={() => {
          setNoticeSeen(true);
          try { localStorage.setItem(noticeKey, "seen"); } catch { /* The notice can still be dismissed for this session. */ }
        }}>{t("emailAi.privacyNoticeDismiss")}</Button>
      </div>}
      <label className={"email-ai-privacy-rules" + (!privacyEnabled ? " is-disabled" : "")}>
        <strong>{t("emailAi.privacyRules")}</strong>
        <small className="settings-help" id={`${id}-rules-hint`}>{t("emailAi.privacyRulesHint")}</small>
        <textarea rows={3} spellCheck={false} autoCapitalize="off" autoCorrect="off" disabled={disabled || busy || !privacyEnabled}
          aria-label={t("emailAi.privacyRules")} aria-describedby={privacyEnabled ? `${id}-rules-hint` : `${id}-rules-hint ${id}-rules-off`} aria-invalid={Boolean(editor.error)}
          placeholder={t("emailAi.privacyPatternHint")} value={editor.text ?? formatRules(settings.custom_rules)}
          onCompositionStart={() => { composing.current = true; }}
          onCompositionEnd={(event) => { composing.current = false; editRules(event.currentTarget.value); }}
          onChange={(event) => editRules(event.target.value, composing.current)}
          onBlur={() => { if (!composing.current && editor.status === "saving") void saveRules(); }} />
      </label>
      {!privacyEnabled && <p id={`${id}-rules-off`} className="settings-help">{t("emailAi.privacyRulesDisabledHint")}</p>}
      {!confirming && error && <p role="alert" className="email-ai-notice">{error}</p>}
      {editor.error && <div className="email-ai-section-bar">
        <p role="alert" className="email-ai-notice">{editor.error}</p>
        <Button type="button" variant="outline" size="sm" disabled={disabled || busy || !privacyEnabled} onClick={() => void saveRules()}>{t("common.retry")}</Button>
      </div>}
      {(editor.status === "saving" || editor.status === "saved") && <p role="status" className="settings-help">
        {t(editor.status === "saving" ? "common.saving" : "emailAi.privacyRulesSaved")}
      </p>}
    </div>
    {confirming && <Dialog open title={t("emailAi.privacyDisableTitle")} description={t("emailAi.privacyDisableHint")}
      onOpenChange={(open) => { if (!open) closeConfirmation(); }} onCloseAutoFocus={(event) => { event.preventDefault(); switchRef.current?.focus(); }}>
      <div className="email-ai-confirm-dialog">
        {error && <p role="alert" className="email-ai-notice">{error}</p>}
        <div className="email-ai-form-actions">
          <Button type="button" variant="outline" disabled={busy} onClick={closeConfirmation}>{t("common.cancel")}</Button>
          <Button type="button" variant="destructive" disabled={disabled || busy} onClick={() => void changePrivacy(false, true)}>{t("emailAi.privacyConfirmDisable")}</Button>
        </div>
      </div>
    </Dialog>}
  </section>;
}
