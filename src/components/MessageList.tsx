import type { MessageKey } from "../lib/i18n/types";
import { useI18n } from "../lib/i18n";
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type MutableRefObject, type RefObject } from "react";
import { useShallow } from "zustand/react/shallow";
import { useVirtualizer } from "@tanstack/react-virtual";
import { Archive, ArrowLeft, Inbox, Layers2, ListFilter, LoaderCircle, Paperclip, Search, Star, X } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { command, native } from "../lib/ipc";
import { cancelPendingCrossfade, crossfadeSurface } from "../lib/surface-motion";
import type { Account, ContactHistory, CorrespondenceScope, Folder, GroupedMessage, InboxCounts, MailAddress, MailFilter, MailListScope, MailView, MessageGroup, MessageSummary, ReadingMessage, SearchRequest, SelectionScope, SenderSubject, UiStyle } from "../lib/types";
import { folderLabel, viewLabel, useWorkspace } from "../store";
import { changeMail, MailActions } from "./MailActions";
import { MessageAttachments } from "./Attachments";
import { Reader, type ReplyMode } from "./Reader";
import { ReaderGroup } from "./ReaderGroup";
import { SearchFilterBar } from "./SearchFilterBar";
import { Button } from "./ui/button";
import { senderAvatar } from "../lib/avatar";

const PAGE_SIZE = 100;
const ROW_HEIGHT = 88;
const PREFETCH_MARGIN = 25;
const SCROLL_IDLE_MS = 180;
const filters: { id: MailFilter; label: MessageKey }[] = [
  { id: "all", label: "mail.all" }, { id: "unread", label: "mail.unread" }, { id: "starred", label: "mail.starred" },
];
const directionLabels = { received: "mail.received", sent: "mail.sent" } as const;

const renderMessageAttachments = (id: string) => <MessageAttachments key={id} messageId={id} />;

function useContactHistory(contactId: string | undefined, revision: number, contactRevision: number) {
  const [retry, setRetry] = useState(0);
  const [result, setResult] = useState<{ id: string; history?: ContactHistory; error?: string } | null>(null);
  useEffect(() => {
    if (!native || !contactId) return;
    let live = true;
    void command("get_contact_history", { contactId })
      .then((history) => { if (live) setResult({ id: contactId, history }); })
      .catch((error: Error) => { if (live) setResult({ id: contactId, error: error.message }); });
    return () => { live = false; };
  }, [contactId, revision, contactRevision, retry]);
  const current = result?.id === contactId ? result : null;
  return { ...current, reload: () => setRetry((value) => value + 1) };
}

function useInboxCounts(enabled: boolean, folderId: string | null, revision: number) {
  const [result, setResult] = useState<{ folderId: string | null; counts: InboxCounts } | null>(null);
  useEffect(() => {
    if (!native || !enabled) return;
    let current = true;
    void command("get_inbox_counts", { folderId: folderId ?? undefined }).then((counts) => {
      if (current) setResult({ folderId, counts });
    }).catch(() => { if (current) setResult(null); });
    return () => { current = false; };
  }, [enabled, folderId, revision]);
  return enabled && result?.folderId === folderId ? result.counts : null;
}

interface Page {
  rows: GroupedMessage[];
  snippets: Record<string, string>;
  next: number | null;
  note: string | null;
  indexing: boolean;
}

const emptyPage: Page = { rows: [], snippets: {}, next: null, note: null, indexing: false };

interface MailScope {
  view: MailView | "correspondence";
  folderId: string | null;
  filter: MailFilter;
  query: string;
  correspondence?: CorrespondenceScope;
}

function mailboxFilters(view: MailView, { folderId, filter }: MailScope, retainedReadIds: string[], group?: SenderSubject): MailListScope {
  return {
    view, folder_id: folderId ?? undefined, filter, retained_read_ids: retainedReadIds,
    group: group && { sender_address: group.sender_address, subject: group.subject },
  };
}

function searchFilters({ view, folderId, filter, query, correspondence }: MailScope, retainedReadIds: string[]): SearchRequest {
  if (correspondence) return { query, correspondence: filterCorrespondence(correspondence, filter, retainedReadIds) };
  return {
    query, folder_id: folderId ?? undefined, unread_only: filter === "unread",
    retained_read_ids: retainedReadIds, starred_only: filter === "starred" || view === "starred",
  };
}

function filterCorrespondence(scope: CorrespondenceScope, filter: MailFilter, retainedReadIds: string[]): CorrespondenceScope {
  return filter === "unread" ? { ...scope, unread_only: true, retained_read_ids: retainedReadIds } : scope;
}

