import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { Archive, Forward, Languages, LoaderCircle, Mail, MailOpen, Reply, ReplyAll, Shield, Sparkles, Star, Sun, Trash2 } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { command, native } from "../lib/ipc";
import type { MessageSummary, ReadingMessage } from "../lib/types";
import { MailActions, changeMail } from "./MailActions";
import { Button } from "./ui/button";
import { senderAvatar } from "../lib/avatar";
import { folderLabel, labels, useWorkspace } from "../store";
import { useEmailAiReader } from "../lib/use-email-ai";
import type { EmailAiTicket } from "../lib/email-ai-context";
import { EmailAiSummaryCard, EmailAiTranslationStatus } from "./EmailAiResults";
import { MailBodyText } from "../lib/translated-mail";
import { SenderContactAction } from "./SenderContact";

export type ReplyMode = "reply" | "reply_all" | "forward";

export function documentHtml(html: string, stylesheet: string, uiStyle: import("../lib/types").UiStyle, lightCanvas: boolean, allowRemote: boolean) {
  const dark = uiStyle === "obsidian_precision" && !lightCanvas;
  const palette = dark ? ["#161a23", "#c1cad9", "#6c9cff", "#7e889d", "rgba(255,255,255,0.1)"] : {
    warm_editorial: ["#fffdf9", "#3b322b", "#b85332", "#807368", "#ede6dc"],
    quiet_paper: ["#ffffff", "#2b332f", "#1d6152", "#6f7873", "#eae8e2"],
    floating_island: ["#ffffff", "#2c384a", "#2563eb", "#64748b", "#edf1f6"],
    obsidian_precision: ["#fffdf9", "#3b322b", "#b85332", "#807368", "#ede6dc"],
  }[uiStyle];
  const [background, foreground, link, muted, border] = palette;
  const hasTemplate = stylesheet.length > 0;
  const imageOrigins = "data: pipit-cid: http://pipit-cid.localhost https://pipit-cid.localhost" + (allowRemote ? " http: https:" : "");
  return `<!doctype html><html><head><meta charset="UTF-8"><meta name="viewport" content="width=device-width, initial-scale=1">
    <meta name="referrer" content="no-referrer">
    <meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src ${imageOrigins}; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'">
    <style>
      html { color-scheme: ${dark ? "dark" : "light"}; background: ${background}; color: ${foreground}; }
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
      td, th { overflow-wrap: anywhere; }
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
    </style><style>${stylesheet}</style></head>
    <body><article class="mail-content"${hasTemplate ? " data-mail-template" : ""}>
      <div data-mail-body>${html || '<p class="mail-empty">此邮件没有正文</p>'}</div>
    </article></body></html>`;
}

