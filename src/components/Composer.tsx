import { lazy, Suspense, useEffect, useId, useRef, useState } from "react";
import { FileText, ImagePlus, Paperclip, RefreshCw, Send, Signature as SignatureIcon, Trash2, X } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { command, native } from "../lib/ipc";
import { automaticSignature, replyRecipients, replySender, restoreSignature, senderAvailable, senderIdentity, signatureOnAccountChange } from "../lib/compose-identity";
import { composeEditorHtml, hasSignatureContent, placeSignature, signatureAttribute, splitComposeHtml } from "../lib/compose-signature";
import type { Account, AccountAlias, AccountSignature, ComposeAsset, ComposeKind, Draft, MailAddress, Outgoing, ReadingMessage } from "../lib/types";
import { useWorkspace } from "../store";
import type { EditorHandle } from "./Editor";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";
import { Select } from "./ui/select";
import { RecipientAddresses as Addresses } from "./RecipientInput";

export type ComposeRequest =
  | { kind: "new"; recipient?: MailAddress }
  | { kind: Exclude<ComposeKind, "new">; message: ReadingMessage }
  | { draft: Draft };

const Editor = lazy(() => import("./Editor").then(({ Editor }) => ({ default: Editor })));

const inlineOrigin = /Win/.test(navigator.platform) ? "http://pipit-cid.localhost" : "pipit-cid://localhost";
const draftAutoSaveMs = 30_000;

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

function senderKey(accountId: string, aliasId?: string | null) {
  return aliasId ? accountId + "/" + aliasId : accountId;
}

function initialize(request: ComposeRequest, accounts: Account[], aliases: AccountAlias[], signatures: AccountSignature[], global: string): Draft {
  if ("draft" in request) {
    const account = accounts.find((item) => item.id === request.draft.account_id);
    return { ...request.draft, ...restoreSignature(request.draft, signatures),
      sender: request.draft.sender ?? (account ? senderIdentity(account) : null) };
  }
  const message = request.kind === "new" ? undefined : request.message;
  const header = message?.headers;
  const account = accounts.find((item) => item.id === header?.account_id) ?? accounts.find((item) => item.enabled) ?? accounts[0];
  const accountId = account?.id ?? "";
  const isReply = request.kind === "reply" || request.kind === "reply_all";
  const sender = account
    ? isReply && header ? replySender(account, header, aliases) : senderIdentity(account)
    : null;
  const { to, cc } = request.kind === "new"
    ? { to: request.recipient ? [request.recipient] : [], cc: [] }
    : replyRecipients(request.kind, header, accounts, aliases);
  const title = header?.subject ?? "";
  const prefix = request.kind === "forward" ? "Fwd: " : "Re: ";
  const subject = header && !(request.kind === "forward" ? /^(fwd?|转发):/i : /^(re|回复):/i).test(title) ? prefix + title : title;
  const original = header ? ["发件人 " + (header.sender_name || header.sender_address),
    "时间 " + new Date(header.date * 1000).toLocaleString(),
    "收件人 " + header.to.map(({ address }) => address).join(", "), "主题 " + title].map(escapeHtml).join("<br>") : "";
  const html = header ? "<p></p><blockquote><p>" + original + "</p><p>" + escapeHtml(message?.text ?? "").replace(/\r?\n/g, "<br>") + "</p></blockquote>" : "<p></p>";
  const inReplyTo = isReply ? header?.message_id_header ?? null : null;
  return { id: newId(), account_id: accountId, subject, to, cc, bcc: [], html, asset_ids: [],
    in_reply_to: inReplyTo, references: inReplyTo ? [...new Set([...(message?.references ?? []), inReplyTo])] : [],
    ...automaticSignature(signatures, global, accountId), sender, kind: request.kind, updated_at: 0, send_separately: false };
}

export function Composer({ request, onClose }: { request: ComposeRequest; onClose: () => void }) {
  const accounts = useAppStore((state) => state.accounts);
  const aliases = useAppStore((state) => state.aliases);
  const [settings, setSettings] = useState<{ signatures: AccountSignature[]; global: string } | null>(null);
  const [loadError, setLoadError] = useState("");
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let live = true;
    setLoadError("");
    void Promise.all([command("list_account_signatures"), command("get_global_signature")])
      .then(([signatures, global]) => { if (live) setSettings({ signatures, global }); })
      .catch((error: Error) => { if (live) setLoadError(error.message); });
    return () => { live = false; };
  }, [attempt]);
  if (!settings) return <Dialog open onOpenChange={(open) => { if (!open) onClose(); }} title="写邮件" variant="compose">
    {loadError ? <div className="mt-4 space-y-3">
      <p role="alert" className="text-sm text-destructive">{loadError}</p>
      <Button variant="outline" size="sm" onClick={() => setAttempt((value) => value + 1)}>重试</Button>
    </div> : <p role="status" className="py-8 text-sm text-muted-foreground">正在载入撰写窗口…</p>}
  </Dialog>;
  return <ComposeForm request={request} accounts={accounts} aliases={aliases} {...settings} onClose={onClose} />;
}