function useMessages(
  { view, folderId, filter, query, correspondence }: MailScope,
  revision: number | string,
  openedUnreadIds: Set<string>,
  beforeRefresh?: (rows: GroupedMessage[]) => void,
  { grouped = false, group, enabled = true, isScrollingRef, getScrollTop }: {
    grouped?: boolean;
    group?: SenderSubject;
    enabled?: boolean;
    isScrollingRef?: RefObject<boolean>;
    getScrollTop?: () => number;
  } = {},
) {
  const key = JSON.stringify([view, folderId, filter, query, correspondence, grouped, group]);
  const [result, setResult] = useState({ key, page: emptyPage });
  const [loading, setLoading] = useState(native);
  const [error, setError] = useState<string | null>(null);
  const refresh = useRef<() => void>(null);
  const more = useRef<() => void>(null);
  const deferredRefresh = useRef(false);
  const page = enabled && result.key === key ? result.page : emptyPage;

  useEffect(() => {
    if (!native || !enabled) return;
    let disposed = false;
    let started = false;
    let busy = false;
    let refreshQueued = false;
    let current = emptyPage;
    let loadedThrough = PAGE_SIZE;
    deferredRefresh.current = false;
    const scope = { view, folderId, filter, query, correspondence };

    async function readPage(offset: number, limit: number, retainedReadIds: string[]): Promise<Page> {
      if (query) {
        const search = await command("search_rows", { request: {
          ...searchFilters(scope, retainedReadIds), offset, limit,
        } });
        return {
          rows: search.messages, snippets: search.snippets,
          next: offset + limit < search.total ? offset + limit : null,
          note: search.indexing_error, indexing: search.rebuilding,
        };
      }
      if (view === "correspondence") {
        if (!correspondence) return emptyPage;
        const rows = await command("list_contact_messages", { scope: filterCorrespondence(correspondence, filter, retainedReadIds), offset, limit });
        return { ...emptyPage, rows, next: rows.length === limit ? offset + limit : null };
      }
      const request = { ...mailboxFilters(view, scope, retainedReadIds, group), offset, limit };
      const rows = grouped ? await command("list_message_groups", { request }) : await command("list_messages", { request });
      return { ...emptyPage, rows, next: rows.length === limit ? offset + limit : null };
    }

    async function load(append: boolean) {
      const start = append ? current.next : 0;
      if (disposed || busy || start === null) return;
      busy = true;
      if (append || !current.rows.length) setLoading(true);
      if (!append && loadedThrough > PAGE_SIZE && getScrollTop) {
        const visibleEnd = Math.ceil((getScrollTop() + 1200) / ROW_HEIGHT);
        const desired = Math.max(PAGE_SIZE, Math.ceil(visibleEnd / PAGE_SIZE) * PAGE_SIZE);
        if (desired < loadedThrough) loadedThrough = desired;
      }
      const end = append ? start + PAGE_SIZE : loadedThrough;
      const rows = append ? [...current.rows] : [];
      const snippets = append ? { ...current.snippets } : {};
      const seen = new Set(rows.map(listRowId));
      const retainedReadIds = [...openedUnreadIds];
      try {
        let offset = start;
        let chunk: Page;
        do {
          chunk = await readPage(offset, Math.min(2 * PAGE_SIZE, end - offset), retainedReadIds);
          if (disposed) return;
          if (openedUnreadIds.size !== retainedReadIds.length) {
            refreshQueued = true;
            return;
          }
          for (const row of chunk.rows) {
            const id = listRowId(row);
            if (seen.has(id)) continue;
            seen.add(id);
            rows.push(row);
          }
          Object.assign(snippets, chunk.snippets);
          offset = chunk.next ?? end;
        } while (offset < end);
        if (!append) beforeRefresh?.(current.rows);
        current = { ...chunk, rows, snippets };
        loadedThrough = end;
        setResult({ key, page: current });
        setError(null);
      } catch (caught) {
        if (!disposed) setError((caught as Error).message);
      } finally {
        if (!disposed) {
          busy = false;
          setLoading(false);
          if (refreshQueued) {
            refreshQueued = false;
            void load(false);
          }
        }
      }
    }

    refresh.current = () => {
      if (!started) return;
      if (busy) refreshQueued = true;
      else void load(false);
    };
    more.current = () => { void load(true); };
    setResult({ key, page: emptyPage });
    setError(null);
    setLoading(true);
    const timer = window.setTimeout(() => {
      started = true;
      void load(false);
    }, query ? 200 : 0);
    return () => {
      disposed = true;
      deferredRefresh.current = false;
      window.clearTimeout(timer);
      refresh.current = null;
      more.current = null;
    };
  }, [beforeRefresh, correspondence, enabled, filter, folderId, getScrollTop, group, grouped, key, openedUnreadIds, query, view]);

  useEffect(() => {
    if (isScrollingRef?.current) {
      deferredRefresh.current = true;
      return;
    }
    deferredRefresh.current = false;
    refresh.current?.();
  }, [revision, isScrollingRef]);

  useEffect(() => {
    if (!page.indexing || loading || error) return;
    const timer = window.setTimeout(() => {
      if (isScrollingRef?.current) deferredRefresh.current = true;
      else refresh.current?.();
    }, 700);
    return () => window.clearTimeout(timer);
  }, [page, loading, error, isScrollingRef]);

  const flushDeferredRefresh = useCallback(() => {
    if (!deferredRefresh.current) return;
    deferredRefresh.current = false;
    refresh.current?.();
  }, []);

  return {
    page,
    loading: native && enabled && (loading || result.key !== key),
    error: enabled && result.key === key ? error : null,
    key,
    more,
    refresh,
    flushDeferredRefresh,
  };
}

function messageGroupId({ sender_address, subject }: SenderSubject) {
  return "group:" + JSON.stringify([sender_address, subject]);
}

function listRowId(row: GroupedMessage) {
  return row.group ? messageGroupId(row.group) : row.id;
}

const DATE_OPTS_THIS_YEAR: Intl.DateTimeFormatOptions = { month: "numeric", day: "numeric" };
const DATE_OPTS_OTHER_YEAR: Intl.DateTimeFormatOptions = { month: "numeric", day: "numeric", year: "numeric" };

function dateLabel(date: Date, today: Date, { formatRelativeDate, formatTime }: ReturnType<typeof useI18n>) {
  const sameYear = date.getFullYear() === today.getFullYear();
  if (sameYear && date.getMonth() === today.getMonth() && date.getDate() === today.getDate()) {
    return formatTime(date);
  }
  return formatRelativeDate(date, today, sameYear ? DATE_OPTS_THIS_YEAR : DATE_OPTS_OTHER_YEAR);
}

const HTML_ENTITIES: Record<string, string> = {
  amp: "&",
  lt: "<",
  gt: ">",
  quot: '"',
  apos: "'",
  nbsp: "\u00a0",
};

function decodeHtmlEntities(text: string): string {
  if (!text.includes("&")) return text;
  return text.replace(/&(#x[0-9a-fA-F]+|#[0-9]+|[a-zA-Z]+);/g, (match, entity: string) => {
    if (entity[0] === "#") {
      const code = entity[1] === "x" || entity[1] === "X"
        ? Number.parseInt(entity.slice(2), 16)
        : Number.parseInt(entity.slice(1), 10);
      if (Number.isFinite(code) && code >= 0 && code <= 0x10ffff) {
        try { return String.fromCodePoint(code); } catch { return match; }
      }
      return match;
    }
    return HTML_ENTITIES[entity.toLowerCase()] ?? match;
  });
}

