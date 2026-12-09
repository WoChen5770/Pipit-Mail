import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type RefObject } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { Archive, ArrowLeft, Inbox, Layers2, LoaderCircle, Paperclip, Search, Star, X } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { command, native } from "../lib/ipc";
import { cancelPendingCrossfade, crossfadeSurface } from "../lib/surface-motion";
import type { ContactHistory, CorrespondenceScope, GroupedMessage, InboxCounts, MailFilter, MailListScope, MailView, MessageGroup, MessageSummary, ReadingMessage, SearchRequest, SelectionScope, SenderSubject } from "../lib/types";
import { folderLabel, labels, useWorkspace } from "../store";
import { changeMail, MailActions, MailRowContext } from "./MailActions";
import { MessageAttachments } from "./Attachments";
import { Reader, type ReplyMode } from "./Reader";
import { ReaderGroup } from "./ReaderGroup";
import { Button } from "./ui/button";
import { senderAvatar } from "../lib/avatar";

const PAGE_SIZE = 100;
const ROW_HEIGHT = 88;
const filters: { id: MailFilter; label: string }[] = [
  { id: "all", label: "全部" }, { id: "unread", label: "未读" }, { id: "starred", label: "星标" },
];
const formatCount = new Intl.NumberFormat("zh-CN").format;
const directionLabels = { received: "来信", sent: "发信" } as const;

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
  { grouped = false, group, enabled = true }: { grouped?: boolean; group?: SenderSubject; enabled?: boolean } = {},
) {
  const key = JSON.stringify([view, folderId, filter, query, correspondence, grouped, group]);
  const [result, setResult] = useState({ key, page: emptyPage });
  const [loading, setLoading] = useState(native);
  const [error, setError] = useState<string | null>(null);
  const refresh = useRef<() => void>(null);
  const more = useRef<() => void>(null);
  const page = enabled && result.key === key ? result.page : emptyPage;

  useEffect(() => {
    if (!native || !enabled) return;
    let disposed = false;
    let started = false;
    let busy = false;
    let refreshQueued = false;
    let current = emptyPage;
    let loadedThrough = PAGE_SIZE;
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
      window.clearTimeout(timer);
      refresh.current = null;
      more.current = null;
    };
  }, [beforeRefresh, correspondence, enabled, filter, folderId, group, grouped, key, openedUnreadIds, query, view]);

  useEffect(() => { refresh.current?.(); }, [revision]);

  useEffect(() => {
    if (!page.indexing || loading || error) return;
    const timer = window.setTimeout(() => refresh.current?.(), 700);
    return () => window.clearTimeout(timer);
  }, [page, loading, error]);

  return { page, loading: native && enabled && (loading || result.key !== key), error: enabled && result.key === key ? error : null, key, more, refresh };
}

function messageGroupId({ sender_address, subject }: SenderSubject) {
  return "group:" + JSON.stringify([sender_address, subject]);
}

function listRowId(row: GroupedMessage) {
  return row.group ? messageGroupId(row.group) : row.id;
}

function dateLabel(seconds: number) {
  const date = new Date(seconds * 1000);
  const today = new Date();
  return date.toDateString() === today.toDateString()
    ? date.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })
    : date.toLocaleDateString([], { month: "numeric", day: "numeric", year: date.getFullYear() !== today.getFullYear() ? "numeric" : undefined });
}

function Snippet({ html }: { html: string }) {
  const textarea = document.createElement("textarea");
  return html.split(/(<b>.*?<\/b>)/g).map((part, index) => {
    const mark = part.startsWith("<b>");
    textarea.innerHTML = mark ? part.slice(3, -4) : part;
    return mark ? <mark key={index}>{textarea.value}</mark> : textarea.value;
  });
}

