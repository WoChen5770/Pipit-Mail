import { lazy, Suspense, useEffect, useState } from "react";
import { ChevronDown } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { command, native } from "../lib/ipc";
import { crossfadeSurface } from "../lib/surface-motion";
import type { Account, AccountSignature } from "../lib/types";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";

const Editor = lazy(() => import("./Editor").then(({ Editor }) => ({ default: Editor })));

function signaturePreview(html: string) {
  const preview = document.createElement("template");
  preview.innerHTML = html.replace(/<br\s*\/?>|<\/(?:p|div|li)>/gi, "\n");
  return preview.content.textContent?.trim() || "图片或分隔线";
}

function SignatureBody({ html, onChange, label }: { html: string; onChange: (html: string) => void; label: string }) {
  return <div className="compact-editor">
    <Suspense fallback={<p role="status" className="settings-help">正在加载签名编辑器…</p>}>
      <Editor value={html} onChange={onChange} placeholder={label} />
    </Suspense>
  </div>;
}

function EditorActions({ busy, onCancel }: { busy: boolean; onCancel: () => void }) {
  return <div className="flex justify-end gap-2">
    <Button type="button" variant="outline" size="sm" disabled={busy} onClick={onCancel}>取消</Button>
    <Button type="submit" size="sm" disabled={busy}>{busy ? "正在保存…" : "保存"}</Button>
  </div>;
}

export function Signatures() {
  const accounts = useAppStore((state) => state.accounts);
  const [global, setGlobal] = useState("");
  const [dedicated, setDedicated] = useState<AccountSignature[] | null>(null);
  const [activeAccount, setActiveAccount] = useState<string | null>(null);
  const [globalDraft, setGlobalDraft] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => {
    if (!native) return;
    let live = true;
    void Promise.all([command("get_global_signature"), command("list_account_signatures")]).then(([html, items]) => {
      if (live) { setGlobal(html); setDedicated(items); }
    }).catch((failure: Error) => { if (live) setError(failure.message); });
    return () => { live = false; };
  }, []);

  async function saveGlobal() {
    if (globalDraft === null || busy) return;
    setBusy(true);
    setError("");
    try {
      setGlobal(await command("save_global_signature", { html: globalDraft }));
      setGlobalDraft(null);
    } catch (failure) {
      setError((failure as Error).message);
    } finally {
      setBusy(false);
    }
  }

  return <section className="settings-section">
    <div className="settings-section-heading"><h2>邮件签名</h2></div>
    <section className="settings-card settings-card-padded">
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0">
          <h3 className="text-sm font-semibold">全局签名</h3>
          <p className="settings-help mt-1">未设置专用签名的账户会使用此签名。</p>
        </div>
        <Button type="button" variant="outline" size="sm" disabled={!dedicated || globalDraft !== null}
          onClick={() => setGlobalDraft(global)}>{global ? "编辑" : "设置签名"}</Button>
      </div>
      {error && <p role="alert" className="text-xs text-destructive">{error}</p>}
      {globalDraft === null ? <p className="line-clamp-2 whitespace-pre-line break-words text-xs text-muted-foreground">
        {global ? signaturePreview(global) : "未设置"}
      </p> : <form className="space-y-3" aria-label="编辑全局签名" onSubmit={(event) => { event.preventDefault(); void saveGlobal(); }}>
        <SignatureBody html={globalDraft} onChange={setGlobalDraft} label="全局签名正文" />
        <div className="flex flex-wrap items-center justify-between gap-2">
          <Button type="button" variant="ghost" size="sm" disabled={busy || !globalDraft} onClick={() => setGlobalDraft("")}>清空正文</Button>
          <EditorActions busy={busy} onCancel={() => setGlobalDraft(null)} />
        </div>
      </form>}
    </section>
    <section className="space-y-2.5">
      <h3 className="text-sm font-semibold">账户签名</h3>
      {accounts.length === 0 && <p className="settings-help">添加邮箱账户后，可为其设置专用签名。</p>}
      {dedicated && accounts.map((account) => <AccountSignatureRow key={account.id} account={account}
        signature={dedicated.find((item) => item.account_id === account.id)} expanded={activeAccount === account.id}
        onToggle={() => setActiveAccount(activeAccount === account.id ? null : account.id)}
        onSave={(signature) => {
          setDedicated((current) => [...(current ?? []).filter((item) => item.account_id !== account.id), ...(signature ? [signature] : [])]);
          setActiveAccount((current) => current === account.id ? null : current);
        }} />)}
    </section>
  </section>;
}

function AccountSignatureRow({ account, signature, expanded, onToggle, onSave }: {
  account: Account; signature?: AccountSignature; expanded: boolean;
  onToggle: () => void; onSave: (signature: AccountSignature | null) => void;
}) {
  const toggle = () => crossfadeSurface("settings", onToggle);
  return <div className="settings-card">
    <button type="button" className="signature-account-row" aria-expanded={expanded} onClick={toggle}>
      <span className="account-settings-dot" style={{ background: account.color }} aria-hidden="true" />
      <span className="min-w-0 flex-1">
        <span className="block truncate text-sm font-medium">{account.display_name}</span>
        <span className="block truncate text-xs text-muted-foreground">{account.email}</span>
      </span>
      <span className="shrink-0 text-xs text-muted-foreground">{signature ? "专用签名" : "跟随全局"}</span>
      <ChevronDown className="signature-account-chevron size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
    </button>
    {expanded && <AccountSignatureEditor accountId={account.id} signature={signature} onCancel={toggle} onSave={onSave} />}
  </div>;
}

function AccountSignatureEditor({ accountId, signature, onCancel, onSave }: {
  accountId: string; signature?: AccountSignature; onCancel: () => void; onSave: (signature: AccountSignature | null) => void;
}) {
  const [html, setHtml] = useState(signature?.html ?? "");
  const [confirmRemove, setConfirmRemove] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  async function save(content: string) {
    if (busy) return;
    setBusy(true);
    setError("");
    try {
      onSave(await command("save_account_signature", { accountId, html: content }));
    } catch (failure) {
      setError((failure as Error).message);
    } finally {
      setBusy(false);
    }
  }

  return <form aria-label="编辑专用签名" className="space-y-3 border-t border-border px-3.5 py-3"
    onSubmit={(event) => {
      event.preventDefault();
      if (signature && !html.trim()) setConfirmRemove(true);
      else void save(html);
    }}>
    <SignatureBody html={html} onChange={setHtml} label="专用签名正文" />
    {error && <p role="alert" className="text-xs text-destructive">{error}</p>}
    <div className="flex flex-wrap items-center justify-end gap-2">
      {signature && <Button type="button" variant="ghost" size="sm" className="mr-auto" disabled={busy}
        onClick={() => setConfirmRemove(true)}>跟随全局</Button>}
      <EditorActions busy={busy} onCancel={onCancel} />
    </div>
    {confirmRemove && <Dialog open title="移除专用签名" description="此账户将改用全局签名。"
      onOpenChange={(open) => { if (!open) setConfirmRemove(false); }}>
      <div className="flex justify-end gap-2">
        <Button type="button" variant="outline" onClick={() => setConfirmRemove(false)}>取消</Button>
        <Button type="button" variant="destructive" onClick={() => { setConfirmRemove(false); void save(""); }}>确认移除</Button>
      </div>
    </Dialog>}
  </form>;
}
