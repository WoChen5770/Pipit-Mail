import { useEffect, useId, useRef, useState } from "react";
import { Plus, Trash2 } from "lucide-react";
import { command } from "../lib/ipc";
import { useEmailAiStore } from "../lib/email-ai-store";
import { useI18n } from "../lib/i18n";
import type { MessageKey } from "../lib/i18n/types";
import type { EmailAiPrivacyCategory, EmailAiPrivacyRule } from "../lib/types";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";

const noticeKey = "pipit-email-ai-privacy-default-notice-v1";
const categories: { value: EmailAiPrivacyCategory; label: MessageKey }[] = [
  { value: "CUSTOM", label: "emailAi.privacyCustom" }, { value: "PHONE", label: "emailAi.privacyPhone" },
  { value: "EMAIL", label: "emailAi.privacyEmail" }, { value: "ID_CARD", label: "emailAi.privacyIdCard" },
  { value: "PASSPORT", label: "emailAi.privacyPassport" }, { value: "BANK_CARD", label: "emailAi.privacyBankCard" },
  { value: "IP", label: "emailAi.privacyIp" }, { value: "ADDRESS", label: "emailAi.privacyAddress" },
  { value: "ACCOUNT", label: "emailAi.privacyAccount" }, { value: "LINK", label: "emailAi.privacyLink" },
];

