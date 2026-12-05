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
  const [initial] = useState(provider);
  const [endpoint, setEndpoint] = useState(initial.endpoint);
  const [region, setRegion] = useState(initial.region);
  const [key, setKey] = useState("");
  const [remove, setRemove] = useState(false);
  const [pending, setPending] = useState<"test" | "save" | null>(null);
  const [notice, setNotice] = useState<{ text: string; error?: boolean } | null>(null);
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
        setNotice({ text: "连接成功，" + result.endpoint_host + " 已返回测试译文。" });
      } else {
        onSaved(await command("save_email_translation_provider", { draft }));
      }
    } catch (error) {
      setNotice({ text: (error as Error).message, error: true });
    } finally {
      running.current = false;
      setPending(null);
    }
  };

  return <Dialog open title={"配置 " + initial.name} onOpenChange={(open) => { if (!open && !running.current) onClose(); }}>
    <div className="email-ai-editor">
      <form noValidate onSubmit={(event) => { event.preventDefault(); void submit("save"); }}>
        <fieldset className="email-ai-editor-fields" disabled={pending !== null}>
          {service === "azure" && <>
            <div className="email-ai-field-group">
              <label className="field-label">Azure 终结点
                <input className="field-input" type="url" value={endpoint} autoComplete="off"
                  autoCapitalize="none" spellCheck={false} maxLength={2048}
                  onChange={(event) => { setEndpoint(event.target.value); setKey(""); setNotice(null); }} />
              </label>
              <p className="settings-help">填写 Azure 资源提供的终结点。留空使用全球终结点，更改地址后请重新输入 Key。</p>
            </div>
            <label className="field-label">Azure 资源区域
              <input className="field-input" value={region} autoComplete="off" maxLength={64}
                autoCapitalize="none" spellCheck={false} placeholder="例如 eastasia，可留空"
                onChange={(event) => { setRegion(event.target.value); setNotice(null); }} />
            </label>
          </>}
          <div className="email-ai-field-group">
            <label className="field-label">API Key
              <input className="field-input" type="password" maxLength={1024} autoComplete="new-password"
                autoCapitalize="none" spellCheck={false} value={key} disabled={remove}
                placeholder={initial.has_api_key ? "留空保留已保存的 Key" : "输入你的 API Key"}
                onChange={(event) => { setKey(event.target.value); setNotice(null); }} />
            </label>
            <p className="settings-help">{service === "deepl" ? "根据 Key 自动选择 DeepL API Free 或 Pro。密钥保存在系统凭据库。" : "密钥保存在系统凭据库。"}</p>
          </div>
          {initial.has_api_key && <label className="email-ai-model-choice">
            <input type="checkbox" checked={remove}
              onChange={(event) => { setRemove(event.target.checked); setKey(""); setNotice(null); }} />
            <span>保存时移除已保存的 Key</span>
          </label>}
          <p className="settings-help">连接测试只发送固定样例。</p>
        </fieldset>
        {notice && <p className="email-ai-notice" role={notice.error ? "alert" : "status"}>{notice.text}</p>}
        <div className="email-ai-actions email-ai-editor-footer">
          <Button type="button" size="sm" variant="outline" disabled={pending !== null} onClick={onClose}>取消</Button>
          <Button type="button" size="sm" variant="outline" disabled={pending !== null || !hasKey || remove}
            onClick={() => void submit("test")}>{pending === "test" ? "正在测试…" : "测试连接"}</Button>
          <Button type="submit" size="sm" disabled={pending !== null || !hasKey}>
            {pending === "save" ? "正在保存…" : "保存"}
          </Button>
        </div>
      </form>
    </div>
  </Dialog>;
}
