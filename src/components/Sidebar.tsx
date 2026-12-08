import { useEffect, useId, useMemo, useState } from "react";
import { CircleAlert, ChevronRight, FileText, Folder as FolderIcon, Inbox, ListTodo, Paperclip, PenSquare, Plus, RefreshCw, Send, Settings, Sparkles, Star, UploadCloud, UsersRound, type LucideIcon } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import type { DraftMailbox } from "../lib/drafts";
import { command, native } from "../lib/ipc";
import { crossfadeSurface } from "../lib/surface-motion";
import type { Account, Folder, SidebarCountMode, SidebarTotals } from "../lib/types";
import { folderLabel, labels, useWorkspace, type View } from "../store";
import { FolderContextMenu, FolderEditor, type FolderEdit } from "./FolderActions";
import { Button } from "./ui/button";

const views: { id: Exclude<View, "correspondence">; icon: LucideIcon }[] = [
  { id: "inbox", icon: Inbox }, { id: "starred", icon: Star }, { id: "sent", icon: Send },
  { id: "drafts", icon: FileText }, { id: "outbox", icon: UploadCloud }, { id: "contacts", icon: UsersRound },
  { id: "ai-summary", icon: Sparkles }, { id: "todos", icon: ListTodo }, { id: "attachments", icon: Paperclip },
];

const syncLabels: Record<string, string> = {
  waiting: "等待同步",
  syncing: "正在同步",
  online: "已连接",
  offline: "同步遇到错误",
  paused: "已暂停",
  reauth_required: "需要重新授权",
};

type Node = { key: string; name: string; folder?: Folder; children: Map<string, Node> };
type FolderCount = (folder: Folder) => number;

function SidebarCount({ value, mode }: { value: number; mode: SidebarCountMode | "drafts" }) {
  const unit = mode === "drafts" ? "草稿" : mode === "unread" ? "未读邮件" : "邮件";
  return value > 0 ? <span className="count" title={`${value} 封${unit}`}>{value}</span> : null;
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

function FolderBranch({ node, depth, mode, countFor, primaryDraftId, onEdit }: {
  node: Node; depth: number; mode: SidebarCountMode; countFor: FolderCount; primaryDraftId?: string; onEdit?: (edit: FolderEdit) => void;
}) {
  const [open, setOpen] = useState(true);
  const folderId = useWorkspace((state) => state.folderId);
  const draftScope = useWorkspace((state) => state.draftScope);
  const setView = useWorkspace((state) => state.setView);
  const folder = node.folder;
  const children = [...node.children.values()];
  const primaryDraft = !!folder && folder.id === primaryDraftId;
  const draft = primaryDraft || folder?.role === "drafts";
  const label = primaryDraft ? labels.drafts : folder && !draft ? folderLabel(folder, node.name) : node.name;
  const Icon = draft ? FileText : views.find((view) => view.id === folder?.role)?.icon ?? FolderIcon;
  const active = folder && (draft
    ? draftScope?.account_id === folder.account_id && draftScope.folder_id === (primaryDraft ? undefined : folder.id)
    : folder.id === folderId);
  return <div>
    <FolderContextMenu className={"folder-row" + (active ? " active" : "")}
      style={{ paddingLeft: 4 + Math.min(depth, 5) * 10 }} folder={folder}
      label={"文件夹操作 " + label} onEdit={folder ? onEdit : undefined}>
      {children.length > 0 ? <button type="button" className="folder-toggle" aria-label={open ? "折叠 " + label : "展开 " + label} aria-expanded={open} onClick={() => crossfadeSurface("sidebar", () => setOpen(!open))}><ChevronRight size={13} className="tree-chevron" data-open={open ? "true" : "false"} /></button> : <span className="folder-toggle" />}
      <button type="button" className="folder-choice" disabled={!folder?.selectable} aria-current={active ? "page" : undefined} onClick={() => { if (folder) setView("folder", folder.id, true); }} title={folder?.name ?? node.name}>
        <Icon size={14} /><span className="truncate">{label}</span>
        {folder && <SidebarCount value={countFor(folder)} mode={draft ? "drafts" : mode} />}
      </button>
    </FolderContextMenu>
    {children.length > 0 && <div className="tree-collapse" data-open={open ? "true" : "false"} aria-hidden={!open}><div className="tree-collapse-inner">{children.map((child) => <FolderBranch key={child.key} node={child} depth={depth + 1} mode={mode} countFor={countFor} primaryDraftId={primaryDraftId} onEdit={onEdit} />)}</div></div>}
  </div>;
}

function AccountBranch({ account, folders, inboxCount, mode, countFor, draftMailbox, draftCatalogReady, onEdit }: {
  account: Account; folders: Folder[]; inboxCount: number; mode: SidebarCountMode; countFor: FolderCount;
  draftMailbox?: DraftMailbox; draftCatalogReady: boolean;
  onEdit: (account: Account, edit: FolderEdit) => void;
}) {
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
  const detail = status?.phase === phase ? status.message ?? syncLabels[phase] : syncLabels[phase];
  const needsAttention = phase === "offline" || phase === "reauth_required";
  const edit = native && account.enabled ? (request: FolderEdit) => {
    setOpen(true);
    onEdit(account, request);
  } : undefined;
  const retry = () => {
    void command("sync_mailboxes", { accountId: account.id })
      .catch((error: Error) => setError(error.message));
  };
  return <section className="account-branch" aria-label={account.display_name}>
    <FolderContextMenu className="account-heading" label={"账户操作 " + account.display_name} onEdit={edit}>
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
        {phase === "offline" ? <Button variant="ghost" size="sm" onClick={retry}><RefreshCw />重试同步</Button>
          : <Button variant="ghost" size="sm" onClick={() => setForm(account)}>打开账户设置</Button>}
      </div>}
      {phase === "paused" && <p className="px-3 py-1 text-xs text-muted-foreground">{detail}</p>}
      {!primaryDraftId && <div className={"folder-row pl-1" + (draftsActive ? " active" : "")}>
        <span className="folder-toggle" />
        <button type="button" className="folder-choice" title={labels.drafts} aria-current={draftsActive ? "page" : undefined} onClick={() => setDraftView(account.id, true)}>
          <FileText size={14} /><span className="truncate">{labels.drafts}</span>
          <SidebarCount value={draftMailbox?.total ?? 0} mode="drafts" />
        </button>
      </div>}
      {tree.size ? [...tree.values()].map((node) => <FolderBranch key={node.key} node={node} depth={0} mode={mode} countFor={countFor} primaryDraftId={primaryDraftId} onEdit={edit} />)
        : <p className="px-4 py-2 text-xs text-muted-foreground">{phase === "syncing" ? "正在同步文件夹…" : "暂无已同步文件夹"}</p>}
    </div></div></div>
  </section>;
}