export function EmailAiPrivacySettings({ disabled }: { disabled: boolean }) {
  const { t } = useI18n();
  const { settings, accept } = useEmailAiStore();
  const id = useId();
  const switchRef = useRef<HTMLInputElement>(null);
  const pending = useRef(false);
  const [busy, setBusy] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const [error, setError] = useState("");
  const [saved, setSaved] = useState(false);
  const [rules, setRules] = useState<EmailAiPrivacyRule[]>(settings.custom_rules ?? []);
  const [allowlist, setAllowlist] = useState((settings.allowlist ?? []).join("\n"));
  const [noticeSeen, setNoticeSeen] = useState(() => {
    try { return localStorage.getItem(noticeKey) === "seen"; } catch { return false; }
  });
  const rulesVersion = JSON.stringify([settings.custom_rules ?? [], settings.allowlist ?? []]);
  useEffect(() => {
    const [rules, allowlist] = JSON.parse(rulesVersion) as [EmailAiPrivacyRule[], string[]];
    setRules(rules);
    setAllowlist(allowlist.join("\n"));
  }, [rulesVersion]);

  const changePrivacy = async (privacy_mode: boolean, confirmed = false) => {
    if (pending.current || disabled) return;
    pending.current = true;
    setBusy(true);
    setError("");
    setSaved(false);
    try {
      accept(await command("select_email_ai_privacy", { selection: { privacy_mode, confirmed } }));
      setConfirming(false);
    } catch (error) { setError((error as Error).message); }
    finally { pending.current = false; setBusy(false); }
  };
  const saveRules = async () => {
    if (pending.current || disabled) return;
    pending.current = true;
    setBusy(true);
    setError("");
    setSaved(false);
    try {
      accept(await command("save_email_ai_privacy_rules", { selection: {
        custom_rules: rules, allowlist: allowlist.split(/\r?\n/).map((value) => value.trim()).filter(Boolean),
      } }));
      setSaved(true);
    } catch (error) { setError((error as Error).message); }
    finally { pending.current = false; setBusy(false); }
  };
  const closeConfirmation = () => { if (!busy) { setConfirming(false); setError(""); } };
  const patchRule = (index: number, patch: Partial<EmailAiPrivacyRule>) => {
    setSaved(false);
    setRules((rules) => rules.map((rule, position) => position === index ? { ...rule, ...patch } : rule));
  };

  return <section className="settings-card email-ai-privacy" aria-label={t("emailAi.privacyProtection")}>
    <div className="settings-card-head"><h3>{t("emailAi.privacyProtection")}</h3></div>
    <label className="settings-toggle">
      <span><strong>{t("emailAi.privacyMode")}</strong><small id={`${id}-hint`}>{t("emailAi.privacyHint")}</small></span>
      <input ref={switchRef} type="checkbox" role="switch" checked={settings.privacy_mode ?? true} disabled={disabled || busy}
        aria-describedby={`${id}-hint`} onChange={(event) => {
          setError("");
          if (event.target.checked) void changePrivacy(true);
          else setConfirming(true);
        }} />
    </label>
    <div className="email-ai-privacy-content">
      {settings.privacy_mode && !noticeSeen && <div className="email-ai-privacy-notice">
        <p role="status" className="settings-help">{t("emailAi.privacyDefaultNotice")}</p>
        <Button type="button" size="sm" variant="ghost" onClick={() => {
          setNoticeSeen(true);
          try { localStorage.setItem(noticeKey, "seen"); } catch { /* The notice can still be dismissed for this session. */ }
        }}>{t("emailAi.privacyNoticeDismiss")}</Button>
      </div>}
      <p className="settings-help">{t("emailAi.privacyLimits")}</p>
      <div className="email-ai-section-bar">
        <h4>{t("emailAi.privacyRules")}</h4>
        <Button type="button" variant="outline" size="sm" disabled={disabled || busy || rules.length >= 100} onClick={() => {
          setSaved(false);
          setRules((rules) => [...rules, { kind: "literal", pattern: "", category: "CUSTOM" }]);
        }}><Plus aria-hidden="true" />{t("emailAi.privacyAddRule")}</Button>
      </div>
      {!rules.length && <p className="settings-help">{t("emailAi.privacyRulesEmpty")}</p>}
      {rules.map((rule, index) => <div className="email-ai-privacy-rule" key={index}>
        <select className="settings-select" aria-label={t("emailAi.privacyRuleKind", { number: index + 1 })}
          value={rule.kind} disabled={disabled || busy} onChange={(event) => patchRule(index, { kind: event.target.value as EmailAiPrivacyRule["kind"] })}>
          <option value="literal">{t("emailAi.privacyLiteral")}</option><option value="regex">{t("emailAi.privacyRegex")}</option>
        </select>
        <input className="settings-input" aria-label={t("emailAi.privacyRulePattern", { number: index + 1 })} value={rule.pattern}
          maxLength={4096} disabled={disabled || busy} placeholder={t("emailAi.privacyPatternHint")} onChange={(event) => patchRule(index, { pattern: event.target.value })} />
        <select className="settings-select" aria-label={t("emailAi.privacyRuleCategory", { number: index + 1 })}
          value={rule.category} disabled={disabled || busy} onChange={(event) => patchRule(index, { category: event.target.value as EmailAiPrivacyCategory })}>
          {categories.map((category) => <option key={category.value} value={category.value}>{t(category.label)}</option>)}
        </select>
        <Button type="button" variant="ghost" size="icon" disabled={disabled || busy} aria-label={t("emailAi.privacyRemoveRule", { number: index + 1 })}
          onClick={() => { setSaved(false); setRules((rules) => rules.filter((_, position) => position !== index)); }}><Trash2 aria-hidden="true" /></Button>
      </div>)}
      <label className="email-ai-privacy-allowlist">
        <span><strong>{t("emailAi.privacyAllowlist")}</strong><small className="settings-help">{t("emailAi.privacyAllowlistHint")}</small></span>
        <textarea className="settings-input" aria-label={t("emailAi.privacyAllowlist")} value={allowlist} rows={2} disabled={disabled || busy}
          onChange={(event) => { setSaved(false); setAllowlist(event.target.value); }} />
      </label>
      {!confirming && error && <p role="alert" className="email-ai-notice">{error}</p>}
      {saved && <p role="status" className="email-ai-notice">{t("emailAi.privacyRulesSaved")}</p>}
      <Button type="button" className="justify-self-start" size="sm" disabled={disabled || busy} onClick={() => void saveRules()}>{t("emailAi.privacySaveRules")}</Button>
    </div>
    {confirming && <Dialog open title={t("emailAi.privacyDisableTitle")} description={t("emailAi.privacyDisableHint")}
      onOpenChange={(open) => { if (!open) closeConfirmation(); }} onCloseAutoFocus={(event) => { event.preventDefault(); switchRef.current?.focus(); }}>
      {error && <p role="alert" className="email-ai-notice">{error}</p>}
      <div className="email-ai-form-actions">
        <Button type="button" variant="outline" disabled={busy} onClick={closeConfirmation}>{t("common.cancel")}</Button>
        <Button type="button" variant="destructive" disabled={disabled || busy} onClick={() => void changePrivacy(false, true)}>{t("emailAi.privacyConfirmDisable")}</Button>
      </div>
    </Dialog>}
  </section>;
}
