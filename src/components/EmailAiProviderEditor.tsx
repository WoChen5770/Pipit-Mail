import { useEffect, useId, useRef, useState } from "react";
import * as Dropdown from "@radix-ui/react-dropdown-menu";
import { Check, ChevronDown, Trash2 } from "lucide-react";
import { command } from "../lib/ipc";
import type { EmailAiModel, EmailAiProvider, EmailAiProviderDraft, EmailAiSettings, ModelCredentialUpdate } from "../lib/types";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";

type ModelRow = EmailAiModel & { rowId: number };
type EditorDraft = Omit<EmailAiProviderDraft, "models"> & { models: ModelRow[] };
type ModelCatalog =
  | { status: "loading" }
  | { status: "ready"; models: string[] }
  | { status: "error"; message: string };

const SAVED_KEY_MASK = "••••••••";

export function providerDraft(provider: EmailAiProvider | null): EmailAiProviderDraft {
  return {
    id: provider?.id ?? null, name: provider?.name ?? "", endpoint: provider?.endpoint ?? "",
    models: provider?.models ?? [],
    credential: { mode: provider?.has_api_key ? "keep" : "remove" },
  };
}

export async function testProviderModel(draft: EmailAiProviderDraft, model: string) {
  const result = await command("test_email_ai_connection", { draft, model });
  return `连接成功，${result.endpoint_host} 已响应模型「${result.model}」的测试请求。`;
}

