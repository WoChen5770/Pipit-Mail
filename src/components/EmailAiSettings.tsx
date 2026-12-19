import type { MessageKey, MessageValues } from "../lib/i18n/types";
import { useI18n } from "../lib/i18n";
import { useEffect, useId, useRef, useState } from "react";
import { KeyRound, Pencil, Plus, Trash2 } from "lucide-react";
import { command } from "../lib/ipc";
import { useEmailAiStore } from "../lib/email-ai-store";
import { builtinTranslationProvider, dedicatedTranslationProvider, selectedEmailAiModel } from "../lib/email-ai-context";
import type { AiScheduling, EmailAiFeatures, EmailAiModelSelection, EmailAiProvider, EmailTranslationProviderDraft, EmailTranslationService, TargetLanguage } from "../lib/types";
import { EmailAutoDigestSettings, EmailDigestCacheSettings } from "./EmailAutoDigestSettings";
import { EmailAiPrivacySettings } from "./EmailAiPrivacySettings";
import { EmailAiProviderEditor, providerDraft, testProviderModel } from "./EmailAiProviderEditor";
import { EmailTranslationProviderEditor } from "./EmailTranslationProviderEditor";
import { Button } from "./ui/button";
import { Select } from "./ui/select";

const pages = {
  models: { title: "settings.models", description: null },
  translation: { title: "settings.translation", description: "emailAi.translationDescription" },
  summary: { title: "settings.summary", description: "emailAi.summaryDescription" },
} as const;
export type EmailAiSettingsPage = keyof typeof pages;

const languageOptions: { value: TargetLanguage; label: MessageKey }[] = [
  { value: "zh_cn", label: "emailAi.simplifiedChinese" }, { value: "zh_tw", label: "emailAi.traditionalChinese" }, { value: "en", label: "emailAi.english" },
  { value: "ja", label: "emailAi.japanese" }, { value: "ko", label: "emailAi.korean" }, { value: "fr", label: "emailAi.french" },
  { value: "de", label: "emailAi.german" }, { value: "es", label: "emailAi.spanish" },
];

const translationOptions = [
  { value: "ai_model", label: "emailAi.currentModel" },
  { value: "microsoft", label: "emailAi.microsoft" },
  { value: "yandex", label: "emailAi.yandex" },
  { value: "azure", label: "emailAi.azure" },
  { value: "deepl", label: "emailAi.deepl" },
] as const;

