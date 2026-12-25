import { getI18n, useI18n } from "../lib/i18n";
import type { MessageKey } from "../lib/i18n/types";
import { lazy, Suspense, useEffect, useId, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState, type Ref } from "react";
import { useShallow } from "zustand/react/shallow";
import { flushSync } from "react-dom";
import { ImagePlus, Paperclip, RefreshCw, Send, Signature as SignatureIcon, Undo2, X } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { checkPreSend, type PreSendIssue } from "../lib/compose-guard";
import { registerComposeQuitPreparation } from "../lib/compose-quit";
import { draftAutosaveDelay, sameDraftContent } from "../lib/compose-policy";
import { command, native } from "../lib/ipc";
import { automaticSignature, replyRecipients, replySender, restoreSignature, senderAvailable, senderIdentity, signatureOnAccountChange } from "../lib/compose-identity";
import { composeEditorHtml, hasSignatureContent, placeSignature, signatureAttribute, splitComposeHtml } from "../lib/compose-signature";
import type { Account, AccountAlias, AccountSignature, ComposeAsset, ComposeKind, Draft, DraftEditSession, DraftEditor, MailAddress, Outgoing, QueuedSend, ReadingMessage } from "../lib/types";
import { useWorkspace } from "../store";
import type { EditorHandle } from "./Editor";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";
import { Select } from "./ui/select";
import { RecipientAddresses as Addresses } from "./RecipientInput";

export type ComposeRequest =
  | { kind: "new"; recipient?: MailAddress }
  | { kind: Exclude<ComposeKind, "new">; message: ReadingMessage }
  | { draft: Draft; session?: DraftEditSession };

const Editor = lazy(() => import("./Editor").then(({ Editor }) => ({ default: Editor })));

const inlineOrigin = /Win/.test(navigator.platform) ? "http://pipit-cid.localhost" : "pipit-cid://localhost";
const attachmentLimit = 25 * 1024 * 1024;
const emptyRecipientInput = { to: "", cc: "", bcc: "" };

interface ComposeSession {
  id: string;
  detached: boolean;
  pending: Promise<void>;
  finished?: Promise<void>;
  ready?: Promise<DraftEditSession>;
  backend?: DraftEditSession;
  quit?: AbortSignal;
  beginQuitOperation?: () => Promise<void>;
}

interface ComposeFormHandle {
  requestClose: (allowPrompt?: boolean) => Promise<boolean>;
  prepareQuit: (signal: AbortSignal, beginOperation: () => Promise<void>, allowPrompt?: boolean) => Promise<boolean>;
}

function enqueue(session: ComposeSession, run: () => Promise<void>) {
  const work = session.pending.then(run);
  session.pending = work.catch(() => {});
  return work;
}

function finishEditing(session: ComposeSession) {
  session.finished ??= (async () => {
    const backend = await session.ready;
    if (native && backend) await command("finish_draft_edit", { id: session.id, sessionId: backend.session_id });
  })().catch((error) => { session.finished = undefined; throw error; });
  return session.finished;
}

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