const Snippet = memo(function Snippet({ html }: { html: string }) {
  return html.split(/(<b>.*?<\/b>)/g).map((part, index) => {
    const mark = part.startsWith("<b>");
    const text = decodeHtmlEntities(mark ? part.slice(3, -4) : part);
    return mark ? <mark key={index}>{text}</mark> : text;
  });
});

interface MessageGroupRowItemProps {
  row: GroupedMessage;
  group: MessageGroup;
  rowId: string;
  start: number;
  size: number;
  active: boolean;
  checked: boolean;
  partial: boolean;
  selectionBusy: boolean;
  showAvatars: boolean;
  uiStyle: UiStyle;
  account: Account | undefined;
  today: Date;
  i18n: ReturnType<typeof useI18n>;
  onOpen: (row: GroupedMessage) => void;
  onToggleGroup: (rowId: string, group: MessageGroup, checked: boolean) => void;
}

const MessageGroupRowItem = memo(function MessageGroupRowItem({
  row, group, rowId, start, size, active, checked, partial, selectionBusy, showAvatars, uiStyle, account, today, i18n, onOpen, onToggleGroup,
}: MessageGroupRowItemProps) {
  const { t, plural, formatNumber: formatCount } = i18n;
  const countLabel = formatCount(group.count);
  const countDescription = plural(group.count, "mail.messageCountOne", "mail.messageCount", { count: countLabel });
  const countId = "message-group-count-" + row.id;
  const date = new Date(row.date * 1000);
  const avatar = showAvatars ? senderAvatar(row.sender_address, row.sender_name, uiStyle) : null;
  return <div className="virtual-row" style={{ height: size, transform: "translateY(" + start + "px)" }}>
    <article className={"message-row message-group" + (group.unread ? " unread" : "") + (active ? " active" : "") + (checked || partial ? " checked" : "")}>
      <div className="message-select">
        {group.unread > 0 && <span className="unread-dot" role="img" aria-label={t("mail.groupUnread", { count: formatCount(group.unread) })} />}
        <input type="checkbox" aria-label={t("mail.selectGroup", { subject: row.subject || t("common.noSubject"), countDescription })}
          checked={checked} disabled={selectionBusy} ref={(input) => { if (input) input.indeterminate = partial; }}
          onChange={() => onToggleGroup(rowId, group, checked)} />
      </div>
      <button type="button" className="message-open" aria-current={active ? "true" : undefined} aria-describedby={countId} onClick={() => onOpen(row)}>
        {avatar && <span className="sender-avatar message-avatar" aria-hidden="true" style={{ background: avatar.background, color: avatar.color }}>{avatar.initial}</span>}
        <span className="message-row-content">
          <span className="message-row-top">
            <span className="message-sender-group">
              <span className="message-sender truncate" title={row.sender_address}>{row.sender_name || row.sender_address || t("mail.unknownSender")}</span>
              <span className="message-group-count" aria-hidden="true">{countLabel}</span>
            </span>
            <span id={countId} hidden>{countDescription}</span>
            {row.has_attachments && <Paperclip size={13} role="img" aria-label={t("mail.hasAttachments")} />}
            <time dateTime={date.toISOString()}>{dateLabel(date, today, i18n)}</time>
          </span>
          <span className="message-subject truncate">{row.subject || t("common.noSubject")}</span>
          <span className="message-preview">
            <span className="message-preview-text truncate">{row.preview}</span>
            {account && <span className="account-badge" title={account.email}><span className="account-dot" style={{ background: account.color }} /><span className="truncate">{account.display_name}</span></span>}
          </span>
        </span>
      </button>
      <span className="group-row-icon" aria-hidden="true" title={countDescription}><Layers2 size={14} /></span>
    </article>
  </div>;
});

interface MessageRowItemProps {
  row: GroupedMessage;
  start: number;
  size: number;
  active: boolean;
  checked: boolean;
  selectionBusy: boolean;
  showAvatars: boolean;
  uiStyle: UiStyle;
  account: Account | undefined;
  snippet: string | undefined;
  correspondence: boolean;
  locationLabel: string | null;
  today: Date;
  i18n: ReturnType<typeof useI18n>;
  onOpen: (row: GroupedMessage) => void;
  onToggleSelection: (row: MessageSummary) => void;
  onContextMenu: (row: MessageSummary, start: number) => void;
}

const MessageRowItem = memo(function MessageRowItem({
  row, start, size, active, checked, selectionBusy, showAvatars, uiStyle, account, snippet, correspondence, locationLabel, today, i18n, onOpen, onToggleSelection, onContextMenu,
}: MessageRowItemProps) {
  const { t } = i18n;
  const date = new Date(row.date * 1000);
  const avatar = showAvatars ? senderAvatar(row.sender_address, row.sender_name, uiStyle) : null;
  return <div className="virtual-row" style={{ height: size, transform: "translateY(" + start + "px)" }}>
    <article
      className={"message-row" + (active ? " active" : "") + (checked ? " checked" : "") + (row.is_read ? "" : " unread")}
      onContextMenu={(event) => { event.preventDefault(); onContextMenu(row, start); }}
    >
      <div className="message-select">
        {!row.is_read && <span className="unread-dot" role="img" aria-label={t("mail.unread")} />}
        <input type="checkbox" aria-label={t("mail.selectMessage", { subject: row.subject || t("common.noSubject") })} checked={checked} disabled={selectionBusy} onChange={() => onToggleSelection(row)} />
      </div>
      <button type="button" className="message-open" aria-current={active ? "true" : undefined} onClick={() => onOpen(row)}>
        {avatar && <span className="sender-avatar message-avatar" aria-hidden="true" style={{ background: avatar.background, color: avatar.color }}>{avatar.initial}</span>}
        <span className="message-row-content"><span className="message-row-top">
          <span className="message-sender truncate">{row.sender_name || row.sender_address || t("mail.unknownSender")}</span>
          {row.has_attachments && <Paperclip size={13} role="img" aria-label={t("mail.hasAttachments")} />}
          <time dateTime={date.toISOString()}>{dateLabel(date, today, i18n)}</time>
        </span>
        <span className="message-subject truncate">{row.subject || t("common.noSubject")}</span>
        <span className="message-preview">
          {correspondence && <span className="correspondence-location truncate" title={[account?.email, locationLabel].filter(Boolean).join(" · ")}>
            {account && <span className="account-dot" style={{ background: account.color }} aria-hidden="true" />}
            {[account?.display_name || account?.email, locationLabel].filter(Boolean).join(" · ")}
          </span>}
          <span className="message-preview-text truncate">{snippet ? <Snippet html={snippet} /> : row.preview}</span>
          {!correspondence && account && <span className="account-badge" title={account.email}><span className="account-dot" style={{ background: account.color }} /><span className="truncate">{account.display_name}</span></span>}
        </span></span>
      </button>
      <button type="button" className={"star-button" + (row.is_starred ? " starred" : "")} aria-label={row.is_starred ? t("mail.unstar") : t("mail.star")} aria-pressed={row.is_starred} onClick={() => void changeMail([row.id], { type: "star", value: !row.is_starred })}><Star size={14} fill={row.is_starred ? "currentColor" : "none"} /></button>
    </article>
  </div>;
});

