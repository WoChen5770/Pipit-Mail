import { useEffect, useMemo, useState } from "react";
import { CircleAlert, ChevronRight, FileText, Folder as FolderIcon, Inbox, Paperclip, PenSquare, Plus, RefreshCw, Send, Settings, Star, UploadCloud, UsersRound, type LucideIcon } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { command, native } from "../lib/ipc";
import type { Account, Folder, SidebarCountMode, SidebarTotals } from "../lib/types";
import { folderLabel, labels, useWorkspace, type View } from "../store";
import { FolderContextMenu, FolderEditor, type FolderEdit } from "./FolderActions";
import { Button } from "./ui/button";

const views: { id: Exclude<View, "correspondence">; icon: LucideIcon }[] = [
  { id: "inbox", icon: Inbox }, { id: "starred", icon: Star }, { id: "drafts", icon: FileText },
  { id: "sent", icon: Send }, { id: "outbox", icon: UploadCloud }, { id: "attachments", icon: Paperclip },
  { id: "contacts", icon: UsersRound },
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

function SidebarCount({ value, mode }: { value: number; mode: SidebarCountMode }) {
  return value > 0 ? <span className="count" title={`${value} 封${mode === "unread" ? "未读" : ""}邮件`}>{value}</span> : null;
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

function FolderBranch({ node, depth, mode, countFor, onEdit }: {
  node: Node; depth: number; mode: SidebarCountMode; countFor: FolderCount; onEdit?: (edit: FolderEdit) => void;
}) {
  const [open, setOpen] = useState(true);
  const current = useWorkspace((state) => state.folderId);
  const select = useWorkspace((state) => state.setView);
  const folder = node.folder;
  const children = [...node.children.values()];
  const label = folder ? folderLabel(folder, node.name) : node.name;
  const Icon = views.find((view) => view.id === folder?.role)?.icon ?? FolderIcon;
  const active = folder?.id === current;
  return <div>
    <FolderContextMenu className={"folder-row" + (active ? " active" : "")}
      style={{ paddingLeft: 4 + Math.min(depth, 5) * 10 }} folder={folder}
      label={"文件夹操作 " + label} onEdit={folder ? onEdit : undefined}>
      {children.length > 0 ? <button type="button" className="folder-toggle" aria-label={open ? "折叠 " + label : "展开 " + label} aria-expanded={open} onClick={() => setOpen(!open)}><ChevronRight size={13} className="tree-chevron" data-open={open ? "true" : "false"} /></button> : <span className="folder-toggle" />}
      <button type="button" className="folder-choice" disabled={!folder?.selectable} aria-current={active ? "page" : undefined} onClick={() => { if (folder) select("folder", folder.id); }} title={folder?.name ?? node.name}>
        <Icon size={14} /><span className="truncate">{label}</span>
        {folder && <SidebarCount value={countFor(folder)} mode={mode} />}
      </button>
    </FolderContextMenu>
    {children.length > 0 && <div className="tree-collapse" data-open={open ? "true" : "false"} aria-hidden={!open}><div className="tree-collapse-inner">{children.map((child) => <FolderBranch key={child.folder?.id ?? child.key} node={child} depth={depth + 1} mode={mode} countFor={countFor} onEdit={onEdit} />)}</div></div>}
  </div>;
}

function AccountBranch({ account, folders, inboxCount, mode, countFor, onEdit }: {
  account: Account; folders: Folder[]; inboxCount: number; mode: SidebarCountMode; countFor: FolderCount;
  onEdit: (account: Account, edit: FolderEdit) => void;
}) {
  const [open, setOpen] = useState(false);
  const setForm = useAppStore((state) => state.setAccountForm);
  const setError = useAppStore((state) => state.setError);
  const tree = useMemo(() => folderTree(folders), [folders]);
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
  return <section className="account-branch">
    <FolderContextMenu className="account-heading" label={"账户操作 " + account.display_name} onEdit={edit}>
      <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className="nav-item account-toggle" title={account.email}>
        <ChevronRight size={13} className="account-chevron tree-chevron" data-open={open ? "true" : "false"} />
        <span className="account-dot" style={{ background: account.color }} aria-hidden="true" />
        <span className="min-w-0 flex-1 truncate">{account.display_name}</span>
        {!open && <SidebarCount value={inboxCount} mode={mode} />}
      </button>
      {needsAttention && <button type="button" className="account-warning" onClick={() => setOpen(true)} aria-label={detail} title={detail}><CircleAlert size={15} /></button>}
    </FolderContextMenu>
    <div className="tree-collapse" data-open={open ? "true" : "false"} aria-hidden={!open}><div className="tree-collapse-inner"><div className="account-folders">
      {needsAttention && <div className="account-error">
        <p className="break-words text-xs text-destructive" role="status">{detail}</p>
        {phase === "offline" ? <Button variant="ghost" size="sm" onClick={retry}><RefreshCw />重试同步</Button>
          : <Button variant="ghost" size="sm" onClick={() => setForm(account)}>打开账户设置</Button>}
      </div>}
      {phase === "paused" && <p className="px-3 py-1 text-xs text-muted-foreground">{detail}</p>}
      {tree.size ? [...tree.values()].map((node) => <FolderBranch key={node.folder?.id ?? node.key} node={node} depth={0} mode={mode} countFor={countFor} onEdit={edit} />)
        : <p className="px-4 py-2 text-xs text-muted-foreground">{phase === "syncing" ? "正在同步文件夹…" : "暂无已同步文件夹"}</p>}
    </div></div></div>
  </section>;
}

export function Sidebar({ width, onCompose }: { width: number; onCompose: () => void }) {
  const { accounts, preferences, setAccountForm, setSettingsOpen, setError } = useAppStore();
  const { view, setView, folders, syncStatus, revision } = useWorkspace();
  const mode = preferences.sidebar_count_mode;
  const [folderEdit, setFolderEdit] = useState<{ account: Account; edit: FolderEdit } | null>(null);
  const [totals, setTotals] = useState<SidebarTotals | null>(null);
  useEffect(() => {
    if (!native || mode !== "all") return;
    let current = true;
    void command("get_sidebar_totals")
      .then((result) => { if (current) setTotals(result); })
      .catch((error: Error) => { if (current) setError(error.message); });
    return () => { current = false; };
  }, [mode, revision, setError]);
  const inboxCount = mode === "all" ? totals?.inbox ?? 0 : folders.inbox_unread;
  const countFor = (folder: Folder) => mode === "all" ? totals?.folders[folder.id] ?? 0 : folder.unread_count;
  const syncing = accounts.some((account) => syncStatus[account.id]?.phase === "syncing");
  const online = accounts.filter((account) => account.enabled && syncStatus[account.id]?.phase === "online").length;
  const attention = accounts.filter((account) => account.enabled && (
    account.auth_state === "reauth_required" || ["offline", "reauth_required"].includes(syncStatus[account.id]?.phase)
  )).length;
  const active = accounts.some((account) => account.enabled);
  const phase = syncing ? "syncing" : attention ? "offline" : online ? "online" : "paused";
  const status = syncing ? "正在同步" : attention ? `${attention} 个账户需要处理`
    : online ? `${online} 个账户已连接` : active ? "等待同步" : accounts.length ? "同步已暂停" : "未连接邮箱";
  return <aside className="sidebar" style={{ width }}>
    <header className="app-brand" data-tauri-drag-region>
      <span className="brand-icon"><img src="/pipit.svg" alt="" /></span>
      <span className="brand-name">Pipit Mail</span>
      <span className="brand-ver">Local-First</span>
    </header>
    <button type="button" className="compose-button" onClick={onCompose}>
      <PenSquare size={15} />
      <span>写邮件</span>
      <kbd>{/Mac/.test(navigator.platform) ? "⌘N" : "Ctrl N"}</kbd>
    </button>
    <div className="sidebar-scroll">
      <div className="section-label">统一视图</div>
      <nav className="space-y-0.5" aria-label="统一视图">
        {views.filter(({ id }) => id !== "outbox" || folders.outbox_count > 0).map(({ id, icon: Icon }) => {
          const active = view === id || (id === "contacts" && view === "correspondence");
          return <button key={id} onClick={() => setView(id)} aria-current={active ? "page" : undefined} className={"nav-item" + (active ? " active" : "")}>
            <Icon size={15.5} /><span className="truncate">{labels[id]}</span>
            {id === "inbox" && <SidebarCount value={inboxCount} mode={mode} />}
            {id === "outbox" && <span className="count">{folders.outbox_count}</span>}
          </button>;
        })}
      </nav>
      <div className="section-label mt-5">邮箱账户</div>
      {accounts.map((account) => {
        const accountFolders = folders.folders.filter((folder) => folder.account_id === account.id);
        const accountInbox = mode === "all" ? totals?.account_inboxes[account.id] ?? 0
          : accountFolders.reduce((sum, folder) => sum + (folder.role === "inbox" ? folder.unread_count : 0), 0);
        return <AccountBranch key={account.id} account={account} folders={accountFolders} inboxCount={accountInbox} mode={mode} countFor={countFor} onEdit={(target, request) => setFolderEdit({ account: target, edit: request })} />;
      })}
      <button className="nav-item add-account" onClick={() => setAccountForm("new")}><Plus size={15} />添加邮箱</button>
    </div>
    <footer className="sidebar-footer">
      <button className="nav-item" onClick={() => setSettingsOpen(true)}><Settings size={15.5} />偏好设置</button>
      <div className="sync-summary">
        <span className="flex min-w-0 items-center gap-2" role="status" title={status}><span className="status-dot" data-phase={phase} /><span className="truncate">{status}</span></span>
        <Button size="icon" variant="ghost" className="sync-refresh-btn" aria-label="同步邮件" title="同步邮件" disabled={!native || !active} onClick={() => void command("sync_mailboxes", {}).catch((error: Error) => setError(error.message))}><RefreshCw className={syncing ? "motion-safe:animate-spin" : ""} /></Button>
      </div>
    </footer>
    {folderEdit && <FolderEditor {...folderEdit} onClose={() => setFolderEdit(null)} />}
  </aside>;
}
