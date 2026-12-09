import { useI18n } from "../lib/i18n";
import { useRef, useState } from "react";
import { command } from "../lib/ipc";
import type { EmailAiSettings, EmailTranslationProvider, EmailTranslationProviderDraft, ModelCredentialUpdate } from "../lib/types";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";

export function EmailTranslationProviderEditor({ service, provider, onSaved, onClose }: {
  service: EmailTranslationProviderDraft["service"];
  provider: EmailTranslationProvider;
  onSaved: (settings: EmailAiSettings) => void;
  onClose: () => void;
}) {
  const { t } = useI18n();
  const [initial] = useState(provider);
  const [endpoint, setEndpoint] = useState(initial.endpoint);
  const [region, setRegion] = useState(initial.region);
  const [key, setKey] = useState("");
  const [remove, setRemove] = useState(false);
  const [pending, setPending] = useState<"test" | "save" | null>(null);
  const [notice, setNotice] = useState<{ error: string } | { host: string } | null>(null);
  const running = useRef(false);
  const hasKey = key.trim().length > 0 || initial.has_api_key;

  const submit = async (operation: "test" | "save") => {
    if (running.current || !hasKey || (remove && operation === "test")) return;
    const credential: ModelCredentialUpdate = remove ? { mode: "remove" }
      : key.trim() ? { mode: "replace", key: key.trim() } : { mode: "keep" };
    const draft: EmailTranslationProviderDraft = service === "azure"
      ? { service, endpoint, region, credential }
      : { service, credential };
    running.current = true;
    setPending(operation);
    setNotice(null);
    try {
      if (operation === "test") {
        const result = await command("test_email_translation_connection", { draft });
        setNotice({ host: result.endpoint_host });
      } else {
        onSaved(await command("save_email_translation_provider", { draft }));
      }
    } catch (error) {
      setNotice({ error: (error as Error).message });
    } finally {
      running.current = false;
      setPending(null);
    }
  };

  return <Dialog open title={t("emailAi.configureNamed", { name: initial.name })} onOpenChange={(open) => { if (!open && !running.current) onClose(); }}>
    <div className="email-ai-editor">
      <form noValidate onSubmit={(event) => { event.preventDefault(); void submit("save"); }}>
        <fieldset className="email-ai-editor-fields" disabled={pending !== null}>
          {service === "azure" && <>
            <div className="email-ai-field-group">
              <label className="field-label">{t("emailAi.azureEndpoint")}
                <input className="field-input" type="url" value={endpoint} autoComplete="off"
                  autoCapitalize="none" spellCheck={false} maxLength={2048}
                  onChange={(event) => { setEndpoint(event.target.value); setKey(""); setNotice(null); }} />
              </label>
              <p className="settings-help">{t("emailAi.azureEndpointHint")}</p>
            </div>
            <label className="field-label">{t("emailAi.azureRegion")}
              <input className="field-input" value={region} autoComplete="off" maxLength={64}
                autoCapitalize="none" spellCheck={false} placeholder={t("emailAi.azureRegionHint")}
                onChange={(event) => { setRegion(event.target.value); setNotice(null); }} />
            </label>
          </>}
          <div className="email-ai-field-group">
            <label className="field-label">API Key
              <input className="field-input" type="password" maxLength={1024} autoComplete="new-password"
                autoCapitalize="none" spellCheck={false} value={key} disabled={remove}
                placeholder={initial.has_api_key ? t("emailAi.keepApiKey") : t("emailAi.enterApiKey")}
                onChange={(event) => { setKey(event.target.value); setNotice(null); }} />
            </label>
            <p className="settings-help">{service === "deepl" ? t("emailAi.deeplKeyHint") : t("emailAi.keyStorageHint")}</p>
          </div>
          {initial.has_api_key && <label className="email-ai-model-choice">
            <input type="checkbox" checked={remove}
              onChange={(event) => { setRemove(event.target.checked); setKey(""); setNotice(null); }} />
            <span>{t("emailAi.removeKey")}</span>
          </label>}
          <p className="settings-help">{t("emailAi.connectionTestHint")}</p>
        </fieldset>
        {notice && <p className="email-ai-notice" role={"error" in notice ? "alert" : "status"}>{"error" in notice ? notice.error : t("emailAi.translationConnected", { host: notice.host })}</p>}
        <div className="email-ai-actions email-ai-editor-footer">
          <Button type="button" size="sm" variant="outline" disabled={pending !== null} onClick={onClose}>{t("common.cancel")}</Button>
          <Button type="button" size="sm" variant="outline" disabled={pending !== null || !hasKey || remove}
            onClick={() => void submit("test")}>{pending === "test" ? t("emailAi.testing") : t("emailAi.testConnection")}</Button>
          <Button type="submit" size="sm" disabled={pending !== null || !hasKey}>
            {pending === "save" ? t("common.saving") : t("common.save")}
          </Button>
        </div>
      </form>
    </div>
  </Dialog>;
}