interface MessageListScrollerProps {
  listKey: string;
  rows: GroupedMessage[];
  snippets: Record<string, string>;
  hasMore: boolean;
  loading: boolean;
  error: string | null;
  activeGroupId: string | null;
  selectedMessageId: string | null;
  selectedIds: ReadonlySet<string>;
  selectedGroupSizes: ReadonlyMap<string, number>;
  selectionBusy: boolean;
  showAvatars: boolean;
  uiStyle: UiStyle;
  correspondence: boolean;
  accountById: ReadonlyMap<string, Account>;
  folderById: ReadonlyMap<string, Folder>;
  scrollerRef: RefObject<HTMLDivElement | null>;
  scrollingRef: MutableRefObject<boolean>;
  scrollAnchorRef: MutableRefObject<{ ids: string[]; offset: number } | null>;
  onOpenRow: (row: GroupedMessage) => void;
  onToggleSelection: (row: MessageSummary) => void;
  onToggleGroup: (rowId: string, group: MessageGroup, checked: boolean) => void;
  onLoadMore: () => void;
  onScrollIdle: () => void;
}

const MessageListScroller = memo(function MessageListScroller({
  listKey, rows, snippets, hasMore, loading, error, activeGroupId, selectedMessageId, selectedIds, selectedGroupSizes,
  selectionBusy, showAvatars, uiStyle, correspondence, accountById, folderById,
  scrollerRef, scrollingRef, scrollAnchorRef, onOpenRow, onToggleSelection, onToggleGroup, onLoadMore, onScrollIdle,
}: MessageListScrollerProps) {
  const i18n = useI18n();
  const { t, language } = i18n;
  const [contextMenu, setContextMenu] = useState<{ row: MessageSummary; start: number } | null>(null);
  const scrollIdleTimer = useRef<number | undefined>(undefined);
  const itemKey = useCallback((index: number) => listRowId(rows[index]), [rows]);
  const virtual = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollerRef.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: 8,
    getItemKey: itemKey,
  });
  const items = virtual.getVirtualItems();
  const atEnd = (items.at(-1)?.index ?? -1) >= rows.length - PREFETCH_MARGIN && rows.length > 0;

  const now = new Date();
  const todayStartMs = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  const today = useMemo(() => new Date(todayStartMs), [todayStartMs]);

  const handleContextMenu = useCallback((row: MessageSummary, start: number) => {
    setContextMenu({ row, start });
  }, []);

  const handleScroll = useCallback(() => {
    scrollingRef.current = true;
    window.clearTimeout(scrollIdleTimer.current);
    scrollIdleTimer.current = window.setTimeout(() => {
      scrollingRef.current = false;
      onScrollIdle();
    }, SCROLL_IDLE_MS);
  }, [scrollingRef, onScrollIdle]);

  useEffect(() => () => {
    window.clearTimeout(scrollIdleTimer.current);
    scrollingRef.current = false;
  }, [scrollingRef]);

  useLayoutEffect(() => {
    scrollAnchorRef.current = null;
    window.clearTimeout(scrollIdleTimer.current);
    scrollingRef.current = false;
    setContextMenu(null);
    if (scrollerRef.current) scrollerRef.current.scrollTop = 0;
  }, [listKey, scrollAnchorRef, scrollerRef, scrollingRef]);

  const rowIndexById = useMemo(() => {
    const map = new Map<string, number>();
    for (let i = 0; i < rows.length; i++) {
      const row = rows[i];
      map.set(listRowId(row), i);
      if (row.group) map.set(row.id, i);
    }
    return map;
  }, [rows]);

  useLayoutEffect(() => {
    const anchor = scrollAnchorRef.current;
    scrollAnchorRef.current = null;
    if (!anchor || !scrollerRef.current) return;
    for (const id of anchor.ids) {
      const index = rowIndexById.get(id);
      if (index === undefined) continue;
      scrollerRef.current.scrollTop = index * ROW_HEIGHT + anchor.offset;
      break;
    }
  }, [rowIndexById, scrollAnchorRef, scrollerRef]);

  useEffect(() => {
    if (atEnd && hasMore && !loading && !error) onLoadMore();
  }, [atEnd, hasMore, loading, error, onLoadMore]);

  const keyNavRef = useRef({ rows, rowIndexById, activeGroupId, selectedMessageId, onOpenRow, virtual });
  keyNavRef.current = { rows, rowIndexById, activeGroupId, selectedMessageId, onOpenRow, virtual };

  useEffect(() => {
    const handle = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey || document.querySelector('[role="dialog"]') ||
          (event.target instanceof HTMLElement && event.target.closest("input, textarea, select, button:not(.message-open), [contenteditable]"))) return;
      if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
      const state = keyNavRef.current;
      if (!state.rows.length) return;
      const keyId = state.activeGroupId ?? state.selectedMessageId;
      const current = keyId !== null ? (state.rowIndexById.get(keyId) ?? -1) : -1;
      const next = Math.max(0, Math.min(state.rows.length - 1, current + (event.key === "ArrowDown" ? 1 : -1)));
      event.preventDefault();
      state.onOpenRow(state.rows[next]);
      scrollerRef.current?.focus({ preventScroll: true });
      state.virtual.scrollToIndex(next, { align: "auto" });
    };
    window.addEventListener("keydown", handle);
    return () => window.removeEventListener("keydown", handle);
  }, [scrollerRef]);

  const contextMenuIndex = contextMenu ? rowIndexById.get(contextMenu.row.id) : undefined;
  const contextMenuRow = contextMenu
    ? ((contextMenuIndex !== undefined && !rows[contextMenuIndex]?.group ? rows[contextMenuIndex] : null) ?? contextMenu.row)
    : null;

  return <div ref={scrollerRef} className="message-scroll" hidden={rows.length === 0} tabIndex={0} aria-label={t("mail.list")} onScroll={handleScroll}>
    <div className="relative w-full" style={{ height: virtual.getTotalSize() }}>
      {items.map((item) => {
        const row = rows[item.index];
        if (row.group) {
          const id = listRowId(row);
          const group = row.group;
          const active = id === activeGroupId || selectedMessageId === row.id;
          const selectedCount = selectedGroupSizes.get(id) ?? 0;
          const checked = selectedCount >= group.count;
          const partial = selectedCount > 0 && !checked;
          return <MessageGroupRowItem
            key={id}
            row={row}
            group={group}
            rowId={id}
            start={item.start}
            size={item.size}
            active={active}
            checked={checked}
            partial={partial}
            selectionBusy={selectionBusy}
            showAvatars={showAvatars}
            uiStyle={uiStyle}
            account={accountById.get(row.account_id)}
            today={today}
            i18n={i18n}
            onOpen={onOpenRow}
            onToggleGroup={onToggleGroup}
          />;
        }
        const location = correspondence && row.folder_id ? folderById.get(row.folder_id) : undefined;
        const locationLabel = location ? folderLabel(location, language) : null;
        return <MessageRowItem
          key={row.id}
          row={row}
          start={item.start}
          size={item.size}
          active={selectedMessageId === row.id}
          checked={selectedIds.has(row.id)}
          selectionBusy={selectionBusy}
          showAvatars={showAvatars}
          uiStyle={uiStyle}
          account={accountById.get(row.account_id)}
          snippet={snippets[row.id]}
          correspondence={correspondence}
          locationLabel={locationLabel}
          today={today}
          i18n={i18n}
          onOpen={onOpenRow}
          onToggleSelection={onToggleSelection}
          onContextMenu={handleContextMenu}
        />;
      })}
      {contextMenu && contextMenuRow && <div className="absolute right-1 z-10" style={{ top: contextMenu.start + 4 }}>
        <MailActions
          ids={[contextMenuRow.id]}
          isRead={contextMenuRow.is_read}
          isStarred={contextMenuRow.is_starred}
          accountId={contextMenuRow.account_id}
          effectiveFolderId={contextMenuRow.folder_id}
          open
          onOpenChange={(open) => { if (!open) setContextMenu(null); }}
        />
      </div>}
    </div>
    {loading && rows.length > 0 && <p className="p-3 text-center text-xs text-muted-foreground">{t("common.loading")}</p>}
  </div>;
});