export function Reader({ id, uiStyle, onReply, renderAttachments, groupPreview, groupNavigation, effectiveFolderId }: {
  id: string | null;
  uiStyle: import("../lib/types").UiStyle;
  onReply: (mode: ReplyMode, message: ReadingMessage) => void;
  renderAttachments?: (id: string) => ReactNode;
  groupPreview?: MessageSummary;
  groupNavigation?: ReactNode;
  effectiveFolderId?: string;
}) {
  const [message, setMessage] = useState<ReadingMessage | null>(null);
  const pendingReply = useRef<ReplyMode | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [lightCanvas, setLightCanvas] = useState(false);
  const [originalFor, setOriginalFor] = useState<EmailAiTicket | null>(null);
  const [invalidTranslation, setInvalidTranslation] = useState<EmailAiTicket | null>(null);
  const [closedSummary, setClosedSummary] = useState<EmailAiTicket | null>(null);
  const bodyId = useId();
  const [frameReady, setFrameReady] = useState(false);
  const [frameBody, setFrameBody] = useState<{ id: string | null; html: string; text: MailBodyText } | null>(null);
  const [showSkeleton, setShowSkeleton] = useState(false);
  const [epoch, setEpoch] = useState(0);
  const token = useRef(0);
  const markReadOnOpen = useRef(true);
  const headerRef = useRef<HTMLElement>(null);
  const bodyStageRef = useRef<HTMLDivElement>(null);
  const animatedHeaderId = useRef<string | null>(null);
  const animatedBodyId = useRef<string | null>(null);
  const accounts = useAppStore((state) => state.accounts);
  const savedImagePreference = useAppStore((state) => state.bootstrap?.preferences.load_remote_images ?? false);
  const setAppError = useAppStore((state) => state.setError);
  const view = useWorkspace((state) => state.view);
  const folderId = useWorkspace((state) => effectiveFolderId ?? state.folderId);
  const folders = useWorkspace((state) => state.folders.folders);
  const archived = folders.some((folder) => folder.id === folderId && (folder.role === "archive" || folder.role === "all"));

  async function refresh(id: string, allowImages: boolean, generation: number, markRead = false) {
    setLoading(true);
    setError("");
    try {
      const result = await command("read_message", { id, loadImages: allowImages });
      if (generation !== token.current) return;
      setMessage(result);
      if (pendingReply.current) { const mode = pendingReply.current; pendingReply.current = null; onReply(mode, result); }
      const shouldMarkRead = markRead && markReadOnOpen.current && !result.headers.is_read;
      if (markRead) markReadOnOpen.current = false;
      if (shouldMarkRead) {
        void command("mutate_messages", { ids: [id], action: { type: "read", value: true } }).catch((reason: Error) => setAppError(reason.message));
        setMessage({ ...result, headers: { ...result.headers, is_read: true } });
      }
    } catch (error) {
      if (generation === token.current) setError((error as Error).message);
    } finally {
      if (generation === token.current) setLoading(false);
    }
  }

  useEffect(() => {
    markReadOnOpen.current = true;
    pendingReply.current = null;
    setLightCanvas(false);
    setFrameReady(false);
    if (!id) { animatedHeaderId.current = null; animatedBodyId.current = null; }
  }, [id]);

  useEffect(() => {
    const generation = ++token.current;
    setMessage(null);
    setError("");
    setLoading(false);
    if (id && native) void refresh(id, false, generation, true);
    return () => { ++token.current; };
  }, [id, epoch, savedImagePreference]);

  const active = message?.headers.id === id ? message : null;
  const activeAccountId = active?.headers.account_id;
  const aliasAddresses = useAppStore((state) => JSON.stringify(
    state.aliases.filter((alias) => alias.account_id === activeAccountId).map(({ id, email }) => [id, email]),
  ));
  useEffect(() => {
    if (!id || !activeAccountId || !native) return;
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
  const shownSummary = summary?.ticket !== closedSummary ? summary : undefined;
  const summaryLabel = shownSummary ? "收起总结" : summary ? "展开总结" : "总结";
  const translated = translation?.status === "success" && translation.output.action === "translate" ? translation.output : undefined;
  const validTranslation = translation?.ticket !== invalidTranslation;
  const completedTranslation = validTranslation && translated?.body_edits.length ? translated : undefined;
  const shownTranslation = validTranslation && translation?.ticket !== originalFor
    ? (translation?.status === "loading" ? translation.translation : completedTranslation)
    : undefined;
  const translateLabel = completedTranslation ? (shownTranslation ? "查看原文" : "查看译文") : "翻译";
  const translationNotice = translation?.status === "success" && !completedTranslation
    ? { ...translation, status: "error" as const, error: "译文与当前邮件排版不匹配，请重试。", retryable: true }
    : translation;
  useEffect(() => {
    if (!active) return;
    const reply = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey || document.querySelector('[role="dialog"]') ||
          (event.target instanceof HTMLElement && event.target.closest("input,textarea,select,[contenteditable]"))) return;
      if (event.key.toLowerCase() === "r") {
        event.preventDefault();
        onReply(event.shiftKey ? "reply_all" : "reply", active);
      }
      if (event.key.toLowerCase() === "e" && !archived) { event.preventDefault(); void changeMail([active.headers.id], { type: "archive" }); }
      if (event.key.toLowerCase() === "s") { event.preventDefault(); const action = { type: "star" as const, value: !active.headers.is_starred }; void changeMail([active.headers.id], action).then((applied) => { if (applied) setMessage((current) => current ? { ...current, headers: { ...current.headers, is_starred: action.value } } : current); }); }
    };
    window.addEventListener("keydown", reply);
    return () => window.removeEventListener("keydown", reply);
  }, [active, onReply, archived]);

  const headers = active?.headers ?? (groupPreview?.id === id ? groupPreview : null);

  useLayoutEffect(() => {
    const header = headerRef.current;
    if (!header || !id || animatedHeaderId.current === id) return;
    animatedHeaderId.current = id;
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    header.getAnimations().forEach((anim) => anim.cancel());
    header.animate(
      [
        { opacity: 0, transform: "translate3d(-14px, 0, 0)" },
        { opacity: 1, transform: "translate3d(0, 0, 0)" },
      ],
      { duration: 210, easing: "cubic-bezier(0.22, 1, 0.36, 1)", fill: "none" },
    );
  }, [id, Boolean(headers)]);

  useLayoutEffect(() => {
    const stage = bodyStageRef.current;
    if (!stage || !id || !active || !frameReady || animatedBodyId.current === id) return;
    animatedBodyId.current = id;
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    stage.getAnimations().forEach((anim) => anim.cancel());
    stage.animate(
      [
        { opacity: 0, transform: "translate3d(0, -12px, 0)" },
        { opacity: 1, transform: "translate3d(0, 0, 0)" },
      ],
      { duration: 240, delay: 45, easing: "cubic-bezier(0.22, 1, 0.36, 1)", fill: "backwards" },
    );
  }, [id, Boolean(active), frameReady]);
  const canvasDark = uiStyle === "obsidian_precision" && !lightCanvas;
  const content = active?.html;
  const stylesheet = active?.stylesheet ?? "";
  const allowRemote = active?.remote_images_allowed === true;
  const html = useMemo(() => content === undefined ? "" : documentHtml(content, stylesheet, uiStyle, lightCanvas, allowRemote), [content, stylesheet, uiStyle, lightCanvas, allowRemote]);
  useLayoutEffect(() => {
    if (!frameBody || frameBody.id !== id || frameBody.html !== html) return;
    if (!frameBody.text.apply(shownTranslation?.body_edits ?? []) && translation) {
      setInvalidTranslation(translation.ticket);
    }
  }, [frameBody, html, id, shownTranslation, translation]);
  useEffect(() => {
    if (!html) { setFrameBody(null); setFrameReady(false); return; }
    setFrameReady(false);
    const fallback = window.setTimeout(() => setFrameReady(true), 180);
    return () => window.clearTimeout(fallback);
  }, [html]);
  useEffect(() => {
    if (active || error || !id) { setShowSkeleton(false); return; }
    const timer = window.setTimeout(() => setShowSkeleton(true), 70);
    return () => window.clearTimeout(timer);
  }, [active, error, id]);
  const account = accounts.find((entry) => entry.id === headers?.account_id);
  const currentFolder = folders.find((entry) => entry.id === folderId);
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

  if (!id) return <main className="reader-pane"><div className="reader-toolbar" data-tauri-drag-region /><div className="empty-state"><span className="empty-icon"><MailOpen size={27} strokeWidth={1.6} /></span><h2>选择一封邮件</h2></div></main>;

  const recipient = active?.headers.to.map((entry) => entry.name || entry.address).join("、");
  const cc = active?.headers.cc.map((entry) => entry.address).join("、");
  const matchedAliases = active?.headers.matched_aliases?.map((alias) => alias.email).join("、");
  const sender = headers?.sender_name || headers?.sender_address || "未知发件人";
  const timestamp = headers ? new Date(headers.date * 1000) : null;
  const locationLabel = currentFolder && (view === "folder" || view === "correspondence") ? folderLabel(currentFolder) : labels[view];
  const tagText = account ? `${account.display_name} · ${locationLabel}` : null;
  const toolbarMeta = active?.headers ?? headers;
  const toolbarId = toolbarMeta?.id ?? id;
  const toolbarRead = toolbarMeta?.is_read ?? true;
  const toolbarStarred = toolbarMeta?.is_starred ?? false;
  return <main className="reader-pane">
    <div className="reader-toolbar" data-tauri-drag-region>
      <div className="reader-replies" role="group" aria-label="回复与转发">
        <button type="button" className="reader-tb-btn primary" aria-label="回复" title="回复（R）" onClick={() => { if (active) onReply("reply", active); else pendingReply.current = "reply"; }}><Reply size={14} /><span>回复</span></button>
        <button type="button" className="reader-tb-btn" aria-label="全部回复" title="全部回复（Shift + R）" onClick={() => { if (active) onReply("reply_all", active); else pendingReply.current = "reply_all"; }}><ReplyAll size={14} /><span>全部回复</span></button>
        <button type="button" className="reader-tb-btn" aria-label="转发" title="转发" onClick={() => { if (active) onReply("forward", active); else pendingReply.current = "forward"; }}><Forward size={14} /><span>转发</span></button>
      </div>
      <div className="reader-options">
        {emailAi.translate && <button
          type="button" className={"reader-tb-btn reader-tb-icon" + (shownTranslation ? " is-active" : "")}
          aria-label={translateLabel} aria-controls={bodyId} disabled={translation?.status === "loading"}
          title={translateLabel}
          onClick={() => {
            if (completedTranslation && translation) setOriginalFor(shownTranslation ? translation.ticket : null);
            else void emailAi.run("translate");
          }}
        >
          {translation?.status === "loading" ? <LoaderCircle size={14} className="animate-spin" aria-hidden="true" /> : <Languages size={14} aria-hidden="true" />}
        </button>}
        {emailAi.summarize && <button
          type="button" className={"reader-tb-btn reader-tb-icon" + (shownSummary ? " is-active" : "")}
          aria-label="总结" aria-expanded={Boolean(shownSummary)}
          title={summaryLabel}
          onClick={() => {
            if (summary) setClosedSummary(shownSummary ? summary.ticket : null);
            else void emailAi.run("summarize");
          }}
        >
          {summary?.status === "loading" ? <LoaderCircle size={14} className="animate-spin" aria-hidden="true" /> : <Sparkles size={14} aria-hidden="true" />}
        </button>}
        <button type="button" className="reader-tb-btn reader-tb-icon" title={archived ? "邮件已归档" : "归档（E）"} aria-label="归档" disabled={archived || !toolbarId} onClick={() => void changeMail([toolbarId], { type: "archive" })}><Archive size={14} /></button>
        <button type="button" className="reader-tb-btn reader-tb-icon" title={toolbarRead ? "标为未读" : "标为已读"} aria-label={toolbarRead ? "标为未读" : "标为已读"} disabled={!toolbarMeta} onClick={() => { const action = { type: "read" as const, value: !toolbarRead }; void changeMail([toolbarId], action).then((applied) => { if (applied) setMessage((current) => current?.headers.id === toolbarId ? { ...current, headers: { ...current.headers, is_read: action.value } } : current); }); }}>{toolbarRead ? <Mail size={14} /> : <MailOpen size={14} />}</button>
        <button type="button" className={"reader-tb-btn reader-tb-icon" + (toolbarStarred ? " is-starred" : "")} title={toolbarStarred ? "取消星标（S）" : "添加星标（S）"} aria-label={toolbarStarred ? "取消星标" : "添加星标"} aria-pressed={toolbarStarred} disabled={!toolbarMeta} onClick={() => { const action = { type: "star" as const, value: !toolbarStarred }; void changeMail([toolbarId], action).then((applied) => { if (applied) setMessage((current) => current?.headers.id === toolbarId ? { ...current, headers: { ...current.headers, is_starred: action.value } } : current); }); }}><Star size={14} fill={toolbarStarred ? "currentColor" : "none"} /></button>
        <button type="button" className="reader-tb-btn reader-tb-icon" title="删除（Delete）" aria-label="删除邮件" disabled={!toolbarId} onClick={() => void changeMail([toolbarId], { type: "delete" })}><Trash2 size={14} /></button>
        {uiStyle === "obsidian_precision" && <button type="button" className={"reader-tb-btn reader-tb-icon" + (lightCanvas ? " is-active" : "")} title="浅色阅读" aria-label="浅色阅读" onClick={() => setLightCanvas(!lightCanvas)} aria-pressed={lightCanvas}><Sun size={14} /></button>}
        <MailActions triggerClassName="reader-tb-btn reader-tb-icon" ids={[toolbarId]} isRead={toolbarRead} isStarred={toolbarStarred} accountId={toolbarMeta?.account_id} effectiveFolderId={effectiveFolderId} disabled={!toolbarMeta} onChanged={(action) => {
          if (action.type !== "read" && action.type !== "star") return;
          const key = action.type === "read" ? "is_read" : "is_starred";
          setMessage((current) => current?.headers.id === toolbarId
            ? { ...current, headers: { ...current.headers, [key]: action.value } }
            : current);
        }} />
      </div>
    </div>
    <div className="reader-sheet">
      {headers && timestamp && <header ref={headerRef} className="reader-header">
        <div className="reader-subject">
          <div className="reader-subject-text">
            <h1>{headers.subject || "无主题"}</h1>
            {shownTranslation?.translated_subject && <p className="reader-subject-translation">{shownTranslation.translated_subject}</p>}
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
            {recipient && <div className="reader-address truncate" title={recipient}>收件人：{recipient}</div>}
            {cc && <div className="reader-address truncate" title={cc}>抄送：{cc}</div>}
            {matchedAliases && <div className="reader-address break-all">收件别名：{matchedAliases}</div>}
          </div>
          <time className="reader-time" dateTime={timestamp.toISOString()}>{timestamp.toLocaleString([], { dateStyle: "medium", timeStyle: "short" })}</time>
        </div>
        {groupNavigation}
        {shownSummary && <EmailAiSummaryCard result={shownSummary} retry={() => void emailAi.run("summarize")} close={() => setClosedSummary(shownSummary.ticket)} />}
      </header>}
      {active ? <>
        {active.remote_images_blocked && <div className="remote-images">
          <Shield size={14} /><span className="flex-1">已拦截远程图片以保护隐私</span>
          <div className="remote-images-actions">
            <button type="button" className="privacy-link" disabled={loading} onClick={() => loadImages(false)}>加载图片</button>
            <button type="button" className="privacy-link" disabled={loading || !active.headers.sender_address} onClick={() => loadImages(true)}>始终信任此发件人</button>
          </div>
        </div>}
        {error && <p role="alert" className="px-6 py-2 text-xs text-destructive">{error}</p>}
        {translationNotice && translationNotice.status !== "success" && <EmailAiTranslationStatus
          result={translationNotice} retry={() => void emailAi.run("translate")} close={() => emailAi.dismiss("translate")} />}
        <div id={bodyId} ref={bodyStageRef} className="mail-frame-stage" data-canvas={canvasDark ? "dark" : "light"}>
          <iframe
            key={id}
            className="mail-frame"
            data-canvas={canvasDark ? "dark" : "light"}
            data-ready={frameReady ? "true" : "false"}
            onLoad={(event) => {
              const body = event.currentTarget.contentDocument?.querySelector("article.mail-content > div[data-mail-body]");
              setFrameBody(body ? { id, html, text: new MailBodyText(body) } : null);
              setFrameReady(true);
            }}
            title={shownTranslation ? "邮件译文" : "邮件正文"}
            // Allow the reader to update text nodes while the document remains script-free.
            sandbox="allow-same-origin allow-popups allow-popups-to-escape-sandbox"
            referrerPolicy="no-referrer"
            srcDoc={html}
          />
        </div>
        {active.headers.has_attachments && renderAttachments?.(active.headers.id)}
      </> : error ? <div className="empty-state" role="alert">
        <p>{error}</p>
        <div className="flex gap-2"><Button variant="outline" size="sm" onClick={() => setEpoch((value) => value + 1)}>重试</Button><Button variant="ghost" size="sm" onClick={() => void command("export_message", { id }).catch((reason: Error) => setAppError(reason.message))}>导出原文</Button></div>
      </div> : <div className={"reader-skeleton" + (showSkeleton ? " is-visible" : "")} role="status" aria-label="正在读取邮件…">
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
  </main>;
}
