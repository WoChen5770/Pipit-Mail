import { useState, type ReactNode } from "react";
import * as Dropdown from "@radix-ui/react-dropdown-menu";
import { Archive, Download, Ellipsis, FolderInput, Mail, MailOpen, Star, Trash2 } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { command } from "../lib/ipc";
import type { Mutation } from "../lib/types";
import { useWorkspace } from "../store";
import { Button } from "./ui/button";

interface Props {
  ids: string[];
  isRead?: boolean;
  isStarred?: boolean;
  accountId?: string;
  effectiveFolderId?: string;
}

export async function changeMail(ids: string[], action: Mutation) {
  const workspace = useWorkspace.getState();
  try {
    await command("mutate_messages", {
      ids, action, folderId: workspace.folderId ?? undefined,
      correspondence: workspace.view === "correspondence" || undefined,
    });
    const current = useWorkspace.getState();
    if (current.selection === workspace.selection) current.clearSelection();
    if ((action.type === "delete" || action.type === "archive" || action.type === "move") && ids.includes(current.selectedMessageId ?? "")) current.selectMessage(null);
    current.invalidate();
    return true;
  } catch (error) {
    useAppStore.getState().setError((error as Error).message);
    return false;
  }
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