export const MailboxPanes = memo(function MailboxPanes({ view, width, searchInput, extra, divider, uiStyle, onReply, onCompose }: {
  view: MailScope["view"];
  width: number;
  searchInput: RefObject<HTMLInputElement | null>;
  extra?: React.ReactNode;
  divider: React.ReactNode;
  uiStyle: UiStyle;
  onReply: (mode: ReplyMode, message: ReadingMessage) => void;
  onCompose?: (recipient: MailAddress) => void;
}) {
  const i18n = useI18n();
  const { t, language, plural, formatNumber: formatCount } = i18n;
  const { folders, folderId, filter, setFilter, search, setSearch, revision, contactRevision, selectedMessageId, selectMessage, selection, setSelection, toggleSelection, clearSelection, correspondence: contactScope, setCorrespondenceDirection, setView } = useWorkspace(useShallow((state) => ({
    folders: state.folders,
    folderId: state.folderId,
    filter: state.filter,
    setFilter: state.setFilter,
    search: state.search,
    setSearch: state.setSearch,
    revision: state.revision,
    contactRevision: state.contactRevision,
    selectedMessageId: state.selectedMessageId,
    selectMessage: state.selectMessage,
    selection: state.selection,
    setSelection: state.setSelection,
    toggleSelection: state.toggleSelection,
    clearSelection: state.clearSelection,
    correspondence: state.correspondence,
    setCorrespondenceDirection: state.setCorrespondenceDirection,
    setView: state.setView,
  })));
  const { accounts, setAccountForm } = useAppStore(useShallow((state) => ({
    accounts: state.accounts,
    setAccountForm: state.setAccountForm,
  })));
  const showAvatars = useAppStore((state) => state.preferences.show_list_avatars);
  const query = search.trim();
  const correspondence = view === "correspondence" ? contactScope ?? undefined : undefined;
  const grouped = useAppStore((state) => state.preferences.group_matching_messages) && !query && view !== "correspondence";
  const accountById = useMemo(() => new Map(accounts.map((entry) => [entry.id, entry])), [accounts]);
  const folderById = useMemo(() => new Map(folders.folders.map((entry) => [entry.id, entry])), [folders.folders]);
  const folder = folderId ? folderById.get(folderId) : undefined;
  const isInbox = view === "inbox" || (view === "folder" && folder?.role === "inbox");
  const scope = { view, folderId, filter, query, correspondence };
  const scopeKey = JSON.stringify([view, folderId, filter, query, correspondence]);
  const openedUnreadIds = useMemo(() => new Set<string>(), [scopeKey]);
  const pendingSelection = useRef<symbol | null>(null);
  const [selecting, setSelecting] = useState(false);
  const [markingRead, setMarkingRead] = useState(false);
  const [filtersOpen, setFiltersOpen] = useState(false);
  const searchControlRef = useRef<HTMLDivElement>(null);
  const selectionBusy = selecting || markingRead;
  const [readerGroup, setReaderGroup] = useState<{ listKey: string; group: MessageGroup; message: MessageSummary } | null>(null);
  const [previewRow, setPreviewRow] = useState<MessageSummary | null>(null);
  const { history, error: historyError, reload: reloadHistory } = useContactHistory(correspondence?.contact_id, revision, contactRevision);
  const messageRevision = correspondence ? revision + ":" + contactRevision : revision;
  const inboxCounts = useInboxCounts(isInbox, view === "folder" ? folderId : null, revision);
  const counts = query ? null : inboxCounts;
  const scroller = useRef<HTMLDivElement>(null);
  const scrolling = useRef(false);
  const scrollAnchor = useRef<{ ids: string[]; offset: number } | null>(null);
  const getScrollTop = useCallback(() => scroller.current?.scrollTop ?? 0, []);
  useEffect(() => {
    if (!filtersOpen) return;
    const close = (event: PointerEvent) => {
      if (event.target instanceof Node && !searchControlRef.current?.contains(event.target)) setFiltersOpen(false);
    };
    document.addEventListener("pointerdown", close);
    return () => document.removeEventListener("pointerdown", close);
  }, [filtersOpen]);
  useEffect(() => {
    setFiltersOpen(false);
  }, [view, folderId, contactScope?.contact_id]);
  const captureScroll = useCallback((rows: GroupedMessage[]) => {
    const top = scroller.current?.scrollTop ?? 0;
    const index = Math.floor(top / ROW_HEIGHT);
    scrollAnchor.current = top > 0 && rows[index]
      ? { ids: rows.slice(index, index + 10).map(listRowId), offset: top % ROW_HEIGHT }
      : null;
  }, []);
  const { page, loading, error, key, more, refresh, flushDeferredRefresh } = useMessages(scope, messageRevision, openedUnreadIds, captureScroll, { grouped, isScrollingRef: scrolling, getScrollTop });
  const activeGroup = readerGroup?.listKey === key && readerGroup.message.id === selectedMessageId ? readerGroup : null;
  const group = activeGroup?.group;
  const activeGroupId = group ? messageGroupId(group) : null;
  const members = useMessages(scope, revision, openedUnreadIds, undefined, { group, enabled: !!group });
  const currentGroup = activeGroupId ? page.rows.find((row) => listRowId(row) === activeGroupId)?.group : undefined;
  const memberRows = members.page.rows;
  const readingFolderId = correspondence
    ? (page.rows.find((row) => row.id === selectedMessageId) ?? (previewRow?.id === selectedMessageId ? previewRow : null))?.folder_id
    : undefined;
  const groupCount = currentGroup?.count ?? (group && !members.loading && !members.error && members.page.next === null
    ? memberRows.length : group?.count ?? 0);
  const groupUnread = currentGroup?.unread ?? memberRows.reduce((total, row) => total + (row.is_read ? 0 : 1), 0);
  const openRow = useCallback((row: MessageSummary, group: typeof readerGroup) => {
    const update = () => {
      setPreviewRow(row);
      setReaderGroup(group);
      if (filter === "unread" && !row.is_read) openedUnreadIds.add(row.id);
      selectMessage(row.id);
    };
    if (useWorkspace.getState().selectedMessageId === row.id) update();
    else crossfadeSurface("reader", update, "mail");
  }, [filter, openedUnreadIds, selectMessage]);
  const activeGroupIdRef = useRef(activeGroupId);
  activeGroupIdRef.current = activeGroupId;
  const openListRow = useCallback((row: GroupedMessage) => {
    if (row.group && listRowId(row) === activeGroupIdRef.current) {
      cancelPendingCrossfade("reader");
      return;
    }
    openRow(row, row.group ? { listKey: key, group: row.group, message: row } : null);
  }, [key, openRow]);
  const openMember = useCallback((row: MessageSummary) => {
    if (!activeGroup) return;
    openRow(row, { ...activeGroup, message: row });
  }, [activeGroup, openRow]);

  useLayoutEffect(() => {
    setReaderGroup(null);
    clearSelection();
    setSelecting(false);
    return () => { pendingSelection.current = null; };
  }, [key, clearSelection]);

  const { selectedIds, selectedGroupSizes } = useMemo(() => {
    const selectedIds = new Set<string>();
    const selectedGroupSizes = new Map<string, number>();
    for (const message of selection) {
      selectedIds.add(message.id);
      if (message.group_key) {
        const id = messageGroupId(message.group_key);
        selectedGroupSizes.set(id, (selectedGroupSizes.get(id) ?? 0) + 1);
      }
    }
    return { selectedIds, selectedGroupSizes };
  }, [selection]);
  const selected = useMemo(() => {
    if (!selection.length) return selection;
    const latest = new Map<string, MessageSummary>();
    for (const row of page.rows) if (selectedIds.has(row.id)) latest.set(row.id, row);
    for (const row of memberRows) if (selectedIds.has(row.id)) latest.set(row.id, row);
    return selection.map((message) => latest.get(message.id) ?? message);
  }, [page.rows, memberRows, selectedIds, selection]);
  const allRead = selected.every((row) => row.is_read);
  const selectedAccount = selected.length && selected.every((row) => row.account_id === selected[0].account_id) ? selected[0].account_id : undefined;
  const actionIds = useMemo(() => Array.from(selectedIds), [selectedIds]);

  async function selectMatchingMessages(group?: SenderSubject) {
    if (pendingSelection.current || markingRead || (view === "correspondence" && !correspondence)) return;
    const request = Symbol();
    const previous = useWorkspace.getState().selection;
    pendingSelection.current = request;
    setSelecting(true);
    try {
      const retained = Array.from(openedUnreadIds);
      let target: SelectionScope;
      if (query) target = { type: "search", ...searchFilters(scope, retained) };
      else if (correspondence) target = { type: "correspondence", ...filterCorrespondence(correspondence, filter, retained) };
      else if (view !== "correspondence") target = { type: "mailbox", ...mailboxFilters(view, scope, retained, group) };
      else return;
      const matches = await command("list_selectable_messages", { scope: target });
      if (pendingSelection.current !== request || useWorkspace.getState().selection !== previous) return;
      if (!group) {
        setSelection(matches);
        return;
      }
      const messages = new Map(previous.map((message) => [message.id, message]));
      for (const message of matches) messages.set(message.id, message);
      setSelection(Array.from(messages.values()));
    } catch (error) {
      if (pendingSelection.current === request) useAppStore.getState().setError((error as Error).message);
    } finally {
      if (pendingSelection.current === request) {
        pendingSelection.current = null;
        setSelecting(false);
      }
    }
  }
  const selectMatchingMessagesRef = useRef(selectMatchingMessages);
  selectMatchingMessagesRef.current = selectMatchingMessages;

  const handleToggleGroup = useCallback((id: string, targetGroup: MessageGroup, checked: boolean) => {
    if (checked) {
      const current = useWorkspace.getState().selection;
      setSelection(current.filter((message) => !message.group_key || messageGroupId(message.group_key) !== id));
    } else {
      void selectMatchingMessagesRef.current(targetGroup);
    }
  }, [setSelection]);

  const handleLoadMore = useCallback(() => {
    more.current?.();
  }, [more]);

  const markGroupRead = useCallback(async () => {
    if (!group || view === "correspondence") return false;
    try {
      const target: SelectionScope = {
        type: "mailbox",
        ...mailboxFilters(view, { view, folderId, filter, query, correspondence }, Array.from(openedUnreadIds), group),
      };
      const matches = await command("list_selectable_messages", { scope: target });
      const ids = matches.filter((message) => !message.is_read).map((message) => message.id);
      if (!ids.length) {
        useWorkspace.getState().invalidate();
        return false;
      }
      if (filter === "unread") {
        for (const id of ids) openedUnreadIds.add(id);
      }
      return await changeMail(ids, { type: "read", value: true });
    } catch (error) {
      useAppStore.getState().setError((error as Error).message);
      return false;
    }
  }, [correspondence, filter, folderId, group, openedUnreadIds, query, view]);

  const groupNavigation = useMemo(() => (
    activeGroupId && groupCount > 1 ? <ReaderGroup key={activeGroupId}
      count={groupCount} unread={groupUnread} rows={memberRows} accounts={accounts} activeId={selectedMessageId} selectedIds={selectedIds}
      selectionDisabled={selectionBusy}
      loading={members.loading} error={members.error}
      loadMore={members.page.next !== null && groupCount > memberRows.length ? () => members.more.current?.() : undefined}
      retry={() => members.refresh.current?.()} select={openMember} toggleSelection={(row) => toggleSelection({ ...row, group_key: group })}
      markAllRead={markGroupRead} /> : undefined
  ), [accounts, activeGroupId, group, groupCount, groupUnread, memberRows, members.error, members.loading, members.more, members.page.next, members.refresh, markGroupRead, openMember, selectedIds, selectedMessageId, selectionBusy, toggleSelection]);

  async function markSelectedRead() {
    if (selectionBusy || !actionIds.length) return;
    setMarkingRead(true);
    try {
      await changeMail(actionIds, { type: "read", value: !allRead });
    } finally {
      setMarkingRead(false);
    }
  }

  function switchFilter(next: MailFilter) {
    if (useWorkspace.getState().filter === next) {
      cancelPendingCrossfade("message-list");
      setFilter(next);
      return;
    }
    crossfadeSurface("message-list", () => setFilter(next));
  }

  const contact = history?.contact;
  const contactName = contact?.display_name || contact?.email;
  const title = contactName ? t("mail.withContact", { name: contactName }) : view === "folder" && folder ? folderLabel(folder, language) : viewLabel(view, language);
  return <><section className={"message-list-pane" + (selection.length || selecting ? " has-mail-selection" : "")} data-crossfade-surface="message-list" style={{ width: `var(--drag-list-width, ${width}px)` }} aria-label={title}>
    {correspondence ? <header className="pane-header correspondence-header" data-tauri-drag-region>
      <button type="button" className="correspondence-back" aria-label={t("mail.backToContacts")} onClick={() => setView("contacts", undefined, true)}><ArrowLeft size={14} aria-hidden="true" />{t("navigation.contacts")}</button>
      <h1 className="truncate" title={title}>{title}</h1>
      {contact?.display_name && <p className="correspondence-address truncate" title={contact.email}>{contact.email}</p>}
    </header> : <header className="pane-header" data-tauri-drag-region>
      <h1 className="truncate" title={folder?.name}>{title}</h1>
      {counts && <span className="list-subtitle">{plural(counts.all, "mail.messageCountOne", "mail.messageCount", { count: formatCount(counts.all) })} · {t("mail.unreadCount", { count: formatCount(counts.unread) })}</span>}
    </header>}
    <div className="list-controls">
      {correspondence && <div className="list-filters correspondence-directions" role="group" aria-label={t("mail.direction")}>
        {([
          { direction: "received", scopeFilter: "all", label: directionLabels.received, total: contact?.received_count },
          { direction: "received", scopeFilter: "unread", label: "mail.unread", total: contact?.unread_count },
          { direction: "sent", scopeFilter: "all", label: directionLabels.sent, total: contact?.sent_count },
        ] as const).map(({ direction, scopeFilter, label, total }) => {
          const totalCount = total;
          const count = totalCount === undefined ? null : formatCount(totalCount);
          return <button key={label} type="button" aria-pressed={correspondence.direction === direction && filter === scopeFilter}
            onClick={() => setCorrespondenceDirection(direction, scopeFilter)} aria-label={count === null ? undefined : plural(totalCount ?? 0, "mail.countFilterOne", "mail.countFilter", { label: t(label), count })}>
            {t(label)}{count !== null && <span className="list-filter-count">{count}</span>}
          </button>;
        })}
      </div>}
      <div className="search-control" ref={searchControlRef} onKeyDown={(event) => { if (event.key === "Escape") setFiltersOpen(false); }}>
        <div className="search-input"><Search size={14.5} aria-hidden="true" /><input ref={searchInput} value={search} onFocus={() => setFiltersOpen(true)} onChange={(event) => setSearch(event.target.value)} placeholder={correspondence ? t("mail.searchCorrespondence") : folderId ? t("mail.searchFolder") : t("mail.searchAll")} aria-label={correspondence ? t("mail.searchCorrespondence") : t("mail.search")} />
          {search ? <button type="button" aria-label={t("mail.clearSearch")} onClick={() => { setSearch(""); searchInput.current?.focus(); }}><X size={14} /></button> : <kbd aria-hidden="true">{/Mac/.test(navigator.platform) ? "⌘K" : "Ctrl K"}</kbd>}
          <button type="button" className={"search-filter-toggle" + (filtersOpen ? " is-active" : "")} aria-label={t("mail.searchToggleFilters")} title={t("mail.searchFilters")} aria-expanded={filtersOpen} onClick={() => setFiltersOpen((open) => !open)}><ListFilter size={14} /></button>
        </div>
        {filtersOpen && <SearchFilterBar query={search} onChange={setSearch} accounts={accounts} showAccount={!folderId && !correspondence} />}
      </div>
      {!correspondence && <div className="list-filters" role="group" aria-label={t("mail.filter")}>
        {filters.map(({ id, label }) => {
          const totalCount = counts?.[id];
          const count = totalCount === undefined ? null : formatCount(totalCount);
          return <button key={id} type="button" aria-pressed={filter === id} aria-label={count === null ? undefined : plural(totalCount ?? 0, "mail.countFilterOne", "mail.countFilter", { label: t(label), count })} onClick={() => switchFilter(id)}>
            <span>{t(label)}</span>
            {count !== null && <span className="list-filter-count">{count}</span>}
          </button>;
        })}
      </div>}
    </div>
    {(actionIds.length > 0 || selecting) && <div className="mail-selection-bar" role="group" aria-label={t("mail.selectionActions")}>
      <span className="mail-selection-total" aria-live="polite">{selecting ? t("mail.selecting") : t("mail.selected", { count: formatCount(actionIds.length) })}</span>
      <Button type="button" size="sm" variant="outline" disabled={selectionBusy} onClick={() => void selectMatchingMessages()}>{t("mail.selectAll")}</Button>
      <Button type="button" size="sm" variant="outline" disabled={selectionBusy} onClick={() => void markSelectedRead()}>
        {markingRead ? t("mail.updating") : allRead ? t("mail.markUnread") : t("mail.markRead")}
      </Button>
      <Button type="button" size="sm" variant="outline" disabled={selectionBusy || folder?.role === "archive" || folder?.role === "all"} onClick={() => void changeMail(actionIds, { type: "archive" })}><Archive />{t("navigation.archive")}</Button>
      <MailActions ids={actionIds} isRead={allRead} isStarred={selected.every((row) => row.is_starred)} accountId={selectedAccount} disabled={selectionBusy} />
      <Button type="button" size="icon" variant="ghost" aria-label={t("mail.clearSelection")} onClick={clearSelection}><X /></Button>
    </div>}
    {!search.trim() && extra}
    {historyError && <div className="list-notice flex items-center gap-2" role="alert"><p className="flex-1">{historyError}</p><Button size="sm" variant="outline" onClick={reloadHistory}>{t("common.retry")}</Button></div>}
    {history?.preparing && <p className="list-notice" role="status">{t("mail.preparingCorrespondence")}</p>}
    {(page.note || page.indexing) && <p role="status" className="list-notice">{page.note ?? t("mail.indexing")}</p>}
    {error && <div className={page.rows.length ? "list-notice flex items-center gap-2" : "empty-state"} role="alert"><p className="flex-1">{error}</p><Button size="sm" variant="outline" onClick={() => refresh.current?.()}>{t("common.retry")}</Button></div>}
    {!error && !page.rows.length && !extra && <div className="empty-state" role="status">
      {loading ? <LoaderCircle size={24} className="motion-safe:animate-spin" /> : <span className="empty-icon"><Inbox size={25} strokeWidth={1.6} /></span>}
      <p>{loading ? t("mail.loading") : search.trim() ? t("mail.noSearchResults")
        : correspondence ? t(filter === "unread" ? "mail.noUnreadReceived" : correspondence.direction === "received" ? "mail.noReceived" : "mail.noSent") : accounts.length ? t("mail.empty") : t("mail.connectAccount")}</p>
      {!correspondence && !loading && accounts.length === 0 && <Button size="sm" variant="outline" onClick={() => setAccountForm("new")}>{t("sidebar.addAccount")}</Button>}
    </div>}
    <MessageListScroller
      listKey={key}
      rows={page.rows}
      snippets={page.snippets}
      hasMore={page.next !== null}
      loading={loading}
      error={error}
      activeGroupId={activeGroupId}
      selectedMessageId={selectedMessageId}
      selectedIds={selectedIds}
      selectedGroupSizes={selectedGroupSizes}
      selectionBusy={selectionBusy}
      showAvatars={showAvatars}
      uiStyle={uiStyle}
      correspondence={Boolean(correspondence)}
      accountById={accountById}
      folderById={folderById}
      scrollerRef={scroller}
      scrollingRef={scrolling}
      scrollAnchorRef={scrollAnchor}
      onOpenRow={openListRow}
      onToggleSelection={toggleSelection}
      onToggleGroup={handleToggleGroup}
      onLoadMore={handleLoadMore}
      onScrollIdle={flushDeferredRefresh}
    />
  </section>
  {divider}
  <Reader id={selectedMessageId} uiStyle={uiStyle} onReply={onReply} onCompose={onCompose} effectiveFolderId={readingFolderId}
    renderAttachments={renderMessageAttachments}
    groupPreview={activeGroup?.message ?? (previewRow?.id === selectedMessageId ? previewRow : undefined)}
    groupNavigation={groupNavigation}
  />
  </>;
});
