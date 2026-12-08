import { useEffect, useId, useRef, useState } from "react";
import { KeyRound, Pencil, Plus, Trash2 } from "lucide-react";
import { command } from "../lib/ipc";
import { useEmailAiStore } from "../lib/email-ai-store";
import { builtinTranslationProvider, dedicatedTranslationProvider, selectedEmailAiModel } from "../lib/email-ai-context";
import type { AiScheduling, EmailAiFeatures, EmailAiModelSelection, EmailAiProvider, EmailTranslationProviderDraft, EmailTranslationService, TargetLanguage } from "../lib/types";
import { EmailAutoDigestSettings, EmailDigestCacheSettings } from "./EmailAutoDigestSettings";
import { EmailAiProviderEditor, providerDraft, testProviderModel } from "./EmailAiProviderEditor";
import { EmailTranslationProviderEditor } from "./EmailTranslationProviderEditor";
import { Button } from "./ui/button";
import { Select } from "./ui/select";

const pages = {
  models: { title: "模型配置", description: "管理用于摘要、总结和邮件翻译的模型服务商。" },
  translation: { title: "邮件翻译", description: "在阅读器中点击翻译时，会将当前邮件的主题和可读正文发送给所选翻译服务。" },
  summary: { title: "摘要总结", description: "生成邮件摘要时，应用将邮件主题和可读正文发送给当前模型。AI 总结的全局总览只使用已有摘要的分类、标题和截止时间。" },
};
export type EmailAiSettingsPage = keyof typeof pages;

const languageOptions: { value: TargetLanguage; label: string }[] = [
  { value: "zh_cn", label: "简体中文" }, { value: "zh_tw", label: "繁体中文" }, { value: "en", label: "英语" },
  { value: "ja", label: "日语" }, { value: "ko", label: "韩语" }, { value: "fr", label: "法语" },
  { value: "de", label: "德语" }, { value: "es", label: "西班牙语" },
];

const translationOptions = [
  { value: "ai_model", label: "当前模型" },
  { value: "microsoft", label: "微软翻译" },
  { value: "yandex", label: "Yandex" },
  { value: "azure", label: "Azure Translator" },
  { value: "deepl", label: "DeepL" },
];