export function MailboxPanes({ view, width, searchInput, extra, divider, uiStyle, onReply }: {
  view: MailScope["view"];
  width: number;
  searchInput: RefObject<HTMLInputElement | null>;
  extra?: React.ReactNode;
  divider: React.ReactNode;
  uiStyle: import("../lib/types").UiStyle;
  onReply: (mode: ReplyMode, message: ReadingMessage) => void;
}) {
  const { folders, folderId, filter, setFilter, search, setSearch, revision, contactRevision, selectedMessageId, selectMessage, selection, setSelection, toggleSelection, clearSelection, correspondence: contactScope, setCorrespondenceDirection, setView } = useWorkspace();
  const { accounts, setAccountForm } = useAppStore();
  const showAvatars = useAppStore((state) => state.preferences.show_list_avatars);
  const query = search.trim();
  const correspondence = view === "correspondence" ? contactScope ?? undefined : undefined;
  const grouped = useAppStore((state) => state.preferences.group_matching_messages) && !query && view !== "correspondence";
  const folder = folders.folders.find((item) => item.id === folderId);
  const isInbox = view === "inbox" || (view === "folder" && folder?.role === "inbox");
  const scope = { view, folderId, filter, query, correspondence };
  const scopeKey = JSON.stringify([view, folderId, filter, query, correspondence]);
  const openedUnreadIds = useMemo(() => new Set<string>(), [scopeKey]);
  const pendingSelection = useRef<symbol | null>(null);
  const [selecting, setSelecting] = useState(false);
  const [markingRead, setMarkingRead] = useState(false);
  const selectionBusy = selecting || markingRead;
  const [readerGroup, setReaderGroup] = useState<{ listKey: string; group: MessageGroup; message: MessageSummary } | null>(null);
  const [previewRow, setPreviewRow] = useState<MessageSummary | null>(null);
  const { history, error: historyError, reload: reloadHistory } = useContactHistory(correspondence?.contact_id, revision, contactRevision);
  const messageRevision = correspondence ? revision + ":" + contactRevision : revision;
  const inboxCounts = useInboxCounts(isInbox, view === "folder" ? folderId : null, revision);
  const counts = query ? null : inboxCounts;
  const scroller = useRef<HTMLDivElement>(null);
  const scrollAnchor = useRef<{ ids: string[]; offset: number }>(null);
  const captureScroll = useCallback((rows: GroupedMessage[]) => {
    const top = scroller.current?.scrollTop ?? 0;
    const index = Math.floor(top / ROW_HEIGHT);
    scrollAnchor.current = top > 0 && rows[index]
      ? { ids: rows.slice(index, index + 10).map(listRowId), offset: top % ROW_HEIGHT }
      : null;
  }, []);
  const { page, loading, error, key, more, refresh } = useMessages(scope, messageRevision, openedUnreadIds, captureScroll, { grouped });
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
  const openListRow = useCallback((row: GroupedMessage) => {
    if (row.group && listRowId(row) === activeGroupId) {
      cancelPendingCrossfade("reader");
      return;
    }
    openRow(row, row.group ? { listKey: key, group: row.group, message: row } : null);
  }, [activeGroupId, key, openRow]);
  const openMember = (row: MessageSummary) => {
    if (!activeGroup) return;
    openRow(row, { ...activeGroup, message: row });
  };
  const itemKey = useCallback((index: number) => listRowId(page.rows[index]), [page.rows]);
  const virtual = useVirtualizer({
    count: page.rows.length, getScrollElement: () => scroller.current,
    estimateSize: () => ROW_HEIGHT, overscan: 8, getItemKey: itemKey,
  });
  const items = virtual.getVirtualItems();
  const atEnd = (items.at(-1)?.index ?? -1) >= page.rows.length - 10 && page.rows.length > 0;

  useLayoutEffect(() => {
    scrollAnchor.current = null;
    if (scroller.current) scroller.current.scrollTop = 0;
    setReaderGroup(null);
    clearSelection();
    setSelecting(false);
    return () => { pendingSelection.current = null; };
  }, [key, clearSelection]);
  useLayoutEffect(() => {
    const anchor = scrollAnchor.current;
    scrollAnchor.current = null;
    if (!anchor || !scroller.current) return;
    for (const id of anchor.ids) {
      const index = page.rows.findIndex((row) => listRowId(row) === id);
      if (index === -1) continue;
      scroller.current.scrollTop = index * ROW_HEIGHT + anchor.offset;
      break;
    }
  }, [page.rows]);
  useEffect(() => {
    if (atEnd && page.next !== null && !loading && !error) more.current?.();
  }, [atEnd, page, loading, error, more]);
  useEffect(() => {
    const handle = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey || document.querySelector('[role="dialog"]') ||
          (event.target instanceof HTMLElement && event.target.closest("input, textarea, select, button:not(.message-open), [contenteditable]"))) return;
      if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
      if (!page.rows.length) return;
      const current = page.rows.findIndex((row) => activeGroupId ? listRowId(row) === activeGroupId : row.id === selectedMessageId);
      const next = Math.max(0, Math.min(page.rows.length - 1, current + (event.key === "ArrowDown" ? 1 : -1)));
      event.preventDefault();
      openListRow(page.rows[next]);
      scroller.current?.focus({ preventScroll: true });
      virtual.scrollToIndex(next, { align: "auto" });
    };
    window.addEventListener("keydown", handle);
    return () => window.removeEventListener("keydown", handle);
  }, [activeGroupId, openListRow, page.rows, selectedMessageId, virtual]);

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
  const title = contactName ? `与${contactName}的邮件` : view === "folder" && folder ? folderLabel(folder) : labels[view];
  return <><section className={"message-list-pane" + (selection.length || selecting ? " has-mail-selection" : "")} data-crossfade-surface="message-list" style={{ width }} aria-label={title}>
    {correspondence ? <header className="pane-header correspondence-header" data-tauri-drag-region>
      <button type="button" className="correspondence-back" aria-label="返回联系人" onClick={() => setView("contacts", undefined, true)}><ArrowLeft size={14} aria-hidden="true" />联系人</button>
      <h1 className="truncate" title={title}>{title}</h1>
      {contact?.display_name && <p className="correspondence-address truncate" title={contact.email}>{contact.email}</p>}
    </header> : <header className="pane-header" data-tauri-drag-region>
      <h1 className="truncate" title={folder?.name}>{title}</h1>
      {counts && <span className="list-subtitle">{formatCount(counts.all)} 封邮件 · {formatCount(counts.unread)} 未读</span>}
    </header>}
    <div className="list-controls">
      {correspondence && <div className="list-filters correspondence-directions" role="group" aria-label="往来方向">
        {([
          { direction: "received", scopeFilter: "all", label: directionLabels.received, total: contact?.received_count },
          { direction: "received", scopeFilter: "unread", label: "未读", total: contact?.unread_count },
          { direction: "sent", scopeFilter: "all", label: directionLabels.sent, total: contact?.sent_count },
        ] as const).map(({ direction, scopeFilter, label, total }) => {
          const count = total === undefined ? null : formatCount(total);
          return <button key={label} type="button" aria-pressed={correspondence.direction === direction && filter === scopeFilter}
            onClick={() => setCorrespondenceDirection(direction, scopeFilter)} aria-label={count === null ? undefined : `${label} ${count} 封`}>
            {label}{count !== null && <span className="list-filter-count">{count}</span>}
          </button>;
        })}
      </div>}
      <div className="search-input"><Search size={14.5} aria-hidden="true" /><input ref={searchInput} value={search} onChange={(event) => setSearch(event.target.value)} placeholder={correspondence ? "搜索往来邮件" : folderId ? "搜索此文件夹..." : "搜索邮件、发件人或附件..."} aria-label={correspondence ? "搜索往来邮件" : "搜索邮件"} />
        {search ? <button type="button" aria-label="清空搜索" onClick={() => { setSearch(""); searchInput.current?.focus(); }}><X size={14} /></button> : <kbd aria-hidden="true">{/Mac/.test(navigator.platform) ? "⌘K" : "Ctrl K"}</kbd>}
      </div>
      {!correspondence && <div className="list-filters" role="group" aria-label="筛选邮件">
        {filters.map(({ id, label }) => {
          const count = counts ? formatCount(counts[id]) : null;
          return <button key={id} type="button" aria-pressed={filter === id} aria-label={count === null ? undefined : `${label} ${count} 封`} onClick={() => switchFilter(id)}>
            <span>{label}</span>
            {count !== null && <span className="list-filter-count">{count}</span>}
          </button>;
        })}
      </div>}
    </div>
    {(actionIds.length > 0 || selecting) && <div className="mail-selection-bar" role="group" aria-label="已选邮件操作">
      <span className="mail-selection-total" aria-live="polite">{selecting ? "正在选择…" : "已选 " + formatCount(actionIds.length) + " 封"}</span>
      <Button type="button" size="sm" variant="outline" disabled={selectionBusy} onClick={() => void selectMatchingMessages()}>全选</Button>
      <Button type="button" size="sm" variant="outline" disabled={selectionBusy} onClick={() => void markSelectedRead()}>
        {markingRead ? "正在更新…" : allRead ? "标为未读" : "标为已读"}
      </Button>
      <Button type="button" size="sm" variant="outline" disabled={selectionBusy || folder?.role === "archive" || folder?.role === "all"} onClick={() => void changeMail(actionIds, { type: "archive" })}><Archive />归档</Button>
      <MailActions ids={actionIds} isRead={allRead} isStarred={selected.every((row) => row.is_starred)} accountId={selectedAccount} disabled={selectionBusy} />
      <Button type="button" size="icon" variant="ghost" aria-label="清除选择" onClick={clearSelection}><X /></Button>
    </div>}
    {!search.trim() && extra}
    {historyError && <div className="list-notice flex items-center gap-2" role="alert"><p className="flex-1">{historyError}</p><Button size="sm" variant="outline" onClick={reloadHistory}>重试</Button></div>}
    {history?.preparing && <p className="list-notice" role="status">正在整理本地往来邮件…</p>}
    {(page.note || page.indexing) && <p role="status" className="list-notice">{page.note ?? "正在更新搜索索引…"}</p>}
    {error && <div className={page.rows.length ? "list-notice flex items-center gap-2" : "empty-state"} role="alert"><p className="flex-1">{error}</p><Button size="sm" variant="outline" onClick={() => refresh.current?.()}>重试</Button></div>}
    {!error && !page.rows.length && !extra && <div className="empty-state" role="status">
      {loading ? <LoaderCircle size={24} className="motion-safe:animate-spin" /> : <span className="empty-icon"><Inbox size={25} strokeWidth={1.6} /></span>}
      <p>{loading ? "正在载入邮件…" : search.trim() ? "未找到符合条件的邮件"
        : correspondence ? `本地已同步邮件中暂无${filter === "unread" ? "未读来信" : directionLabels[correspondence.direction]}` : accounts.length ? "此视图暂无邮件" : "添加邮箱后即可同步邮件"}</p>
      {!correspondence && !loading && accounts.length === 0 && <Button size="sm" variant="outline" onClick={() => setAccountForm("new")}>添加邮箱</Button>}
    </div>}
    <div ref={scroller} className="message-scroll" hidden={page.rows.length === 0} tabIndex={0} aria-label="邮件列表">
      <div className="relative w-full" style={{ height: virtual.getTotalSize() }}>
        {items.map((item) => {
          const row = page.rows[item.index];
          const style = { height: item.size, transform: "translateY(" + item.start + "px)" };
          if (row.group) {
            const id = listRowId(row);
            const active = id === activeGroupId || selectedMessageId === row.id;
            const group = row.group;
            const account = accounts.find((entry) => entry.id === row.account_id);
            const countLabel = formatCount(group.count);
            const countDescription = countLabel + " 封邮件";
            const countId = "message-group-count-" + row.id;
            const selectedCount = selectedGroupSizes.get(id) ?? 0;
            const checked = selectedCount >= group.count;
            const partial = selectedCount > 0 && !checked;
            return <div key={id} className="virtual-row" style={style}>
              <article className={"message-row message-group" + (group.unread ? " unread" : "") + (active ? " active" : "") + (checked || partial ? " checked" : "")}>
                <div className="message-select">
                  {group.unread > 0 && <span className="unread-dot" role="img" aria-label={formatCount(group.unread) + " 封未读"} />}
                  <input type="checkbox" aria-label={"选择整组 " + row.subject + "，" + countDescription}
                    checked={checked} disabled={selectionBusy} ref={(input) => { if (input) input.indeterminate = partial; }}
                    onChange={() => {
                      if (checked) setSelection(selection.filter((message) => !message.group_key || messageGroupId(message.group_key) !== id));
                      else void selectMatchingMessages(group);
                    }} />
                </div>
                <button type="button" className="message-open" aria-current={active ? "true" : undefined} aria-describedby={countId} onClick={() => openListRow(row)}>
                  {showAvatars && (() => { const avatar = senderAvatar(row.sender_address, row.sender_name, uiStyle); return <span className="sender-avatar message-avatar" aria-hidden="true" style={{ background: avatar.background, color: avatar.color }}>{avatar.initial}</span>; })()}
                  <span className="message-row-content">
                    <span className="message-row-top">
                      <span className="message-sender-group">
                        <span className="message-sender truncate" title={row.sender_address}>{row.sender_name || row.sender_address || "未知发件人"}</span>
                        <span className="message-group-count" aria-hidden="true">{countLabel}</span>
                      </span>
                      <span id={countId} hidden>{countDescription}</span>
                      {row.has_attachments && <Paperclip size={13} role="img" aria-label="有附件" />}
                      <time dateTime={new Date(row.date * 1000).toISOString()}>{dateLabel(row.date)}</time>
                    </span>
                    <span className="message-subject truncate">{row.subject || "无主题"}</span>
                    <span className="message-preview">
                      <span className="message-preview-text truncate">{row.preview}</span>
                      {account && <span className="account-badge" title={account.email}><span className="account-dot" style={{ background: account.color }} /><span className="truncate">{account.display_name}</span></span>}
                    </span>
                  </span>
                </button>
                <span className="group-row-icon" aria-hidden="true" title={countDescription}><Layers2 size={14} /></span>
              </article>
            </div>;
          }
          const account = accounts.find((entry) => entry.id === row.account_id);
          const active = selectedMessageId === row.id;
          const checked = selectedIds.has(row.id);
          const snippet = page.snippets[row.id];
          const location = correspondence && folders.folders.find((entry) => entry.id === row.folder_id);
          const locationLabel = location ? folderLabel(location) : null;
          return <div key={row.id} className="virtual-row" style={style}>
            <MailRowContext ids={[row.id]} isRead={row.is_read} isStarred={row.is_starred} accountId={row.account_id} effectiveFolderId={row.folder_id}>
              <article className={"message-row" + (active ? " active" : "") + (checked ? " checked" : "") + (row.is_read ? "" : " unread")}>
                <div className="message-select">
                  {!row.is_read && <span className="unread-dot" role="img" aria-label="未读" />}
                  <input type="checkbox" aria-label={"选择 " + (row.subject || "无主题")} checked={checked} disabled={selectionBusy} onChange={() => toggleSelection(row)} />
                </div>
                <button type="button" className="message-open" aria-current={active ? "true" : undefined} onClick={() => openListRow(row)}>
                  {showAvatars && (() => { const avatar = senderAvatar(row.sender_address, row.sender_name, uiStyle); return <span className="sender-avatar message-avatar" aria-hidden="true" style={{ background: avatar.background, color: avatar.color }}>{avatar.initial}</span>; })()}
                  <span className="message-row-content"><span className="message-row-top">
                    <span className="message-sender truncate">{row.sender_name || row.sender_address || "未知发件人"}</span>
                    {row.has_attachments && <Paperclip size={13} role="img" aria-label="有附件" />}
                    <time dateTime={new Date(row.date * 1000).toISOString()}>{dateLabel(row.date)}</time>
                  </span>
                  <span className="message-subject truncate">{row.subject || "无主题"}</span>
                  <span className="message-preview">
                    {correspondence && <span className="correspondence-location truncate" title={[account?.email, locationLabel].filter(Boolean).join(" · ")}>
                      {account && <span className="account-dot" style={{ background: account.color }} aria-hidden="true" />}
                      {[account?.display_name || account?.email, locationLabel].filter(Boolean).join(" · ")}
                    </span>}
                    <span className="message-preview-text truncate">{snippet ? <Snippet html={snippet} /> : row.preview}</span>
                    {!correspondence && account && <span className="account-badge" title={account.email}><span className="account-dot" style={{ background: account.color }} /><span className="truncate">{account.display_name}</span></span>}
                  </span></span>
                </button>
                <button type="button" className={"star-button" + (row.is_starred ? " starred" : "")} aria-label={row.is_starred ? "取消星标" : "添加星标"} aria-pressed={row.is_starred} onClick={() => void changeMail([row.id], { type: "star", value: !row.is_starred })}><Star size={14} fill={row.is_starred ? "currentColor" : "none"} /></button>
              </article>
            </MailRowContext>
          </div>;
        })}
      </div>
      {loading && page.rows.length > 0 && <p className="p-3 text-center text-xs text-muted-foreground">正在加载…</p>}
    </div>
  </section>
  {divider}
  <Reader id={selectedMessageId} uiStyle={uiStyle} onReply={onReply} effectiveFolderId={readingFolderId}
    renderAttachments={(id) => <MessageAttachments key={id} messageId={id} />}
    groupPreview={activeGroup?.message ?? (previewRow?.id === selectedMessageId ? previewRow : undefined)}
    groupNavigation={activeGroupId && groupCount > 1 ? <ReaderGroup key={activeGroupId}
      count={groupCount} rows={memberRows} accounts={accounts} activeId={selectedMessageId} selectedIds={selectedIds}
      selectionDisabled={selectionBusy}
      loading={members.loading} error={members.error}
      loadMore={members.page.next !== null && groupCount > memberRows.length ? () => members.more.current?.() : undefined}
      retry={() => members.refresh.current?.()} select={openMember} toggleSelection={(row) => toggleSelection({ ...row, group_key: group })} /> : undefined}
  />
  </>;
}
