import { useRef, useState, type ReactNode } from "react";
import * as Dropdown from "@radix-ui/react-dropdown-menu";
import { Archive, Download, Ellipsis, FolderInput, Mail, MailOpen, Star, Trash2 } from "lucide-react";
import { create } from "zustand";
import { useAppStore } from "../lib/app-state";
import { command } from "../lib/ipc";
import type { Mutation } from "../lib/types";
import { useWorkspace } from "../store";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";

interface Props {
  ids: string[];
  isRead?: boolean;
  isStarred?: boolean;
  accountId?: string;
  effectiveFolderId?: string;
}

export type MailDeletionDetails = {
  subject?: string;
  category?: { label: string; items: { id: string; subject: string; detail: string }[] };
};

type PendingDeletion = {
  ids: string[];
  details?: MailDeletionDetails;
  apply: (ids: string[]) => Promise<void>;
  resolve: (applied: boolean) => void;
  trigger: HTMLElement | null;
};

const useMailDeletion = create<{ pending: PendingDeletion | null }>(() => ({ pending: null }));

export async function changeMail(ids: string[], action: Mutation, details?: MailDeletionDetails) {
  const workspace = useWorkspace.getState();
  const apply = async (ids: string[]) => {
    await command("mutate_messages", {
      ids, action, folderId: workspace.folderId ?? undefined,
      correspondence: workspace.view === "correspondence" || undefined,
    });
    const current = useWorkspace.getState();
    if (current.selection === workspace.selection) current.clearSelection();
    if ((action.type === "delete" || action.type === "archive" || action.type === "move") && ids.includes(current.selectedMessageId ?? "")) current.selectMessage(null);
    if (action.type === "delete") {
      if (current.summarySource && ids.includes(current.summarySource.messageId)) current.returnToSummary();
      if (current.todoSource && ids.includes(current.todoSource.message_id)) current.returnToTodo();
    }
    current.invalidate();
  };
  if (action.type === "delete") {
    if (!ids.length || useMailDeletion.getState().pending) return false;
    const trigger = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    return new Promise<boolean>((resolve) => {
      useMailDeletion.setState({ pending: { ids: [...new Set(ids)], details, apply, resolve, trigger } });
    });
  }
  try {
    await apply(ids);
    return true;
  } catch (error) {
    useAppStore.getState().setError((error as Error).message);
    return false;
  }
}

export function MailDeletionConfirmation() {
  const pending = useMailDeletion((state) => state.pending);
  return pending && <MailDeletionDialog request={pending} />;
}

function MailDeletionDialog({ request }: { request: PendingDeletion }) {
  const { details, ids, apply, resolve, trigger } = request;
  const category = details?.category;
  const [checked, setChecked] = useState(() => new Set(ids));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const running = useRef(false);
  const finish = (applied: boolean) => {
    useMailDeletion.setState({ pending: null });
    resolve(applied);
  };
  const confirm = async () => {
    if (running.current || !checked.size) return;
    running.current = true;
    setBusy(true);
    setError("");
    try {
      await apply([...checked]);
      finish(true);
    } catch (error) {
      setError((error as Error).message);
      setBusy(false);
    } finally { running.current = false; }
  };
  const title = category ? `批量删除 · ${category.label}` : ids.length > 1 ? "批量删除邮件" : "删除邮件";
  const target = category ? "勾选要删除的邮件。" : details?.subject ? `确定删除「${details.subject}」？` : `确定删除 ${ids.length} 封邮件？`;
  return <Dialog open wide={Boolean(category)} title={title}
    description={target + " 已在废纸篓或无法移入废纸篓的邮件可能会被永久删除。"}
    onOpenChange={(open) => { if (!open && !running.current) finish(false); }}
    onCloseAutoFocus={(event) => {
      if (trigger?.isConnected) { event.preventDefault(); trigger.focus({ preventScroll: true }); }
    }}>
    {category && <ul className="ai-summary-delete-list">
      {category.items.map(({ id, subject, detail }) => <li key={id}>
        <label>
          <input type="checkbox" checked={checked.has(id)} disabled={busy} onChange={(event) => {
            const next = new Set(checked);
            if (event.target.checked) next.add(id);
            else next.delete(id);
            setChecked(next);
          }} />
          <span><strong>{subject}</strong><small>{detail}</small></span>
        </label>
      </li>)}
    </ul>}
    {error && <p role="alert" className="mb-3 text-sm text-destructive">{error}</p>}
    <div className="flex justify-end gap-2">
      <Button type="button" variant="outline" disabled={busy} onClick={() => finish(false)}>取消</Button>
      <Button type="button" variant="destructive" disabled={busy || !checked.size} onClick={() => void confirm()}>
        {busy ? "正在删除…" : category || ids.length > 1 ? `删除 ${checked.size} 封邮件` : "确认删除"}
      </Button>
    </div>
  </Dialog>;
}