function initialize(id: string, request: ComposeRequest, accounts: Account[], aliases: AccountAlias[], signatures: AccountSignature[], global: string): Draft {
  if ("draft" in request) {
    const account = accounts.find((item) => item.id === request.draft.account_id);
    return { ...request.draft, ...restoreSignature(request.draft, signatures),
      recipient_input: request.draft.recipient_input ?? emptyRecipientInput,
      send_separately: Boolean(request.draft.send_separately),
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
  const { t, formatDateTime } = getI18n();
  const original = header ? [
    t("compose.quoteFrom", { name: header.sender_name || header.sender_address }),
    t("compose.quoteDate", { date: formatDateTime(header.date * 1000) }),
    t("compose.quoteTo", { recipients: header.to.map(({ address }) => address).join(", ") }),
    t("compose.quoteSubject", { subject: title }),
  ].map(escapeHtml).join("<br>") : "";
  const html = header ? "<p></p><blockquote><p>" + original + "</p><p>" + escapeHtml(message?.text ?? "").replace(/\r?\n/g, "<br>") + "</p></blockquote>" : "<p></p>";
  const inReplyTo = isReply ? header?.message_id_header ?? null : null;
  return { id, account_id: accountId, subject, to, cc, bcc: [], html, asset_ids: [], recipient_input: emptyRecipientInput,
    in_reply_to: inReplyTo, references: inReplyTo ? [...new Set([...(message?.references ?? []), inReplyTo])] : [],
    ...automaticSignature(signatures, global, accountId), sender, kind: request.kind, updated_at: 0, send_separately: false };
}

interface ComposerProps { request: ComposeRequest; onClose: () => void; onQueued?: (queued: QueuedSend) => void }

export function Composer(props: ComposerProps) {
  const { request } = props;
  const key = "draft" in request ? request.draft.id
    : request.kind === "new" ? "new/" + (request.recipient?.address ?? "")
    : request.kind + "/" + request.message.headers.id;
  return <ComposeWindow key={key} {...props} />;
}

function ComposeWindow({ request, onClose, onQueued }: ComposerProps) {
  const { t } = useI18n();
  const accounts = useAppStore((state) => state.accounts);
  const aliases = useAppStore((state) => state.aliases);
  const [settings, setSettings] = useState<{ signatures: AccountSignature[]; global: string; initialDraft: Draft } | null>(null);
  const [loadError, setLoadError] = useState("");
  const [attempt, setAttempt] = useState(0);
  const [session] = useState<ComposeSession>(() => ({
    id: "draft" in request ? request.draft.id : newId(),
    pending: Promise.resolve(),
    detached: false,
    ...("draft" in request && request.session ? { backend: request.session, ready: Promise.resolve(request.session) } : {}),
  }));
  const generation = useRef(0);
  const form = useRef<ComposeFormHandle>(null);
  useLayoutEffect(() => {
    const mounted = ++generation.current;
    session.detached = false;
    const unregister = registerComposeQuitPreparation(async (signal, beginOperation, allowPrompt = true) => {
      if (session.detached || session.finished) { await session.pending; return true; }
      session.quit = signal;
      session.beginQuitOperation = beginOperation;
      signal.addEventListener("abort", () => {
        session.quit = undefined;
        session.beginQuitOperation = undefined;
      }, { once: true });
      if (form.current) return form.current.prepareQuit(signal, beginOperation, allowPrompt);
      await beginOperation();
      await enqueue(session, () => finishEditing(session));
      onClose();
      return true;
    });
    return () => {
      session.detached = true;
      // The development StrictMode replay remounts effects before this microtask.
      queueMicrotask(() => {
        if (generation.current !== mounted) { unregister(); return; }
        void enqueue(session, () => finishEditing(session)).catch((error: Error) => useAppStore.getState().setError(error.message)).finally(unregister);
      });
    };
  }, [session]);
  useEffect(() => {
    let live = true;
    setLoadError("");
    void Promise.all([command("list_account_signatures"), command("get_global_signature")])
      .then(async ([signatures, global]) => {
        if (!live) return;
        const initialDraft = placeSignature(initialize(session.id, request, accounts, aliases, signatures, global));
        session.ready ??= command("begin_draft_edit", { draft: initialDraft });
        try { session.backend = await session.ready; }
        catch (error) { session.ready = undefined; throw error; }
        if (live) setSettings({ signatures, global, initialDraft });
      }).catch((error: Error) => { if (live) setLoadError(error.message); });
    return () => { live = false; };
  }, [attempt]);
  const kind = "draft" in request ? request.draft.kind : request.kind;
  return <Dialog open onOpenChange={(open) => {
    if (open) return;
    if (form.current) void form.current.requestClose().catch(() => {});
    else onClose();
  }}
    onEscapeKeyDown={(event) => {
      if (event.target instanceof Element && event.target.closest(".compose-address-control")?.querySelector(".recipient-suggestions")) {
        event.preventDefault();
      }
    }}
    title={kind === "forward" ? t("compose.forwardTitle") : kind === "new" ? t("compose.title") : t("compose.replyTitle")} variant="compose">
    {settings ? <ComposeForm request={request} accounts={accounts} aliases={aliases} {...settings}
      session={session} handle={form} onClose={onClose} onQueued={onQueued} />
      : loadError ? <div className="mt-4 space-y-3">
        <p role="alert" className="text-sm text-destructive">{loadError}</p>
        <Button variant="outline" size="sm" onClick={() => setAttempt((value) => value + 1)}>{t("common.retry")}</Button>
      </div> : <p role="status" className="py-8 text-sm text-muted-foreground">{t("compose.loadingWindow")}</p>}
  </Dialog>;
}

function ComposeForm({ request, accounts, aliases, signatures, global, initialDraft, session, handle, onClose, onQueued }: {
  request: ComposeRequest; accounts: Account[]; aliases: AccountAlias[]; signatures: AccountSignature[]; global: string; onClose: () => void;
  onQueued?: (queued: QueuedSend) => void; initialDraft: Draft; session: ComposeSession; handle: Ref<ComposeFormHandle>;
}) {
  const { t, formatNumber } = useI18n();
  const [draft, setDraft] = useState(initialDraft);
  const [assets, setAssets] = useState<ComposeAsset[] | null>(() => draft.asset_ids.length ? null : []);
  const [assetError, setAssetError] = useState("");
  const [assetAttempt, setAssetAttempt] = useState(0);
  const [error, setError] = useState("");
  const [status, setStatus] = useState<"compose.saved" | "compose.autosaved" | null>(null);
  const [actionBusy, setActionBusy] = useState(false);
  const [confirmClose, setConfirmClose] = useState(false);
  const [closeError, setCloseError] = useState("");
  const [attachmentToRemove, setAttachmentToRemove] = useState<{ id: string; filename: string } | null>(null);
  const [preSendIssues, setPreSendIssues] = useState<PreSendIssue[] | null>(null);
  const preferences = useAppStore(useShallow((state) => ({
    draft_autosave_enabled: state.preferences.draft_autosave_enabled,
    draft_autosave_interval_seconds: state.preferences.draft_autosave_interval_seconds,
    pre_send_checks_enabled: state.preferences.pre_send_checks_enabled,
  })));
  const autosaveDelay = draftAutosaveDelay(preferences);
  const input = draft.recipient_input ?? emptyRecipientInput;
  const [showCc, setShowCc] = useState(() => Boolean(draft.cc.length || input.cc));
  const [showBcc, setShowBcc] = useState(() => Boolean(draft.bcc.length || input.bcc));
  const [includeMailContacts, setIncludeMailContacts] = useState(false);
  const form = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const fields = form.current;
    const dialog = fields?.closest('[role="dialog"]');
    const focused = document.activeElement;
    if (fields && dialog && !fields.contains(focused) && (focused === document.body || dialog.contains(focused))) {
      fields.querySelector<HTMLInputElement>("input:not(:disabled)")?.focus({ preventScroll: true });
    }
  }, []);
  const editor = useRef<EditorHandle>(null);
  const composing = useRef<HTMLElement | null>(null);
  const current = useRef(draft);
  const saved = useRef<Draft | null>(session.backend?.original ?? null);
  const userEditedContent = useRef(false);
  const confirming = useRef(false);
  const closing = useRef<{ work: Promise<boolean>; resolve: (closed: boolean) => void; reject: (error: unknown) => void } | null>(null);
  const action = useRef<{ terminal: boolean; work: Promise<void> } | null>(null);
  const autosaving = useRef(false);
  const deliveryModeId = useId();
  const busy = actionBusy;
  const actionBlocked = () => session.detached || Boolean(action.current || session.finished);
  const token = () => {
    if (!session.backend) throw new Error(t("compose.draftSessionUnavailable"));
    return session.backend.session_id;
  };
  useEffect(() => {
    if (assets !== null) return;
    let live = true;
    setAssetError("");
    void command("list_compose_assets", { composeId: session.id }).then((values) => { if (live) setAssets(values); })
      .catch((error: Error) => { if (live) setAssetError(error.message); });
    return () => { live = false; };
  }, [session.id, assetAttempt, assets]);
  useEffect(() => {
    const preserveEscape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || !(event.target instanceof HTMLElement) || !form.current?.contains(event.target)) return;
      // Radix handles Escape in the document capture phase, before either input does.
      if (event.isComposing || event.keyCode === 229 || composing.current) event.stopPropagation();
      else if (event.target.matches('input[role="combobox"][aria-expanded="true"]')) event.preventDefault();
    };
    window.addEventListener("keydown", preserveEscape, true);
    return () => window.removeEventListener("keydown", preserveEscape, true);
  }, []);

  const update = (patch: Partial<Draft>) => {
    current.current = placeSignature({ ...current.current, ...patch });
    setDraft(current.current);
    setStatus(null);
  };

  const updateBody = (html: string, signatureChanged: boolean, userEdit: boolean, asset_ids = current.current.asset_ids) => {
    if (userEdit) userEditedContent.current = true;
    update({ asset_ids, ...splitComposeHtml(html), ...(signatureChanged ? { signature_id: null, signature_automatic: false } : {}) });
  };

  const updateRecipientInput = (field: keyof typeof emptyRecipientInput, value: string) => {
    const previous = current.current.recipient_input ?? emptyRecipientInput;
    if (previous[field] !== value) {
      userEditedContent.current = true;
      update({ recipient_input: { ...previous, [field]: value } });
    }
  };
  const changeSubject = ({ currentTarget }: { currentTarget: HTMLInputElement }) => {
    if (!busy && currentTarget.value !== current.current.subject) {
      userEditedContent.current = true;
      update({ subject: currentTarget.value });
    }
  };

  const persist = async (snapshot: Draft, immediate: boolean) => {
    if (saved.current && sameDraftContent(saved.current, snapshot)) return;
    await command("save_draft", { draft: snapshot, immediate, sessionId: token() });
    saved.current = snapshot;
    if (!session.detached && current.current === snapshot) {
      setError("");
      setStatus(immediate ? "compose.saved" : "compose.autosaved");
    }
  };

  useEffect(() => {
    if (autosaveDelay === null || confirmClose) return;
    const interval = window.setInterval(() => {
      if (!userEditedContent.current || confirming.current || actionBlocked() || autosaving.current || composing.current || editor.current?.flush() === false) return;
      const snapshot = current.current;
      if (saved.current && sameDraftContent(saved.current, snapshot)) return;
      autosaving.current = true;
      const work = enqueue(session, () => persist(snapshot, false));
      void work.catch((error: Error) => { if (!session.detached) setError(error.message); })
        .finally(() => { autosaving.current = false; });
    }, autosaveDelay);
    return () => window.clearInterval(interval);
  }, [autosaveDelay, confirmClose]);

  const settleEdits = async () => {
    if (composing.current) {
      composing.current.blur();
      await new Promise<void>((resolve) => window.setTimeout(resolve, 0));
    }
    if (composing.current || editor.current?.flush() === false) throw new Error(t("compose.finishInput"));
  };

  const runAction = (terminal: boolean, perform: () => Promise<void>, reportError = setError) => {
    if (actionBlocked()) return action.current?.work ?? Promise.resolve();
    reportError("");
    const work = Promise.resolve().then(async () => {
      await settleEdits();
      if (session.detached) return;
      flushSync(() => setActionBusy(true));
      if (terminal) await session.beginQuitOperation?.();
      await enqueue(session, async () => {
        if (session.detached) return;
        await perform();
        if (terminal) {
          session.finished = Promise.resolve();
          closing.current?.resolve(true);
          closing.current = null;
          useWorkspace.getState().invalidate();
          if (!session.detached) onClose();
        }
      });
    });
    action.current = { terminal, work };
    const end = () => {
      action.current = null;
      if (!session.detached && !session.finished) setActionBusy(false);
    };
    void work.then(end, (error: Error) => {
      if (!session.detached) reportError(error.message);
      if (terminal && session.quit && !session.quit.aborted) {
        closing.current?.reject(error);
        closing.current = null;
      }
      end();
    });
    return work;
  };
  const saveAndClose = () => runAction(true, () => command("accept_draft_edit", { draft: current.current, sessionId: token() }), confirming.current ? setCloseError : setError);
  const discard = () => runAction(true, () => command("discard_draft_edit", { id: session.id, sessionId: token() }), confirming.current ? setCloseError : setError);
  const continueEditing = () => {
    if (actionBlocked()) return;
    confirming.current = false;
    setConfirmClose(false);
    setCloseError("");
    closing.current?.resolve(false);
    closing.current = null;
  };
  const requestClose = (allowPrompt = true): Promise<boolean> => {
    if (closing.current) return closing.current.work;
    if (session.finished) return Promise.resolve(true);
    if (!allowPrompt && userEditedContent.current) return Promise.resolve(false);
    let resolve!: (closed: boolean) => void;
    let reject!: (error: unknown) => void;
    const work = new Promise<boolean>((yes, no) => { resolve = yes; reject = no; });
    closing.current = { work, resolve, reject };
    void (async () => {
      if (action.current) await action.current.work.catch(() => {});
      await settleEdits();
      if (session.detached) { resolve(true); return; }
      if (!allowPrompt && userEditedContent.current) { resolve(false); return; }
      if (userEditedContent.current) {
        confirming.current = true;
        setCloseError("");
        setConfirmClose(true);
      } else {
        await discard();
      }
    })().catch((error: Error) => {
      setError(error.message);
      closing.current = null;
      reject(error);
    });
    return work;
  };
  useImperativeHandle(handle, () => ({
    requestClose,
    prepareQuit: async (signal, beginOperation, allowPrompt = true) => {
      const running = action.current;
      if (running?.terminal) { await beginOperation(); await running.work; return Boolean(session.finished); }
      if (running) await running.work.catch(() => {});
      if (signal.aborted || session.detached) return false;
      if (!allowPrompt && (confirming.current || (closing.current && userEditedContent.current))) return false;
      const closed = await requestClose(allowPrompt);
      if (!closed) { session.quit = undefined; session.beginQuitOperation = undefined; }
      return closed;
    },
  }));
  const recipientError = (snapshot: Draft) => {
    if (Object.values(snapshot.recipient_input ?? emptyRecipientInput).some((value) => value.trim())) return t("compose.invalidRecipient");
    if (!snapshot.to.length && !snapshot.cc.length && !snapshot.bcc.length) return t("compose.addRecipientFirst");
    return "";
  };
  const performSend = () => runAction(true, async () => {
    const snapshot = current.current;
    const recipientIssue = recipientError(snapshot);
    if (recipientIssue) throw new Error(recipientIssue);
    const queued = await command("queue_send", { draft: snapshot, sessionId: token() });
    onQueued?.(queued);
  });
  const send = () => {
    if (actionBlocked()) return;
    setError("");
    if (composing.current || editor.current?.flush() === false) {
      setError(t("compose.finishInput"));
      return;
    }
    const snapshot = current.current;
    const recipientIssue = recipientError(snapshot);
    if (recipientIssue) {
      setError(recipientIssue);
      return;
    }
    const assetById = assets ? new Map(assets.map((item) => [item.id, item])) : null;
    const nonInlineAttachmentCount = snapshot.asset_ids.filter((id) => {
      const asset = assetById?.get(id);
      return asset ? !asset.inline : true;
    }).length;
    const issues = checkPreSend({
      subject: snapshot.subject,
      html: snapshot.html,
      nonInlineAttachmentCount,
      enabled: preferences.pre_send_checks_enabled,
    });
    if (issues.length) {
      setPreSendIssues(issues);
      return;
    }
    void performSend().catch(() => {});
  };

  const { attachments, attachmentBytes } = useMemo(() => {
    const assetById = assets ? new Map(assets.map((item) => [item.id, item])) : null;
    const list = draft.asset_ids.map((id) => ({ id, asset: assetById?.get(id) }));
    const bytes = list.reduce((total, { asset }) => total + (asset?.size ?? 0), 0);
    return { attachments: list, attachmentBytes: bytes };
  }, [draft.asset_ids, assets]);
  const overLimit = attachmentBytes > attachmentLimit;
  const missingAssets = assets !== null && attachments.some(({ asset }) => !asset);
  const pick = (inline: boolean) => {
    if (assets === null || overLimit) return;
    runAction(false, async () => {
      const snapshot = current.current;
      const imported = await command("select_compose_assets", {
        composeId: session.id, accountId: snapshot.account_id, inline, assetIds: snapshot.asset_ids,
      });
      if (!imported.length || session.detached) return;
      if (attachmentBytes + imported.reduce((total, asset) => total + asset.size, 0) > attachmentLimit) throw new Error(getI18n().t("compose.attachmentLimit"));
      userEditedContent.current = true;
      setAssets((prev) => [...(prev ?? []), ...imported]);
      update({ asset_ids: [...current.current.asset_ids, ...imported.map((entry) => entry.id)] });
      for (const file of imported.filter((entry) => entry.inline)) editor.current?.insertImage(inlineOrigin + "/compose/" + file.id, file.filename);
    });
  };
  const remove = (assetId: string) => {
    if (actionBlocked() || composing.current || editor.current?.flush() === false) return;
    const snapshot = current.current;
    const assetIds = snapshot.asset_ids.filter((id) => id !== assetId);
    const body = document.createElement("template");
    body.innerHTML = composeEditorHtml(snapshot);
    const images = [...body.content.querySelectorAll("img")]
      .filter((img) => img.getAttribute("src")?.endsWith("/compose/" + assetId));
    if (images.length) {
      const signatureChanged = images.some((img) => img.closest(`[${signatureAttribute}]`));
      for (const img of images) img.remove();
      updateBody(body.innerHTML, signatureChanged, true, assetIds);
    } else {
      userEditedContent.current = true;
      update({ asset_ids: assetIds });
    }
  };
  const selectedAccount = accounts.find((account) => account.id === draft.account_id);
  const available = senderAvailable(selectedAccount, draft.sender, aliases);
  const choices = useMemo(() => accounts.map((account) => ({
    label: account.display_name,
    senders: [senderIdentity(account), ...aliases.filter((alias) => alias.account_id === account.id && alias.send_enabled)
      .map((alias) => senderIdentity(account, alias))].map((sender) => ({
      value: senderKey(account.id, sender.alias_id), accountId: account.id, sender,
    })),
  })), [accounts, aliases]);
  const senderGroups = useMemo(() => choices.map((group) => ({
    label: group.label,
    options: group.senders.map(({ value, sender }) => ({ value, label: sender.email })),
  })), [choices]);
  const switchSender = (value: string) => {
    if (actionBlocked() || composing.current || editor.current?.flush() === false) return;
    const entry = choices.flatMap((group) => group.senders).find((item) => item.value === value);
    if (!entry) return;
    const snapshot = current.current;
    const signature = entry.accountId === snapshot.account_id ? {} : signatureOnAccountChange(snapshot, entry.accountId, signatures, global);
    userEditedContent.current = true;
    update({ account_id: entry.accountId, sender: entry.sender, ...signature });
    setError("");
  };
  const chooseSignature = (id: string) => {
    if (actionBlocked() || composing.current || editor.current?.flush() === false) return;
    const before = composeEditorHtml(current.current);
    if (id === "automatic") {
      update(automaticSignature(signatures, global, current.current.account_id));
    } else if (id === "") {
      update({ signature_id: null, signature_html: "", signature_automatic: false });
    }
    if (before !== composeEditorHtml(current.current)) userEditedContent.current = true;
  };
  const customSignature = useMemo(
    () => !draft.signature_automatic && hasSignatureContent(draft.signature_html),
    [draft.signature_automatic, draft.signature_html],
  );
  const separate = Boolean(draft.send_separately);
  const hasCopies = Boolean(draft.cc.length || draft.bcc.length || input.cc.trim() || input.bcc.trim());
  const setDeliveryMode = (sendSeparately: boolean) => {
    if (actionBlocked()) return;
    if (sendSeparately) {
      const snapshot = current.current;
      if (snapshot.cc.length || snapshot.bcc.length || snapshot.recipient_input?.cc.trim() || snapshot.recipient_input?.bcc.trim()) {
        setError(t("compose.clearCcToSendSeparately"));
        return;
      }
      setShowCc(false);
      setShowBcc(false);
    }
    userEditedContent.current = true;
    update({ send_separately: sendSeparately });
    setError("");
  };
  const contactSuggestions = {
    includeMail: includeMailContacts,
    toggleMail: () => setIncludeMailContacts((value) => !value),
  };
  return <>
    <div className="compose-form" ref={form}
      onCompositionStartCapture={(event) => { if (event.target instanceof HTMLElement) composing.current = event.target; }}
      onCompositionEndCapture={() => { composing.current = null; }}>
      <div className="compose-envelope">
        <Addresses label={t("compose.to")} values={draft.to} text={input.to} disabled={busy} {...contactSuggestions}
          change={(to) => { userEditedContent.current = true; update({ to }); }} changeText={(value) => updateRecipientInput("to", value)}
          actions={!separate && (!showCc || !showBcc) && <div className="compose-recipient-actions">
            {!separate && !showCc && <Button type="button" variant="ghost" size="sm" aria-label={t("compose.addCc")} disabled={busy} onClick={() => setShowCc(true)}>{t("compose.cc")}</Button>}
            {!separate && !showBcc && <Button type="button" variant="ghost" size="sm" aria-label={t("compose.addBcc")} disabled={busy} onClick={() => setShowBcc(true)}>{t("compose.bcc")}</Button>}
          </div>} />
        {showCc && <Addresses label={t("compose.cc")} values={draft.cc} text={input.cc} disabled={busy} autoFocus={!draft.cc.length && !input.cc} {...contactSuggestions}
          change={(cc) => { userEditedContent.current = true; update({ cc }); }} changeText={(value) => updateRecipientInput("cc", value)} />}
        {showBcc && <Addresses label={t("compose.bcc")} values={draft.bcc} text={input.bcc} disabled={busy} autoFocus={!draft.bcc.length && !input.bcc} {...contactSuggestions}
          change={(bcc) => { userEditedContent.current = true; update({ bcc }); }} changeText={(value) => updateRecipientInput("bcc", value)} />}
        {(draft.to.length > 1 || separate) && <div className="compose-delivery-mode" role="group" aria-label={t("compose.deliveryMode")}>
          <span className="compose-label" aria-hidden="true">{t("compose.deliveryMode")}</span>
          <label>
            <input name={deliveryModeId} type="radio" checked={!separate} disabled={busy} onChange={() => setDeliveryMode(false)} />
            {t("compose.sendTogether")}
          </label>
          <label>
            <input name={deliveryModeId} type="radio" checked={separate} disabled={busy || hasCopies}
              aria-describedby={hasCopies ? deliveryModeId + "-hint" : undefined} onChange={() => setDeliveryMode(true)} />
            {t("compose.sendSeparately")}
          </label>
          {hasCopies && <span id={deliveryModeId + "-hint"} className="compose-delivery-hint">{t("compose.separateDeliveryHint")}</span>}
        </div>}
        <label className="compose-address-row compose-subject">
          <span className="compose-label">{t("compose.subject")}</span>
          <input className="field-input" autoFocus={"kind" in request && request.kind === "new" && Boolean(request.recipient)}
            value={draft.subject} disabled={busy} onChange={changeSubject} onCompositionEnd={changeSubject} />
        </label>
      </div>
      <Suspense fallback={<p role="status" className="compose-editor-loading">{t("compose.loadingEditor")}</p>}>
        <Editor compose value={composeEditorHtml(draft)} onChange={updateBody} handle={editor} disabled={busy} toolbarActions={<>
          <span className="compose-toolbar-divider" aria-hidden="true" />
          <Button type="button" variant="ghost" size="icon" disabled={busy || assets === null || overLimit}
            title={t("compose.addAttachment")} aria-label={t("compose.addAttachment")} onClick={() => pick(false)}><Paperclip /></Button>
          <Button type="button" variant="ghost" size="icon" disabled={busy || assets === null || overLimit}
            title={t("compose.insertImage")} aria-label={t("compose.insertImage")} onClick={() => pick(true)}><ImagePlus /></Button>
          <Select className="compose-signature-select" ariaLabel={t("compose.signature")} align="end" disabled={busy}
            icon={<SignatureIcon size={15} className="shrink-0" aria-hidden="true" />}
            value={draft.signature_automatic ? "automatic" : customSignature ? "custom" : ""} onValueChange={chooseSignature}
            options={[
              { value: "automatic", label: t("compose.defaultSignature") },
              { value: "", label: t("compose.noSignature") },
              ...(customSignature ? [{ value: "custom", label: t("compose.currentSignature"), disabled: true }] : []),
            ]} />
        </>} />
      </Suspense>
      {assets === null ? (
        assetError ? <div className="compose-attachments">
          <span role="alert" className="text-xs text-destructive">{assetError}</span>
          <Button type="button" variant="ghost" size="sm" disabled={busy} onClick={() => setAssetAttempt((value) => value + 1)}>{t("compose.retryAttachments")}</Button>
        </div> : <p role="status" className="text-xs text-muted-foreground">{t("compose.loadingAttachments")}</p>
      ) : attachments.length > 0 && <div className="compose-attachments">
        {attachments.map(({ id, asset }) => {
          const filename = asset?.filename ?? t("compose.missingAttachment", { id });
          return <span className={"address-chip" + (asset ? "" : " text-destructive")} key={id} title={filename}>
            <Paperclip size={13} className="shrink-0" />
            <span className="min-w-0 truncate">{filename}</span>
            <button type="button" aria-label={t("compose.removeNamed", { name: filename })} disabled={busy}
              onClick={() => setAttachmentToRemove({ id, filename })}><X size={13} /></button>
          </span>;
        })}
      </div>}
      {overLimit && <p role="alert" className="text-xs text-destructive">{t("compose.attachmentLimit")} {t("compose.removeOversize")}</p>}
      {missingAssets && <p role="alert" className="text-xs text-destructive">{t("compose.removeMissing")}</p>}
      <footer className="compose-footer">
        <div className="compose-footer-start">
          {error || !available
            ? <span role="alert" className="text-xs text-destructive">{error || t("compose.senderUnavailable")}</span>
            : <span role="status" className="text-xs text-muted-foreground">{status && t(status)}</span>}
        </div>
        <div className="compose-footer-actions">
          <div className="compose-from">
            <label className="compose-label" htmlFor="compose-from">{t("compose.from")}</label>
            <Select id="compose-from" ariaLabel={t("compose.from")} value={available ? senderKey(draft.account_id, draft.sender?.alias_id) : "unavailable"}
              disabled={busy} onValueChange={switchSender}
              options={!available ? [{ value: "unavailable", label: draft.sender ? draft.sender.email + t("compose.unavailable") : t("compose.chooseSender"), disabled: true }] : []}
              groups={senderGroups} />
          </div>
          <Button type="button" variant="ghost" size="sm" disabled={busy} onClick={() => void saveAndClose().catch(() => {})}>{t("compose.saveAndClose")}</Button>
          <Button type="button" size="sm" disabled={busy || !available || assets === null || overLimit || missingAssets} onClick={send}><Send />
            {separate && draft.to.length > 1 ? t("compose.sendMany", { count: formatNumber(draft.to.length) }) : t("compose.send")}
          </Button>
        </div>
      </footer>
    </div>
    {preSendIssues && <Dialog open title={t("compose.preSendTitle")}
      description={t("compose.preSendDescription")}
      onOpenChange={(open) => { if (!open) setPreSendIssues(null); }}>
      <ul className="pre-send-list">
        {preSendIssues.map((issue) => (
          <li key={issue.kind}>
            {issue.kind === "missing_attachment"
              ? t("compose.preSendMissingAttachment")
              : t("compose.preSendMissingSubject")}
          </li>
        ))}
      </ul>
      <div className="flex flex-wrap justify-end gap-2">
        {preSendIssues.some((issue) => issue.kind === "missing_attachment") && (
          <Button type="button" variant="outline" size="sm" disabled={busy || assets === null || overLimit} onClick={() => {
            setPreSendIssues(null);
            pick(false);
          }}><Paperclip />{t("compose.preSendAddAttachment")}</Button>
        )}
        <Button type="button" variant="ghost" size="sm" disabled={busy} onClick={() => setPreSendIssues(null)}>{t("compose.keepEditing")}</Button>
        <Button type="button" size="sm" disabled={busy} onClick={() => {
          setPreSendIssues(null);
          void performSend().catch(() => {});
        }}>{t("compose.preSendSendAnyway")}</Button>
      </div>
    </Dialog>}
    {attachmentToRemove && <Dialog open title={t("compose.removeAttachment")}
      description={t("compose.removeAttachmentConfirm", { name: attachmentToRemove.filename })}
      onOpenChange={(open) => { if (!open) setAttachmentToRemove(null); }}>
      <div className="flex justify-end gap-2">
        <Button type="button" variant="outline" onClick={() => setAttachmentToRemove(null)}>{t("common.cancel")}</Button>
        <Button type="button" variant="destructive" disabled={busy} onClick={() => {
          remove(attachmentToRemove.id);
          setAttachmentToRemove(null);
        }}>{t("compose.confirmRemove")}</Button>
      </div>
    </Dialog>}
    <Dialog open={confirmClose} onOpenChange={(open) => { if (!open) continueEditing(); }}
      title={t("compose.saveDraft")} description={session.backend?.original ? t("compose.discardExisting") : t("compose.discardNew")}>
      {closeError && <p role="alert" className="mb-3 text-sm text-destructive">{closeError}</p>}
      <div className="flex flex-wrap justify-end gap-2">
        <Button type="button" variant="ghost" size="sm" disabled={busy} onClick={continueEditing}>{t("compose.keepEditing")}</Button>
        <Button type="button" variant="outline" size="sm" disabled={busy} onClick={() => void discard().catch(() => {})}>{t("compose.discard")}</Button>
        <Button type="button" size="sm" disabled={busy} onClick={() => void saveAndClose().catch(() => {})}>{t("compose.saveAndClose")}</Button>
      </div>
    </Dialog>
  </>;
}

