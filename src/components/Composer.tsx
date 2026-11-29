import { lazy, Suspense, useEffect, useRef, useState } from "react";
import { FileText, ImagePlus, Paperclip, RefreshCw, Send, Trash2, X } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { command, native } from "../lib/ipc";
import type { Account, ComposeAsset, ComposeKind, Draft, MailAddress, Outgoing, ReadingMessage, Signature } from "../lib/types";
import { useWorkspace } from "../store";
import type { EditorHandle } from "./Editor";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";
import { Select } from "./ui/select";

export type ComposeRequest = { kind: ComposeKind; message?: ReadingMessage } | { draft: Draft };

const Editor = lazy(() => import("./Editor").then(({ Editor }) => ({ default: Editor })));

const inlineOrigin = /Win/.test(navigator.platform) ? "http://pipit-cid.localhost" : "pipit-cid://localhost";

function newId() {
  if (globalThis.crypto.randomUUID) return globalThis.crypto.randomUUID();
  const bytes = globalThis.crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6] & 15) | 64;
  bytes[8] = (bytes[8] & 63) | 128;
  const hex = Array.from(bytes, (value) => value.toString(16).padStart(2, "0")).join("");
  return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20)].join("-");
}

function escapeHtml(value: string) {
  return value.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;");
}

function defaultSignature(signatures: Signature[], account: string, kind: ComposeKind) {
  return signatures.find((signature) => signature.account_id === account &&
    (kind === "new" ? signature.is_default_new : signature.is_default_reply));
}

