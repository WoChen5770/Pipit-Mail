import { useEffect, useEffectEvent, useLayoutEffect, useRef, useState, type RefObject } from "react";
import { CircleAlert, FileText, LoaderCircle, Search, Trash2, X } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { draftItemKey, draftItemTarget, type DraftItem, type DraftPage, type DraftScope } from "../lib/drafts";
import { command, native } from "../lib/ipc";
import { labels, useWorkspace } from "../store";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";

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
  const key = revision + ":" + retry;
  const [result, setResult] = useState<DraftResults>({ key, page: null, offset: 0, pending: native ? "refresh" : null, error: null });
  const latest = useEffectEvent(() => result);
  const more = useRef<() => void>(null);

  useEffect(() => {
    if (!native) return;
    const previous = latest();
    let live = true;
    let pending = false;
    let page = previous.page;
    let offset = previous.offset;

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
    const end = Math.max(PAGE_SIZE, offset) + (previous.pending === "more" ? PAGE_SIZE : 0);
    const timer = window.setTimeout(() => void load(0, end, "refresh"), query && !page ? 160 : 0);
    return () => {
      live = false;
      more.current = null;
      window.clearTimeout(timer);
    };
  }, [key, query, scope]);

  const fresh = result.key === key;
  return {
    page: result.page,
    loading: native && (!fresh || result.pending !== null),
    error: fresh ? result.error : null,
    hasMore: result.page !== null && result.offset < result.page.matching,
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

type OpenDraft = (item: DraftItem, isCurrent: () => boolean) => Promise<void>;

// The parent keys this component by scope and query so its rows and actions
// are cleared immediately while the next request is pending.
function DraftList({ scope, query, openingDrafts, openDraft }: {
  scope: DraftScope; query: string; openingDrafts: ReadonlySet<string>; openDraft: OpenDraft;
}) {
  const accounts = useAppStore((state) => state.accounts);
  const { page, loading, error, hasMore, more, refresh } = useDraftItems(scope, query);
  const [action, setAction] = useState<DraftAction | null>(null);
  const [openError, setOpenError] = useState<{ key: string; message: string } | null>(null);
  const live = useRef(false);
  useLayoutEffect(() => {
    live.current = true;
    return () => { live.current = false; };
  }, []);

  const isCurrent = () => {
    const state = useWorkspace.getState();
    return live.current && state.draftScope === scope && state.search.trim() === query;
  };
  const open = async (item: DraftItem) => {
    if (!isCurrent()) return;
    setOpenError(null);
    try {
      await openDraft(item, isCurrent);
    } catch (reason) {
      if (isCurrent()) setOpenError({ key: draftItemKey(item), message: (reason as Error).message });
    }
  };

  const items = page?.items ?? [];
  const failedItem = openError && items.find((item) => draftItemKey(item) === openError.key);
  const openingItem = items.find((item) => openingDrafts.has(draftItemKey(item)));
  if (!items.length) {
    if (error) return <div className="empty-state" role="alert">
      <p>{error}</p><Button type="button" size="sm" variant="outline" onClick={refresh}>重试</Button>
    </div>;
    return <div className="empty-state" role="status">
      {loading ? <LoaderCircle aria-hidden="true" size={24} className="motion-safe:animate-spin" />
        : <span className="empty-icon"><FileText aria-hidden="true" size={25} strokeWidth={1.6} /></span>}
      <p>{loading ? "正在载入草稿…" : !native ? "请在桌面应用中查看草稿" : query ? "未找到符合条件的草稿" : "此处暂无草稿"}</p>
    </div>;
  }

  const chooseAction = (kind: DraftAction["kind"], item: DraftItem) => {
    if (isCurrent()) setAction({ kind, item });
  };
  return <>
    {error && <div className="drafts-notice" role="alert">
      <p>{error}</p><Button type="button" size="sm" variant="outline" onClick={refresh}>重试</Button>
    </div>}
    {openError && failedItem && <div className="drafts-notice" role="alert">
      <p>无法打开「{draftSubject(failedItem)}」。{openError.message}</p>
      <Button type="button" size="sm" variant="outline" onClick={() => void open(failedItem)}>重试打开</Button>
    </div>}
    {openingItem && <p className="drafts-notice" role="status">正在载入「{draftSubject(openingItem)}」…</p>}
    <div className="utility-scroll drafts-scroll">
      {query && page && <p className="list-subtitle py-2" role="status">{formatCount(page.matching)} 条结果</p>}
      <ul role="list" aria-label="草稿列表" aria-busy={loading}>
        {items.map((item) => {
          const key = draftItemKey(item);
          const account = accounts.find((entry) => entry.id === item.account_id);
          const subject = draftSubject(item);
          const date = new Date(item.updated_at * 1000);
          const opening = openingDrafts.has(key);
          return <li className="draft-row" key={key}>
            <button type="button" className="draft-open" disabled={opening} onClick={() => void open(item)}>
              <span className="draft-subject truncate" title={subject}>{subject}</span>
              <span className="account-badge" title={account?.email}>
                {account && <span className="account-dot" style={{ background: account.color }} aria-hidden="true" />}
                <span className="truncate">{account?.display_name || account?.email || item.account_id}</span>
              </span>
              <time dateTime={date.toISOString()}>{dateFormat.format(date)}</time>
            </button>
            <div className="draft-actions">
              {item.conflict_kind && <Button type="button" size="sm" variant="outline" disabled={opening}
                aria-label={`处理草稿冲突 ${subject}`} onClick={() => chooseAction("conflict", item)}>处理冲突</Button>}
              <Button type="button" size="icon" variant="ghost" className="draft-delete" disabled={opening}
                title="删除草稿" aria-label={`删除草稿 ${subject}`} onClick={() => chooseAction("delete", item)}><Trash2 /></Button>
            </div>
            {item.sync_error && <p className="draft-sync-error"><CircleAlert size={14} aria-hidden="true" />{item.sync_error}</p>}
          </li>;
        })}
      </ul>
      {hasMore && <Button type="button" size="sm" variant="outline" className="mx-auto mt-4 flex"
        aria-disabled={loading} onClick={() => { if (!loading) more(); }}>{loading ? "正在载入…" : "显示更多草稿"}</Button>}
    </div>
    {action && <DraftActionDialog action={action} close={() => setAction(null)} isCurrent={isCurrent} />}
  </>;
}

export function Drafts({ scope, searchInput, openingDrafts, openDraft }: {
  scope: DraftScope;
  searchInput: RefObject<HTMLInputElement | null>;
  openingDrafts: ReadonlySet<string>;
  openDraft: OpenDraft;
}) {
  const search = useWorkspace((state) => state.search);
  const setSearch = useWorkspace((state) => state.setSearch);
  const folder = useWorkspace((state) => state.folders.folders.find((entry) => entry.id === scope.folder_id));
  const account = useAppStore((state) => state.accounts.find((entry) => entry.id === scope.account_id));
  const title = folder?.name ?? (scope.account_id ? labels.drafts : "统一草稿");
  const accountName = account?.display_name || account?.email;
  const query = search.trim();

  return <main className="utility-pane drafts-pane" aria-label={accountName ? `${accountName} ${title}` : title}>
    <header className="pane-header drafts-header" data-tauri-drag-region>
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
    </header>
    <DraftList key={JSON.stringify([scope.account_id, scope.folder_id, query])} scope={scope} query={query} openingDrafts={openingDrafts} openDraft={openDraft} />
  </main>;
}