export function Sidebar({ width, pendingTodoCount, onCompose }: {
  width: number; pendingTodoCount: number | null; onCompose: () => void;
}) {
  const { accounts, preferences, setAccountForm, setSettingsOpen, setError } = useAppStore();
  const { view, setView, folders, syncStatus, revision, draftScope, draftMailboxes, setDraftMailboxes } = useWorkspace();
  const syncStatusId = useId();
  const mode = preferences.sidebar_count_mode;
  const [folderEdit, setFolderEdit] = useState<{ account: Account; edit: FolderEdit } | null>(null);
  const [totals, setTotals] = useState<SidebarTotals | null>(null);
  const [unifiedDraftTotal, setUnifiedDraftTotal] = useState(0);
  const [draftFolderTotals, setDraftFolderTotals] = useState<Record<string, number>>({});
  useEffect(() => {
    if (!native || mode !== "all") return;
    let current = true;
    void command("get_sidebar_totals")
      .then((result) => { if (current) setTotals(result); })
      .catch((error: Error) => { if (current) setError(error.message); });
    return () => { current = false; };
  }, [mode, revision, setError]);
  useEffect(() => {
    if (!native || !accounts.length) return;
    let current = true;
    void command("list_draft_items", { request: { limit: 1 } })
      .then(({ total }) => { if (current) setUnifiedDraftTotal(total); }, () => {});
    void command("get_draft_mailboxes").then(async (mailboxes) => {
      if (!current) return;
      setDraftMailboxes(mailboxes);
      // The mailbox catalog counts the primary scope. Other Drafts folders have exact-folder totals.
      const primaryIds = new Set(mailboxes.map(({ folder_id }) => folder_id));
      const additional = folders.folders.filter((folder) => folder.selectable && folder.role === "drafts" && !primaryIds.has(folder.id));
      const results = await Promise.allSettled(additional.map(async ({ id, account_id }) => {
        const { total } = await command("list_draft_items", { request: { account_id, folder_id: id, limit: 1 } });
        return [id, total] as const;
      }));
      if (current) setDraftFolderTotals(Object.fromEntries(results.flatMap((result) => result.status === "fulfilled" ? [result.value] : [])));
    }, () => {});
    return () => { current = false; };
  }, [accounts.length, folders.folders, revision, setDraftMailboxes]);
  const inboxCount = mode === "all" ? totals?.inbox ?? 0 : folders.inbox_unread;
  const draftByAccount = new Map(draftMailboxes?.map((mailbox) => [mailbox.account_id, mailbox]));
  const countFor = (folder: Folder) => {
    const primary = draftByAccount.get(folder.account_id);
    if (primary?.folder_id === folder.id) return primary.total;
    if (folder.role === "drafts") return draftFolderTotals[folder.id] ?? 0;
    return mode === "all" ? totals?.folders[folder.id] ?? 0 : folder.unread_count;
  };
  const enabledAccounts = accounts.filter((account) => account.enabled);
  const syncing = enabledAccounts.some((account) => syncStatus[account.id]?.phase === "syncing");
  const attention = enabledAccounts.filter((account) =>
    account.auth_state === "reauth_required" || ["offline", "reauth_required"].includes(syncStatus[account.id]?.phase)
  ).length;
  const active = enabledAccounts.length > 0;
  const online = active && enabledAccounts.every((account) => syncStatus[account.id]?.phase === "online");
  const phase = attention ? "offline" : syncing ? "syncing" : online ? "online" : "idle";
  const status = attention ? `${attention} 个账户需要处理` : syncing ? "正在同步"
    : online ? "所有启用的账户均已连接" : active ? "等待同步" : accounts.length ? "同步已暂停" : "未连接邮箱";
  return <aside className="sidebar" style={{ width }}>
    <header className="app-brand" data-tauri-drag-region>
      <div className="brand-heading">
        <span className="brand-icon"><img src="/pipit.svg" alt="" /></span>
        <span className="brand-name">Pipit Mail</span>
      </div>
      <p className="brand-tagline">Follow the words upon the journey.</p>
    </header>
    <button type="button" className="compose-button" onClick={onCompose}>
      <PenSquare size={15} />
      <span>写邮件</span>
      <kbd>{/Mac/.test(navigator.platform) ? "⌘N" : "Ctrl N"}</kbd>
    </button>
    <div className="sidebar-scroll" data-crossfade-surface="sidebar">
      <div className="section-label">统一视图</div>
      <nav className="space-y-0.5" aria-label="统一视图">
        {views.filter(({ id }) => id !== "outbox" || folders.outbox_count > 0).map(({ id, icon: Icon }) => {
          const active = (view === id && (id !== "drafts" || !draftScope?.account_id)) || (id === "contacts" && view === "correspondence");
          return <button key={id} onClick={() => setView(id, undefined, true)} aria-current={active ? "page" : undefined} className={"nav-item" + (active ? " active" : "")}>
            <Icon size={15.5} /><span className="truncate">{labels[id]}</span>
            {id === "inbox" && <SidebarCount value={inboxCount} mode={mode} />}
            {id === "drafts" && <SidebarCount value={accounts.length ? unifiedDraftTotal : 0} mode="drafts" />}
            {id === "outbox" && <span className="count">{folders.outbox_count}</span>}
            {id === "todos" && pendingTodoCount != null && <span className="count" title={pendingTodoCount + " 项待处理"}>{pendingTodoCount}</span>}
          </button>;
        })}
      </nav>
      <div className="section-label mt-5">邮箱账户</div>
      {accounts.map((account) => {
        const accountFolders = folders.folders.filter((folder) => folder.account_id === account.id);
        const accountInbox = mode === "all" ? totals?.account_inboxes[account.id] ?? 0
          : accountFolders.reduce((sum, folder) => sum + (folder.role === "inbox" ? folder.unread_count : 0), 0);
        return <AccountBranch key={account.id} account={account} folders={accountFolders} inboxCount={accountInbox} mode={mode} countFor={countFor}
          draftMailbox={draftByAccount.get(account.id)} draftCatalogReady={draftMailboxes !== null} onEdit={(target, request) => setFolderEdit({ account: target, edit: request })} />;
      })}
      <button className="nav-item add-account" onClick={() => setAccountForm("new")}><Plus size={15} />添加邮箱</button>
    </div>
    <footer className="sidebar-footer">
      <button type="button" className="nav-item sidebar-settings" onClick={() => setSettingsOpen(true)}><Settings size={15.5} />偏好设置</button>
      <span className="sync-status" role="status" title={status} id={syncStatusId}>
        <span className="status-dot" data-phase={phase} aria-hidden="true" />
        <span className="sr-only">{status}</span>
      </span>
      <Button type="button" size="icon" variant="ghost" className="sync-refresh-btn" aria-label="同步邮件" aria-describedby={syncStatusId}
        title="同步邮件" disabled={!native || !active} onClick={() => void command("sync_mailboxes", {}).catch((error: Error) => setError(error.message))}>
        <RefreshCw className={syncing ? "motion-safe:animate-spin" : ""} />
      </Button>
    </footer>
    {folderEdit && <FolderEditor {...folderEdit} onClose={() => setFolderEdit(null)} />}
  </aside>;
}