function ComposeForm({ request, accounts, aliases, signatures, global, onClose }: {
  request: ComposeRequest; accounts: Account[]; aliases: AccountAlias[]; signatures: AccountSignature[]; global: string; onClose: () => void;
}) {
  const [draft, setDraft] = useState(() => placeSignature(initialize(request, accounts, aliases, signatures, global)));
  const [assets, setAssets] = useState<ComposeAsset[]>([]);
  const [error, setError] = useState("");
  const [status, setStatus] = useState("");
  const [busy, setBusyState] = useState(false);
  const [confirmDiscard, setConfirmDiscard] = useState(false);
  const [discardError, setDiscardError] = useState("");
  const [showCc, setShowCc] = useState(draft.cc.length !== 0);
  const [showBcc, setShowBcc] = useState(draft.bcc.length !== 0);
  const editor = useRef<EditorHandle>(null);
  const input = useRef({ to: "", cc: "", bcc: "" });
  const current = useRef(draft);
  const saved = useRef(draft);
  const pending = useRef<Promise<void>>(Promise.resolve());
  const busyRef = useRef(false);
  const deliveryModeId = useId();
  const setBusy = (value: boolean) => {
    busyRef.current = value;
    setBusyState(value);
  };
  useEffect(() => {
    let live = true;
    void command("list_compose_assets", { composeId: draft.id }).then((values) => { if (live) setAssets(values); })
      .catch((error: Error) => { if (live) setError(error.message); });
    return () => { live = false; };
  }, [draft.id]);

  const update = (patch: Partial<Draft>) => {
    current.current = placeSignature({ ...current.current, ...patch });
    setDraft(current.current);
    setStatus("");
  };

  const updateBody = (html: string, signatureChanged: boolean, asset_ids = current.current.asset_ids) => {
    update({ asset_ids, ...splitComposeHtml(html), ...(signatureChanged ? { signature_id: null, signature_automatic: false } : {}) });
  };

  const save = (immediate: boolean) => {
    const snapshot = current.current;
    if (!snapshot.account_id || (!immediate && saved.current === snapshot) ||
        (immediate && saved.current === snapshot && snapshot.updated_at === 0 && !snapshot.subject && !snapshot.to.length && !snapshot.asset_ids.length)) return pending.current;
    const work = pending.current.catch(() => {}).then(async () => {
      if (!immediate && saved.current === snapshot) return;
      await command("save_draft", { draft: snapshot, immediate });
      saved.current = snapshot;
      if (current.current === snapshot) setStatus(immediate ? "草稿已保存" : "草稿已自动保存");
    });
    pending.current = work;
    return work;
  };
  useEffect(() => {
    const interval = window.setInterval(() => {
      if (!busyRef.current && current.current !== saved.current) void save(false).catch((error: Error) => setError(error.message));
    }, draftAutoSaveMs);
    return () => window.clearInterval(interval);
  }, []);

  const close = async () => {
    if (busyRef.current) return;
    if (Object.values(input.current).some((value) => value.trim())) {
      setError("请按回车确认收件人地址，再保存草稿。");
      return;
    }
    setBusy(true);
    try { await save(true); onClose(); }
    catch (error) { setError((error as Error).message); setBusy(false); }
  };
  const discard = async () => {
    if (busyRef.current) return;
    setBusy(true);
    setDiscardError("");
    try {
      await pending.current.catch(() => {});
      await command("delete_draft", { id: current.current.id });
      onClose();
    } catch (failure) {
      setDiscardError((failure as Error).message);
      setBusy(false);
    }
  };
  const send = async () => {
    if (busyRef.current) return;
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
    if (busyRef.current) return;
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
    if (busyRef.current) return;
    setBusy(true);
    try {
      await command("remove_compose_asset", { composeId: draft.id, id: asset.id });
      const assetIds = current.current.asset_ids.filter((id) => id !== asset.id);
      if (asset.inline) {
        const body = document.createElement("template");
        body.innerHTML = composeEditorHtml(current.current);
        const images = [...body.content.querySelectorAll("img")]
          .filter((img) => img.getAttribute("src")?.endsWith("/compose/" + asset.id));
        const signatureChanged = images.some((img) => img.closest(`[${signatureAttribute}]`));
        for (const img of images) img.remove();
        updateBody(body.innerHTML, signatureChanged, assetIds);
      } else {
        update({ asset_ids: assetIds });
      }
      setAssets((previous) => previous.filter((entry) => entry.id !== asset.id));
    } catch (error) { setError((error as Error).message); }
    finally { setBusy(false); }
  };
  const selectedAccount = accounts.find((account) => account.id === draft.account_id);
  const available = senderAvailable(selectedAccount, draft.sender, aliases);
  const choices = accounts.map((account) => ({
    label: account.display_name,
    senders: [senderIdentity(account), ...aliases.filter((alias) => alias.account_id === account.id && alias.send_enabled)
      .map((alias) => senderIdentity(account, alias))].map((sender) => ({
      value: senderKey(account.id, sender.alias_id), accountId: account.id, sender,
    })),
  }));
  const switchSender = (value: string) => {
    const entry = choices.flatMap((group) => group.senders).find((item) => item.value === value);
    if (!entry) return;
    const signature = entry.accountId === draft.account_id ? {} : signatureOnAccountChange(draft, entry.accountId, signatures, global);
    update({ account_id: entry.accountId, sender: entry.sender, ...signature });
    setError("");
  };
  const chooseSignature = (id: string) => {
    if (id === "automatic") {
      update(automaticSignature(signatures, global, draft.account_id));
    } else if (id === "") {
      update({ signature_id: null, signature_html: "", signature_automatic: false });
    }
  };
  const customSignature = !draft.signature_automatic && hasSignatureContent(draft.signature_html);
  const attachments = assets.filter((asset) => draft.asset_ids.includes(asset.id));
  const separate = Boolean(draft.send_separately);
  const hasCopies = draft.cc.length > 0 || draft.bcc.length > 0;
  const setDeliveryMode = (sendSeparately: boolean) => {
    if (sendSeparately) {
      if (current.current.cc.length || current.current.bcc.length || input.current.cc.trim() || input.current.bcc.trim()) {
        setError("清空抄送和密送后才能分别发送。");
        return;
      }
      setShowCc(false);
      setShowBcc(false);
    }
    update({ send_separately: sendSeparately });
    setError("");
  };
  return <Dialog open onOpenChange={(open) => { if (!open) void close(); }}
    title={draft.kind === "forward" ? "转发邮件" : draft.kind === "new" ? "写邮件" : "回复邮件"} variant="compose">
    <div className="compose-form">
      <div className="compose-envelope">
        <Addresses label="收件人" values={draft.to} disabled={busy} change={(to) => update({ to })} register={(value) => { input.current.to = value; }}
          actions={!separate && (!showCc || !showBcc) && <div className="compose-recipient-actions">
            {!showCc && <Button type="button" variant="ghost" size="sm" aria-label="添加抄送" disabled={busy} onClick={() => setShowCc(true)}>抄送</Button>}
            {!showBcc && <Button type="button" variant="ghost" size="sm" aria-label="添加密送" disabled={busy} onClick={() => setShowBcc(true)}>密送</Button>}
          </div>} />
        {showCc && <Addresses label="抄送" values={draft.cc} disabled={busy} autoFocus={!draft.cc.length}
          change={(cc) => update({ cc })} register={(value) => { input.current.cc = value; }} />}
        {showBcc && <Addresses label="密送" values={draft.bcc} disabled={busy} autoFocus={!draft.bcc.length}
          change={(bcc) => update({ bcc })} register={(value) => { input.current.bcc = value; }} />}
        {(draft.to.length > 1 || separate) && <div className="compose-delivery-mode" role="group" aria-label="发送方式">
          <span className="compose-label" aria-hidden="true">发送方式</span>
          <label>
            <input name={deliveryModeId} type="radio" checked={!separate} disabled={busy} onChange={() => setDeliveryMode(false)} />
            一起发送
          </label>
          <label>
            <input name={deliveryModeId} type="radio" checked={separate} disabled={busy || hasCopies}
              aria-describedby={hasCopies ? deliveryModeId + "-hint" : undefined} onChange={() => setDeliveryMode(true)} />
            分别发送
          </label>
          {hasCopies && <span id={deliveryModeId + "-hint"} className="compose-delivery-hint">清空抄送和密送后可分别发送</span>}
        </div>}
        <label className="compose-address-row compose-subject">
          <span className="compose-label">主题</span>
          <input className="field-input" autoFocus={"kind" in request && request.kind === "new" && Boolean(request.recipient)}
            value={draft.subject} onChange={(event) => update({ subject: event.target.value })} />
        </label>
      </div>
      <Suspense fallback={<p role="status" className="compose-editor-loading">正在载入编辑器…</p>}>
        <Editor compose value={composeEditorHtml(draft)} onChange={updateBody} handle={editor} toolbarActions={<>
          <span className="compose-toolbar-divider" aria-hidden="true" />
          <Button type="button" variant="ghost" size="icon" disabled={busy} title="添加附件" aria-label="添加附件" onClick={() => void pick(false)}><Paperclip /></Button>
          <Button type="button" variant="ghost" size="icon" disabled={busy} title="插入图片" aria-label="插入图片" onClick={() => void pick(true)}><ImagePlus /></Button>
          <Select className="compose-signature-select" ariaLabel="签名" align="end" disabled={busy}
            icon={<SignatureIcon size={15} className="shrink-0" aria-hidden="true" />}
            value={draft.signature_automatic ? "automatic" : customSignature ? "custom" : ""} onValueChange={chooseSignature}
            options={[
              { value: "automatic", label: "使用默认签名" },
              { value: "", label: "无签名" },
              ...(customSignature ? [{ value: "custom", label: "当前签名", disabled: true }] : []),
            ]} />
        </>} />
      </Suspense>
      {attachments.length > 0 && <div className="compose-attachments">
        {attachments.map((asset) => <span className="address-chip" key={asset.id} title={asset.filename}>
          <Paperclip size={13} className="shrink-0" />
          <span className="min-w-0 truncate">{asset.filename}</span>
          <button type="button" aria-label={"移除 " + asset.filename} disabled={busy} onClick={() => void remove(asset)}><X size={13} /></button>
        </span>)}
      </div>}
      <footer className="compose-footer">
        <div className="compose-footer-start">
          <Button type="button" variant="ghost" size="sm" disabled={busy}
            onClick={() => { setDiscardError(""); setConfirmDiscard(true); }}>取消</Button>
          {error || !available
            ? <span role="alert" className="text-xs text-destructive">{error || "发件地址不可用，请重新选择。"}</span>
            : <span role="status" className="text-xs text-muted-foreground">{status}</span>}
        </div>
        <div className="compose-footer-actions">
          <div className="compose-from">
            <label className="compose-label" htmlFor="compose-from">发件人</label>
            <Select id="compose-from" ariaLabel="发件人" value={available ? senderKey(draft.account_id, draft.sender?.alias_id) : "unavailable"}
              disabled={busy} onValueChange={switchSender}
              options={!available ? [{ value: "unavailable", label: draft.sender ? draft.sender.email + "（不可用）" : "请选择发件地址", disabled: true }] : []}
              groups={choices.map((group) => ({ label: group.label, options: group.senders.map(({ value, sender }) => ({
                value, label: sender.email,
              })) }))} />
          </div>
          <Button type="button" variant="ghost" size="sm" disabled={busy} onClick={() => void close()}>保存并关闭</Button>
          <Button type="button" size="sm" disabled={busy || !available} onClick={() => void send()}><Send />
            {separate && draft.to.length > 1 ? `发送 ${draft.to.length} 封` : "发送"}
          </Button>
        </div>
      </footer>
    </div>
    <Dialog open={confirmDiscard} onOpenChange={(open) => { if (!busyRef.current) setConfirmDiscard(open); }}
      title="放弃这封邮件？" description="确认后将删除当前草稿和已添加的附件。">
      {discardError && <p role="alert" className="mb-3 text-sm text-destructive">{discardError}</p>}
      <div className="flex justify-end gap-2">
        <Button type="button" variant="outline" size="sm" disabled={busy} onClick={() => setConfirmDiscard(false)}>继续编辑</Button>
        <Button type="button" variant="destructive" size="sm" disabled={busy} onClick={() => void discard()}>删除草稿</Button>
      </div>
    </Dialog>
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
        const recipients = [...item.draft.to, ...item.draft.cc, ...item.draft.bcc];
        const firstRecipient = recipients[0]?.address;
        return <article className="utility-card" key={item.id}>
          <div className="min-w-0 flex-1 space-y-1"><h2 className="truncate text-sm font-semibold">{item.draft.subject || "无主题"}</h2>
            {firstRecipient && <p className="break-all text-xs">收件人 {firstRecipient}{recipients.length > 1 && ` 等 ${recipients.length} 人`}</p>}
            <p className="break-all text-xs text-muted-foreground">{item.draft.sender?.email ?? account?.email} · {item.smtp_accepted ? "已投递，等待保存已发送副本" : mailStates[item.state] ?? item.state}</p>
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