const mailStates: ReadonlyMap<string, MessageKey> = new Map(Object.entries({
  holding: "compose.outboxHolding", queued: "compose.outboxQueued", preparing: "compose.outboxPreparing", sending: "compose.outboxSending",
  retry: "compose.outboxRetry", failed: "compose.outboxFailed", uncertain: "compose.outboxUncertain",
} satisfies Record<string, MessageKey>));

export function Outbox({ onEdit, onHeldResolved }: { onEdit: (editor: DraftEditor) => void; onHeldResolved?: (id: string) => void }) {
  const { t, formatNumber } = useI18n();
  const [items, setItems] = useState<Outgoing[]>([]);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [nowSec, setNowSec] = useState(() => Math.floor(Date.now() / 1000));
  const revision = useWorkspace((state) => state.revision);
  const { accounts, setError } = useAppStore(useShallow((state) => ({ accounts: state.accounts, setError: state.setError })));
  const accountById = useMemo(() => new Map(accounts.map((account) => [account.id, account])), [accounts]);
  useEffect(() => {
    if (!native) return;
    let live = true;
    void command("list_outbox").then((rows) => { if (live) setItems(rows); }).catch((error: Error) => { if (live) setError(error.message); });
    return () => { live = false; };
  }, [revision, setError]);
  const hasHolding = items.some((item) => item.state === "holding");
  useEffect(() => {
    if (!hasHolding) return;
    setNowSec(Math.floor(Date.now() / 1000));
    const interval = window.setInterval(() => setNowSec(Math.floor(Date.now() / 1000)), 1000);
    return () => window.clearInterval(interval);
  }, [hasHolding]);
  const runItem = (key: string, work: () => Promise<void>) => {
    if (busyId !== null) return;
    setBusyId(key);
    void work().catch((error: Error) => setError(error.message)).finally(() => setBusyId((current) => current === key ? null : current));
  };
  return <main className="utility-pane">
    <header className="pane-header" data-tauri-drag-region><h1>{t("navigation.outbox")}</h1></header>
    {!items.length && <div className="empty-state"><Send size={26} /><p>{t("compose.outboxEmpty")}</p></div>}
    <div className="utility-scroll space-y-2">
      {items.map((item) => {
        const holding = item.state === "holding";
        const active = item.state === "sending" || item.state === "preparing";
        const account = accountById.get(item.account_id);
        const recipients = [...item.draft.to, ...item.draft.cc, ...item.draft.bcc];
        const firstRecipient = recipients[0]?.address;
        const statusKey = mailStates.get(item.state);
        const remaining = holding && item.hold_until !== null ? Math.max(0, item.hold_until - nowSec) : 0;
        const statusLabel = item.smtp_accepted
          ? t("compose.outboxAccepted")
          : holding && remaining > 0
            ? t("compose.outboxHoldingCountdown", { seconds: formatNumber(remaining) })
            : statusKey ? t(statusKey) : item.state;
        const targetId = item.batch_id ?? item.id;
        const disabled = busyId !== null;
        return <article className="utility-card" key={item.id}>
          <div className="min-w-0 flex-1 space-y-1"><h2 className="truncate text-sm font-semibold">{item.draft.subject || t("common.noSubject")}</h2>
            {firstRecipient && <p className="break-all text-xs">{recipients.length > 1 ? t("compose.outboxRecipients", { firstRecipient, count: formatNumber(recipients.length) }) : t("compose.quoteTo", { recipients: firstRecipient })}</p>}
            <p className="break-all text-xs text-muted-foreground">{item.draft.sender?.email ?? account?.email} · {statusLabel}</p>
            {item.last_error && <p className="text-xs text-destructive">{item.last_error}</p>}
          </div>
          {holding ? <>
            <Button variant="outline" size="sm" disabled={disabled} onClick={() => runItem(item.id, async () => {
              try {
                const editor = await command("undo_held_send", { id: targetId });
                onHeldResolved?.(targetId);
                useWorkspace.getState().invalidate();
                onEdit(editor);
              } catch (error) {
                onHeldResolved?.(targetId);
                useWorkspace.getState().invalidate();
                throw error;
              }
            })}><Undo2 />{t("compose.undoSend")}</Button>
            <Button variant="ghost" size="sm" disabled={disabled} onClick={() => runItem(item.id, async () => {
              try {
                await command("send_held_now", { id: targetId });
              } finally {
                onHeldResolved?.(targetId);
                useWorkspace.getState().invalidate();
              }
            })}><Send />{t("compose.sendNow")}</Button>
          </> : !active && <>
            <Button variant="outline" size="sm" disabled={disabled} onClick={() => runItem(item.id, () => command("retry_outbox", { id: item.id }))}><RefreshCw />{t("common.retry")}</Button>
            {!item.smtp_accepted && <Button variant="ghost" size="sm" disabled={disabled} onClick={() => runItem(item.id, async () => {
              onEdit(await command("edit_outbox", { id: item.id }));
            })}>{t("compose.edit")}</Button>}
          </>}
        </article>;
      })}
    </div>
  </main>;
}
