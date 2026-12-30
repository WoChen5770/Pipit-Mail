import type { MessageKey, MessageValues } from "../lib/i18n/types";
import { useI18n } from "../lib/i18n";
import { useEffect, useId, useRef, useState } from "react";
import { Bot, KeyRound, Pencil, Plus, ShieldCheck, ShieldOff, Trash2 } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { command } from "../lib/ipc";
import { useEmailAiStore } from "../lib/email-ai-store";
import { builtinTranslationProvider, selectedEmailAiModel } from "../lib/email-ai-context";
import type { AiScheduling, EmailAiFeatures, EmailAiModelSelection, EmailAiProvider, EmailTranslationProviderDraft, EmailTranslationService, ReaderContent, TargetLanguage } from "../lib/types";
import { EmailAutoDigestSettings, EmailDigestCacheSettings } from "./EmailAutoDigestSettings";
import { EmailAiPrivacySettings } from "./EmailAiPrivacySettings";
import { EmailAiProviderEditor, providerDraft, testProviderModel } from "./EmailAiProviderEditor";
import { EmailTranslationProviderEditor } from "./EmailTranslationProviderEditor";
import { Button } from "./ui/button";
import { Select } from "./ui/select";

const pages = {
  models: { title: "settings.models", description: "emailAi.modelsDescription" },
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

const readerOptions: { value: ReaderContent; label: MessageKey }[] = [
  { value: "summary", label: "emailAi.readerSummary" },
  { value: "body", label: "emailAi.readerBody" },
];

export function EmailAiSettings({ page, onNavigate, scrollTarget, onScrollTargetHandled, onResetScroll }: {
  page: EmailAiSettingsPage;
  onNavigate?: (page: EmailAiSettingsPage, section?: "privacy") => void;
  scrollTarget?: { page: EmailAiSettingsPage; section: "privacy"; nonce: number } | null;
  onScrollTargetHandled?: () => void;
  onResetScroll?: () => void;
}) {
  const { t, formatNumber, plural } = useI18n();
  const { settings, loaded, error: loadError, accept, refresh } = useEmailAiStore();
  const readerContent = useAppStore((state) => state.preferences.reader_default_content);
  const [editing, setEditing] = useState<EmailAiProvider | "new" | null>(null);
  const [editingTranslation, setEditingTranslation] = useState<EmailTranslationProviderDraft["service"] | null>(null);
  const [restoreTranslationService, setRestoreTranslationService] = useState<"azure" | "deepl" | null>(null);
  const [deleting, setDeleting] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [pendingModel, setPendingModel] = useState<EmailAiModelSelection | null>(null);
  const [notice, setNotice] = useState<{ area: string; error?: boolean } & ({ text: string } | { key: MessageKey; values?: MessageValues }) | null>(null);
  const [automaticallyDisabled, setAutomaticallyDisabled] = useState({
    translation_enabled: false, summarization_enabled: false,
  });
  const previousSettings = useRef(settings);
  const lastPageRef = useRef<EmailAiSettingsPage>(page);
  const privacySectionRef = useRef<HTMLElement>(null);
  const operation = useRef<string | null>(null);
  const queuedModel = useRef<EmailAiModelSelection | null>(null);
  const editorOpener = useRef<HTMLButtonElement | null>(null);
  const translationOpener = useRef<HTMLButtonElement | null>(null);
  const addButton = useRef<HTMLButtonElement>(null);
  const selectionSummary = useRef<HTMLParagraphElement>(null);
  const hintId = useId();
  const readerContentLabelId = useId();
  const { providers } = settings;
  const currentModel = selectedEmailAiModel(providers);
  const hasSelection = currentModel !== null;
  const savedTranslationService = settings.translation_service ?? "microsoft";
  // When no model is selected, fall back visually to built-in Microsoft so translation can be enabled directly.
  const effectiveTranslationService: EmailTranslationService = !hasSelection && savedTranslationService === "ai_model"
    ? "microsoft"
    : savedTranslationService;
  const builtinProvider = builtinTranslationProvider(effectiveTranslationService);
  const dedicatedProvider = effectiveTranslationService === "azure"
    ? settings.azure_translation
    : effectiveTranslationService === "deepl"
      ? settings.deepl_translation
      : null;
  const hasTranslation = effectiveTranslationService === "ai_model"
    ? hasSelection
    : Boolean(builtinProvider || dedicatedProvider?.has_api_key);
  const title = t(pages[page].title);
  const description = t(pages[page].description);
  const feature = page === "translation" ? "translation_enabled" : "summarization_enabled";
  const canEnable = page === "translation" ? hasTranslation : hasSelection;
  const featureChecked = page === "translation"
    ? (effectiveTranslationService === savedTranslationService && hasTranslation && settings.translation_enabled)
    : (hasSelection && settings.summarization_enabled);
  const summaryActive = hasSelection && settings.summarization_enabled;
  const privacyEnabled = settings.privacy_mode ?? true;
  const ready = loaded && !loadError;
  const summaryLocked = page === "summary" && ready && !hasSelection;
  const disabled = Boolean(busy) || !ready;

  useEffect(() => { void refresh(); }, [refresh]);
  useEffect(() => {
    const pageChanged = lastPageRef.current !== page;
    lastPageRef.current = page;
    if (pageChanged) {
      setNotice(null);
      setDeleting(null);
      if (page !== "translation") setRestoreTranslationService(null);
      if (scrollTarget?.page !== page) onResetScroll?.();
    }
    if (scrollTarget?.page === page && scrollTarget.section === "privacy" && privacySectionRef.current) {
      const target = privacySectionRef.current;
      const frame = requestAnimationFrame(() => {
        target.scrollIntoView({ behavior: "smooth", block: "start" });
        onScrollTargetHandled?.();
      });
      return () => cancelAnimationFrame(frame);
    }
  }, [page, scrollTarget, onResetScroll, onScrollTargetHandled]);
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
  useEffect(() => {
    if (summaryLocked) onResetScroll?.();
  }, [summaryLocked, onResetScroll]);
  useEffect(() => {
    if (restoreTranslationService && (savedTranslationService !== restoreTranslationService || settings.translation_enabled)) {
      setRestoreTranslationService(null);
    }
  }, [restoreTranslationService, savedTranslationService, settings.translation_enabled]);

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
      const current = useEmailAiStore.getState().settings;
      if (page === "translation" && patch.translation_enabled && savedTranslationService !== effectiveTranslationService) {
        const updated = await command("select_email_translation_service", { service: effectiveTranslationService });
        accept(updated);
        const selection = { translation_enabled: true, summarization_enabled: updated.summarization_enabled, target_language: updated.target_language };
        accept(await command("select_email_ai_features", { selection }));
        return;
      }
      if (page === "translation" && patch.translation_enabled !== undefined) {
        setRestoreTranslationService(null);
      }
      const selection = {
        translation_enabled: current.translation_enabled,
        summarization_enabled: current.summarization_enabled,
        target_language: current.target_language,
        ...patch,
      };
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
  const deactivateModel = () => {
    if (!currentModel || operation.current) return;
    selectionSummary.current?.focus();
    void run("selection", "clear", async () => {
      const previous = useEmailAiStore.getState().settings;
      const next = await command("select_email_ai_model", { selection: null });
      accept(next);
      const closedTranslation = previous.translation_enabled && !next.translation_enabled;
      return { key: closedTranslation ? "emailAi.modelDeactivatedBoth" : "emailAi.modelDeactivatedSummary" };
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
  const translationServiceStatus = () => {
    if (builtinProvider) return <small>{t("emailAi.builtinServiceHint")}</small>;
    if (dedicatedProvider) {
      return <small className={dedicatedProvider.has_api_key ? undefined : "email-ai-warning-text"}>
        {dedicatedProvider.has_api_key ? t("emailAi.apiKeySaved") : t("emailAi.apiKeyNeeded")}
      </small>;
    }
    return <small>{currentModel ? `${currentModel.provider.name} · ${currentModel.model}` : t("emailAi.currentModelUnconfigured")}</small>;
  };
  const cleanupCard = settings.cleanup_pending > 0 ? <div className="settings-card settings-card-padded">
    <div className="email-ai-section-bar">
      <h3><KeyRound size={16} aria-hidden="true" />{t("emailAi.keysPending")}</h3>
      <Button type="button" variant="outline" size="sm" disabled={disabled} onClick={retryCleanup}>
        {busy === "cleanup" ? t("emailAi.cleaning") : t("emailAi.retryCleanup")}
      </Button>
    </div>
    <p className="settings-help">{plural(settings.cleanup_pending, "emailAi.cleanupCountOne", "emailAi.cleanupCount", { count: formatNumber(settings.cleanup_pending) })}</p>
    {feedback("cleanup")}
  </div> : feedback("cleanup");

  const privacyStrip = ready && <div className="settings-card email-ai-privacy-strip">
    <div className="email-ai-privacy-strip-info">
      {privacyEnabled
        ? <ShieldCheck size={16} className="email-ai-privacy-strip-icon is-on" aria-hidden="true" />
        : <ShieldOff size={16} className="email-ai-privacy-strip-icon" aria-hidden="true" />}
      <span>
        <strong>{t(privacyEnabled ? "emailAi.privacyStatusOn" : "emailAi.privacyStatusOff")}</strong>
        <small>{t(privacyEnabled ? "emailAi.privacyStatusOnHint" : "emailAi.privacyStatusOffHint")}</small>
      </span>
    </div>
    <Button type="button" variant="ghost" size="sm" onClick={() => onNavigate?.("models", "privacy")}>
      {t("emailAi.managePrivacyRules")}
    </Button>
  </div>;

  return <>
    <section className="settings-section email-ai-settings" inert={summaryLocked}>
      <header className="settings-section-heading">
        <div>
          <h2>{title}</h2>
          <p>{description}</p>
        </div>
      </header>
      {!loaded && <p role="status" className="settings-help">{t("emailAi.readingSettings")}</p>}
      {loadError && <div className="settings-card settings-card-padded">
        <p role="alert" className="email-ai-notice">{loadError}</p>
        <Button type="button" variant="outline" size="sm" className="justify-self-start" onClick={() => void refresh()}>{t("emailAi.reloadSettings")}</Button>
      </div>}

      {page === "translation" && <>
        <section className="space-y-2">
          <h3 className="text-sm font-semibold">{t("emailAi.translationSettings")}</h3>
          <div className="settings-card email-ai-features" role="region" aria-label={t("emailAi.translationSettings")}>
            <label className="settings-toggle">
              <span><strong>{t("emailAi.enableFeature", { title })}</strong><small>{t("emailAi.enableTranslationHint")}</small></span>
              <input type="checkbox" role="switch" checked={featureChecked} disabled={disabled || !canEnable}
                aria-describedby={ready && !canEnable ? hintId : undefined}
                onChange={(event) => selectFeatures({ translation_enabled: event.target.checked })} />
            </label>
            <div className="settings-field-row">
              <span><strong>{t("emailAi.translationService")}</strong>{translationServiceStatus()}</span>
              <div className="email-ai-actions">
                <Select className="settings-select" ariaLabel={t("emailAi.translationService")} align="end" value={effectiveTranslationService}
                  options={translationOptions.map(({ value, label }) => ({
                    value,
                    label: value === "ai_model" && !hasSelection ? t("emailAi.currentModelOptionUnconfigured") : t(label),
                    disabled: value === "ai_model" && !hasSelection,
                  }))} disabled={disabled} onValueChange={(value) => {
                    const nextService = value as EmailTranslationService;
                    setRestoreTranslationService(null);
                    void run("translation", "translation-service", async () => {
                      const previous = useEmailAiStore.getState().settings;
                      const result = await command("select_email_translation_service", { service: nextService });
                      accept(result);
                      const nextDedicated = nextService === "azure"
                        ? result.azure_translation
                        : nextService === "deepl"
                          ? result.deepl_translation
                          : null;
                      const needsKey = (nextService === "azure" || nextService === "deepl") && !nextDedicated?.has_api_key;
                      setRestoreTranslationService(previous.translation_enabled && !result.translation_enabled && needsKey ? nextService : null);
                    });
                  }} />
                {(effectiveTranslationService === "azure" || effectiveTranslationService === "deepl") && dedicatedProvider && <Button type="button" size="sm" variant="outline"
                  aria-label={t("emailAi.configureNamed", { name: dedicatedProvider.name })} disabled={disabled} onClick={(event) => {
                    translationOpener.current = event.currentTarget;
                    setNotice(null);
                    setEditingTranslation(effectiveTranslationService);
                  }}>{t("emailAi.configure")}</Button>}
              </div>
            </div>
            <div className="settings-field-row">
              <span><strong>{t("emailAi.targetLanguage")}</strong><small>{t("emailAi.sharedWithSummary")}</small></span>
              <Select className="settings-select" ariaLabel={t("emailAi.targetLanguage")} align="end" value={settings.target_language}
                options={languageOptions.map(({ value, label }) => ({ value, label: t(label) }))} disabled={disabled} onValueChange={(value) => selectFeatures({ target_language: value as TargetLanguage })} />
            </div>
            {ready && !canEnable &&
              <p id={hintId} className="settings-help email-ai-feature-hint" role="status">
                {restoreTranslationService === effectiveTranslationService
                  ? t("emailAi.restoreTranslationAfterKey")
                  : <>
                      {automaticallyDisabled[feature] && <strong>{t("emailAi.featureTurnedOff", { title })} </strong>}
                      {dedicatedProvider ? t("emailAi.saveKeyFirst") : t("emailAi.chooseModelFirst")}
                    </>}
              </p>}
            {feedback(page)}
          </div>
        </section>
        {cleanupCard}
        {privacyStrip}
      </>}

      {page === "summary" && <>
        <section className="space-y-2">
          <h3 className="text-sm font-semibold">{t("emailAi.summarySettings")}</h3>
          <div className="settings-card email-ai-features" role="region" aria-label={t("emailAi.summarySettings")}>
            <label className="settings-toggle">
              <span><strong>{t("emailAi.enableFeature", { title })}</strong><small>{t("emailAi.enableSummaryHint")}</small></span>
              <input type="checkbox" role="switch" checked={featureChecked} disabled={disabled || !canEnable}
                aria-describedby={ready && !canEnable ? hintId : undefined}
                onChange={(event) => selectFeatures({ summarization_enabled: event.target.checked })} />
            </label>
            <div className="settings-field-row">
              <strong>{t("emailAi.currentModel")}</strong>
              <div className="email-ai-actions email-ai-model-summary-value">
                <span className="email-ai-model-summary-text">{currentModel
                  ? <>{currentModel.provider.name} <code className="email-ai-model-pill">{currentModel.model}</code></>
                  : t("emailAi.currentModelUnconfigured")}</span>
                <Button type="button" variant="outline" size="sm" onClick={() => onNavigate?.("models")}>{t("emailAi.changeModel")}</Button>
              </div>
            </div>
            <div className={"settings-field-row email-reader-default" + (!summaryActive ? " is-disabled" : "")}>
              <strong id={readerContentLabelId}>{t("emailAi.readerDefault")}</strong>
              <div className="email-ai-actions" role="radiogroup" aria-labelledby={readerContentLabelId}>
                {readerOptions.map(({ value, label }) => <label key={value} className="email-ai-model-choice">
                  <input type="radio" name={readerContentLabelId} value={value} checked={readerContent === value}
                    disabled={!ready || !summaryActive} onChange={() => {
                    const { updatePreferences } = useAppStore.getState();
                    void updatePreferences({ reader_default_content: value }).catch(() => {});
                  }} />{t(label)}
                </label>)}
              </div>
            </div>
            <div className="settings-field-row">
              <span><strong>{t("emailAi.targetLanguage")}</strong><small>{t("emailAi.sharedWithTranslation")}</small></span>
              <Select className="settings-select" ariaLabel={t("emailAi.targetLanguage")} align="end" value={settings.target_language}
                options={languageOptions.map(({ value, label }) => ({ value, label: t(label) }))} disabled={disabled} onValueChange={(value) => selectFeatures({ target_language: value as TargetLanguage })} />
            </div>
            {ready && !canEnable &&
              <p id={hintId} className="settings-help email-ai-feature-hint" role="status">
                {automaticallyDisabled[feature] && <strong>{t("emailAi.featureTurnedOff", { title })} </strong>}
                {t("emailAi.chooseModelFirst")}
              </p>}
            {feedback(page)}
          </div>
        </section>
        <section className="space-y-2">
          <h3 className="text-sm font-semibold">{t("emailAi.automaticSection")}</h3>
          <EmailAutoDigestSettings disabled={disabled} canEnable={summaryActive} />
        </section>
        {!summaryLocked && <section className="space-y-2">
          <h3 className="text-sm font-semibold">{t("emailAi.digestCache")}</h3>
          <EmailDigestCacheSettings disabled={disabled} />
        </section>}
        {privacyStrip}
      </>}

      {page === "models" && <>
        {ready && <div className="space-y-2">
          <div className="settings-card email-ai-current-model">
            <p role="status" ref={selectionSummary} tabIndex={-1} aria-atomic="true">
              <span className={"email-ai-status-dot" + (currentModel ? " is-active" : "")} aria-hidden="true" />
              {currentModel
                ? <><strong>{t("emailAi.currentModel")}</strong><span className="email-ai-current-model-value">{currentModel.provider.name} <code className="email-ai-model-pill">{currentModel.model}</code></span></>
                : <strong className="email-ai-unconfigured-label">{t("emailAi.currentModelUnconfigured")}</strong>}
            </p>
            {currentModel && <Button type="button" variant="outline" size="sm" aria-label={t("emailAi.deactivateModelLabel")} disabled={disabled}
              onClick={deactivateModel}>{t("emailAi.deactivateModel")}</Button>}
          </div>
          {feedback("selection")}
        </div>}
        {cleanupCard}
        <section className="space-y-2" aria-labelledby={`${hintId}-providers-title`}>
          <div className="email-ai-subsection-header">
            <h3 id={`${hintId}-providers-title`} className="text-sm font-semibold">{t("emailAi.providers")}</h3>
            {providers.length > 0 && <Button type="button" ref={addButton} size="sm" disabled={disabled} onClick={(event) => openEditor("new", event.currentTarget)}>
              <Plus aria-hidden="true" />{t("emailAi.addProvider")}
            </Button>}
          </div>
          {feedback("providers")}
          {ready && !providers.length && <div className="settings-card email-ai-empty-state">
            <span className="email-ai-empty-icon" aria-hidden="true"><Bot size={20} /></span>
            <strong>{t("emailAi.emptyProvidersTitle")}</strong>
            <p className="settings-help">{t("emailAi.emptyProviders")}</p>
            <Button type="button" ref={addButton} size="sm" disabled={disabled} onClick={(event) => openEditor("new", event.currentTarget)}>
              <Plus aria-hidden="true" />{t("emailAi.addProvider")}
            </Button>
          </div>}
          {providers.length > 0 && <div className="email-ai-model-choices" role="radiogroup" aria-label={t("emailAi.mailModels")}
            aria-busy={busy === "choose"}>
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
                    return <li key={entry.model} className={"email-ai-model-row" + (selected ? " is-selected" : "")}>
                      <label className="email-ai-model-choice">
                        <input type="radio" name={`${hintId}-current-model`} value={`${provider.id}:${entry.model}`}
                          aria-label={t("emailAi.chooseNamedModel", { provider: provider.name, model: entry.model })} checked={selected}
                          disabled={!ready || (busy !== null && busy !== "choose")} onChange={() => void chooseModel(provider.id, entry.model)} />
                        <code className="email-ai-model-pill">{entry.model}</code>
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
                  {currentModel?.provider.id === provider.id && <p>{savedTranslationService !== "ai_model"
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
        </section>
        <section className="space-y-2">
          <div>
            <h3 className="text-sm font-semibold">{t("emailAi.scheduling")}</h3>
            <p className="settings-help">{t("emailAi.schedulingHint")}</p>
          </div>
          <div className="settings-card email-ai-scheduling" role="region" aria-label={t("emailAi.scheduling")}>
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
          </div>
        </section>
        <section ref={privacySectionRef} id="email-ai-privacy-section" className="space-y-2 email-ai-privacy-section">
          <h3 className="text-sm font-semibold">{t("emailAi.privacyProtection")}</h3>
          <EmailAiPrivacySettings disabled={disabled} />
        </section>
      </>}
    </section>

    {summaryLocked && <div className="email-ai-summary-overlay" role="region" aria-label={t("emailAi.summaryLockedTitle")}>
      <div className="email-ai-summary-overlay-top">
        <div className="email-ai-summary-overlay-inner">
          <EmailDigestCacheSettings disabled={disabled} className="email-ai-summary-cache-bar" />
        </div>
      </div>
      <div className="email-ai-summary-overlay-center">
        <div className="email-ai-summary-lock-card">
          <span className="email-ai-empty-icon" aria-hidden="true"><Bot size={22} /></span>
          <h3>{t("emailAi.summaryLockedTitle")}</h3>
          <p className="settings-help">{t("emailAi.summaryLockedDescription")}</p>
          <Button type="button" size="sm" onClick={() => onNavigate?.("models")}>{t("emailAi.goToModels")}</Button>
        </div>
      </div>
    </div>}

    {page === "models" && editing && <EmailAiProviderEditor provider={editing === "new" ? null : editing} currentModel={currentModel}
      usesModelForTranslation={savedTranslationService === "ai_model"} onClose={closeEditor} onSaved={(result) => {
      accept(result);
      closeEditor();
      setNotice({ area: "providers", key: "emailAi.providerSaved" });
    }} />}
    {page === "translation" && editingTranslation && <EmailTranslationProviderEditor service={editingTranslation}
      provider={editingTranslation === "azure" ? settings.azure_translation : settings.deepl_translation}
      onClose={closeTranslationEditor} onSaved={(result) => {
        const savedService = editingTranslation;
        const savedProvider = savedService === "azure" ? result.azure_translation : result.deepl_translation;
        const shouldRestore = restoreTranslationService === savedService
          && result.translation_service === savedService
          && savedProvider.has_api_key
          && !result.translation_enabled;
        accept(result);
        closeTranslationEditor();
        setRestoreTranslationService(null);
        if (shouldRestore) {
          void run("translation", "restore-translation", async () => {
            accept(await command("select_email_ai_features", {
              selection: {
                translation_enabled: true,
                summarization_enabled: result.summarization_enabled,
                target_language: result.target_language,
              },
            }));
            return { key: "emailAi.translationSavedAndEnabled" };
          });
        } else {
          setNotice({ area: "translation", key: "emailAi.translationSaved" });
        }
      }} />}
  </>;
}