export function EmailAiSettings({ page }: { page: EmailAiSettingsPage }) {
  const { settings, loaded, error: loadError, accept, refresh } = useEmailAiStore();
  const [editing, setEditing] = useState<EmailAiProvider | "new" | null>(null);
  const [editingTranslation, setEditingTranslation] = useState<EmailTranslationProviderDraft["service"] | null>(null);
  const [deleting, setDeleting] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [pendingModel, setPendingModel] = useState<EmailAiModelSelection | null>(null);
  const [notice, setNotice] = useState<{ area: string; text: string; error?: boolean } | null>(null);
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
  const { title, description } = pages[page];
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

  const run = async (area: string, kind: string, work: () => Promise<void | string>) => {
    if (operation.current) return;
    operation.current = kind;
    setBusy(kind);
    setNotice(null);
    try {
      const text = await work();
      if (text) setNotice({ area, text });
    } catch (error) {
      setNotice({ area, text: (error as Error).message, error: true });
      await refresh();
    } finally {
      operation.current = null;
      setBusy(null);
    }
  };
  const feedback = (area: string) => notice?.area === area && (
    <p className="email-ai-notice" role={notice.error ? "alert" : "status"}>{notice.text}</p>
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
      setNotice({ area: "providers", text: `已删除服务商「${provider.name}」。` });
      requestAnimationFrame(() => addButton.current?.focus());
    });
  };
  const retryCleanup = () => {
    void run("cleanup", "cleanup", async () => {
      const result = await command("retry_email_ai_cleanup");
      accept(result);
      if (result.cleanup_pending) {
        setNotice({ area: "cleanup", text: "仍有密钥待清理，请检查系统凭据库的访问权限后重试。", error: true });
      } else {
        return "旧密钥已清理。";
      }
    });
  };

  return <section className="settings-section email-ai-settings">
    <header className="settings-section-heading">
      <div>
        <h2>{title}</h2>
        <p id={page === "models" ? `${hintId}-selection-help` : undefined}>{description}</p>
      </div>
      {page === "models" && <Button type="button" ref={addButton} size="sm" disabled={disabled} onClick={(event) => openEditor("new", event.currentTarget)}>
        <Plus aria-hidden="true" />添加服务商
      </Button>}
    </header>
    {!loaded && <p role="status" className="settings-help">正在读取设置…</p>}
    {loadError && <div className="settings-card settings-card-padded">
      <p role="alert" className="email-ai-notice">{loadError}</p>
      <Button type="button" variant="outline" size="sm" className="justify-self-start" onClick={() => void refresh()}>重新读取设置</Button>
    </div>}

    {page !== "models" && <section className="settings-card email-ai-features" aria-label={title}>
      <label className="settings-toggle">
        <strong>启用{title}</strong>
        <input type="checkbox" role="switch" checked={canEnable && settings[feature]} disabled={disabled || !canEnable}
          aria-describedby={ready && !canEnable ? hintId : undefined}
          onChange={(event) => selectFeatures({ [feature]: event.target.checked })} />
      </label>
      {page === "translation" ? <div className="settings-field-row">
        <span><strong>翻译服务</strong>{dedicatedProvider && <small>{dedicatedProvider.has_api_key ? "已保存 API Key" : "待配置 API Key"}</small>}</span>
        <div className="email-ai-actions">
          <Select className="settings-select" ariaLabel="翻译服务" align="end" value={translationService}
            options={translationOptions} disabled={disabled} onValueChange={(value) => {
              void run("translation", "translation-service", async () => {
                accept(await command("select_email_translation_service", { service: value as EmailTranslationService }));
              });
            }} />
          {(translationService === "azure" || translationService === "deepl") && dedicatedProvider && <Button type="button" size="sm" variant="outline"
            aria-label={"配置 " + dedicatedProvider.name} disabled={disabled} onClick={(event) => {
              translationOpener.current = event.currentTarget;
              setNotice(null);
              setEditingTranslation(translationService);
            }}>配置</Button>}
        </div>
      </div> : <div className="settings-field-row">
        <strong>当前模型</strong>
        <span>{currentModel ? <>{currentModel.provider.name} · <code>{currentModel.model}</code></> : "未选择"}</span>
      </div>}
      <div className="settings-field-row">
        <span><strong>目标语言</strong><small>{page === "translation" ? "与摘要总结共用此语言。" : "与邮件翻译共用此语言。"}</small></span>
        <Select className="settings-select" ariaLabel="目标语言" align="end" value={settings.target_language}
          options={languageOptions} disabled={disabled} onValueChange={(value) => selectFeatures({ target_language: value as TargetLanguage })} />
      </div>
      {ready && !canEnable &&
        <p id={hintId} className="settings-help email-ai-feature-hint" role="status">
          {automaticallyDisabled[feature] && <strong>{title}已自动关闭。 </strong>}
          {page === "translation" && dedicatedProvider
            ? "请先为翻译服务保存 API Key。" : "请先在「模型配置」中选择一个模型。"}
        </p>}
      {feedback(page)}
    </section>}
    {page === "summary" && <>
      <EmailAutoDigestSettings disabled={disabled} canEnable={hasSelection && settings.summarization_enabled} />
      <EmailDigestCacheSettings disabled={disabled} />
    </>}

    {page !== "summary" && settings.cleanup_pending > 0 && <div className="settings-card settings-card-padded">
      <div className="email-ai-section-bar">
        <h3><KeyRound size={16} aria-hidden="true" />待清理的密钥</h3>
        <Button type="button" variant="outline" size="sm" disabled={disabled} onClick={retryCleanup}>
          {busy === "cleanup" ? "正在清理…" : "重试清理"}
        </Button>
      </div>
      <p className="settings-help">有 {settings.cleanup_pending} 项已停用的旧密钥。请允许访问系统凭据库后重试清理。</p>
      {feedback("cleanup")}
    </div>}
    {page !== "summary" && settings.cleanup_pending === 0 && feedback("cleanup")}

    {page === "models" && <section className="email-ai-providers" aria-label="模型服务商">
      {ready && <div className="settings-card email-ai-current-model">
        <p role="status" ref={selectionSummary} tabIndex={-1} aria-atomic="true"><strong>当前模型</strong>
          <span>{currentModel ? <>{currentModel.provider.name} · <code>{currentModel.model}</code></> : "未选择"}</span>
        </p>
        <Button type="button" variant="outline" size="sm" aria-label="取消选择当前模型" disabled={disabled || !currentModel}
          onClick={clearSelection}>一键取消选择</Button>
      </div>}
      {feedback("selection")}
      <section className="settings-card email-ai-scheduling" aria-label="AI 调用调度">
        <div className="settings-card-head">
          <h3>AI 调用调度</h3>
          <p className="settings-help">测试连接与手动操作优先。使用当前模型的翻译、摘要与总结共享调度。</p>
        </div>
        <div className="settings-field-row">
          <strong>调用方式</strong>
          <div className="email-ai-actions" role="radiogroup" aria-label="调用方式">
            {(["concurrent", "queue"] as const).map((mode) => <label key={mode} className="email-ai-model-choice">
              <input type="radio" name={`${hintId}-request-mode`} checked={settings.request_mode === mode}
                disabled={disabled} onChange={() => selectScheduling({ request_mode: mode })} />
              {mode === "concurrent" ? "并发" : "排队"}
            </label>)}
          </div>
        </div>
        {settings.request_mode === "concurrent" ? <div className="settings-field-row">
          <strong>并发数</strong>
          <Select className="settings-select" ariaLabel="并发数" align="end" value={String(settings.max_concurrency)}
            options={Array.from({ length: 9 }, (_, index) => String(index + 2)).map((value) => ({ value, label: value }))}
            disabled={disabled} onValueChange={(value) => selectScheduling({ max_concurrency: Number(value) })} />
        </div> : <div className="settings-field-row"><strong>执行方式</strong><span className="settings-value">一次发送一个模型请求</span></div>}
        {feedback("scheduling")}
      </section>
      {feedback("providers")}
      {ready && !providers.length && <div className="settings-card settings-card-padded">
        <p className="settings-help">尚未添加服务商。可接入兼容 Chat Completions 的远程服务或本机服务。</p>
      </div>}
      {providers.length > 0 && <div className="email-ai-model-choices" role="radiogroup" aria-label="邮件使用的 AI 模型"
        aria-describedby={`${hintId}-selection-help`} aria-busy={busy === "choose"}>
        {providers.map((provider) => (
          <article key={provider.id} className="settings-card email-ai-provider" aria-label={provider.name}>
            <div className="email-ai-provider-details">
              <div className="email-ai-section-bar">
                <h4>{provider.name}</h4>
              </div>
              <p className="email-ai-endpoint"><span className="sr-only">接口地址 </span>{provider.endpoint}</p>
              <div className="email-ai-provider-tools">
                <span><KeyRound size={14} aria-hidden="true" />{provider.has_api_key ? "已配置密钥" : "无密钥访问"}</span>
                <div className="email-ai-actions">
                  <Button type="button" variant="ghost" size="sm" disabled={disabled} aria-label={`编辑 ${provider.name}`}
                    onClick={(event) => openEditor(provider, event.currentTarget)}><Pencil aria-hidden="true" />编辑</Button>
                  <Button id={`${hintId}-delete-${provider.id}`} type="button" variant="ghost" size="sm" disabled={disabled} aria-label={`删除 ${provider.name}`}
                    onClick={() => { setNotice(null); setDeleting(provider.id); }}><Trash2 aria-hidden="true" />删除</Button>
                </div>
              </div>
            </div>
            {provider.models.length ? <ul className="email-ai-model-list" aria-label={`${provider.name} 的模型`}>
              {provider.models.map((entry) => {
                const testId = `test:${provider.id}:${entry.model}`;
                const current = currentModel?.provider.id === provider.id && currentModel.model === entry.model;
                const selected = pendingModel ? pendingModel.id === provider.id && pendingModel.model === entry.model : current;
                return <li key={entry.model} className="email-ai-model-row">
                  <label className="email-ai-model-choice">
                    <input type="radio" name={`${hintId}-current-model`} value={`${provider.id}:${entry.model}`}
                      aria-label={`选择 ${provider.name} 的 ${entry.model}`} checked={selected}
                      disabled={!ready || (busy !== null && busy !== "choose")} onChange={() => void chooseModel(provider.id, entry.model)} />
                    <code>{entry.model}</code>
                    {selected && <span className="email-ai-selected-label" aria-hidden="true">{current ? "当前模型" : "正在选择…"}</span>}
                  </label>
                  <Button type="button" variant="outline" size="sm" disabled={disabled} aria-label={`测试 ${provider.name} 的 ${entry.model}`}
                    onClick={() => void run(testId, testId, () => testProviderModel(providerDraft(provider), entry.model))}>
                    {busy === testId ? "正在测试…" : "测试"}
                  </Button>
                  {feedback(testId)}
                </li>;
              })}
            </ul> : <p className="settings-help email-ai-provider-note">可在「编辑」中获取并选择模型。</p>}
            {deleting === provider.id && <div className="email-ai-delete" role="group" aria-label="确认删除服务商">
              <p>确定删除服务商「{provider.name}」及其模型配置？</p>
              {currentModel?.provider.id === provider.id && <p>{translationService !== "ai_model"
                ? "删除后将取消当前模型并关闭摘要总结。" : "删除后将取消当前模型并关闭邮件翻译和摘要总结。"}</p>}
              <div className="email-ai-actions">
                <Button type="button" size="sm" variant="outline" autoFocus disabled={Boolean(busy)} onClick={() => {
                  setDeleting(null);
                  document.getElementById(`${hintId}-delete-${provider.id}`)?.focus();
                }}>取消</Button>
                <Button type="button" size="sm" variant="destructive" disabled={disabled} onClick={() => removeProvider(provider)}>
                  {busy === "delete" ? "正在删除…" : "确认删除"}
                </Button>
              </div>
            </div>}
            {feedback(provider.id)}
          </article>
        ))}
      </div>}
    </section>}
    {page === "models" && editing && <EmailAiProviderEditor provider={editing === "new" ? null : editing} currentModel={currentModel}
      usesModelForTranslation={translationService === "ai_model"} onClose={closeEditor} onSaved={(result) => {
      accept(result);
      closeEditor();
      setNotice({ area: "providers", text: "服务商配置已保存。" });
    }} />}
    {page === "translation" && editingTranslation && <EmailTranslationProviderEditor service={editingTranslation}
      provider={editingTranslation === "azure" ? settings.azure_translation : settings.deepl_translation}
      onClose={closeTranslationEditor} onSaved={(result) => {
        accept(result);
        closeTranslationEditor();
        setNotice({ area: "translation", text: "翻译服务配置已保存。" });
      }} />}
  </section>;
}
