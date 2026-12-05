import { useId, useRef, useState } from "react";
import { Plus, Trash2 } from "lucide-react";
import { command } from "../lib/ipc";
import type { EmailAiModel, EmailAiProvider, EmailAiProviderDraft, EmailAiSettings, ModelCredentialUpdate } from "../lib/types";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";
import { Select } from "./ui/select";

type ModelRow = EmailAiModel & { rowId: number };
type EditorDraft = Omit<EmailAiProviderDraft, "models" | "credential"> & {
  models: ModelRow[];
  credential: ModelCredentialUpdate | null;
};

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
  const operation = useRef(false);
  const nextRowId = useRef(draft.models.length);
  const id = useId();
  const busy = pending !== null;
  const destination = normalizedEndpoint(draft.endpoint);
  const savedDestination = provider && normalizedEndpoint(provider.endpoint);
  const canKeep = Boolean(provider?.has_api_key && destination && destination === savedDestination);
  const savedHere = currentModel !== null && currentModel.provider.id === provider?.id;
  // Follow the persisted choice until the user explicitly chooses in this draft.
  // A new provider's provisional first row also yields to a choice made elsewhere.
  const selectedRow = draft.models.find((row) => {
    if (selectionEdited) return row.enabled;
    if (!provider) return !currentModel && row.enabled;
    return savedHere && initial.models[row.rowId]?.model === currentModel.model;
  });
  const dirty = draft.name !== initial.name || draft.endpoint !== initial.endpoint
    || draft.credential?.mode !== initial.credential.mode || draft.models.length !== initial.models.length
    || (selectionEdited && selectedRow?.model !== (savedHere ? currentModel.model : undefined))
    || draft.models.some((row, i) => row.model !== initial.models[i]?.model || row.enabled !== initial.models[i]?.enabled);

  const update = (patch: Partial<EditorDraft>) => {
    setDraft((current) => ({ ...current, ...patch }));
    setNotice(null);
  };
  const changeEndpoint = (endpoint: string) => {
    const next = normalizedEndpoint(endpoint);
    let credential = draft.credential;
    if (next !== destination && (provider?.has_api_key || credential?.mode === "replace")) {
      credential = provider?.has_api_key && next && next === savedDestination ? { mode: "keep" } : null;
    }
    update({ endpoint, credential });
  };
  const renameModel = (rowId: number, model: string) => {
    update({ models: draft.models.map((row) => row.rowId === rowId ? { ...row, model } : row) });
  };
  const selectRow = (rowId: number | null) => {
    setSelectionEdited(true);
    update({ models: draft.models.map((row) => ({ ...row, enabled: row.rowId === rowId })) });
  };
  const focusField = (field: string) => document.getElementById(`${id}-${field}`)?.focus();
  const addModel = () => {
    const rowId = nextRowId.current++;
    const enabled = !provider && rowId === 0 && !currentModel;
    if (enabled) setSelectionEdited(false);
    update({ models: [...draft.models, { rowId, model: "", enabled }] });
    requestAnimationFrame(() => focusField(`model-${rowId}`));
  };
  const removeModel = (index: number) => {
    let models = draft.models.filter((_, i) => i !== index);
    if (draft.models[index] === selectedRow) {
      setSelectionEdited(true);
      models = models.map((row) => ({ ...row, enabled: false }));
    }
    update({ models });
    const neighbor = models[index] ?? models[index - 1];
    requestAnimationFrame(() => focusField(neighbor ? `model-${neighbor.rowId}` : "add"));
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
  const submit = async (testRow?: ModelRow) => {
    if (operation.current) return;
    const name = draft.name.trim();
    const credential = draft.credential;
    if (!name || [...name].length > 80 || /\p{Cc}/u.test(name)) return invalid("name", "请输入服务商名称，最多 80 个字符。");
    if (!destination) return invalid("endpoint", "请输入 HTTPS 或本机环回 HTTP 地址，地址中不能包含账号、密码、查询参数或片段。");
    if (!credential || (credential.mode === "keep" && !canKeep)) return invalid("credential", "请为此接口地址输入新密钥或明确选择无密钥访问。");
    if (credential.mode === "replace" && !/^[!-~]{1,1024}$/.test(credential.key)) {
      return invalid("key", "请输入 1 至 1024 个可见 ASCII 字符，密钥中不能包含空格或换行。");
    }
    if (draft.models.filter((row) => row.enabled).length > 1) {
      return invalid("selection", "只能选择一个当前模型，请重新选择。");
    }
    const ids = new Set<string>();
    const models: EmailAiModel[] = [];
    for (const row of draft.models) {
      const model = row.model.trim();
      if (!model || new TextEncoder().encode(model).length > 256 || /\p{Cc}/u.test(model)) {
        return invalid(`model-${row.rowId}`, "请输入有效的模型 ID，最多 256 字节。空行可以移除。");
      }
      if (ids.has(model)) return invalid(`model-${row.rowId}`, "此服务商已有相同的模型 ID，请修改或移除重复项。");
      ids.add(model);
      models.push({ model, enabled: row.rowId === selectedRow?.rowId });
    }
    const config: EmailAiProviderDraft = { id: draft.id, name, endpoint: draft.endpoint.trim(), models, credential };
    operation.current = true;
    setPending(testRow?.rowId ?? "save");
    setNotice(null);
    const area = testRow ? `test-${testRow.rowId}` : "save";
    try {
      if (testRow) setNotice({ area, text: await testProviderModel(config, testRow.model.trim()) });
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
            <p className="settings-help" id={`${id}-address-help`}>可填写基础地址或完整的 /chat/completions 地址。远程接口使用 HTTPS，本机环回地址也支持 HTTP。</p>
            {feedback("endpoint")}
          </div>
          <div className="email-ai-field-group">
            <label className="field-label" htmlFor={`${id}-credential`}>API 密钥</label>
            <Select id={`${id}-credential`} ariaLabel="密钥处理方式" disabled={busy} value={draft.credential?.mode ?? ""}
              placeholder="请选择访问方式" options={[
                ...(canKeep ? [{ value: "keep", label: "保留已保存的密钥" }] : []),
                { value: "replace", label: provider?.has_api_key ? "输入新密钥" : "输入密钥" },
                { value: "remove", label: "无密钥访问" },
              ]} onValueChange={(mode) => {
                if (mode === draft.credential?.mode) return;
                if (mode === "replace") update({ credential: { mode, key: "" } });
                else if (mode === "keep" || mode === "remove") update({ credential: { mode } });
              }} />
            {draft.credential?.mode === "replace" && <label className="field-label">新 API 密钥
              <input {...fieldProps("key")} className="field-input" type="password" required maxLength={1024}
                autoComplete="new-password" autoCapitalize="none" spellCheck={false} value={draft.credential.key}
                onChange={(event) => update({ credential: { mode: "replace", key: event.target.value } })} />
            </label>}
            <p className="settings-help">{draft.credential ? "密钥保存在系统凭据库中，此服务商的所有模型共用接口地址和密钥。"
              : "接口地址已更改，请为新地址输入密钥或选择无密钥访问。"}</p>
            {feedback("credential")}{feedback("key")}
          </div>
          <div className="email-ai-draft-models" role="radiogroup" aria-label="保存后使用的模型">
            <div className="email-ai-section-bar">
              <h3>模型 ID</h3>
              <Button id={`${id}-add`} type="button" size="sm" variant="outline" onClick={addModel}><Plus aria-hidden="true" />添加模型</Button>
            </div>
            {draft.models.length > 0 ? <label className="email-ai-model-choice">
              <input id={`${id}-selection`} name={`${id}-draft-choice`} type="radio" value="none" checked={!selectedRow}
                onChange={() => selectRow(null)} />
              <span>不选用此服务商的模型</span>
            </label> : <p className="settings-help">可先保存服务商，稍后再添加模型。</p>}
            {feedback("selection")}
            {draft.models.map((row, index) => {
              const field = `model-${row.rowId}`;
              const label = row.model.trim() || `第 ${index + 1} 个模型`;
              return <div className="email-ai-draft-row" key={row.rowId}>
                <input {...fieldProps(field)} className="field-input" aria-label={`模型 ID ${index + 1}`} required maxLength={256}
                  autoCapitalize="none" spellCheck={false} autoComplete="off" placeholder="服务商提供的模型 ID"
                  value={row.model} onChange={(event) => renameModel(row.rowId, event.target.value)} />
                <div className="email-ai-actions">
                  <label className="email-ai-model-choice">
                    <input name={`${id}-draft-choice`} type="radio" value={row.rowId} aria-label={`选择模型 ${label}`}
                      checked={selectedRow?.rowId === row.rowId} onChange={() => selectRow(row.rowId)} />
                    <span>{selectedRow?.rowId === row.rowId ? "已选" : "选择"}</span>
                  </label>
                  <Button type="button" size="sm" variant="outline" aria-label={`测试模型 ${label}`} onClick={() => void submit(row)}>
                    {pending === row.rowId ? "正在测试…" : "测试"}
                  </Button>
                  <Button type="button" size="icon" variant="ghost" aria-label={`移除模型 ${label}`} title="移除模型"
                    onClick={() => removeModel(index)}><Trash2 aria-hidden="true" /></Button>
                </div>
                {feedback(field)}{feedback(`test-${row.rowId}`)}
              </div>;
            })}
            {selectedRow && <p className="settings-help">{usesModelForTranslation
              ? "保存后，翻译和总结将共用所选模型。" : "保存后，邮件总结将使用所选模型。"}</p>}
            {!selectedRow && currentModel && <p className="settings-help" role="status">{savedHere
              ? (usesModelForTranslation ? "保存后将取消当前模型，并关闭邮件翻译和总结。" : "保存后将取消当前模型并关闭邮件总结。")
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