function dedupe(addresses: MailAddress[], seen: Set<string>) {
  return addresses.filter(({ address }) => {
    const key = address.toLowerCase();
    if (!key || seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

function initialize(request: ComposeRequest, accounts: Account[], signatures: Signature[]): Draft {
  if ("draft" in request) return request.draft;
  const header = request.message?.headers;
  const accountId = accounts.find((account) => account.id === header?.account_id)?.id ?? accounts.find((account) => account.enabled)?.id ?? accounts[0]?.id ?? "";
  const signature = defaultSignature(signatures, accountId, request.kind);
  const isReply = request.kind === "reply" || request.kind === "reply_all";
  const seen = new Set(accounts.map((account) => account.email.toLowerCase()));
  const recipients = header?.reply_to.length ? header.reply_to : header ? [{ name: header.sender_name, address: header.sender_address }] : [];
  const to = isReply ? dedupe(request.kind === "reply_all" ? [...recipients, ...header?.to ?? []] : recipients, seen) : [];
  const cc = request.kind === "reply_all" ? dedupe(header?.cc ?? [], seen) : [];
  const title = header?.subject ?? "";
  const prefix = request.kind === "forward" ? "Fwd: " : "Re: ";
  const subject = header && !(request.kind === "forward" ? /^(fwd?|转发):/i : /^(re|回复):/i).test(title) ? prefix + title : title;
  const original = header ? ["发件人 " + (header.sender_name || header.sender_address),
    "时间 " + new Date(header.date * 1000).toLocaleString(),
    "收件人 " + header.to.map(({ address }) => address).join(", "), "主题 " + title].map(escapeHtml).join("<br>") : "";
  const html = header ? "<p></p><blockquote><p>" + original + "</p><p>" + escapeHtml(request.message?.text ?? "").replace(/\r?\n/g, "<br>") + "</p></blockquote>" : "<p></p>";
  const inReplyTo = isReply ? header?.message_id_header ?? null : null;
  return { id: newId(), account_id: accountId, subject, to, cc, bcc: [], html, asset_ids: [],
    in_reply_to: inReplyTo, references: inReplyTo ? [...new Set([...(request.message?.references ?? []), inReplyTo])] : [], signature_id: signature?.id ?? null,
    signature_html: signature?.html ?? "", kind: request.kind, updated_at: 0 };
}

function Addresses({ label, values, change, register }: {
  label: string;
  values: MailAddress[];
  change: (values: MailAddress[]) => void;
  register: (value: string) => void;
}) {
  const [text, setText] = useState("");
  function add() {
    const raw = text.trim();
    if (!raw) return;
    const addresses = raw.split(/[;,，；]+/).map((value) => value.trim()).filter(Boolean);
    const parsed = addresses.map((value) => {
      const match = /^(.*?)\s*<([^<>]+)>$/.exec(value);
      return { name: match?.[1].trim() ?? "", address: match?.[2].trim() ?? value };
    });
    if (parsed.some(({ address }) => !/^[^@\s<>]+@[^@\s<>]+$/.test(address))) return;
    const seen = new Set(values.map(({ address }) => address.toLowerCase()));
    change([...values, ...dedupe(parsed, seen)]);
    setText("");
    register("");
  }
  return <div className="compose-address-row">
    <label className="compose-label" htmlFor={"compose-" + label}>{label}</label>
    <div className="compose-address-box">
      {values.map((entry, index) => <span className="address-chip" key={entry.address} title={entry.address}>{entry.name || entry.address}
        <button type="button" aria-label={"移除 " + entry.address} onClick={() => change(values.filter((_, at) => at !== index))}><X size={12} /></button>
      </span>)}
      <input id={"compose-" + label} className="compose-address-input" value={text}
        onChange={(event) => { setText(event.target.value); register(event.target.value); }}
        onBlur={add} onKeyDown={(event) => {
          if (event.nativeEvent.isComposing) return;
          if (event.key === "Enter" || event.key === "," || event.key === ";") { event.preventDefault(); add(); }
          if (event.key === "Backspace" && !text && values.length) change(values.slice(0, -1));
        }} autoComplete="off" spellCheck={false} />
    </div>
  </div>;
}

export function Composer({ request, onClose }: { request: ComposeRequest; onClose: () => void }) {
  const accounts = useAppStore((state) => state.accounts);
  const setError = useAppStore((state) => state.setError);
  const [signatures, setSignatures] = useState<Signature[] | null>(null);
  useEffect(() => {
    let live = true;
    void command("list_signatures", {}).then((values) => { if (live) setSignatures(values); })
      .catch((error: Error) => { if (live) { setError(error.message); setSignatures([]); } });
    return () => { live = false; };
  }, [setError]);
  if (!signatures) return <Dialog open onOpenChange={(open) => { if (!open) onClose(); }} title="写邮件" wide><p role="status" className="py-8 text-sm text-muted-foreground">正在载入撰写窗口…</p></Dialog>;
  return <ComposeForm request={request} accounts={accounts} signatures={signatures} onClose={onClose} />;
}

function ComposeForm({ request, accounts, signatures, onClose }: { request: ComposeRequest; accounts: Account[]; signatures: Signature[]; onClose: () => void }) {
  const [draft, setDraft] = useState(() => initialize(request, accounts, signatures));
  const [assets, setAssets] = useState<ComposeAsset[]>([]);
  const [error, setError] = useState("");
  const [status, setStatus] = useState("");
  const [busy, setBusy] = useState(false);
  const [showCc, setShowCc] = useState(draft.cc.length !== 0);
  const [showBcc, setShowBcc] = useState(draft.bcc.length !== 0);
  const editor = useRef<EditorHandle>(null);
  const input = useRef({ to: "", cc: "", bcc: "" });
  const current = useRef(draft);
  const saved = useRef(draft);
  const pending = useRef<Promise<void>>(Promise.resolve());
  const signatureEdited = useRef(draft.signature_id === null && !!draft.signature_html);
  useEffect(() => {
    let live = true;
    void command("list_compose_assets", { composeId: draft.id }).then((values) => { if (live) setAssets(values); })
      .catch((error: Error) => { if (live) setError(error.message); });
    return () => { live = false; };
  }, [draft.id]);

  const update = (patch: Partial<Draft>) => {
    current.current = { ...current.current, ...patch };
    setDraft(current.current);
    setStatus("");
  };

  const save = (immediate: boolean) => {
    const snapshot = current.current;
    if (!snapshot.account_id || (!immediate && saved.current === snapshot) ||
        (immediate && saved.current === snapshot && snapshot.updated_at === 0 && !snapshot.subject && !snapshot.to.length && !snapshot.asset_ids.length)) return pending.current;
    const work = pending.current.catch(() => {}).then(async () => {
      if (!immediate && saved.current === snapshot) return;
      await command("save_draft", { draft: snapshot, immediate });
      saved.current = snapshot;
      if (current.current === snapshot) setStatus("草稿已保存");
    });
    pending.current = work;
    return work;
  };
  const busyRef = useRef(busy);
  busyRef.current = busy;
  useEffect(() => {
    const interval = window.setInterval(() => {
      if (!busyRef.current && current.current !== saved.current) void save(false).catch((error: Error) => setError(error.message));
    }, 3000);
    return () => window.clearInterval(interval);
  }, []);

  const close = async () => {
    if (busy) return;
    if (Object.values(input.current).some((value) => value.trim())) {
      setError("请按回车确认收件人地址，再保存草稿。");
      return;
    }
    setBusy(true);
    try { await save(true); onClose(); }
    catch (error) { setError((error as Error).message); setBusy(false); }
  };
  const send = async () => {
    if (busy) return;
    if (!draft.to.length && !draft.cc.length && !draft.bcc.length || Object.values(input.current).some((value) => value.trim())) {
      setError("请添加收件人并按回车确认地址。");
      return;
    }
    setBusy(true);
    setError("");
    try {
      await pending.current.catch(() => {});
      await command("queue_send", { draft: current.current });
      onClose();
    } catch (error) {
      setError((error as Error).message);
      setBusy(false);
    }
  };
  const pick = async (inline: boolean) => {
    if (busy) return;
    setBusy(true);
    setError("");
    try {
      const imported = await command("select_compose_assets", { composeId: draft.id, accountId: draft.account_id, inline });
      if (!imported.length) return;
      setAssets((previous) => [...previous, ...imported]);
      update({ asset_ids: [...current.current.asset_ids, ...imported.map((entry) => entry.id)] });
      for (const file of imported.filter((entry) => entry.inline)) editor.current?.insertImage(inlineOrigin + "/compose/" + file.id, file.filename);
    } catch (error) {
      setError((error as Error).message);
    } finally { setBusy(false); }
  };
  const remove = async (asset: ComposeAsset) => {
    try {
      await command("remove_compose_asset", { composeId: draft.id, id: asset.id });
      const document = new DOMParser().parseFromString(current.current.html, "text/html");
      document.querySelectorAll("img").forEach((img) => {
        if (img.getAttribute("src")?.endsWith("/compose/" + asset.id)) img.remove();
      });
      update({ asset_ids: current.current.asset_ids.filter((id) => id !== asset.id), html: document.body.innerHTML });
      setAssets((previous) => previous.filter((entry) => entry.id !== asset.id));
    } catch (error) { setError((error as Error).message); }
  };
  const switchAccount = (accountId: string) => {
    const signature = defaultSignature(signatures, accountId, draft.kind);
    update({ account_id: accountId, signature_id: signatureEdited.current ? null : signature?.id ?? null,
      signature_html: signatureEdited.current ? draft.signature_html : signature?.html ?? "" });
  };
  const chooseSignature = (id: string) => {
    const signature = signatures.find((entry) => entry.id === id);
    signatureEdited.current = false;
    update({ signature_id: signature?.id ?? null, signature_html: signature?.html ?? "" });
  };
  return <Dialog open onOpenChange={(open) => { if (!open) void close(); }} title={draft.kind === "forward" ? "转发邮件" : draft.kind === "new" ? "写邮件" : "回复邮件"} wide>
    <div className="mt-4 space-y-3">
      <div className="compose-address-row"><label className="compose-label" htmlFor="compose-from">发件人</label>
        <Select id="compose-from" ariaLabel="发件人" value={draft.account_id} disabled={busy} onValueChange={switchAccount} options={accounts.map((account) => ({ value: account.id, label: `${account.display_name} · ${account.email}` }))} />
      </div>
      <Addresses label="收件人" values={draft.to} change={(to) => update({ to })} register={(value) => { input.current.to = value; }} />
      {showCc && <Addresses label="抄送" values={draft.cc} change={(cc) => update({ cc })} register={(value) => { input.current.cc = value; }} />}
      {showBcc && <Addresses label="密送" values={draft.bcc} change={(bcc) => update({ bcc })} register={(value) => { input.current.bcc = value; }} />}
      {(!showCc || !showBcc) && <div className="flex justify-end gap-1">{!showCc && <Button variant="ghost" size="sm" onClick={() => setShowCc(true)}>添加抄送</Button>}{!showBcc && <Button variant="ghost" size="sm" onClick={() => setShowBcc(true)}>添加密送</Button>}</div>}
      <label className="compose-address-row"><span className="compose-label">主题</span><input className="field-input" value={draft.subject} onChange={(event) => update({ subject: event.target.value })} /></label>
      <Suspense fallback={<p className="text-xs text-muted-foreground">正在载入编辑器…</p>}><Editor value={draft.html} onChange={(html) => update({ html })} handle={editor} /></Suspense>
      <div className="flex flex-wrap items-center gap-2">
        <Button variant="outline" size="sm" disabled={busy} onClick={() => void pick(false)}><Paperclip />添加附件</Button>
        <Button variant="outline" size="sm" disabled={busy} onClick={() => void pick(true)}><ImagePlus />插入图片</Button>
        <div className="ml-auto flex items-center gap-2 text-xs text-muted-foreground"><span className="shrink-0">签名</span>
          <Select className="w-44" ariaLabel="签名" align="end" value={draft.signature_id ?? (draft.signature_html ? "custom" : "")} onValueChange={chooseSignature} options={[
            { value: "", label: "无签名" },
            ...(draft.signature_html && !draft.signature_id ? [{ value: "custom", label: "已编辑的签名" }] : []),
            ...signatures.filter((value) => value.account_id === draft.account_id).map((value) => ({ value: value.id, label: value.name })),
          ]} />
        </div>
      </div>
      {draft.signature_html && <div className="compact-editor"><Suspense fallback={null}><Editor value={draft.signature_html} placeholder="当前签名" onChange={(signature_html) => { signatureEdited.current = true; update({ signature_html, signature_id: null }); }} /></Suspense></div>}
      {assets.length > 0 && <div className="flex flex-wrap gap-2">{assets.filter((asset) => draft.asset_ids.includes(asset.id)).map((asset) => <span className="address-chip" key={asset.id}><Paperclip size={13} />{asset.filename}<button aria-label={"移除 " + asset.filename} disabled={busy} onClick={() => void remove(asset)}><X size={13} /></button></span>)}</div>}
      {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
      <div className="flex items-center justify-end gap-2 border-t border-border pt-3">
        <span role="status" className="mr-auto text-xs text-muted-foreground">{status}</span>
        <Button variant="outline" size="sm" disabled={busy} onClick={() => void close()}>保存并关闭</Button>
        <Button size="sm" disabled={busy || !draft.account_id} onClick={() => void send()}><Send />发送</Button>
      </div>
    </div>
  </Dialog>;
}

export function DraftRows({ accountId, onEdit }: { accountId?: string; onEdit: (draft: Draft) => void }) {
  const revision = useWorkspace((state) => state.revision);
  const [drafts, setDrafts] = useState<Draft[]>([]);
  const [deleting, setDeleting] = useState<Draft | null>(null);
  const setError = useAppStore((state) => state.setError);
  useEffect(() => {
    if (!native) return;
    let live = true;
    void command("list_drafts", { accountId }).then((rows) => { if (live) setDrafts(rows); }).catch((error: Error) => { if (live) setError(error.message); });
    return () => { live = false; };
  }, [accountId, revision, setError]);
  if (!drafts.length) return null;
  return <div className="max-h-64 shrink-0 overflow-auto border-y border-border">
    {drafts.map((draft) => <div className="flex items-center gap-2 px-3 py-2 hover:bg-accent" key={draft.id}>
      <button className="flex min-w-0 flex-1 items-center gap-2 text-left text-sm" onClick={() => onEdit(draft)}><FileText size={16} className="shrink-0 text-primary" /><span className="truncate">{draft.subject || "无主题"}</span></button>
      <Button size="icon" variant="ghost" title="删除草稿" aria-label="删除草稿" onClick={() => setDeleting(draft)}><Trash2 /></Button>
    </div>)}
    <Dialog open={!!deleting} onOpenChange={(open) => { if (!open) setDeleting(null); }} title="删除草稿">
      <p className="py-4 text-sm">删除「{deleting?.subject || "无主题"}」及其草稿附件？</p>
      <div className="flex justify-end gap-2"><Button variant="outline" onClick={() => setDeleting(null)}>取消</Button><Button variant="destructive" onClick={() => {
        if (deleting) void command("delete_draft", { id: deleting.id }).then(() => setDeleting(null)).catch((error: Error) => setError(error.message));
      }}>删除</Button></div>
    </Dialog>
  </div>;
}

const mailStates: Record<string, string> = { queued: "等待发送", preparing: "连接服务器", sending: "正在发送", retry: "等待重试", failed: "发送失败", uncertain: "投递状态待确认" };

export function Outbox({ onEdit }: { onEdit: (draft: Draft) => void }) {
  const [items, setItems] = useState<Outgoing[]>([]);
  const revision = useWorkspace((state) => state.revision);
  const { accounts, setError } = useAppStore();
  useEffect(() => {
    if (!native) return;
    let live = true;
    void command("list_outbox").then((rows) => { if (live) setItems(rows); }).catch((error: Error) => { if (live) setError(error.message); });
    return () => { live = false; };
  }, [revision, setError]);
  return <main className="utility-pane">
    <header className="pane-header" data-tauri-drag-region><h1>发件箱</h1></header>
    {!items.length && <div className="empty-state"><Send size={26} /><p>暂无待发邮件</p></div>}
    <div className="utility-scroll space-y-2">
      {items.map((item) => {
        const active = item.state === "sending" || item.state === "preparing";
        const account = accounts.find((account) => account.id === item.account_id);
        return <article className="utility-card" key={item.id}>
          <div className="min-w-0 flex-1 space-y-1"><h2 className="truncate text-sm font-semibold">{item.draft.subject || "无主题"}</h2>
            <p className="text-xs text-muted-foreground">{account?.email} · {item.smtp_accepted ? "已投递，等待保存已发送副本" : mailStates[item.state] ?? item.state}</p>
            {item.last_error && <p className="text-xs text-destructive">{item.last_error}</p>}
          </div>
          {!active && <>
            <Button variant="outline" size="sm" onClick={() => void command("retry_outbox", { id: item.id }).catch((error: Error) => setError(error.message))}><RefreshCw />重试</Button>
            {!item.smtp_accepted && <Button variant="ghost" size="sm" onClick={() => void command("edit_outbox", { id: item.id }).then(onEdit).catch((error: Error) => setError(error.message))}>编辑</Button>}
          </>}
        </article>;
      })}
    </div>
  </main>;
}
