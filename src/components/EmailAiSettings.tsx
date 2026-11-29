import { useEffect, useId, useRef, useState } from "react";
import { KeyRound, Pencil, Plus, Trash2 } from "lucide-react";
import { command } from "../lib/ipc";
import { useEmailAiStore } from "../lib/email-ai-store";
import { selectedEmailAiModel } from "../lib/email-ai-context";
import type { EmailAiFeatures, EmailAiModelSelection, EmailAiProvider, TargetLanguage } from "../lib/types";
import { EmailAiProviderEditor, providerDraft, testProviderModel } from "./EmailAiProviderEditor";
import { Button } from "./ui/button";
import { Select } from "./ui/select";

const features = [
  { key: "translation_enabled", label: "邮件翻译" },
  { key: "summarization_enabled", label: "邮件总结" },
] as const;

const languageOptions: { value: TargetLanguage; label: string }[] = [
  { value: "zh_cn", label: "简体中文" }, { value: "zh_tw", label: "繁体中文" }, { value: "en", label: "英语" },
  { value: "ja", label: "日语" }, { value: "ko", label: "韩语" }, { value: "fr", label: "法语" },
  { value: "de", label: "德语" }, { value: "es", label: "西班牙语" },
];

export function EmailAiSettings() {
  const { settings, loaded, error: loadError, accept, refresh } = useEmailAiStore();
  const [editing, setEditing] = useState<EmailAiProvider | "new" | null>(null);
  const [deleting, setDeleting] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [pendingModel, setPendingModel] = useState<EmailAiModelSelection | null>(null);
  const [notice, setNotice] = useState<{ area: string; text: string; error?: boolean } | null>(null);
  const [shutdownMessage, setShutdownMessage] = useState("");
  const previousSettings = useRef(settings);
  const operation = useRef<string | null>(null);
  const queuedModel = useRef<EmailAiModelSelection | null>(null);
  const editorOpener = useRef<HTMLButtonElement | null>(null);
  const addButton = useRef<HTMLButtonElement>(null);
  const selectionSummary = useRef<HTMLParagraphElement>(null);
  const hintId = useId();
  const { providers } = settings;
  const currentModel = selectedEmailAiModel(providers);
  const hasSelection = currentModel !== null;
  const ready = loaded && !loadError;
  const disabled = Boolean(busy) || !ready;
  useEffect(() => { void refresh(); }, [refresh]);
  useEffect(() => {
    const previous = previousSettings.current;
    previousSettings.current = settings;
    if (hasSelection) {
      setShutdownMessage("");
    } else if (selectedEmailAiModel(previous.providers)) {
      const stopped = features.filter(({ key }) => previous[key] && !settings[key]).map(({ label }) => label);
      setShutdownMessage(stopped.length ? `${stopped.join("和")}已自动关闭。` : "");
    }
  }, [hasSelection, settings]);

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
    void run("features", "features", async () => {
      const { translation_enabled, summarization_enabled, target_language } = useEmailAiStore.getState().settings;
      const selection = { translation_enabled, summarization_enabled, target_language, ...patch };
      accept(await command("select_email_ai_features", { selection }));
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
        <h2>AI 模型</h2>
        <p>只有在邮件中点击翻译或总结时，才会将这封邮件的主题和纯文本正文发送给选中的服务商。</p>
      </div>
    </header>
    {!loaded && <p role="status" className="settings-help">正在读取 AI 设置…</p>}
    {loadError && <div className="settings-card settings-card-padded">
      <p role="alert" className="email-ai-notice">{loadError}</p>
      <Button type="button" variant="outline" size="sm" className="justify-self-start" onClick={() => void refresh()}>重新读取设置</Button>
    </div>}

    <section className="settings-card email-ai-features" aria-label="翻译和总结设置">
      {features.map(({ key, label }) => <label className="settings-toggle" key={key}>
        <strong>{label}</strong>
        <input type="checkbox" role="switch" checked={hasSelection && settings[key]} disabled={disabled || !hasSelection}
          aria-describedby={ready && !hasSelection ? hintId : undefined} onChange={(event) => selectFeatures({ [key]: event.target.checked })} />
      </label>)}
      <div className="settings-field-row">
        <span><strong>目标语言</strong><small>翻译和总结都使用此语言。</small></span>
        <Select className="settings-select" ariaLabel="目标语言" align="end" value={settings.target_language}
          options={languageOptions} disabled={disabled} onValueChange={(value) => selectFeatures({ target_language: value as TargetLanguage })} />
      </div>
      {ready && !hasSelection &&
        <p id={hintId} className="settings-help email-ai-feature-hint" role="status">
          {shutdownMessage && <strong>{shutdownMessage}</strong>}
          {!providers.length ? "请先添加服务商，再选择一个模型，即可开启邮件翻译或总结。"
            : providers.every((provider) => provider.models.length === 0) ? "请在服务商的「编辑」中添加模型并选中一个模型。"
            : "请在「模型配置」中选择一个模型，再开启邮件翻译或总结。"}
        </p>}
      {feedback("features")}
    </section>

    {settings.cleanup_pending > 0 && <div className="settings-card settings-card-padded">
      <div className="email-ai-section-bar">
        <h3><KeyRound size={16} aria-hidden="true" />待清理的密钥</h3>
        <Button type="button" variant="outline" size="sm" disabled={disabled} onClick={retryCleanup}>
          {busy === "cleanup" ? "正在清理…" : "重试清理"}
        </Button>
      </div>
      <p className="settings-help">有 {settings.cleanup_pending} 项已停用的旧密钥。请允许访问系统凭据库后重试清理。</p>
      {feedback("cleanup")}
    </div>}
    {settings.cleanup_pending === 0 && feedback("cleanup")}

    <section className="email-ai-providers" aria-label="模型配置">
      <header>
        <div className="email-ai-section-bar">
          <h3>模型配置</h3>
          <Button type="button" ref={addButton} size="sm" disabled={disabled} onClick={(event) => openEditor("new", event.currentTarget)}>
            <Plus aria-hidden="true" />添加服务商
          </Button>
        </div>
        <p className="settings-help" id={`${hintId}-selection-help`}>翻译和总结共用一个模型。切换模型会保留开关状态，取消选择会关闭两项功能。</p>
      </header>
      {ready && <div className="settings-card email-ai-current-model">
        <p role="status" ref={selectionSummary} tabIndex={-1} aria-atomic="true"><strong>当前模型</strong>
          <span>{currentModel ? <>{currentModel.provider.name} · <code>{currentModel.model}</code></> : "未选择"}</span>
        </p>
        <Button type="button" variant="outline" size="sm" aria-label="取消选择当前模型" disabled={disabled || !currentModel}
          onClick={clearSelection}>一键取消选择</Button>
      </div>}
      {feedback("selection")}
      {feedback("providers")}
      {ready && !providers.length && <div className="settings-card settings-card-padded">
        <p className="settings-help">尚未添加服务商。可接入兼容 Chat Completions 的远程服务或本机服务。</p>
      </div>}
      {providers.length > 0 && <div className="email-ai-model-choices" role="radiogroup" aria-label="翻译和总结使用的模型"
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
            </ul> : <p className="settings-help email-ai-provider-note">尚未添加模型，可在「编辑」中添加模型 ID。</p>}
            {deleting === provider.id && <div className="email-ai-delete" role="group" aria-label="确认删除服务商">
              <p>确定删除服务商「{provider.name}」及其模型配置？</p>
              {currentModel?.provider.id === provider.id && <p>删除后将取消当前模型，并关闭邮件翻译和总结。</p>}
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
    </section>
    {editing && <EmailAiProviderEditor provider={editing === "new" ? null : editing} currentModel={currentModel} onClose={closeEditor} onSaved={(result) => {
      accept(result);
      closeEditor();
      setNotice({ area: "providers", text: "服务商配置已保存。" });
    }} />}
  </section>;
}