export function EmailAiSettings({ page }: { page: EmailAiSettingsPage }) {
  const { t, formatNumber, plural } = useI18n();
  const { settings, loaded, error: loadError, accept, refresh } = useEmailAiStore();
  const [editing, setEditing] = useState<EmailAiProvider | "new" | null>(null);
  const [editingTranslation, setEditingTranslation] = useState<EmailTranslationProviderDraft["service"] | null>(null);
  const [deleting, setDeleting] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [pendingModel, setPendingModel] = useState<EmailAiModelSelection | null>(null);
  const [notice, setNotice] = useState<{ area: string; error?: boolean } & ({ text: string } | { key: MessageKey; values?: MessageValues }) | null>(null);
  const [automaticallyDisabled, setAutomaticallyDisabled] = useState({
    translation_enabled: false, summarization_enabled: false,
  });
  const previousSettings = useRef(settings);
  const operation = useRef<string | null>(null);
  const queuedModel = useRef<EmailAiModelSelection | null>(null);
  const editorOpener = useRef<HTMLButtonElement | null>(null);
  const translationOpener = useRef<HTMLButtonElement | null>(null);
  const addButton = useRef<HTMLButtonElement>(null);
  const selectionSummary = useRef<HTMLParagraphElement>(null);
  const hintId = useId();
  const { providers } = settings;
  const currentModel = selectedEmailAiModel(providers);
  const hasSelection = currentModel !== null;
  const translationService = settings.translation_service ?? "ai_model";
  const builtinProvider = builtinTranslationProvider(translationService);
  const dedicatedProvider = dedicatedTranslationProvider(settings);
  const hasTranslation = translationService === "ai_model" ? hasSelection : Boolean(builtinProvider || dedicatedProvider?.has_api_key);
  const title = t(pages[page].title);
  const description = pages[page].description ? t(pages[page].description) : null;
  const feature = page === "translation" ? "translation_enabled" : "summarization_enabled";
  const canEnable = page === "translation" ? hasTranslation : hasSelection;
  const ready = loaded && !loadError;
  const disabled = Boolean(busy) || !ready;
  useEffect(() => { void refresh(); }, [refresh]);
  useEffect(() => {
    const previous = previousSettings.current;
    previousSettings.current = settings;
    setAutomaticallyDisabled((current) => {
      const translation = !hasTranslation && (current.translation_enabled || (previous.translation_enabled && !settings.translation_enabled));
      const summary = !hasSelection && (current.summarization_enabled || (previous.summarization_enabled && !settings.summarization_enabled));
      return translation === current.translation_enabled && summary === current.summarization_enabled
        ? current : { translation_enabled: translation, summarization_enabled: summary };
    });
  }, [hasSelection, hasTranslation, settings]);

  const run = async (area: string, kind: string, work: () => Promise<void | { key: MessageKey; values?: MessageValues }>) => {
    if (operation.current) return;
    operation.current = kind;
    setBusy(kind);
    setNotice(null);
    try {
      const message = await work();
      if (message) setNotice({ area, ...message });
    } catch (error) {
      setNotice({ area, text: (error as Error).message, error: true });
      await refresh();
    } finally {
      operation.current = null;
      setBusy(null);
    }
  };
  const feedback = (area: string) => notice?.area === area && (
    <p className="email-ai-notice" role={notice.error ? "alert" : "status"}>{"key" in notice ? t(notice.key, notice.values) : notice.text}</p>
  );
  const selectFeatures = (patch: Partial<EmailAiFeatures>) => {
    void run(page, "features", async () => {
      const { translation_enabled, summarization_enabled, target_language } = useEmailAiStore.getState().settings;
      const selection = { translation_enabled, summarization_enabled, target_language, ...patch };
      accept(await command("select_email_ai_features", { selection }));
    });
  };
  const selectScheduling = (patch: Partial<AiScheduling>) => {
    void run("scheduling", "scheduling", async () => {
      const { request_mode, max_concurrency } = useEmailAiStore.getState().settings;
      accept(await command("select_email_ai_scheduling", { selection: { request_mode, max_concurrency, ...patch } }));
    });
  };
  const chooseModel = async (id: string, model: string) => {
    if (operation.current && operation.current !== "choose") return;
    queuedModel.current = { id, model };
    setPendingModel(queuedModel.current);
    if (operation.current) return;
    // Keep native arrow navigation responsive and commit the latest choice in order.
    while (queuedModel.current) {
      const target = queuedModel.current;
      queuedModel.current = null;
      await run("selection", "choose", async () => {
        accept(await command("select_email_ai_model", { selection: target }));
      });
    }
    setPendingModel(null);
  };
  const clearSelection = () => {
    if (!currentModel || operation.current) return;
    selectionSummary.current?.focus();
    void run("selection", "clear", async () => {
      accept(await command("select_email_ai_model", { selection: null }));
    });
  };
  const openEditor = (provider: EmailAiProvider | "new", opener: HTMLButtonElement) => {
    editorOpener.current = opener;
    setNotice(null);
    setDeleting(null);
    setEditing(provider);
  };
  const closeEditor = () => {
    setEditing(null);
    requestAnimationFrame(() => (editorOpener.current?.isConnected ? editorOpener.current : addButton.current)?.focus());
  };
  const closeTranslationEditor = () => {
    setEditingTranslation(null);
    requestAnimationFrame(() => translationOpener.current?.focus());
  };
  const removeProvider = (provider: EmailAiProvider) => {
    void run(provider.id, "delete", async () => {
      accept(await command("delete_email_ai_provider", { id: provider.id }));
      setDeleting(null);
      setNotice({ area: "providers", key: "emailAi.providerDeleted", values: { name: provider.name } });
      requestAnimationFrame(() => addButton.current?.focus());
    });
  };
  const retryCleanup = () => {
    void run("cleanup", "cleanup", async () => {
      const result = await command("retry_email_ai_cleanup");
      accept(result);
      if (result.cleanup_pending) {
        setNotice({ area: "cleanup", key: "emailAi.cleanupPending", error: true });
      } else {
        return { key: "emailAi.cleanupDone" };
      }
    });
  };

  return <section className="settings-section email-ai-settings">
    <header className="settings-section-heading">
      <div>
        <h2>{title}</h2>
        {description && <p>{description}</p>}
      </div>
    </header>
    {!loaded && <p role="status" className="settings-help">{t("emailAi.readingSettings")}</p>}
    {loadError && <div className="settings-card settings-card-padded">
      <p role="alert" className="email-ai-notice">{loadError}</p>
      <Button type="button" variant="outline" size="sm" className="justify-self-start" onClick={() => void refresh()}>{t("emailAi.reloadSettings")}</Button>
    </div>}

    {page !== "models" && <>
      <h3 className="text-sm font-semibold">{page === "translation" ? t("emailAi.translationSettings") : t("emailAi.summarySettings")}</h3>
      <section className="settings-card email-ai-features" aria-label={title}>
        <label className="settings-toggle">
          <strong>{t("emailAi.enableFeature", { title })}</strong>
          <input type="checkbox" role="switch" checked={canEnable && settings[feature]} disabled={disabled || !canEnable}
            aria-describedby={ready && !canEnable ? hintId : undefined}
            onChange={(event) => selectFeatures({ [feature]: event.target.checked })} />
        </label>
        {page === "translation" ? <div className="settings-field-row">
          <span><strong>{t("emailAi.translationService")}</strong>{dedicatedProvider && <small>{dedicatedProvider.has_api_key ? t("emailAi.apiKeySaved") : t("emailAi.apiKeyNeeded")}</small>}</span>
          <div className="email-ai-actions">
            <Select className="settings-select" ariaLabel={t("emailAi.translationService")} align="end" value={translationService}
              options={translationOptions.map(({ value, label }) => ({ value, label: t(label) }))} disabled={disabled} onValueChange={(value) => {
                void run("translation", "translation-service", async () => {
                  accept(await command("select_email_translation_service", { service: value as EmailTranslationService }));
                });
              }} />
            {(translationService === "azure" || translationService === "deepl") && dedicatedProvider && <Button type="button" size="sm" variant="outline"
              aria-label={t("emailAi.configureNamed", { name: dedicatedProvider.name })} disabled={disabled} onClick={(event) => {
                translationOpener.current = event.currentTarget;
                setNotice(null);
                setEditingTranslation(translationService);
              }}>{t("emailAi.configure")}</Button>}
          </div>
        </div> : <div className="settings-field-row">
          <strong>{t("emailAi.currentModel")}</strong>
          <span>{currentModel ? <>{currentModel.provider.name} · <code>{currentModel.model}</code></> : t("emailAi.notSelected")}</span>
        </div>}
        <div className="settings-field-row">
          <span><strong>{t("emailAi.targetLanguage")}</strong><small>{page === "translation" ? t("emailAi.sharedWithSummary") : t("emailAi.sharedWithTranslation")}</small></span>
          <Select className="settings-select" ariaLabel={t("emailAi.targetLanguage")} align="end" value={settings.target_language}
            options={languageOptions.map(({ value, label }) => ({ value, label: t(label) }))} disabled={disabled} onValueChange={(value) => selectFeatures({ target_language: value as TargetLanguage })} />
        </div>
        {ready && !canEnable &&
          <p id={hintId} className="settings-help email-ai-feature-hint" role="status">
            {automaticallyDisabled[feature] && <strong>{t("emailAi.featureTurnedOff", { title })} </strong>}
            {page === "translation" && dedicatedProvider
              ? t("emailAi.saveKeyFirst") : t("emailAi.chooseModelFirst")}
          </p>}
        {feedback(page)}
      </section>
    </>}
    {page === "summary" && <>
      <h3 className="text-sm font-semibold">{t("emailAi.automaticSection")}</h3>
      <EmailAutoDigestSettings disabled={disabled} canEnable={hasSelection && settings.summarization_enabled} />
      <h3 className="text-sm font-semibold">{t("emailAi.digestCache")}</h3>
      <EmailDigestCacheSettings disabled={disabled} />
    </>}

    {page !== "summary" && settings.cleanup_pending > 0 && <div className="settings-card settings-card-padded">
      <div className="email-ai-section-bar">
        <h3><KeyRound size={16} aria-hidden="true" />{t("emailAi.keysPending")}</h3>
        <Button type="button" variant="outline" size="sm" disabled={disabled} onClick={retryCleanup}>
          {busy === "cleanup" ? t("emailAi.cleaning") : t("emailAi.retryCleanup")}
        </Button>
      </div>
      <p className="settings-help">{plural(settings.cleanup_pending, "emailAi.cleanupCountOne", "emailAi.cleanupCount", { count: formatNumber(settings.cleanup_pending) })}</p>
      {feedback("cleanup")}
    </div>}
    {page !== "summary" && settings.cleanup_pending === 0 && feedback("cleanup")}

    {page === "models" && <div className="email-ai-providers">
      {ready && <div className="settings-card email-ai-current-model">
        <p role="status" ref={selectionSummary} tabIndex={-1} aria-atomic="true"><strong>{t("emailAi.currentModel")}</strong>
          <span>{currentModel ? <>{currentModel.provider.name} · <code>{currentModel.model}</code></> : t("emailAi.notSelected")}</span>
        </p>
        <Button type="button" variant="outline" size="sm" aria-label={t("emailAi.clearModelLabel")} disabled={disabled || !currentModel}
          onClick={clearSelection}>{t("emailAi.clearModel")}</Button>
      </div>}
      {feedback("selection")}
      <div>
        <h3 className="text-sm font-semibold">{t("emailAi.scheduling")}</h3>
        <p className="settings-help">{t("emailAi.schedulingHint")}</p>
      </div>
      <section className="settings-card email-ai-scheduling" aria-label={t("emailAi.scheduling")}>
        <div className="settings-field-row email-ai-scheduling-row">
          <strong>{t("emailAi.requestMode")}</strong>
          <div className="email-ai-scheduling-controls">
            <div className="email-ai-actions" role="radiogroup" aria-label={t("emailAi.requestMode")}>
              {(["queue", "concurrent"] as const).map((mode) => <label key={mode} className="email-ai-model-choice">
                <input type="radio" name={`${hintId}-request-mode`} checked={settings.request_mode === mode}
                  disabled={disabled} onChange={() => selectScheduling({ request_mode: mode })} />
                {mode === "concurrent" ? t("emailAi.concurrent") : t("emailAi.queue")}
              </label>)}
            </div>
            <div className={"email-ai-concurrency-inline" + (settings.request_mode !== "concurrent" ? " is-disabled" : "")}>
              <span className="email-ai-concurrency-label">{t("emailAi.maxConcurrency")}</span>
              <Select className="email-ai-concurrency-select" ariaLabel={t("emailAi.maxConcurrency")} align="end" value={String(settings.max_concurrency)}
                options={Array.from({ length: 9 }, (_, index) => String(index + 2)).map((value) => ({ value, label: value }))}
                disabled={disabled || settings.request_mode !== "concurrent"} onValueChange={(value) => selectScheduling({ max_concurrency: Number(value) })} />
            </div>
          </div>
        </div>
        {feedback("scheduling")}
      </section>
      <div className="settings-section-heading email-ai-provider-heading">
        <div>
          <h2>{t("emailAi.providers")}</h2>
          <p id={`${hintId}-selection-help`}>{t("emailAi.modelsDescription")}</p>
        </div>
        <Button type="button" ref={addButton} size="sm" disabled={disabled} onClick={(event) => openEditor("new", event.currentTarget)}>
          <Plus aria-hidden="true" />{t("emailAi.addProvider")}
        </Button>
      </div>
      {feedback("providers")}
      {ready && !providers.length && <div className="settings-card settings-card-padded">
        <p className="settings-help">{t("emailAi.emptyProviders")}</p>
      </div>}
      {providers.length > 0 && <div className="email-ai-model-choices" role="radiogroup" aria-label={t("emailAi.mailModels")}
        aria-describedby={`${hintId}-selection-help`} aria-busy={busy === "choose"}>
        {providers.map((provider) => (
          <article key={provider.id} className="settings-card email-ai-provider" aria-label={provider.name}>
            <div className="email-ai-provider-details">
              <div className="email-ai-provider-header">
                <div className="email-ai-provider-identity">
                  <h4>{provider.name}</h4>
                  <p className="email-ai-endpoint" title={provider.endpoint}><span className="sr-only">{t("emailAi.endpoint")} </span>{provider.endpoint}</p>
                  {!provider.has_api_key && <span className="email-ai-no-key">{t("emailAi.noKey")}</span>}
                </div>
                <div className="email-ai-actions shrink-0">
                  <Button type="button" variant="ghost" size="sm" disabled={disabled} aria-label={t("emailAi.editNamed", { name: provider.name })}
                    onClick={(event) => openEditor(provider, event.currentTarget)}><Pencil aria-hidden="true" />{t("compose.edit")}</Button>
                  <Button id={`${hintId}-delete-${provider.id}`} type="button" variant="ghost" size="sm" disabled={disabled} aria-label={t("emailAi.deleteNamed", { name: provider.name })}
                    onClick={() => { setNotice(null); setDeleting(provider.id); }}><Trash2 aria-hidden="true" />{t("common.delete")}</Button>
                </div>
              </div>
            </div>
            {provider.models.length ? <ul className="email-ai-model-list" aria-label={t("emailAi.providerModels", { name: provider.name })}>
              {provider.models.map((entry) => {
                const testId = `test:${provider.id}:${entry.model}`;
                const current = currentModel?.provider.id === provider.id && currentModel.model === entry.model;
                const selected = pendingModel ? pendingModel.id === provider.id && pendingModel.model === entry.model : current;
                return <li key={entry.model} className="email-ai-model-row">
                  <label className="email-ai-model-choice">
                    <input type="radio" name={`${hintId}-current-model`} value={`${provider.id}:${entry.model}`}
                      aria-label={t("emailAi.chooseNamedModel", { provider: provider.name, model: entry.model })} checked={selected}
                      disabled={!ready || (busy !== null && busy !== "choose")} onChange={() => void chooseModel(provider.id, entry.model)} />
                    <code>{entry.model}</code>
                    {selected && <span className="email-ai-selected-label" aria-hidden="true">{current ? t("emailAi.currentModel") : t("emailAi.selecting")}</span>}
                  </label>
                  <Button type="button" variant="outline" size="sm" disabled={disabled} aria-label={t("emailAi.testNamedModel", { provider: provider.name, model: entry.model })}
                    onClick={() => void run(testId, testId, () => testProviderModel(providerDraft(provider), entry.model))}>
                    {busy === testId ? t("emailAi.testing") : t("emailAi.test")}
                  </Button>
                  {feedback(testId)}
                </li>;
              })}
            </ul> : <p className="settings-help email-ai-provider-note">{t("emailAi.howToChoose")}</p>}
            {deleting === provider.id && <div className="email-ai-delete" role="group" aria-label={t("emailAi.confirmProviderDelete")}>
              <p>{t("emailAi.deleteProviderHint", { name: provider.name })}</p>
              {currentModel?.provider.id === provider.id && <p>{translationService !== "ai_model"
                ? t("emailAi.deleteDisablesSummary") : t("emailAi.deleteDisablesBoth")}</p>}
              <div className="email-ai-actions">
                <Button type="button" size="sm" variant="outline" autoFocus disabled={Boolean(busy)} onClick={() => {
                  setDeleting(null);
                  document.getElementById(`${hintId}-delete-${provider.id}`)?.focus();
                }}>{t("common.cancel")}</Button>
                <Button type="button" size="sm" variant="destructive" disabled={disabled} onClick={() => removeProvider(provider)}>
                  {busy === "delete" ? t("mail.deleting") : t("mail.confirmDelete")}
                </Button>
              </div>
            </div>}
            {feedback(provider.id)}
          </article>
        ))}
      </div>}
      <h3 className="text-sm font-semibold">{t("emailAi.privacyProtection")}</h3>
      <EmailAiPrivacySettings disabled={disabled} />
    </div>}
    {page === "models" && editing && <EmailAiProviderEditor provider={editing === "new" ? null : editing} currentModel={currentModel}
      usesModelForTranslation={translationService === "ai_model"} onClose={closeEditor} onSaved={(result) => {
      accept(result);
      closeEditor();
      setNotice({ area: "providers", key: "emailAi.providerSaved" });
    }} />}
    {page === "translation" && editingTranslation && <EmailTranslationProviderEditor service={editingTranslation}
      provider={editingTranslation === "azure" ? settings.azure_translation : settings.deepl_translation}
      onClose={closeTranslationEditor} onSaved={(result) => {
        accept(result);
        closeTranslationEditor();
        setNotice({ area: "translation", key: "emailAi.translationSaved" });
      }} />}
  </section>;
}
