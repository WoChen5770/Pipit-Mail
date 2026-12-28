import { useI18n } from "../lib/i18n";
import type { MessageKey } from "../lib/i18n/types";
import { memo, useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import * as Tooltip from "@radix-ui/react-tooltip";
import { CircleAlert, ChevronRight, Feather, FileText, Folder as FolderIcon, Newspaper, PenSquare, Plus, RefreshCw, Settings } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import type { DraftMailbox } from "../lib/drafts";
import { command, native } from "../lib/ipc";
import { crossfadeSurface } from "../lib/surface-motion";
import type { Account, Folder, SidebarCountMode, SidebarTotals } from "../lib/types";
import { sidebarViews } from "../lib/unified-views";
import { folderLabel, viewLabel, useWorkspace } from "../store";
import { FolderContextMenu, FolderEditor, type FolderEdit } from "./FolderActions";
import { SidebarScrollbar } from "./SidebarScrollbar";
import { Button } from "./ui/button";

const syncLabels: Record<string, MessageKey> = {
  waiting: "sidebar.waiting",
  syncing: "sidebar.syncing",
  online: "sidebar.connected",
  offline: "sidebar.offline",
  paused: "sidebar.paused",
  reauth_required: "sidebar.reauthRequired",
};

type Node = { key: string; name: string; folder?: Folder; children: Map<string, Node> };
type FolderCount = (folder: Folder) => number;

function SidebarCount({ value, mode }: { value: number; mode: SidebarCountMode | "drafts" }) {
  const { formatNumber, plural } = useI18n();
  if (value <= 0) return null;
  const key = mode === "drafts" ? "sidebar.draftCount" : mode === "unread" ? "sidebar.unreadCount" : "sidebar.mailCount";
  const count = formatNumber(value);
  return <span className="count" title={plural(value, `${key}One`, key, { count })}>{count}</span>;
}

function folderTree(folders: Folder[]) {
  const root = new Map<string, Node>();
  for (const folder of folders) {
    const path = folder.delimiter ? folder.name.split(folder.delimiter).filter(Boolean) : [folder.name];
    let children = root;
    let key = "";
    for (const [index, segment] of path.entries()) {
      key += "/" + segment;
      let node = children.get(segment);
      if (!node) {
        node = { key, name: segment, children: new Map() };
        children.set(segment, node);
      }
      children = node.children;
      if (index === path.length - 1) node.folder = folder;
    }
  }
  return root;
}

const FolderBranch = memo(function FolderBranch({ node, depth, mode, countFor, primaryDraftId, onEdit }: {
  node: Node; depth: number; mode: SidebarCountMode; countFor: FolderCount; primaryDraftId?: string; onEdit?: (edit: FolderEdit) => void;
}) {
  const { t, language } = useI18n();
  const [open, setOpen] = useState(true);
  const folderId = useWorkspace((state) => state.folderId);
  const draftScope = useWorkspace((state) => state.draftScope);
  const setView = useWorkspace((state) => state.setView);
  const folder = node.folder;
  const children = [...node.children.values()];
  const primaryDraft = !!folder && folder.id === primaryDraftId;
  const draft = primaryDraft || folder?.role === "drafts";
  const label = primaryDraft ? viewLabel("drafts", language) : folder && !draft ? folderLabel(folder, language, node.name) : node.name;
  const title = folder && !primaryDraft ? (draft ? folder.name : folderLabel(folder, language)) : label;
  const Icon = draft ? FileText : sidebarViews.find((view) => view.id === folder?.role)?.icon ?? FolderIcon;
  const active = folder && (draft
    ? draftScope?.account_id === folder.account_id && draftScope.folder_id === (primaryDraft ? undefined : folder.id)
    : folder.id === folderId);
  return <div>
    <FolderContextMenu className={"folder-row" + (active ? " active" : "")}
      style={{ paddingLeft: 4 + Math.min(depth, 5) * 10 }} folder={folder}
      label={t("sidebar.folderActions", { name: label })} onEdit={folder ? onEdit : undefined}>
      {children.length > 0 ? <button type="button" className="folder-toggle" aria-label={t(open ? "sidebar.collapseFolder" : "sidebar.expandFolder", { name: label })} aria-expanded={open} onClick={() => crossfadeSurface("sidebar", () => setOpen(!open))}><ChevronRight size={13} className="tree-chevron" data-open={open ? "true" : "false"} /></button> : <span className="folder-toggle" />}
      <button type="button" className="folder-choice" disabled={!folder?.selectable} aria-current={active ? "page" : undefined} onClick={() => { if (folder) setView("folder", folder.id, true); }} title={title}>
        <Icon size={14} /><span className="truncate">{label}</span>
        {folder && <SidebarCount value={countFor(folder)} mode={draft ? "drafts" : mode} />}
      </button>
    </FolderContextMenu>
    {children.length > 0 && <div className="tree-collapse" data-open={open ? "true" : "false"} aria-hidden={!open}><div className="tree-collapse-inner">{children.map((child) => <FolderBranch key={child.key} node={child} depth={depth + 1} mode={mode} countFor={countFor} primaryDraftId={primaryDraftId} onEdit={onEdit} />)}</div></div>}
  </div>;
});

const AccountBranch = memo(function AccountBranch({ account, folders, inboxCount, mode, countFor, draftMailbox, draftCatalogReady, onEdit }: {
  account: Account; folders: Folder[]; inboxCount: number; mode: SidebarCountMode; countFor: FolderCount;
  draftMailbox?: DraftMailbox; draftCatalogReady: boolean;
  onEdit: (account: Account, edit: FolderEdit) => void;
}) {
  const { t, language } = useI18n();
  const [open, setOpen] = useState(false);
  const setForm = useAppStore((state) => state.setAccountForm);
  const setError = useAppStore((state) => state.setError);
  // Keep the virtual entry available while the primary binding is being read.
  const tree = useMemo(() => folderTree(draftCatalogReady ? folders : folders.filter((folder) =>
    folder.role !== "drafts" || !folder.selectable)), [folders, draftCatalogReady]);
  const primaryDraftId = folders.find((folder) => folder.selectable && folder.id === draftMailbox?.folder_id)?.id;
  const draftScope = useWorkspace((state) => state.draftScope);
  const setDraftView = useWorkspace((state) => state.setDraftView);
  const draftsActive = draftScope?.account_id === account.id && !draftScope.folder_id;
  const status = useWorkspace((state) => state.syncStatus[account.id]);
  const phase = !account.enabled ? "paused"
    : status?.phase ?? (account.auth_state === "reauth_required" ? "reauth_required" : "waiting");
  const detail = (status?.phase === phase && (!status.language || status.language === language) ? status.message : null)
    ?? t(syncLabels[phase] ?? "sidebar.waiting");
  const needsAttention = phase === "offline" || phase === "reauth_required";
  const editCallback = useCallback((request: FolderEdit) => {
    setOpen(true);
    onEdit(account, request);
  }, [account, onEdit]);
  const edit = native && account.enabled ? editCallback : undefined;
  const retry = useCallback(() => {
    void command("sync_mailboxes", { accountId: account.id })
      .catch((error: Error) => setError(error.message));
  }, [account.id, setError]);
  return <section className="account-branch" aria-label={account.display_name}>
    <FolderContextMenu className="account-heading" label={t("sidebar.accountActions", { name: account.display_name })} onEdit={edit}>
      <button type="button" aria-expanded={open} onClick={() => crossfadeSurface("sidebar", () => setOpen(!open))} className="nav-item account-toggle" title={account.email}>
        <ChevronRight size={13} className="account-chevron tree-chevron" data-open={open ? "true" : "false"} />
        <span className="account-dot" style={{ background: account.color }} aria-hidden="true" />
        <span className="min-w-0 flex-1 truncate">{account.display_name}</span>
        {!open && <SidebarCount value={inboxCount} mode={mode} />}
      </button>
      {needsAttention && <button type="button" className="account-warning" onClick={() => { if (!open) crossfadeSurface("sidebar", () => setOpen(true)); }} aria-label={detail} title={detail}><CircleAlert size={15} /></button>}
    </FolderContextMenu>
    <div className="tree-collapse" data-open={open ? "true" : "false"} aria-hidden={!open}><div className="tree-collapse-inner"><div className="account-folders">
      {needsAttention && <div className="account-error">
        <p className="break-words text-xs text-destructive" role="status">{detail}</p>
        {phase === "offline" ? <Button variant="ghost" size="sm" onClick={retry}><RefreshCw />{t("sidebar.retrySync")}</Button>
          : <Button variant="ghost" size="sm" onClick={() => setForm(account)}>{t("sidebar.openAccountSettings")}</Button>}
      </div>}
      {phase === "paused" && <p className="px-3 py-1 text-xs text-muted-foreground">{detail}</p>}
      {!primaryDraftId && <div className={"folder-row pl-1" + (draftsActive ? " active" : "")}>
        <span className="folder-toggle" />
        <button type="button" className="folder-choice" title={viewLabel("drafts", language)} aria-current={draftsActive ? "page" : undefined} onClick={() => setDraftView(account.id, true)}>
          <FileText size={14} /><span className="truncate">{viewLabel("drafts", language)}</span>
          <SidebarCount value={draftMailbox?.total ?? 0} mode="drafts" />
        </button>
      </div>}
      {tree.size ? [...tree.values()].map((node) => <FolderBranch key={node.key} node={node} depth={0} mode={mode} countFor={countFor} primaryDraftId={primaryDraftId} onEdit={edit} />)
        : <p className="px-4 py-2 text-xs text-muted-foreground">{phase === "syncing" ? t("sidebar.syncingFolders") : t("sidebar.noFolders")}</p>}
    </div></div></div>
  </section>;
});

const calendarMonths = ["JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC"] as const;

function SidebarGazetteBar({ showSummary, summaryActive, onOpenSummary, onCompose }: {
  showSummary: boolean; summaryActive: boolean; onOpenSummary: () => void; onCompose: () => void;
}) {
  const { t, language, formatDate } = useI18n();
  const [now, setNow] = useState(() => new Date());
  useEffect(() => {
    if (!showSummary) return;
    let timer: ReturnType<typeof setTimeout>;
    const scheduleNext = (current: Date) => {
      const delay = 60_000 - (current.getSeconds() * 1000 + current.getMilliseconds()) + 50;
      timer = setTimeout(tick, delay);
    };
    const tick = () => {
      const current = new Date();
      setNow(current);
      scheduleNext(current);
    };
    const initial = new Date();
    setNow(initial);
    scheduleNext(initial);
    const onVisible = () => {
      if (document.visibilityState === "visible") {
        clearTimeout(timer);
        tick();
      }
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, [showSummary]);
  const composeShortcut = /Mac/.test(navigator.platform) ? "⌘N" : "Ctrl N";
  const summaryLabel = viewLabel("ai-summary", language);
  const composeLabel = t("sidebar.compose");
  if (!showSummary) {
    return <div className="sidebar-primary-actions">
      <button type="button" className="compose-button" aria-label={composeLabel} onClick={onCompose}>
        <PenSquare size={15} aria-hidden="true" />
        <span>{composeLabel}</span>
        <kbd>{composeShortcut}</kbd>
      </button>
    </div>;
  }
  const month = calendarMonths[now.getMonth()];
  const day = String(now.getDate()).padStart(2, "0");
  const hours = String(now.getHours()).padStart(2, "0");
  const minutes = String(now.getMinutes()).padStart(2, "0");
  const weekday = formatDate(now, { weekday: "short" });
  return <Tooltip.Provider delayDuration={180} skipDelayDuration={100}>
    <div className="sidebar-gazette">
      <Tooltip.Root>
        <Tooltip.Trigger asChild>
          <button type="button" className={"sidebar-summary-button" + (summaryActive ? " active" : "")}
            aria-label={summaryLabel} aria-current={summaryActive ? "page" : undefined} onClick={onOpenSummary}>
            <span className="gazette-calendar" aria-hidden="true">
              <span className="gazette-calendar-month">{month}</span>
              <span className="gazette-calendar-day">{day}</span>
            </span>
            <span className="gazette-clock-meta" aria-hidden="true">
              <span className="gazette-clock">{hours}<span className="gazette-clock-colon">:</span>{minutes}</span>
              <span className="gazette-meta-pill">
                <Newspaper size={11} aria-hidden="true" />
                <span className="truncate">{weekday}</span>
              </span>
            </span>
          </button>
        </Tooltip.Trigger>
        <Tooltip.Portal>
          <Tooltip.Content className="sidebar-tooltip" side="top" sideOffset={6} collisionPadding={8}>
            {summaryLabel}
          </Tooltip.Content>
        </Tooltip.Portal>
      </Tooltip.Root>
      <Tooltip.Root>
        <Tooltip.Trigger asChild>
          <button type="button" className="compose-button compose-button-compact" aria-label={composeLabel} onClick={onCompose}>
            <Feather size={18} strokeWidth={1.7} aria-hidden="true" />
          </button>
        </Tooltip.Trigger>
        <Tooltip.Portal>
          <Tooltip.Content className="sidebar-tooltip" side="top" sideOffset={6} collisionPadding={8}>
            <span>{composeLabel}</span>
            <kbd>{composeShortcut}</kbd>
          </Tooltip.Content>
        </Tooltip.Portal>
      </Tooltip.Root>
    </div>
  </Tooltip.Provider>;
}

const EMPTY_FOLDERS: Folder[] = [];

const SidebarSyncFooter = memo(function SidebarSyncFooter({ accounts, onOpenSettings, onError }: {
  accounts: Account[]; onOpenSettings: () => void; onError: (message: string) => void;
}) {
  const { t, formatNumber, plural } = useI18n();
  const syncStatus = useWorkspace((state) => state.syncStatus);
  const syncStatusId = useId();
  const enabledAccounts = accounts.filter((account) => account.enabled);
  const syncing = enabledAccounts.some((account) => syncStatus[account.id]?.phase === "syncing");
  const attention = enabledAccounts.filter((account) =>
    account.auth_state === "reauth_required" || ["offline", "reauth_required"].includes(syncStatus[account.id]?.phase)
  ).length;
  const active = enabledAccounts.length > 0;
  const online = active && enabledAccounts.every((account) => syncStatus[account.id]?.phase === "online");
  const phase = attention ? "offline" : syncing ? "syncing" : online ? "online" : "idle";
  const status = attention ? plural(attention, "sidebar.attentionOne", "sidebar.attention", { count: formatNumber(attention) }) : syncing ? t("sidebar.syncing")
    : online ? t("sidebar.allConnected") : active ? t("sidebar.waiting") : accounts.length ? t("sidebar.syncPaused") : t("sidebar.noAccounts");
  return <footer className="sidebar-footer">
    <button type="button" className="nav-item sidebar-settings" aria-label={t("settings.title")} title={t("settings.title")} onClick={onOpenSettings}><Settings size={15.5} aria-hidden="true" /></button>
    <span className="sync-status" role="status" title={status} id={syncStatusId}>
      <span className="status-dot" data-phase={phase} aria-hidden="true" />
      <span className="sr-only">{status}</span>
    </span>
    <Button type="button" size="icon" variant="ghost" className="sync-refresh-btn" aria-label={t("sidebar.syncMail")} aria-describedby={syncStatusId}
      title={t("sidebar.syncMail")} disabled={!native || !active} data-syncing={syncing || undefined} onClick={() => void command("sync_mailboxes", {}).catch((error: Error) => onError(error.message))}>
      <RefreshCw className="sync-refresh-icon" />
    </Button>
  </footer>;
});

export const Sidebar = memo(function Sidebar({ width, pendingTodoCount, onCompose }: {
  width: number; pendingTodoCount: number | null; onCompose: () => void;
}) {
  const { t, language, formatNumber } = useI18n();
  const { accounts, preferences, setAccountForm, setSettingsOpen, setError } = useAppStore(useShallow((state) => ({
    accounts: state.accounts,
    preferences: state.preferences,
    setAccountForm: state.setAccountForm,
    setSettingsOpen: state.setSettingsOpen,
    setError: state.setError,
  })));
  const { view, setView, folders, revision, draftScope, draftMailboxes, setDraftMailboxes } = useWorkspace(useShallow((state) => ({
    view: state.view,
    setView: state.setView,
    folders: state.folders,
    revision: state.revision,
    draftScope: state.draftScope,
    draftMailboxes: state.draftMailboxes,
    setDraftMailboxes: state.setDraftMailboxes,
  })));
  const mode = preferences.sidebar_count_mode;
  const [folderEdit, setFolderEdit] = useState<{ account: Account; edit: FolderEdit } | null>(null);
  const [totals, setTotals] = useState<SidebarTotals | null>(null);
  const [unifiedDraftTotal, setUnifiedDraftTotal] = useState(0);
  const [draftFolderTotals, setDraftFolderTotals] = useState<Record<string, number>>({});
  const scrollRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!native || mode !== "all") return;
    let current = true;
    const timer = window.setTimeout(() => {
      void command("get_sidebar_totals")
        .then((result) => { if (current) setTotals(result); })
        .catch((error: Error) => { if (current) setError(error.message); });
    }, revision > 0 ? 120 : 0);
    return () => { current = false; window.clearTimeout(timer); };
  }, [mode, revision, setError]);
  useEffect(() => {
    if (!native || !accounts.length) return;
    let current = true;
    const timer = window.setTimeout(() => {
      void command("list_draft_items", { request: { limit: 1 } })
        .then(({ total }) => { if (current) setUnifiedDraftTotal(total); }, () => {});
      void command("get_draft_mailboxes").then(async (mailboxes) => {
        if (!current) return;
        setDraftMailboxes(mailboxes);
        // The mailbox catalog counts the primary scope. Other Drafts folders have exact-folder totals.
        const primaryIds = new Set(mailboxes.map(({ folder_id }) => folder_id));
        const additional = folders.folders.filter((folder) => folder.selectable && folder.role === "drafts" && !primaryIds.has(folder.id));
        if (!additional.length) {
          if (current) setDraftFolderTotals((prev) => Object.keys(prev).length ? {} : prev);
          return;
        }
        const results = await Promise.allSettled(additional.map(async ({ id, account_id }) => {
          const { total } = await command("list_draft_items", { request: { account_id, folder_id: id, limit: 1 } });
          return [id, total] as const;
        }));
        if (current) setDraftFolderTotals(Object.fromEntries(results.flatMap((result) => result.status === "fulfilled" ? [result.value] : [])));
      }, () => {});
    }, revision > 0 ? 120 : 0);
    return () => { current = false; window.clearTimeout(timer); };
  }, [accounts.length, folders.folders, revision, setDraftMailboxes]);
  const showTopSummary = !preferences.hidden_unified_views.includes("ai-summary");
  const summaryActive = view === "ai-summary";
  const visibleViews = sidebarViews.filter(({ id }) => id === "outbox"
    ? folders.outbox_count > 0 : id !== "ai-summary" && !preferences.hidden_unified_views.includes(id));
  const showUnifiedViews = visibleViews.some(({ id }) => id !== "outbox");
  const inboxCount = mode === "all" ? totals?.inbox ?? 0 : folders.inbox_unread;
  const draftByAccount = useMemo(() => new Map(draftMailboxes?.map((mailbox) => [mailbox.account_id, mailbox])), [draftMailboxes]);
  const foldersByAccount = useMemo(() => {
    const map = new Map<string, Folder[]>();
    for (const folder of folders.folders) {
      const list = map.get(folder.account_id);
      if (list) list.push(folder);
      else map.set(folder.account_id, [folder]);
    }
    return map;
  }, [folders.folders]);
  const countFor = useCallback((folder: Folder) => {
    const primary = draftByAccount.get(folder.account_id);
    if (primary?.folder_id === folder.id) return primary.total;
    if (folder.role === "drafts") return draftFolderTotals[folder.id] ?? 0;
    return mode === "all" ? totals?.folders[folder.id] ?? 0 : folder.unread_count;
  }, [draftByAccount, draftFolderTotals, mode, totals]);
  const handleEditFolder = useCallback((target: Account, request: FolderEdit) => {
    setFolderEdit({ account: target, edit: request });
  }, []);
  const handleOpenSettings = useCallback(() => setSettingsOpen(true), [setSettingsOpen]);
  const handleOpenSummary = useCallback(() => setView("ai-summary", undefined, true), [setView]);
  return <aside className="sidebar" style={{ width: `var(--drag-sidebar-width, ${width}px)` }}>
    <header className="app-brand" data-tauri-drag-region>
      <div className="brand-heading">
        <span className="brand-icon"><img className="brand-mark-light" src="/pipit.svg" alt="" /><img className="brand-mark-dark" src="/pipit-white.svg" alt="" /></span>
        <span className="brand-name"><span className="brand-name-primary">Pipit</span> <span className="brand-name-suffix">Mail</span></span>
      </div>
      <p className="brand-tagline">{t("sidebar.tagline")}</p>
    </header>
    <SidebarGazetteBar showSummary={showTopSummary} summaryActive={summaryActive}
      onOpenSummary={handleOpenSummary} onCompose={onCompose} />
    <div ref={scrollRef} className="sidebar-scroll" data-crossfade-surface="sidebar">
      <SidebarScrollbar scrollRef={scrollRef} />
      <div className="sidebar-scroll-content">
        {showUnifiedViews && <div className="section-label">{t("settings.unifiedViews")}</div>}
        {visibleViews.length > 0 && <nav className="space-y-0.5" aria-label={showUnifiedViews ? t("settings.unifiedViews") : viewLabel("outbox", language)}>
          {visibleViews.map(({ id, icon: Icon }) => {
            const active = (view === id && (id !== "drafts" || !draftScope?.account_id)) || (id === "contacts" && view === "correspondence");
            return <button key={id} onClick={() => setView(id, undefined, true)} aria-current={active ? "page" : undefined} className={"nav-item" + (active ? " active" : "")}>
              <Icon size={15.5} /><span className="unified-view-label truncate" title={viewLabel(id, language)}>{viewLabel(id, language)}</span>
              {id === "inbox" && <SidebarCount value={inboxCount} mode={mode} />}
              {id === "drafts" && <SidebarCount value={accounts.length ? unifiedDraftTotal : 0} mode="drafts" />}
              {id === "outbox" && <span className="count">{formatNumber(folders.outbox_count)}</span>}
              {id === "todos" && pendingTodoCount != null && <span className="count" title={t("sidebar.pendingTodos", { count: formatNumber(pendingTodoCount) })}>{formatNumber(pendingTodoCount)}</span>}
            </button>;
          })}
        </nav>}
        <div className={visibleViews.length > 0 ? "section-label mt-5" : "section-label"}>{t("settings.accounts")}</div>
        {accounts.map((account) => {
          const accountFolders = foldersByAccount.get(account.id) ?? EMPTY_FOLDERS;
          const accountInbox = mode === "all" ? totals?.account_inboxes[account.id] ?? 0
            : accountFolders.reduce((sum, folder) => sum + (folder.role === "inbox" ? folder.unread_count : 0), 0);
          return <AccountBranch key={account.id} account={account} folders={accountFolders} inboxCount={accountInbox} mode={mode} countFor={countFor}
            draftMailbox={draftByAccount.get(account.id)} draftCatalogReady={draftMailboxes !== null} onEdit={handleEditFolder} />;
        })}
        <button className="nav-item add-account" onClick={() => setAccountForm("new")}><Plus size={15} />{t("sidebar.addAccount")}</button>
      </div>
    </div>
    <SidebarSyncFooter accounts={accounts} onOpenSettings={handleOpenSettings} onError={setError} />
    {folderEdit && <FolderEditor {...folderEdit} onClose={() => setFolderEdit(null)} />}
  </aside>;
});
