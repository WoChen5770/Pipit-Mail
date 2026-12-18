import { useI18n } from "../lib/i18n";
import { useEffect, useEffectEvent, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { CircleAlert, FileText, LoaderCircle, Paperclip, Search, Trash2, X } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { draftSubject, draftItemKey, draftItemTarget, type DraftItem, type DraftPage, type DraftScope } from "../lib/drafts";
import { command, native } from "../lib/ipc";
import { cancelPendingCrossfade, cancelSurfaceCrossfade, crossfadeSurface } from "../lib/surface-motion";
import { viewLabel, useWorkspace } from "../store";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";
import { DraftPreviewPane } from "./DraftPreview";

const PAGE_SIZE = 100;
const DRAFT_TIME_OPTS: Intl.DateTimeFormatOptions = { dateStyle: "short", timeStyle: "short" };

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

type DraftAction = { kind: "delete" | "conflict"; item: DraftItem };

function DraftActionDialog({ action, close, isCurrent }: { action: DraftAction; close: () => void; isCurrent: () => boolean }) {
  const { t, language } = useI18n();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { item, kind } = action;
  const deleting = kind === "delete";
  const serverDeleted = item.conflict_kind === "delete";
  const subject = draftSubject(item, language);
  const description = deleting ? t("mail.confirmDeleteSubject", { subject })
    : serverDeleted ? t("drafts.serverDeleted", { subject }) : t("drafts.serverUpdated", { subject });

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

  return <Dialog open title={deleting ? t("drafts.delete") : t("drafts.resolveConflict")} description={description}
    onOpenChange={(open) => { if (!open && !busy) close(); }}>
    {error && <p className="mb-3 break-words text-sm text-destructive" role="alert">{error}</p>}
    {busy && <p className="mb-3 text-sm text-muted-foreground" role="status">{t("folders.working")}</p>}
    <div className="flex flex-wrap justify-end gap-2">
      <Button type="button" size="sm" variant="ghost" disabled={busy} onClick={close}>{t("common.cancel")}</Button>
      {deleting ? <Button type="button" size="sm" variant="destructive" disabled={busy} onClick={() => void submit()}>{t("common.delete")}</Button> : <>
        <Button type="button" size="sm" variant="outline" disabled={busy} onClick={() => void submit()}>{t("drafts.keepLocal")}</Button>
        <Button type="button" size="sm" variant={serverDeleted ? "destructive" : "default"} disabled={busy} onClick={() => void submit(true)}>
          {serverDeleted ? t("drafts.acceptDeletion") : t("drafts.useServer")}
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
  const { t, language, plural, formatDateTime, formatNumber } = useI18n();
  const accounts = useAppStore((state) => state.accounts);
  const accountById = useMemo(() => new Map(accounts.map((entry) => [entry.id, entry])), [accounts]);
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
  const identity = (item: DraftItem) => `${item.account_id}\u0000${item.logical_id}`;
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
        setSelectedId(`${item.account_id}\u0000${localId}`);
        refresh();
      }
    } catch (reason) {
      if (isCurrent()) setOpenError({ key: draftItemKey(item), message: (reason as Error).message });
    }
  };

  const failedItem = currentScope && openError && items.find((item) => draftItemKey(item) === openError.key);
  const openingItem = items.find((item) => openingDrafts.has(draftItemKey(item)));
  const empty = error ? <div className="empty-state" role="alert">
    <p>{error}</p><Button type="button" size="sm" variant="outline" onClick={refresh}>{t("common.retry")}</Button>
  </div> : <div className="empty-state" role="status">
      {loading ? <LoaderCircle aria-hidden="true" size={24} className="motion-safe:animate-spin" />
        : <span className="empty-icon"><FileText aria-hidden="true" size={25} strokeWidth={1.6} /></span>}
      <p>{loading ? t("drafts.loading") : !native ? t("drafts.desktopOnly") : query ? t("drafts.noResults") : t("drafts.empty")}</p>
    </div>;

  const chooseAction = (kind: DraftAction["kind"], item: DraftItem) => {
    if (isCurrent()) setAction({ kind, item });
  };
  return <>
    <section className="drafts-pane drafts-list-pane" style={{ width: `var(--drag-list-width, ${width}px)` }} aria-label={t("drafts.region")}>
    {header}
    {!items.length ? empty : <>
    {error && <div className="drafts-notice" role="alert">
      <p>{error}</p><Button type="button" size="sm" variant="outline" onClick={refresh}>{t("common.retry")}</Button>
    </div>}
    {openError && failedItem && <div className="drafts-notice" role="alert">
      <p>{t("drafts.openFailed", { subject: draftSubject(failedItem, language) })} {openError.message}</p>
      <Button type="button" size="sm" variant="outline" onClick={() => void open(failedItem)}>{t("drafts.retryOpen")}</Button>
    </div>}
    {openingItem && <p className="drafts-notice" role="status">{t("drafts.opening", { subject: draftSubject(openingItem, language) })}</p>}
    <div className="drafts-scroll" ref={scroll}>
      {query && page && <p className="list-subtitle py-2" role="status">{plural(page.matching, "drafts.resultCountOne", "drafts.resultCount", { count: formatNumber(page.matching) })}</p>}
      <ul role="list" aria-label={t("drafts.list")} aria-busy={loading} style={{ height: virtual.getTotalSize(), position: "relative" }}>
        {virtual.getVirtualItems().map((virtualRow) => {
          const item = items[virtualRow.index];
          const key = draftItemKey(item);
          const account = accountById.get(item.account_id);
          const subject = draftSubject(item, language);
          const date = new Date(item.updated_at * 1000);
          const formattedDate = formatDateTime(date, DRAFT_TIME_OPTS);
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
                <time dateTime={date.toISOString()} title={formattedDate}>{formattedDate}</time></span>
              <span className="draft-recipients truncate" title={item.recipient_summary}>{t("compose.to")} {item.recipient_summary || t("drafts.missingValue")}</span>
              <span className="draft-snippet truncate">{item.snippet === null ? t("drafts.bodyPending") : item.snippet || t("drafts.emptyBody")}</span>
              <span className="draft-row-meta">
              <span className="account-badge" title={account?.email}>
                {account && <span className="account-dot" style={{ background: account.color }} aria-hidden="true" />}
                <span className="truncate">{account?.display_name || account?.email || item.account_id}</span>
              </span>
              {item.attachment_count === null ? <span className="draft-attachment-count">{t("drafts.attachmentsPending")}</span>
                : item.attachment_count > 0 && <span className="draft-attachment-count" aria-label={plural(item.attachment_count, "drafts.attachmentCountOne", "drafts.attachmentCount", { count: formatNumber(item.attachment_count) })}><Paperclip size={12} />{item.attachment_count}</span>}
              </span>
            </button>
            <div className="draft-actions">
              <span className="draft-location">{item.conflict_kind ? t("drafts.conflict") : item.remote ? t("drafts.server") : t("drafts.local")}</span>
              {item.conflict_kind && <Button type="button" size="icon" variant="ghost" disabled={opening}
                title={t("drafts.resolveConflict")} aria-label={t("drafts.resolveDraft", { subject })} onClick={() => chooseAction("conflict", item)}><CircleAlert /></Button>}
              <Button type="button" size="icon" variant="ghost" className="draft-delete" disabled={opening}
                title={t("drafts.delete")} aria-label={t("drafts.deleteNamed", { subject })} onClick={() => chooseAction("delete", item)}><Trash2 /></Button>
            </div>
            {item.sync_error && <p className="draft-sync-error" title={item.sync_error}><CircleAlert size={14} aria-hidden="true" /><span className="truncate">{item.sync_error}</span></p>}
          </li>;
        })}
      </ul>
      {hasMore && <Button type="button" size="sm" variant="outline" className="mx-auto mt-4 flex"
        aria-disabled={loading} onClick={() => { if (!loading) more(); }}>{loading ? t("drafts.loadingMore") : t("drafts.loadMore")}</Button>}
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
  const { t, language } = useI18n();
  const search = useWorkspace((state) => state.search);
  const setSearch = useWorkspace((state) => state.setSearch);
  const folder = useWorkspace((state) => state.folders.folders.find((entry) => entry.id === scope.folder_id));
  const account = useAppStore((state) => state.accounts.find((entry) => entry.id === scope.account_id));
  const title = folder?.name ?? (scope.account_id ? viewLabel("drafts", language) : t("drafts.unified"));
  const accountName = account?.display_name || account?.email;
  const query = search.trim();

  const header = <header className="pane-header drafts-header" data-tauri-drag-region>
      <div className="min-w-0">
        <h1 className="truncate" title={title}>{title}</h1>
        {accountName && <p className="list-subtitle truncate" title={account?.email}>{accountName}</p>}
      </div>
      <div className="search-input drafts-search"><Search aria-hidden="true" size={14.5} />
        <input ref={searchInput} value={search} aria-label={t("drafts.search")} placeholder={t("drafts.searchPlaceholder")}
          onChange={(event) => setSearch(event.target.value)} />
        {search ? <button type="button" aria-label={t("mail.clearSearch")} onClick={() => { setSearch(""); searchInput.current?.focus(); }}><X size={14} /></button>
          : <kbd aria-hidden="true">{/Mac/.test(navigator.platform) ? "⌘K" : "Ctrl K"}</kbd>}
      </div>
    </header>;
  return <main className="drafts-workspace" aria-label={accountName ? `${accountName} ${title}` : title}>
    <DraftList scope={scope} query={query}
      openingDrafts={openingDrafts} openDraft={openDraft} header={header} width={width} divider={divider} />
  </main>;
}
