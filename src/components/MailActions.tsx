import { useI18n } from "../lib/i18n";
import { memo, useMemo, useRef, useState, type ReactNode } from "react";
import * as Dropdown from "@radix-ui/react-dropdown-menu";
import { Archive, Download, Ellipsis, FolderInput, Mail, MailOpen, Star, Trash2 } from "lucide-react";
import { create } from "zustand";
import { useAppStore } from "../lib/app-state";
import { command } from "../lib/ipc";
import type { Mutation } from "../lib/types";
import { folderLabel, useWorkspace } from "../store";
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
  const { t, formatNumber, plural } = useI18n();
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
  const title = category ? t("mail.deleteCategory", { category: category.label }) : ids.length > 1 ? t("mail.deleteBulk") : t("mail.delete");
  const target = category ? t("mail.chooseToDelete") : details?.subject ? t("mail.confirmDeleteSubject", { subject: details.subject }) : plural(ids.length, "mail.confirmDeleteOne", "mail.confirmDeleteMany", { count: formatNumber(ids.length) });
  return <Dialog open wide={Boolean(category)} title={title}
    description={target + t("mail.deleteWarning")}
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
      <Button type="button" variant="outline" disabled={busy} onClick={() => finish(false)}>{t("common.cancel")}</Button>
      <Button type="button" variant="destructive" disabled={busy || !checked.size} onClick={() => void confirm()}>
        {busy ? t("mail.deleting") : category || ids.length > 1 ? plural(checked.size, "mail.deleteOne", "mail.deleteMany", { count: formatNumber(checked.size) }) : t("mail.confirmDelete")}
      </Button>
    </div>
  </Dialog>;
}

export const MailActions = memo(function MailActions({ ids, isRead, isStarred, accountId, effectiveFolderId, disabled, open, onOpenChange, onChanged, triggerClassName }: Props & {
  disabled?: boolean; open?: boolean; onOpenChange?: (open: boolean) => void; onChanged?: (action: Mutation) => void; triggerClassName?: string;
}) {
  const { t, language } = useI18n();
  const folderId = useWorkspace((state) => effectiveFolderId ?? state.folderId);
  const folders = useWorkspace((state) => state.folders.folders);
  const alreadyArchived = useMemo(() => folders.some((folder) => folder.id === folderId && (folder.role === "archive" || folder.role === "all")), [folders, folderId]);
  const destinations = useMemo(() => folders.filter((folder) => folder.account_id === accountId && folder.selectable && folder.id !== folderId), [folders, accountId, folderId]);
  const action = (mutation: Mutation) => {
    void changeMail(ids, mutation).then((applied) => { if (applied) onChanged?.(mutation); });
  };
  const exportRaw = () => {
    void command("export_message", { id: ids[0] }).catch((error: Error) => useAppStore.getState().setError(error.message));
  };
  return <Dropdown.Root open={open} onOpenChange={onOpenChange}>
    <Dropdown.Trigger asChild>{triggerClassName ? <button type="button" className={triggerClassName} disabled={disabled} title={t("mail.actions")} aria-label={t("mail.actions")}><Ellipsis size={14} /></button> : <Button size="icon" variant="ghost" disabled={disabled} title={t("mail.actions")} aria-label={t("mail.actions")}><Ellipsis /></Button>}</Dropdown.Trigger>
    <Dropdown.Portal>
      <Dropdown.Content className="mail-menu" align="end" sideOffset={5}>
        <Dropdown.Item className="mail-menu-item" onSelect={() => action({ type: "read", value: !isRead })}>{isRead ? <Mail size={15} /> : <MailOpen size={15} />}{isRead ? t("mail.markUnread") : t("mail.markRead")}</Dropdown.Item>
        <Dropdown.Item className="mail-menu-item" onSelect={() => action({ type: "star", value: !isStarred })}><Star size={15} />{isStarred ? t("mail.unstar") : t("mail.star")}</Dropdown.Item>
        <Dropdown.Item className="mail-menu-item" disabled={alreadyArchived} onSelect={() => action({ type: "archive" })}><Archive size={15} />{t("mail.archive")}</Dropdown.Item>
        {destinations.length > 0 && <Dropdown.Sub>
          <Dropdown.SubTrigger className="mail-menu-item"><FolderInput size={15} />{t("mail.moveTo")} <span className="ml-auto">›</span></Dropdown.SubTrigger>
          <Dropdown.Portal><Dropdown.SubContent className="mail-menu max-h-72 overflow-auto" sideOffset={4}>{destinations.map((folder) => <Dropdown.Item key={folder.id} className="mail-menu-item" onSelect={() => action({ type: "move", folder_id: folder.id })}>{folderLabel(folder, language)}</Dropdown.Item>)}</Dropdown.SubContent></Dropdown.Portal>
        </Dropdown.Sub>}
        {ids.length === 1 && <Dropdown.Item className="mail-menu-item" onSelect={exportRaw}><Download size={15} />{t("mail.export")}</Dropdown.Item>}
        <Dropdown.Separator className="my-1 border-t border-border" />
        <Dropdown.Item className="mail-menu-item text-destructive" onSelect={() => action({ type: "delete" })}><Trash2 size={15} />{t("mail.delete")}</Dropdown.Item>
      </Dropdown.Content>
    </Dropdown.Portal>
  </Dropdown.Root>;
});

export function MailRowContext({ ids, isRead, isStarred, accountId, effectiveFolderId, children }: Props & { children: ReactNode }) {
  const [open, setOpen] = useState(false);
  return <div onContextMenu={(event) => { event.preventDefault(); setOpen(true); }} className="relative h-full">
    {children}
    {open && <div className="absolute right-1 top-1 z-10"><MailActions ids={ids} isRead={isRead} isStarred={isStarred} accountId={accountId} effectiveFolderId={effectiveFolderId} open={open} onOpenChange={setOpen} /></div>}
  </div>;
}
