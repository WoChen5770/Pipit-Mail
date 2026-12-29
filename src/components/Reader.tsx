import scrollbarStyles from "../scrollbars.css?raw";
import { t as translate, useI18n } from "../lib/i18n";
import { memo, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { useShallow } from "zustand/react/shallow";
import { Archive, Forward, Languages, LoaderCircle, Mail, MailOpen, Reply, ReplyAll, Shield, Sparkles, Star, Sun, Trash2 } from "lucide-react";
import { installAutoHideScrollbars } from "../lib/auto-hide-scrollbars";
import { installSmoothWheelScroll } from "../lib/smooth-wheel-scroll";
import { useAppStore } from "../lib/app-state";
import { command, native } from "../lib/ipc";
import type { MailAddress, MessageSummary, ReaderContent, ReadingMessage } from "../lib/types";
import { MailActions, changeMail } from "./MailActions";
import { Button } from "./ui/button";
import { senderAvatar } from "../lib/avatar";
import { folderLabel, viewLabel, useWorkspace } from "../store";
import { useEmailAiReader } from "../lib/use-email-ai";
import type { EmailAiTicket } from "../lib/email-ai-context";
import { EmailAiSummaryCard, EmailAiTranslationStatus } from "./EmailAiResults";
import { MailBodyText } from "../lib/translated-mail";
import { SenderContactAction } from "./SenderContact";
import { ReaderRecipients } from "./ReaderRecipients";

export type ReplyMode = "reply" | "reply_all" | "forward";

function escapeHtml(text: string) {
  return text.replace(/[&<>"']/g, (ch) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[ch]!);
}

export function documentHtml(html: string, stylesheet: string, uiStyle: import("../lib/types").UiStyle, lightCanvas: boolean, allowRemote: boolean, emptyMessage = translate("reader.noBody")) {
  const dark = uiStyle === "obsidian_precision" && !lightCanvas;
  const palette = dark ? ["#161a23", "#c1cad9", "#6c9cff", "#7e889d", "rgba(255,255,255,0.1)"] : {
    warm_editorial: ["#fffdf9", "#3b322b", "#b85332", "#807368", "#ede6dc"],
    quiet_paper: ["#ffffff", "#2b332f", "#1d6152", "#6f7873", "#eae8e2"],
    floating_island: ["#ffffff", "#2c384a", "#2563eb", "#64748b", "#edf1f6"],
    obsidian_precision: ["#fffdf9", "#3b322b", "#b85332", "#807368", "#ede6dc"],
  }[uiStyle];
  const [background, foreground, link, muted, border] = palette;
  const hasTemplate = stylesheet.length > 0;
  const safeStylesheet = stylesheet.replace(/<\/style/gi, "<\\/style");
  const safeEmptyMessage = escapeHtml(emptyMessage);
  const imageOrigins = "data: pipit-cid: http://pipit-cid.localhost https://pipit-cid.localhost" + (allowRemote ? " http: https:" : "");
  return `<!doctype html><html><head><meta charset="UTF-8"><meta name="viewport" content="width=device-width, initial-scale=1">
    <meta name="referrer" content="no-referrer">
    <meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src ${imageOrigins}; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'">
    <style>
      html { --primary: ${uiStyle === "obsidian_precision" ? "#6c9cff" : link}; color-scheme: ${dark ? "dark" : "light"}; background: ${background}; color: ${foreground}; }
      ${scrollbarStyles}
      *, *::before, *::after { box-sizing: border-box; }
      body { margin: 0; font: 14.2px/1.78 -apple-system, BlinkMacSystemFont, "SF Pro Text", "PingFang SC", "Hiragino Sans GB", sans-serif; overflow-wrap: anywhere; -webkit-user-select: text; user-select: text; -webkit-font-smoothing: antialiased; }
      .mail-content { max-width: 780px; padding: 20px clamp(20px, 3vw, 34px) 40px; }
      .mail-content[data-mail-template] { max-width: none; padding: 0; }
      :where([data-mail-body]) { display: flow-root; }
      :where([data-mail-template] > [data-mail-body]) { color-scheme: light; background: #fff; color: #202b26; }
      :where([data-mail-body] > :first-child) { margin-block-start: 0; }
      :where([data-mail-body] > :last-child) { margin-block-end: 0; }
      p { margin: 0 0 .9em; }
      ul, ol { margin-block: .6em 1.1em; padding-inline-start: 1.5em; }
      img { max-inline-size: 100%; block-size: auto !important; vertical-align: middle; }
      img:not([src]):is([alt=""], :not([alt])) { display: none !important; }
      table { max-inline-size: 100%; }
      td, th { overflow-wrap: break-word; }
      pre { white-space: pre-wrap; }
      blockquote { margin: 1em 0; padding-inline-start: 14px; border-inline-start: 2.5px solid ${border}; color: ${muted}; }
      a { color: ${link}; text-underline-offset: .16em; }
      .mail-empty { color: ${muted}; }
      ${dark && !hasTemplate ? `
        .mail-content :where([style], [bgcolor]) {
          color: inherit !important;
          background-color: transparent !important;
          border-color: ${border} !important;
          text-decoration-color: currentColor !important;
        }
        .mail-content a, .mail-content a :where([style]) { color: ${link} !important; }
      ` : ""}
    </style><style>${safeStylesheet}</style></head>
    <body><article class="mail-content"${hasTemplate ? " data-mail-template" : ""}>
      <div data-mail-body>${html || `<p class="mail-empty">${safeEmptyMessage}</p>`}</div>
    </article></body></html>`;
}

export const Reader = memo(function Reader({ id, uiStyle, onReply, onCompose, renderAttachments, groupPreview, groupNavigation, effectiveFolderId, initialContent }: {
  id: string | null;
  uiStyle: import("../lib/types").UiStyle;
  onReply: (mode: ReplyMode, message: ReadingMessage) => void;
  onCompose?: (recipient: MailAddress) => void;
  renderAttachments?: (id: string) => ReactNode;
  groupPreview?: MessageSummary;
  groupNavigation?: ReactNode;
  effectiveFolderId?: string;
  initialContent?: ReaderContent;
}) {
  const { t, language, formatDateTime } = useI18n();
  const [message, setMessage] = useState<ReadingMessage | null>(null);
  const pendingReply = useRef<ReplyMode | null>(null);
  const [loading, setLoading] = useState(false);
  const [failure, setFailure] = useState<{ id: string; message: string } | null>(null);
  const error = failure?.id === id ? failure.message : "";
  const [lightFor, setLightFor] = useState<string | null>(null);
  const lightCanvas = id !== null && lightFor === id;
  const [originalFor, setOriginalFor] = useState<EmailAiTicket | null>(null);
  const [invalidTranslation, setInvalidTranslation] = useState<EmailAiTicket | null>(null);
  const [chosenContent, setChosenContent] = useState<ReaderContent | null>(null);
  useLayoutEffect(() => { setChosenContent(null); }, [id]);
  const summaryButton = useRef<HTMLButtonElement>(null);
  const frameScrollCleanup = useRef<(() => void) | null>(null);
  useEffect(() => () => {
    frameScrollCleanup.current?.();
    frameScrollCleanup.current = null;
  }, [id]);
  const bodyId = useId();
  const [frameBody, setFrameBody] = useState<{ id: string | null; html: string; text: MailBodyText } | null>(null);
  const [skeletonFor, setSkeletonFor] = useState<string | null>(null);
  const [epoch, setEpoch] = useState(0);
  const token = useRef(0);
  const markReadOnOpen = useRef(true);
  const accounts = useAppStore((state) => state.accounts);
  const savedImagePreference = useAppStore((state) => state.bootstrap?.preferences.load_remote_images ?? false);
  const defaultContent = useAppStore((state) => state.preferences.reader_default_content);
  const setAppError = useAppStore((state) => state.setError);
  const view = useWorkspace((state) => state.view);
  const folderId = useWorkspace((state) => effectiveFolderId ?? state.folderId);
  const currentFolderMeta = useWorkspace(useShallow((state) => {
    const match = folderId ? state.folders.folders.find((folder) => folder.id === folderId) : undefined;
    return match ? { name: match.name, role: match.role } : null;
  }));
  const archived = currentFolderMeta?.role === "archive" || currentFolderMeta?.role === "all";

  async function refresh(id: string, allowImages: boolean, generation: number, markRead = false) {
    setLoading(true);
    setFailure(null);
    try {
      const result = await command("read_message", { id, loadImages: allowImages });
      if (generation !== token.current) return;
      const shouldMarkRead = markRead && markReadOnOpen.current && !result.headers.is_read;
      if (markRead) markReadOnOpen.current = false;
      const nextMessage = shouldMarkRead ? { ...result, headers: { ...result.headers, is_read: true } } : result;
      setMessage(nextMessage);
      if (pendingReply.current) {
        const mode = pendingReply.current;
        pendingReply.current = null;
        onReply(mode, nextMessage);
      }
      if (shouldMarkRead) {
        void command("mutate_messages", { ids: [id], action: { type: "read", value: true } }).catch((reason: Error) => {
          setAppError(reason.message);
          setMessage((current) => current?.headers.id === id ? { ...current, headers: { ...current.headers, is_read: false } } : current);
        });
      }
    } catch (error) {
      if (generation === token.current) {
        pendingReply.current = null;
        setFailure({ id, message: (error as Error).message });
      }
    } finally {
      if (generation === token.current) setLoading(false);
    }
  }

  useEffect(() => {
    markReadOnOpen.current = true;
    pendingReply.current = null;
    setLightFor(null);
  }, [id]);

  useEffect(() => {
    const generation = ++token.current;
    setMessage(null);
    setFailure(null);
    setLoading(false);
    if (id && native) void refresh(id, false, generation, true);
    return () => { ++token.current; };
  }, [id, epoch, savedImagePreference]);

  const active = message?.headers.id === id ? message : null;
  const activeAccountId = active?.headers.account_id;
  const aliases = useAppStore((state) => state.aliases);
  const aliasAddresses = useMemo(() => JSON.stringify(
    aliases.filter((alias) => alias.account_id === activeAccountId).map(({ id, email }) => [id, email]),
  ), [aliases, activeAccountId]);
  const lastAliasSnapshot = useRef<{ id: string; accountId: string; aliases: string } | null>(null);
  useEffect(() => {
    if (!id || !activeAccountId || !native) return;
    const previous = lastAliasSnapshot.current;
    lastAliasSnapshot.current = { id, accountId: activeAccountId, aliases: aliasAddresses };
    // read_message already returns matched_aliases; only re-query if account aliases changed while viewing the same message.
    if (!previous || previous.id !== id || previous.accountId !== activeAccountId || previous.aliases === aliasAddresses) return;
    let live = true;
    void command("get_recipient_matches", { id }).then((matches) => {
      if (live) setMessage((current) => current?.headers.id === id
        ? { ...current, headers: { ...current.headers, ...matches } } : current);
    }).catch(() => {});
    return () => { live = false; };
  }, [id, activeAccountId, aliasAddresses]);
  const emailAi = useEmailAiReader(active?.headers.id ?? null);
  const translation = emailAi.translate?.result;
  const summary = emailAi.summarize?.result;
  const digest = emailAi.digest;
  const summaryPending = summary?.status === "loading";
  const summaryError = summary?.status === "error" ? summary.error : null;
  const hasSummary = Boolean(digest || summaryPending || summaryError);
  const preferredContent = chosenContent ?? initialContent ?? defaultContent;
  const shownSummary = Boolean(emailAi.summarize && preferredContent === "summary" && (chosenContent ? hasSummary : digest));
  const waitingForDigest = Boolean(emailAi.summarize && preferredContent === "summary" && !emailAi.digestReady);
  const showBody = !shownSummary && !waitingForDigest;
  const summaryLabel = shownSummary ? t("reader.showBody") : digest || summaryPending ? t("reader.showSummary") : t("reader.aiSummary");
  const translated = translation?.status === "success" && translation.output.action === "translate" ? translation.output : undefined;
  const validTranslation = translation?.ticket !== invalidTranslation;
  const completedTranslation = validTranslation && translated?.body_edits.length ? translated : undefined;
  const shownTranslation = validTranslation && translation?.ticket !== originalFor
    ? (translation?.status === "loading" ? translation.translation : completedTranslation)
    : undefined;
  const translateLabel = completedTranslation ? (shownTranslation ? t("reader.showOriginal") : t("reader.showTranslation")) : t("reader.translate");
  const translationNotice = translation?.status === "success" && !completedTranslation
    ? { ...translation, status: "error" as const, error: t("reader.translationLayoutError"), retryable: true }
    : translation;
  const hasActive = Boolean(active);
  const keyActionRef = useRef({ active, onReply, archived });
  keyActionRef.current = { active, onReply, archived };
  useEffect(() => {
    if (!hasActive) return;
    const reply = (event: KeyboardEvent) => {
      const currentActive = keyActionRef.current.active;
      if (!currentActive || event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey || document.querySelector('[role="dialog"]') ||
          (event.target instanceof HTMLElement && event.target.closest("input,textarea,select,[contenteditable]"))) return;
      const key = event.key.toLowerCase();
      if (key === "r") {
        event.preventDefault();
        const mode = event.shiftKey ? "reply_all" : "reply";
        keyActionRef.current.onReply(mode, currentActive);
      }
      if (key === "e" && !keyActionRef.current.archived) { event.preventDefault(); void changeMail([currentActive.headers.id], { type: "archive" }); }
      if (key === "s") { event.preventDefault(); const targetId = currentActive.headers.id; const action = { type: "star" as const, value: !currentActive.headers.is_starred }; void changeMail([targetId], action).then((applied) => { if (applied) setMessage((current) => current?.headers.id === targetId ? { ...current, headers: { ...current.headers, is_starred: action.value } } : current); }); }
    };
    window.addEventListener("keydown", reply);
    return () => window.removeEventListener("keydown", reply);
  }, [hasActive]);

  const headers = active?.headers ?? (groupPreview?.id === id ? groupPreview : null);

  const canvasDark = uiStyle === "obsidian_precision" && !lightCanvas;
  const content = active?.html;
  const stylesheet = active?.stylesheet ?? "";
  const allowRemote = active?.remote_images_allowed === true;
  const emptyMessage = content === "" ? t("reader.noBody") : "";
  const html = useMemo(() => content === undefined ? "" : documentHtml(content, stylesheet, uiStyle, lightCanvas, allowRemote, emptyMessage), [content, stylesheet, uiStyle, lightCanvas, allowRemote, emptyMessage]);
  useLayoutEffect(() => {
    if (!frameBody || frameBody.id !== id || frameBody.html !== html) return;
    if (!frameBody.text.apply(shownTranslation?.body_edits ?? []) && translation) {
      setInvalidTranslation(translation.ticket);
    }
  }, [frameBody, html, id, shownTranslation, translation]);
  useEffect(() => {
    if (!html) {
      frameScrollCleanup.current?.();
      frameScrollCleanup.current = null;
      setFrameBody(null);
    }
  }, [html]);
  const awaitingBody = Boolean(id && !active && !error);
  useEffect(() => {
    if (!awaitingBody) { setSkeletonFor(null); return; }
    const timer = window.setTimeout(() => setSkeletonFor(id), 70);
    return () => window.clearTimeout(timer);
  }, [awaitingBody, id]);
  const headerAccountId = headers?.account_id;
  const account = useMemo(() => accounts.find((entry) => entry.id === headerAccountId), [accounts, headerAccountId]);
  const loadImages = (trust: boolean) => {
    if (!id) return;
    const generation = ++token.current;
    void (async () => {
      try {
        if (trust) await command("trust_sender", { id });
        if (generation === token.current) await refresh(id, true, generation);
      } catch (error) {
        if (generation === token.current) setAppError((error as Error).message);
      }
    })();
  };

  if (!id) return <main className="reader-pane">
    <div className="reader-toolbar" data-tauri-drag-region />
    <div className="reader-sheet" data-crossfade-surface="reader">
      <div className="empty-state"><span className="empty-icon"><MailOpen size={27} strokeWidth={1.6} /></span><h2>{t("reader.selectMessage")}</h2></div>
    </div>
  </main>;

  const to = active?.headers.to ?? [];
  const cc = active?.headers.cc ?? [];
  const matchedAliases = active?.headers.matched_aliases?.map((alias) => alias.email).join(language === "en" ? ", " : "、");
  const sender = headers?.sender_name || headers?.sender_address || t("mail.unknownSender");
  const timestamp = headers ? new Date(headers.date * 1000) : null;
  const locationLabel = currentFolderMeta && (view === "folder" || view === "correspondence" || view === "todos" || view === "ai-summary") ? folderLabel(currentFolderMeta as import("../lib/types").Folder, language) : viewLabel(view, language);
  const tagText = account ? `${account.display_name} · ${locationLabel}` : null;
  const toolbarMeta = active?.headers ?? headers;
  const toolbarId = toolbarMeta?.id ?? id;
  const toolbarRead = toolbarMeta?.is_read ?? true;
  const toolbarStarred = toolbarMeta?.is_starred ?? false;
  const replyDisabled = Boolean(error && !active);
  const reply = (mode: ReplyMode) => {
    if (active) onReply(mode, active);
    else if (!error) pendingReply.current = mode;
  };
  return <main className="reader-pane">
    <div className="reader-toolbar" data-tauri-drag-region>
      <div className="reader-replies" role="group" aria-label={t("reader.replyActions")}>
        <button type="button" className="reader-tb-btn primary" aria-label={t("reader.reply")} title={t("reader.replyShortcut")} disabled={replyDisabled} onClick={() => reply("reply")}><Reply size={14} /><span>{t("reader.reply")}</span></button>
        <button type="button" className="reader-tb-btn" aria-label={t("reader.replyAll")} title={t("reader.replyAllShortcut")} disabled={replyDisabled} onClick={() => reply("reply_all")}><ReplyAll size={14} /><span>{t("reader.replyAll")}</span></button>
        <button type="button" className="reader-tb-btn" aria-label={t("reader.forward")} title={t("reader.forward")} disabled={replyDisabled} onClick={() => reply("forward")}><Forward size={14} /><span>{t("reader.forward")}</span></button>
      </div>
      <div className="reader-options">
        {emailAi.translate && <button
          type="button" className={"reader-tb-btn reader-tb-icon" + (shownTranslation ? " is-active" : "")}
          aria-label={translateLabel} aria-controls={bodyId} disabled={translation?.status === "loading"}
          title={translateLabel}
          onClick={() => {
            setChosenContent("body");
            if (completedTranslation && translation) setOriginalFor(shownTranslation ? translation.ticket : null);
            else void emailAi.run("translate");
          }}
        >
          {translation?.status === "loading" ? <LoaderCircle size={14} className="animate-spin" aria-hidden="true" /> : <Languages size={14} aria-hidden="true" />}
        </button>}
        {emailAi.summarize && <button
          ref={summaryButton} type="button" className={"reader-tb-btn reader-tb-icon" + (hasSummary ? " is-active" : "")}
          aria-label={summaryLabel} aria-controls={bodyId} aria-expanded={shownSummary}
          disabled={!emailAi.digestReady} title={summaryLabel}
          onClick={() => {
            setChosenContent(shownSummary ? "body" : "summary");
            if (!shownSummary && !digest && !summaryPending) void emailAi.run("summarize");
          }}
        >
          {summaryPending ? <LoaderCircle size={14} className="animate-spin" aria-hidden="true" /> : <Sparkles size={14} aria-hidden="true" />}
        </button>}
        <button type="button" className="reader-tb-btn reader-tb-icon" title={archived ? t("reader.archived") : t("reader.archiveShortcut")} aria-label={t("navigation.archive")} disabled={archived || !toolbarId} onClick={() => void changeMail([toolbarId], { type: "archive" })}><Archive size={14} /></button>
        <button type="button" className="reader-tb-btn reader-tb-icon" title={toolbarRead ? t("mail.markUnread") : t("mail.markRead")} aria-label={toolbarRead ? t("mail.markUnread") : t("mail.markRead")} disabled={!toolbarMeta} onClick={() => { const action = { type: "read" as const, value: !toolbarRead }; void changeMail([toolbarId], action).then((applied) => { if (applied) setMessage((current) => current?.headers.id === toolbarId ? { ...current, headers: { ...current.headers, is_read: action.value } } : current); }); }}>{toolbarRead ? <Mail size={14} /> : <MailOpen size={14} />}</button>
        <button type="button" className={"reader-tb-btn reader-tb-icon" + (toolbarStarred ? " is-starred" : "")} title={toolbarStarred ? t("reader.unstarShortcut") : t("reader.starShortcut")} aria-label={toolbarStarred ? t("mail.unstar") : t("mail.star")} aria-pressed={toolbarStarred} disabled={!toolbarMeta} onClick={() => { const action = { type: "star" as const, value: !toolbarStarred }; void changeMail([toolbarId], action).then((applied) => { if (applied) setMessage((current) => current?.headers.id === toolbarId ? { ...current, headers: { ...current.headers, is_starred: action.value } } : current); }); }}><Star size={14} fill={toolbarStarred ? "currentColor" : "none"} /></button>
        <button type="button" className="reader-tb-btn reader-tb-icon" title={t("reader.deleteShortcut")} aria-label={t("mail.delete")} disabled={!toolbarId} onClick={() => void changeMail([toolbarId], { type: "delete" }, { subject: toolbarMeta?.subject })}><Trash2 size={14} /></button>
        {uiStyle === "obsidian_precision" && <button type="button" className={"reader-tb-btn reader-tb-icon" + (lightCanvas ? " is-active" : "")} title={t("reader.lightCanvas")} aria-label={t("reader.lightCanvas")} onClick={() => setLightFor(lightCanvas ? null : id)} aria-pressed={lightCanvas}><Sun size={14} /></button>}
        <MailActions triggerClassName="reader-tb-btn reader-tb-icon" ids={[toolbarId]} isRead={toolbarRead} isStarred={toolbarStarred} accountId={toolbarMeta?.account_id} effectiveFolderId={effectiveFolderId} disabled={!toolbarMeta} onChanged={(action) => {
          if (action.type !== "read" && action.type !== "star") return;
          const key = action.type === "read" ? "is_read" : "is_starred";
          setMessage((current) => current?.headers.id === toolbarId
            ? { ...current, headers: { ...current.headers, [key]: action.value } }
            : current);
        }} />
      </div>
    </div>
    <div className="reader-sheet" data-crossfade-surface="reader">
      {headers && timestamp && <header className="reader-header">
        <div className="reader-subject">
          <div className="reader-subject-text">
            <h1>{headers.subject || t("common.noSubject")}</h1>
            {showBody && shownTranslation?.translated_subject && <p className="reader-subject-translation">{shownTranslation.translated_subject}</p>}
          </div>
          {account && tagText && <span className="reader-tag" title={account.email}><i style={{ background: account.color }} aria-hidden="true" /><span className="truncate">{tagText}</span></span>}
        </div>
        <div className="reader-sender">
          {headers && (() => { const avatar = senderAvatar(headers.sender_address, headers.sender_name, uiStyle); return <span className="sender-avatar reader-avatar" aria-hidden="true" style={{ background: avatar.background, color: avatar.color }}>{avatar.initial}</span>; })()}
          <div className="min-w-0 flex-1">
            <div className="reader-sender-line">
              {headers.sender_name && <strong className="break-all" title={headers.sender_address}>{headers.sender_name}</strong>}
              {(headers.sender_address || !headers.sender_name) && <span className="reader-sender-address">
                {headers.sender_name
                  ? <span className="reader-address reader-sender-email" title={headers.sender_address}>&lt;{headers.sender_address}&gt;</span>
                  : <strong className="reader-sender-email" title={headers.sender_address}>{sender}</strong>}
                <SenderContactAction key={headers.id} messageId={headers.id} />
              </span>}
            </div>
            {(to.length > 0 || cc.length > 0) && <ReaderRecipients key={id} to={to} cc={cc} onCompose={onCompose} />}
            {matchedAliases && <div className="reader-address break-all">{t("reader.alias")}{matchedAliases}</div>}
          </div>
          <time className="reader-time" dateTime={timestamp.toISOString()}>{formatDateTime(timestamp)}</time>
        </div>
        {groupNavigation}
      </header>}
      {error && !active ? <div className="empty-state" role="alert">
        <p>{error}</p>
        <div className="flex gap-2"><Button variant="outline" size="sm" onClick={() => setEpoch((value) => value + 1)}>{t("common.retry")}</Button><Button variant="ghost" size="sm" onClick={() => void command("export_message", { id }).catch((reason: Error) => setAppError(reason.message))}>{t("mail.export")}</Button></div>
      </div> : <>
        {showBody && active?.remote_images_blocked && <div className="remote-images">
          <Shield size={14} /><span className="flex-1">{t("reader.remoteBlocked")}</span>
          <div className="remote-images-actions">
            <button type="button" className="privacy-link" disabled={loading} onClick={() => loadImages(false)}>{t("reader.loadImages")}</button>
            <button type="button" className="privacy-link" disabled={loading || !active.headers.sender_address} onClick={() => loadImages(true)}>{t("reader.trustSender")}</button>
          </div>
        </div>}
        {error && <p role="alert" className="px-6 py-2 text-xs text-destructive">{error}</p>}
        {showBody && translationNotice && translationNotice.status !== "success" && <EmailAiTranslationStatus
          result={translationNotice} retry={() => void emailAi.run("translate")} close={() => emailAi.dismiss("translate")} />}
        <div id={bodyId} className="mail-frame-stage" data-canvas={showBody ? (canvasDark ? "dark" : lightCanvas ? "light" : undefined) : undefined}>
          {active && <iframe
            key={id}
            className="mail-frame"
            hidden={!showBody}
            onLoad={(event) => {
              frameScrollCleanup.current?.();
              const doc = event.currentTarget.contentDocument;
              if (doc) {
                const stopAutoHide = installAutoHideScrollbars(doc);
                const stopSmoothScroll = installSmoothWheelScroll(doc);
                frameScrollCleanup.current = () => { stopAutoHide(); stopSmoothScroll(); };
              } else {
                frameScrollCleanup.current = null;
              }
              const body = doc?.querySelector("article.mail-content > div[data-mail-body]");
              setFrameBody(body ? { id, html, text: new MailBodyText(body) } : null);
            }}
            title={shownTranslation ? t("reader.translationFrame") : t("reader.bodyFrame")}
            // Allow the reader to update text nodes while the document remains script-free.
            sandbox="allow-same-origin allow-popups allow-popups-to-escape-sandbox"
            referrerPolicy="no-referrer"
            srcDoc={html}
          />}
          {shownSummary && <EmailAiSummaryCard key={`summary-${id}`} messageId={id} digest={digest}
            pending={summaryPending} error={summaryError} retry={() => void emailAi.run("summarize")} showBody={() => {
              setChosenContent("body");
              summaryButton.current?.focus();
            }} />}
          {awaitingBody && skeletonFor === id && <div className="reader-skeleton" role="status" aria-label={t("reader.loading")}>
            {!headers && <div className="reader-skeleton-header">
              <div className="skeleton-line skeleton-title" />
              <div className="reader-skeleton-meta">
                <div className="skeleton-avatar" />
                <div className="reader-skeleton-meta-lines">
                  <div className="skeleton-line w-44" />
                  <div className="skeleton-line w-64" />
                </div>
              </div>
            </div>}
            <div className="reader-skeleton-body">
              <div className="skeleton-line w-[88%]" />
              <div className="skeleton-line w-[96%]" />
              <div className="skeleton-line w-[74%]" />
              <div className="skeleton-gap" />
              <div className="skeleton-line w-[92%]" />
              <div className="skeleton-line w-[82%]" />
              <div className="skeleton-line w-[60%]" />
            </div>
          </div>}
        </div>
        {active?.headers.has_attachments && renderAttachments?.(active.headers.id)}
      </>}
    </div>
  </main>;
});