export function MailActions({ ids, isRead, isStarred, accountId, effectiveFolderId, disabled, open, onOpenChange, onChanged, triggerClassName }: Props & {
  disabled?: boolean; open?: boolean; onOpenChange?: (open: boolean) => void; onChanged?: (action: Mutation) => void; triggerClassName?: string;
}) {
  const folderId = useWorkspace((state) => effectiveFolderId ?? state.folderId);
  const folders = useWorkspace((state) => state.folders.folders);
  const alreadyArchived = folders.some((folder) => folder.id === folderId && (folder.role === "archive" || folder.role === "all"));
  const destinations = folders.filter((folder) => folder.account_id === accountId && folder.selectable && folder.id !== folderId);
  const action = (mutation: Mutation) => {
    void changeMail(ids, mutation).then((applied) => { if (applied) onChanged?.(mutation); });
  };
  const exportRaw = () => {
    void command("export_message", { id: ids[0] }).catch((error: Error) => useAppStore.getState().setError(error.message));
  };
  return <Dropdown.Root open={open} onOpenChange={onOpenChange}>
    <Dropdown.Trigger asChild>{triggerClassName ? <button type="button" className={triggerClassName} disabled={disabled} title="邮件操作" aria-label="邮件操作"><Ellipsis size={14} /></button> : <Button size="icon" variant="ghost" disabled={disabled} title="邮件操作" aria-label="邮件操作"><Ellipsis /></Button>}</Dropdown.Trigger>
    <Dropdown.Portal>
      <Dropdown.Content className="mail-menu" align="end" sideOffset={5}>
        <Dropdown.Item className="mail-menu-item" onSelect={() => action({ type: "read", value: !isRead })}>{isRead ? <Mail size={15} /> : <MailOpen size={15} />}{isRead ? "标为未读" : "标为已读"}</Dropdown.Item>
        <Dropdown.Item className="mail-menu-item" onSelect={() => action({ type: "star", value: !isStarred })}><Star size={15} />{isStarred ? "取消星标" : "添加星标"}</Dropdown.Item>
        <Dropdown.Item className="mail-menu-item" disabled={alreadyArchived} onSelect={() => action({ type: "archive" })}><Archive size={15} />归档邮件</Dropdown.Item>
        {destinations.length > 0 && <Dropdown.Sub>
          <Dropdown.SubTrigger className="mail-menu-item"><FolderInput size={15} />移动到 <span className="ml-auto">›</span></Dropdown.SubTrigger>
          <Dropdown.Portal><Dropdown.SubContent className="mail-menu max-h-72 overflow-auto" sideOffset={4}>{destinations.map((folder) => <Dropdown.Item key={folder.id} className="mail-menu-item" onSelect={() => action({ type: "move", folder_id: folder.id })}>{folder.name}</Dropdown.Item>)}</Dropdown.SubContent></Dropdown.Portal>
        </Dropdown.Sub>}
        {ids.length === 1 && <Dropdown.Item className="mail-menu-item" onSelect={exportRaw}><Download size={15} />导出原文</Dropdown.Item>}
        <Dropdown.Separator className="my-1 border-t border-border" />
        <Dropdown.Item className="mail-menu-item text-destructive" onSelect={() => action({ type: "delete" })}><Trash2 size={15} />删除邮件</Dropdown.Item>
      </Dropdown.Content>
    </Dropdown.Portal>
  </Dropdown.Root>;
}

export function MailRowContext({ ids, isRead, isStarred, accountId, effectiveFolderId, children }: Props & { children: ReactNode }) {
  const [open, setOpen] = useState(false);
  return <div onContextMenu={(event) => { event.preventDefault(); setOpen(true); }} className="relative h-full">
    {children}
    {open && <div className="absolute right-1 top-1 z-10"><MailActions ids={ids} isRead={isRead} isStarred={isStarred} accountId={accountId} effectiveFolderId={effectiveFolderId} open={open} onOpenChange={setOpen} /></div>}
  </div>;
}
