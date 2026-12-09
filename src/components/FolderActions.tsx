import { useI18n } from "../lib/i18n";
import { useMemo, useRef, useState, type CSSProperties, type FormEvent, type ReactNode } from "react";
import * as Menu from "@radix-ui/react-menu";
import { FolderPlus, Pencil, Trash2 } from "lucide-react";
import { command } from "../lib/ipc";
import type { Account, Folder, FolderAction } from "../lib/types";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";

export type FolderEdit =
  | { type: "create"; parent?: Folder }
  | { type: "rename" | "delete"; folder: Folder };

export function FolderContextMenu({ folder, label, onEdit, className, style, children }: {
  folder?: Folder;
  label: string;
  onEdit?: (edit: FolderEdit) => void;
  className: string;
  style?: CSSProperties;
  children: ReactNode;
}) {
  const { t } = useI18n();
  const [position, setPosition] = useState<{ x: number; y: number } | null>(null);
  const restoreFocus = useRef(false);
  const anchor = useMemo(() => position && {
    current: { getBoundingClientRect: () => new DOMRect(position.x, position.y) },
  }, [position]);
  const canCreate = !folder || !!folder.delimiter;
  const canEdit = folder?.selectable && !folder.role;
  const enabled = !!onEdit && (canCreate || canEdit);
  const choose = (edit: FolderEdit) => {
    restoreFocus.current = false;
    onEdit?.(edit);
  };

  return <>
    <div className={className} style={style} tabIndex={enabled && folder && !folder.selectable ? 0 : undefined}
      onContextMenu={enabled ? (event) => {
        event.preventDefault();
        restoreFocus.current = false;
        setPosition({ x: event.clientX, y: event.clientY });
      } : undefined}
      onKeyDown={enabled ? (event) => {
        if (event.key !== "ContextMenu" && !(event.shiftKey && event.key === "F10")) return;
        event.preventDefault();
        const target = event.target instanceof HTMLElement ? event.target : event.currentTarget;
        const rect = target.getBoundingClientRect();
        restoreFocus.current = true;
        setPosition({ x: rect.left, y: rect.bottom });
      } : undefined}>
      {children}
    </div>
    {enabled && <Menu.Root open={anchor !== null} modal={false} onOpenChange={(open) => { if (!open) setPosition(null); }}>
      {anchor && <Menu.Anchor virtualRef={anchor} />}
      <Menu.Portal>
        <Menu.Content className="mail-menu" aria-label={label} side="bottom" align="start" sideOffset={4} collisionPadding={8}
          onInteractOutside={() => { restoreFocus.current = false; }}
          onCloseAutoFocus={(event) => { if (!restoreFocus.current) event.preventDefault(); }}>
          {canCreate && <Menu.Item className="mail-menu-item" onSelect={() => choose({ type: "create", parent: folder })}>
            <FolderPlus size={15} />{folder ? t("folders.newChild") : t("folders.new")}
          </Menu.Item>}
          {canEdit && folder && <>
            <Menu.Item className="mail-menu-item" onSelect={() => choose({ type: "rename", folder })}>
              <Pencil size={15} />{t("folders.rename")}
            </Menu.Item>
            <Menu.Item className="mail-menu-item text-destructive" onSelect={() => choose({ type: "delete", folder })}>
              <Trash2 size={15} />{t("folders.delete")}
            </Menu.Item>
          </>}
        </Menu.Content>
      </Menu.Portal>
    </Menu.Root>}
  </>;
}

export function FolderEditor({ account, edit, onClose }: { account: Account; edit: FolderEdit; onClose: () => void }) {
  const { t } = useI18n();
  const folder = edit.type === "create" ? edit.parent : edit.folder;
  const title = edit.type === "rename" ? t("folders.renameTitle") : edit.type === "delete" ? t("folders.delete") : folder ? t("folders.newChild") : t("folders.new");
  const initialName = edit.type === "rename"
    ? (edit.folder.delimiter ? edit.folder.name.split(edit.folder.delimiter).at(-1) : edit.folder.name) ?? ""
    : "";
  const [name, setName] = useState(initialName);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const deleting = edit.type === "delete";
  const location = folder ? account.display_name + " / " + folder.name : account.display_name;
  const description = deleting
    ? t("folders.deleteDescription", { name: edit.folder.name })
    : location;

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (busy) return;
    const value = name.trim();
    const action: FolderAction = edit.type === "create"
      ? { type: "create", name: value, parent_id: edit.parent?.id }
      : edit.type === "rename"
        ? { type: "rename", folder_id: edit.folder.id, name: value }
        : { type: "delete", folder_id: edit.folder.id };
    setBusy(true);
    setError("");
    try {
      await command("change_folder", { accountId: account.id, action });
      onClose();
    } catch (reason) {
      setError((reason as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return <Dialog open onOpenChange={(open) => { if (!open && !busy) onClose(); }} title={title} description={description}>
    <form className="space-y-4" onSubmit={(event) => void submit(event)}>
      {!deleting && <label className="field-label">
        {t("folders.name")}
        <input autoFocus className="field-input" value={name} disabled={busy} required
          onChange={(event) => setName(event.target.value)} />
      </label>}
      {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
      <div className="flex justify-end gap-2">
        <Button type="button" variant="ghost" disabled={busy} onClick={onClose}>{t("common.cancel")}</Button>
        <Button type="submit" variant={deleting ? "destructive" : "default"} disabled={busy || (!deleting && !name.trim())}>
          {busy ? t("folders.working") : deleting ? t("common.delete") : edit.type === "rename" ? t("common.save") : t("common.new")}
        </Button>
      </div>
    </form>
  </Dialog>;
}