// Compare the full request destination, including the provider's path prefix.
function normalizedEndpoint(input: string): string | null {
  const value = input.trim();
  const authority = /^https?:\/\/([^/?#]+)/i.exec(value)?.[1];
  if (!authority || authority.includes("@") || /[\s\\?#\p{Cc}]/u.test(value) || new TextEncoder().encode(value).length > 2048) return null;
  try {
    const url = new URL(value);
    const loopback = url.hostname === "localhost" || url.hostname === "[::1]" || /^127\.\d+\.\d+\.\d+$/.test(url.hostname);
    if (url.protocol === "http:" && !loopback) return null;
    const path = url.pathname.replace(/\/+$/, "");
    url.pathname = path.endsWith("/chat/completions") ? path : `${path}/chat/completions`;
    return url.href;
  } catch {
    return null;
  }
}

export function EmailAiProviderEditor({ provider, currentModel, usesModelForTranslation, onSaved, onClose }: {
  provider: EmailAiProvider | null;
  currentModel: { provider: EmailAiProvider; model: string } | null;
  usesModelForTranslation: boolean;
  onSaved: (settings: EmailAiSettings) => void;
  onClose: () => void;
}) {
  const initial = providerDraft(provider);
  const [draft, setDraft] = useState<EditorDraft>(() => ({
    ...initial, models: initial.models.map((entry, rowId) => ({ ...entry, rowId })),
  }));
  const [selectionEdited, setSelectionEdited] = useState(false);
  const [discarding, setDiscarding] = useState(false);
  const [pending, setPending] = useState<"save" | number | null>(null);
  const [notice, setNotice] = useState<{ area: string; text: string; error?: boolean } | null>(null);
  const [catalog, setCatalog] = useState<ModelCatalog | null>(null);
  const operation = useRef(false);
  const catalogRequest = useRef(0);
  const nextRowId = useRef(draft.models.length);
  const id = useId();
  const busy = pending !== null;
  const catalogLoading = catalog?.status === "loading";
  const catalogModels = catalog?.status === "ready" ? catalog.models : [];
  const rowsByModel = new Map(draft.models.map((row) => [row.model, row]));
  const destination = normalizedEndpoint(draft.endpoint);
  const savedDestination = provider && normalizedEndpoint(provider.endpoint);
  const keptKey = draft.credential.mode === "keep";
  const keyValue = keptKey ? SAVED_KEY_MASK : draft.credential.mode === "replace" ? draft.credential.key : "";
  const savedHere = currentModel !== null && currentModel.provider.id === provider?.id;
  // Follow the persisted choice until the user explicitly chooses in this draft.
  // A new provider's provisional first row also yields to a choice made elsewhere.
  const selectedRow = draft.models.find((row) => {
    if (selectionEdited) return row.enabled;
    if (!provider) return !currentModel && row.enabled;
    return savedHere && row.model === currentModel.model;
  });
  const dirty = draft.name !== initial.name || draft.endpoint !== initial.endpoint
    || draft.credential.mode !== initial.credential.mode || draft.models.length !== initial.models.length
    || (selectionEdited && selectedRow?.model !== (savedHere ? currentModel.model : undefined))
    || draft.models.some((row, i) => row.model !== initial.models[i]?.model || row.enabled !== initial.models[i]?.enabled);

  useEffect(() => () => { ++catalogRequest.current; }, []);

  const update = (patch: Partial<EditorDraft>) => {
    setDraft((current) => ({ ...current, ...patch }));
    setNotice(null);
  };
  const clearCatalog = () => {
    ++catalogRequest.current;
    setCatalog(null);
  };
  const changeEndpoint = (endpoint: string) => {
    const next = normalizedEndpoint(endpoint);
    if (next === destination) {
      update({ endpoint });
      return;
    }
    clearCatalog();
    const keep = provider?.has_api_key && next && next === savedDestination;
    update({ endpoint, credential: { mode: keep ? "keep" : "remove" } });
  };
  const changeKey = (value: string) => {
    // The mask represents a saved key in the editor only.
    const key = keptKey ? value.replaceAll("•", "") : value;
    const credential: ModelCredentialUpdate = key ? { mode: "replace", key } : { mode: "remove" };
    clearCatalog();
    update({ credential });
  };
  const selectRow = (rowId: number | null) => {
    setSelectionEdited(true);
    update({ models: draft.models.map((row) => ({ ...row, enabled: row.rowId === rowId })) });
  };
  const focusField = (field: string) => document.getElementById(`${id}-${field}`)?.focus();
  const addModel = (model: string) => {
    if (rowsByModel.has(model)) return;
    const rowId = nextRowId.current++;
    const enabled = !provider && rowId === 0 && !currentModel;
    if (enabled) setSelectionEdited(false);
    update({ models: [...draft.models, { rowId, model, enabled }] });
  };
  const removeModel = (rowId: number, restoreFocus = false) => {
    const index = draft.models.findIndex((row) => row.rowId === rowId);
    let models = draft.models.filter((row) => row.rowId !== rowId);
    if (rowId === selectedRow?.rowId) {
      setSelectionEdited(true);
      models = models.map((row) => ({ ...row, enabled: false }));
    }
    update({ models });
    if (restoreFocus) {
      const neighbor = models[index] ?? models[index - 1];
      requestAnimationFrame(() => focusField(neighbor ? `remove-${neighbor.rowId}` : catalogModels.length ? "model-picker" : "fetch-models"));
    }
  };
  const requestClose = () => {
    if (operation.current) return;
    if (discarding) setDiscarding(false);
    else if (dirty) setDiscarding(true);
    else onClose();
  };
  const invalid = (field: string, text: string) => {
    setNotice({ area: field, text, error: true });
    focusField(field);
  };
  const connectionDraft = () => {
    if (!destination) return invalid("endpoint", "请输入 HTTPS 或本机环回 HTTP 地址，地址中不能包含账号、密码、查询参数或片段。");
    const { credential } = draft;
    if (credential.mode === "replace" && !/^[!-~]{1,1024}$/.test(credential.key)) {
      return invalid("key", "请输入 1 至 1024 个可见 ASCII 字符，密钥中不能包含空格或换行。");
    }
    return { id: draft.id, endpoint: draft.endpoint.trim(), credential };
  };
  const fetchModels = async () => {
    if (operation.current || catalogLoading) return;
    const connection = connectionDraft();
    if (!connection) return;
    const request = ++catalogRequest.current;
    setNotice(null);
    setCatalog({ status: "loading" });
    try {
      const models = await command("list_email_ai_models", connection);
      if (request === catalogRequest.current) setCatalog({ status: "ready", models });
    } catch (error) {
      if (request === catalogRequest.current) setCatalog({ status: "error", message: (error as Error).message });
    }
  };
  const submit = async (testRow?: ModelRow) => {
    if (operation.current) return;
    const name = draft.name.trim();
    if (!name || [...name].length > 80 || /\p{Cc}/u.test(name)) return invalid("name", "请输入服务商名称，最多 80 个字符。");
    const connection = connectionDraft();
    if (!connection) return;
    const models = draft.models.map(({ model, rowId }) => ({ model, enabled: rowId === selectedRow?.rowId }));
    const config: EmailAiProviderDraft = { ...connection, name, models };
    operation.current = true;
    setPending(testRow?.rowId ?? "save");
    setNotice(null);
    const area = testRow ? `test-${testRow.rowId}` : "save";
    try {
      if (testRow) setNotice({ area, text: await testProviderModel(config, testRow.model) });
      else onSaved(await command("save_email_ai_provider", { draft: config }));
    } catch (error) {
      setNotice({ area, text: (error as Error).message, error: true });
    } finally {
      operation.current = false;
      setPending(null);
    }
  };
  const feedback = (area: string) => notice?.area === area && (
    <p id={`${id}-feedback`} className="email-ai-notice" role={notice.error ? "alert" : "status"}>{notice.text}</p>
  );
  const fieldProps = (field: string, help?: string) => {
    const invalid = notice?.error && notice.area === field;
    return { id: `${id}-${field}`, "aria-invalid": invalid || undefined, "aria-describedby": invalid ? `${id}-feedback` : help };
  };

  return <Dialog open title={discarding ? "放弃未保存的更改？" : provider ? "编辑服务商" : "添加服务商"}
    onOpenChange={(open) => { if (!open) requestClose(); }}>
    <div className="email-ai-editor">
      {discarding ? <>
        <p className="settings-help">服务商配置还有未保存的更改。</p>
        <div className="email-ai-actions email-ai-editor-footer">
          <Button type="button" size="sm" variant="outline" autoFocus onClick={() => setDiscarding(false)}>继续编辑</Button>
          <Button type="button" size="sm" variant="destructive" onClick={onClose}>放弃更改</Button>
        </div>
      </> : <form noValidate onSubmit={(event) => { event.preventDefault(); void submit(); }}>
        <fieldset className="email-ai-editor-fields" disabled={busy}>
          <label className="field-label">服务商名称
            <input {...fieldProps("name")} className="field-input" autoFocus required autoComplete="off" placeholder="例如，本机服务"
              value={draft.name} onChange={(event) => update({ name: event.target.value })} />
          </label>
          {feedback("name")}
          <div className="email-ai-field-group">
            <label className="field-label">接口地址
              <input {...fieldProps("endpoint", `${id}-address-help`)} className="field-input" type="url" required maxLength={2048}
                placeholder="https://example.com/v1" autoComplete="off" autoCapitalize="none" spellCheck={false}
                value={draft.endpoint} onChange={(event) => changeEndpoint(event.target.value)} />
            </label>
            <p className="settings-help" id={`${id}-address-help`}>可填写基础地址或完整的 /chat/completions 地址。</p>
            {feedback("endpoint")}
          </div>
          <div className="email-ai-field-group">
            <label className="field-label">API 密钥
              <input {...fieldProps("key", keptKey ? `${id}-saved-key` : undefined)} className="field-input"
                type="password" maxLength={1024} placeholder="留空即无密钥访问" autoComplete="new-password"
                autoCapitalize="none" spellCheck={false} value={keyValue}
                onFocus={(event) => { if (keptKey) event.currentTarget.select(); }}
                onChange={(event) => changeKey(event.target.value)} />
            </label>
            {keptKey && <p className="settings-help" id={`${id}-saved-key`}>已保存密钥，清空后使用无密钥访问。</p>}
            {feedback("key")}
          </div>
          <div className="email-ai-draft-models">
            <div className="email-ai-section-bar">
              <h3>模型</h3>
              <Button id={`${id}-fetch-models`} type="button" size="sm" variant="outline" disabled={catalogLoading} onClick={() => void fetchModels()}>
                {catalogLoading ? "正在获取…" : "获取模型"}
              </Button>
            </div>
            <Dropdown.Root>
              <Dropdown.Trigger id={`${id}-model-picker`} type="button" className="field-input select-trigger"
                disabled={busy || catalogModels.length === 0}>
                <span className="select-trigger-label">选择模型（可多选）</span>
                <ChevronDown size={14} className="select-trigger-chevron" aria-hidden="true" />
              </Dropdown.Trigger>
              <Dropdown.Portal>
                <Dropdown.Content className="mail-menu select-menu" align="start" sideOffset={5}>
                  {catalogModels.map((model) => {
                    const row = rowsByModel.get(model);
                    return <Dropdown.CheckboxItem key={model} checked={Boolean(row)} className="mail-menu-item select-menu-item"
                      title={model} onSelect={(event) => event.preventDefault()} onCheckedChange={(checked) => {
                        if (checked) addModel(model);
                        else if (row) removeModel(row.rowId);
                      }}>
                      <span className="select-menu-label">{model}</span>
                      <Dropdown.ItemIndicator className="select-menu-check">
                        <Check size={13} strokeWidth={2.5} aria-hidden="true" />
                      </Dropdown.ItemIndicator>
                    </Dropdown.CheckboxItem>;
                  })}
                </Dropdown.Content>
              </Dropdown.Portal>
            </Dropdown.Root>
            {catalog?.status === "error" && <p className="email-ai-notice" role="alert">{catalog.message}</p>}
            {catalog?.status === "ready" && !catalogModels.length && <p className="settings-help" role="status">服务商没有返回可选模型。</p>}
            {draft.models.length > 0 && <div className="email-ai-draft-choices" role="radiogroup" aria-label="保存后使用的模型">
              <label className="email-ai-model-choice">
                <input id={`${id}-selection`} name={`${id}-draft-choice`} type="radio" value="none" checked={!selectedRow}
                  onChange={() => selectRow(null)} />
                <span>不选用此服务商的模型</span>
              </label>
              {draft.models.map((row) => {
                const label = row.model;
                return <div className="email-ai-draft-row" key={row.rowId}>
                  <code className="email-ai-draft-model-name">{label}</code>
                  <div className="email-ai-actions">
                    <label className="email-ai-model-choice">
                      <input name={`${id}-draft-choice`} type="radio" value={row.rowId} aria-label={`选择模型 ${label}`}
                        checked={selectedRow?.rowId === row.rowId} onChange={() => selectRow(row.rowId)} />
                      <span>{selectedRow?.rowId === row.rowId ? "已选" : "选择"}</span>
                    </label>
                    <Button type="button" size="sm" variant="outline" aria-label={`测试模型 ${label}`} onClick={() => void submit(row)}>
                      {pending === row.rowId ? "正在测试…" : "测试"}
                    </Button>
                    <Button id={`${id}-remove-${row.rowId}`} type="button" size="icon" variant="ghost"
                      aria-label={`移除模型 ${label}`} title="移除模型" onClick={() => removeModel(row.rowId, true)}><Trash2 aria-hidden="true" /></Button>
                  </div>
                  {feedback(`test-${row.rowId}`)}
                </div>;
              })}
            </div>}
            {selectedRow && <p className="settings-help">{usesModelForTranslation
              ? "保存后，邮件翻译和摘要总结将共用所选模型。" : "保存后，摘要总结将使用所选模型。"}</p>}
            {!selectedRow && currentModel && <p className="settings-help" role="status">{savedHere
              ? (usesModelForTranslation ? "保存后将取消当前模型，并关闭邮件翻译和摘要总结。" : "保存后将取消当前模型并关闭摘要总结。")
              : `保存后仍使用「${currentModel.provider.name}」的「${currentModel.model}」。`}</p>}
            {draft.models.length > 0 && <p className="settings-help">测试只发送固定示例。所有模型都可以单独测试。</p>}
          </div>
        </fieldset>
        {feedback("save")}
        <div className="email-ai-actions email-ai-editor-footer">
          <Button type="button" variant="outline" size="sm" disabled={busy} onClick={requestClose}>取消</Button>
          <Button type="submit" size="sm" disabled={busy}>{pending === "save" ? "正在保存…" : "保存服务商"}</Button>
        </div>
      </form>}
    </div>
  </Dialog>;
}
