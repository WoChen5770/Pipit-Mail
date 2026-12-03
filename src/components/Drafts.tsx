import { useEffect, useEffectEvent, useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { CircleAlert, FileText, LoaderCircle, Paperclip, Search, Trash2, X } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { draftItemKey, draftItemTarget, type DraftItem, type DraftPage, type DraftScope } from "../lib/drafts";
import { command, native } from "../lib/ipc";
import { cancelPendingCrossfade, cancelSurfaceCrossfade, crossfadeSurface } from "../lib/surface-motion";
import { labels, useWorkspace } from "../store";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";
import { DraftPreviewPane } from "./DraftPreview";

const PAGE_SIZE = 100;
const dateFormat = new Intl.DateTimeFormat("zh-CN", { dateStyle: "short", timeStyle: "short" });
const formatCount = new Intl.NumberFormat("zh-CN").format;

type DraftResults = {
  key: string;
  page: DraftPage | null;
  offset: number;
  pending: "refresh" | "more" | null;
  error: string | null;
};

function useDraftItems(scope: DraftScope, query: string) {
  const revision = useWorkspace((state) => state.revision);
  const [retry, setRetry] = useState(0);
  const scopeKey = JSON.stringify([scope.account_id, scope.folder_id, query]) + ":";
  const key = scopeKey + revision + ":" + retry;
  const [result, setResult] = useState<DraftResults>({ key, page: null, offset: 0, pending: native ? "refresh" : null, error: null });
  const latest = useEffectEvent(() => result);
  const more = useRef<() => void>(null);

  useEffect(() => {
    if (!native) return;
    const previous = latest();
    let live = true;
    let pending = false;
    const sameScope = previous.key.startsWith(scopeKey);
    let page = sameScope ? previous.page : null;
    let offset = sameScope ? previous.offset : 0;

    async function load(start: number, end: number, kind: "refresh" | "more") {
      if (pending || !live) return;
      pending = true;
      setResult({ key, page, offset, pending: kind, error: null });
      try {
        const items = new Map(start ? page?.items.map((item) => [draftItemKey(item), item]) : undefined);
        let next = start;
        let response: DraftPage;
        do {
          response = await command("list_draft_items", { request: {
            ...scope, query: query || undefined, offset: next, limit: Math.min(PAGE_SIZE, end - next),
          } });
          if (!live) return;
          for (const item of response.items) items.set(draftItemKey(item), item);
          next += response.items.length;
        } while (response.items.length && next < end && next < response.matching);
        page = { ...response, items: [...items.values()] };
        // An empty page can occur if the scope changed in storage between requests.
        offset = response.items.length ? next : response.matching;
        setResult({ key, page, offset, pending: null, error: null });
      } catch (reason) {
        if (live) setResult({ key, page, offset, pending: null, error: (reason as Error).message });
      } finally {
        pending = false;
      }
    }

    more.current = () => {
      if (page && offset < page.matching) void load(offset, offset + PAGE_SIZE, "more");
    };
    const end = Math.max(PAGE_SIZE, offset) + (sameScope && previous.pending === "more" ? PAGE_SIZE : 0);
    const timer = window.setTimeout(() => void load(0, end, "refresh"), query && !page ? 160 : 0);
    return () => {
      live = false;
      more.current = null;
      window.clearTimeout(timer);
    };
  }, [key, query, scope, scopeKey]);

  const fresh = result.key === key;
  const page = result.key.startsWith(scopeKey) ? result.page : null;
  return {
    page,
    loading: native && (!fresh || result.pending !== null),
    error: fresh ? result.error : null,
    hasMore: page !== null && result.offset < page.matching,
    more: () => more.current?.(),
    refresh: () => setRetry((value) => value + 1),
  };
}

const draftSubject = (item: DraftItem) => item.subject.trim() || "无主题";
type DraftAction = { kind: "delete" | "conflict"; item: DraftItem };

function DraftActionDialog({ action, close, isCurrent }: { action: DraftAction; close: () => void; isCurrent: () => boolean }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { item, kind } = action;
  const deleting = kind === "delete";
  const serverDeleted = item.conflict_kind === "delete";
  const subject = draftSubject(item);
  const description = deleting ? `确定删除「${subject}」？`
    : serverDeleted ? `服务器已删除「${subject}」。` : `服务器已更新「${subject}」。请选择要保留的版本。`;

  async function submit(useServer = false) {
    if (busy || !isCurrent()) return;
    setBusy(true);
    setError(null);
    try {
      if (deleting) await command("delete_draft_item", draftItemTarget(item));
      else await command("resolve_draft_conflict", { id: item.id, accountId: item.account_id, useServer });
      close();
      useWorkspace.getState().invalidate();
    } catch (reason) {
      if (isCurrent()) setError((reason as Error).message);
      setBusy(false);
    }
  }

  return <Dialog open title={deleting ? "删除草稿" : "处理草稿冲突"} description={description}
    onOpenChange={(open) => { if (!open && !busy) close(); }}>
    {error && <p className="mb-3 break-words text-sm text-destructive" role="alert">{error}</p>}
    {busy && <p className="mb-3 text-sm text-muted-foreground" role="status">正在处理…</p>}
    <div className="flex flex-wrap justify-end gap-2">
      <Button type="button" size="sm" variant="ghost" disabled={busy} onClick={close}>取消</Button>
      {deleting ? <Button type="button" size="sm" variant="destructive" disabled={busy} onClick={() => void submit()}>删除</Button> : <>
        <Button type="button" size="sm" variant="outline" disabled={busy} onClick={() => void submit()}>保留本机草稿</Button>
        <Button type="button" size="sm" variant={serverDeleted ? "destructive" : "default"} disabled={busy} onClick={() => void submit(true)}>
          {serverDeleted ? "接受服务器删除" : "使用服务器版本"}
        </Button>
      </>}
    </div>
  </Dialog>;
}

type OpenDraft = (item: DraftItem, isCurrent: () => boolean) => Promise<string | undefined>;

// Keep the search input mounted while changing scope and query; only its
// results and selection are reset, so typing and clearing retain focus.
function DraftList({ scope, query, openingDrafts, openDraft, width, divider, header }: {
  scope: DraftScope; query: string; openingDrafts: ReadonlySet<string>; openDraft: OpenDraft;
  width: number; divider: ReactNode; header: ReactNode;
}) {
  const accounts = useAppStore((state) => state.accounts);
  const { page, loading, error, hasMore, more, refresh } = useDraftItems(scope, query);
  const scopeKey = JSON.stringify([scope.account_id, scope.folder_id, query]);
  const [stateKey, setStateKey] = useState(scopeKey);
  const [action, setAction] = useState<DraftAction | null>(null);
  const [openError, setOpenError] = useState<{ key: string; message: string } | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const choose = (id: string) => {
    if (id === selectedId) cancelPendingCrossfade("draft");
    else crossfadeSurface("draft", () => setSelectedId(id), "mail");
  };
  const scroll = useRef<HTMLDivElement>(null);
  const identity = (item: DraftItem) => JSON.stringify([item.account_id, item.logical_id]);
  const items = page?.items ?? [];
  const currentScope = stateKey === scopeKey;
  const selected = currentScope ? items.find((item) => identity(item) === selectedId) ?? null : null;
  useLayoutEffect(() => {
    cancelSurfaceCrossfade("draft");
    setStateKey(scopeKey);
    setAction(null);
    setOpenError(null);
    setSelectedId(null);
    if (scroll.current) scroll.current.scrollTop = 0;
  }, [scopeKey]);
  const virtual = useVirtualizer({ count: items.length, getScrollElement: () => scroll.current,
    estimateSize: (index) => items[index]?.sync_error ? 140 : 118, overscan: 6, getItemKey: (index) => draftItemKey(items[index]) });
  useEffect(() => {
    if (!loading && page && selectedId && !selected) setSelectedId(null);
  }, [loading, page, selectedId, selected]);
  const live = useRef(false);
  useLayoutEffect(() => {
    live.current = true;
    return () => { live.current = false; cancelSurfaceCrossfade("draft"); };
  }, []);

  const isCurrent = () => {
    const state = useWorkspace.getState();
    return live.current && state.draftScope === scope && state.search.trim() === query;
  };
  const open = async (item: DraftItem) => {
    if (!isCurrent()) return;
    setOpenError(null);
    try {
      const localId = await openDraft(item, isCurrent);
      if (localId && isCurrent()) {
        // A server draft may now be represented by its imported local identity.
        cancelPendingCrossfade("draft");
        setSelectedId(JSON.stringify([item.account_id, localId]));
        refresh();
      }
    } catch (reason) {
      if (isCurrent()) setOpenError({ key: draftItemKey(item), message: (reason as Error).message });
    }
  };

  const failedItem = currentScope && openError && items.find((item) => draftItemKey(item) === openError.key);
  const openingItem = items.find((item) => openingDrafts.has(draftItemKey(item)));
  const empty = error ? <div className="empty-state" role="alert">
    <p>{error}</p><Button type="button" size="sm" variant="outline" onClick={refresh}>重试</Button>
  </div> : <div className="empty-state" role="status">
      {loading ? <LoaderCircle aria-hidden="true" size={24} className="motion-safe:animate-spin" />
        : <span className="empty-icon"><FileText aria-hidden="true" size={25} strokeWidth={1.6} /></span>}
      <p>{loading ? "正在载入草稿…" : !native ? "请在桌面应用中查看草稿" : query ? "未找到符合条件的草稿" : "此处暂无草稿"}</p>
    </div>;

  const chooseAction = (kind: DraftAction["kind"], item: DraftItem) => {
    if (isCurrent()) setAction({ kind, item });
  };
  return <>
    <section className="drafts-pane drafts-list-pane" style={{ width }} aria-label="草稿列表区域">
    {header}
    {!items.length ? empty : <>
    {error && <div className="drafts-notice" role="alert">
      <p>{error}</p><Button type="button" size="sm" variant="outline" onClick={refresh}>重试</Button>
    </div>}
    {openError && failedItem && <div className="drafts-notice" role="alert">
      <p>无法打开「{draftSubject(failedItem)}」。{openError.message}</p>
      <Button type="button" size="sm" variant="outline" onClick={() => void open(failedItem)}>重试打开</Button>
    </div>}
    {openingItem && <p className="drafts-notice" role="status">正在载入「{draftSubject(openingItem)}」…</p>}
    <div className="drafts-scroll" ref={scroll}>
      {query && page && <p className="list-subtitle py-2" role="status">{formatCount(page.matching)} 条结果</p>}
      <ul role="list" aria-label="草稿列表" aria-busy={loading} style={{ height: virtual.getTotalSize(), position: "relative" }}>
        {virtual.getVirtualItems().map((virtualRow) => {
          const item = items[virtualRow.index];
          const key = draftItemKey(item);
          const account = accounts.find((entry) => entry.id === item.account_id);
          const subject = draftSubject(item);
          const date = new Date(item.updated_at * 1000);
          const opening = openingDrafts.has(key);
          const chosen = currentScope && identity(item) === selectedId;
          return <li className={"draft-row" + (chosen ? " is-selected" : "")} key={key}
            data-index={virtualRow.index} ref={virtual.measureElement} aria-posinset={virtualRow.index + 1} aria-setsize={items.length}
            style={{ position: "absolute", top: 0, left: 0, width: "100%", transform: `translateY(${virtualRow.start}px)` }}>
            <button type="button" className="draft-open" disabled={opening} aria-current={chosen ? "true" : undefined}
              data-draft-index={virtualRow.index} tabIndex={chosen || (!selectedId && virtualRow.index === 0) ? 0 : -1}
              onClick={() => choose(identity(item))} onDoubleClick={() => void open(item)}
              onKeyDown={(event) => {
                if (event.key === "Enter") { event.preventDefault(); void open(item); return; }
                if (!["ArrowUp", "ArrowDown", "Home", "End"].includes(event.key)) return;
                event.preventDefault();
                const next = event.key === "Home" ? 0 : event.key === "End" ? items.length - 1
                  : Math.max(0, Math.min(items.length - 1, virtualRow.index + (event.key === "ArrowDown" ? 1 : -1)));
                choose(identity(items[next]));
                virtual.scrollToIndex(next, { align: "auto" });
                requestAnimationFrame(() => scroll.current?.querySelector<HTMLButtonElement>(`[data-draft-index="${next}"]`)?.focus());
              }}>
              <span className="draft-row-heading"><span className="draft-subject truncate" title={subject}>{subject}</span>
                <time dateTime={date.toISOString()} title={dateFormat.format(date)}>{dateFormat.format(date)}</time></span>
              <span className="draft-recipients truncate" title={item.recipient_summary}>收件人 {item.recipient_summary || "未填写"}</span>
              <span className="draft-snippet truncate">{item.snippet === null ? "正文待加载" : item.snippet || "暂无正文"}</span>
              <span className="draft-row-meta">
              <span className="account-badge" title={account?.email}>
                {account && <span className="account-dot" style={{ background: account.color }} aria-hidden="true" />}
                <span className="truncate">{account?.display_name || account?.email || item.account_id}</span>
              </span>
              {item.attachment_count === null ? <span className="draft-attachment-count">附件待加载</span>
                : item.attachment_count > 0 && <span className="draft-attachment-count" aria-label={`${item.attachment_count} 个附件`}><Paperclip size={12} />{item.attachment_count}</span>}
              </span>
            </button>
            <div className="draft-actions">
              <span className="draft-location">{item.conflict_kind ? "存在冲突" : item.remote ? "服务器草稿" : "本机草稿"}</span>
              {item.conflict_kind && <Button type="button" size="icon" variant="ghost" disabled={opening}
                title="处理草稿冲突" aria-label={`处理草稿冲突 ${subject}`} onClick={() => chooseAction("conflict", item)}><CircleAlert /></Button>}
              <Button type="button" size="icon" variant="ghost" className="draft-delete" disabled={opening}
                title="删除草稿" aria-label={`删除草稿 ${subject}`} onClick={() => chooseAction("delete", item)}><Trash2 /></Button>
            </div>
            {item.sync_error && <p className="draft-sync-error" title={item.sync_error}><CircleAlert size={14} aria-hidden="true" /><span className="truncate">{item.sync_error}</span></p>}
          </li>;
        })}
      </ul>
      {hasMore && <Button type="button" size="sm" variant="outline" className="mx-auto mt-4 flex"
        aria-disabled={loading} onClick={() => { if (!loading) more(); }}>{loading ? "正在载入…" : "显示更多草稿"}</Button>}
    </div>
    </>}
    </section>
    {divider}
    <DraftPreviewPane item={selected} opening={selected ? openingDrafts.has(draftItemKey(selected)) : false}
      openDraft={(item) => void open(item)} metadataChanged={refresh} />
    {currentScope && action && <DraftActionDialog key={scopeKey + draftItemKey(action.item) + action.kind}
      action={action} close={() => { if (isCurrent()) setAction(null); }} isCurrent={isCurrent} />}
  </>;
}

export function Drafts({ scope, searchInput, openingDrafts, openDraft, width, divider }: {
  scope: DraftScope;
  searchInput: RefObject<HTMLInputElement | null>;
  openingDrafts: ReadonlySet<string>;
  openDraft: OpenDraft;
  width: number;
  divider: ReactNode;
}) {
  const search = useWorkspace((state) => state.search);
  const setSearch = useWorkspace((state) => state.setSearch);
  const folder = useWorkspace((state) => state.folders.folders.find((entry) => entry.id === scope.folder_id));
  const account = useAppStore((state) => state.accounts.find((entry) => entry.id === scope.account_id));
  const title = folder?.name ?? (scope.account_id ? labels.drafts : "统一草稿");
  const accountName = account?.display_name || account?.email;
  const query = search.trim();

  const header = <header className="pane-header drafts-header" data-tauri-drag-region>
      <div className="min-w-0">
        <h1 className="truncate" title={title}>{title}</h1>
        {accountName && <p className="list-subtitle truncate" title={account?.email}>{accountName}</p>}
      </div>
      <div className="search-input drafts-search"><Search aria-hidden="true" size={14.5} />
        <input ref={searchInput} value={search} aria-label="搜索草稿" placeholder="搜索主题、收件人或正文"
          onChange={(event) => setSearch(event.target.value)} />
        {search ? <button type="button" aria-label="清空搜索" onClick={() => { setSearch(""); searchInput.current?.focus(); }}><X size={14} /></button>
          : <kbd aria-hidden="true">{/Mac/.test(navigator.platform) ? "⌘K" : "Ctrl K"}</kbd>}
      </div>
    </header>;
  return <main className="drafts-workspace" aria-label={accountName ? `${accountName} ${title}` : title}>
    <DraftList scope={scope} query={query}
      openingDrafts={openingDrafts} openDraft={openDraft} header={header} width={width} divider={divider} />
  </main>;
}
