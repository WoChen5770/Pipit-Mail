import { useEffect, useState } from "react";
import { UserPlus, UsersRound } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { command, native } from "../lib/ipc";
import type { Contact, MessageContact } from "../lib/types";
import { useWorkspace } from "../store";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";

function SaveSender({ messageId, sender, close, saved }: {
  messageId: string; sender: MessageContact; close: () => void; saved: (contact: Contact) => void;
}) {
  const [name, setName] = useState(sender.display_name);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const save = async () => {
    if (busy) return;
    setBusy(true);
    setError("");
    try { saved(await command("save_message_contact", { messageId, displayName: name })); }
    catch (reason) { setError((reason as Error).message); setBusy(false); }
  };
  return <Dialog open onOpenChange={(open) => { if (!open && !busy) close(); }} title="添加到联系人">
    <form className="mt-4 space-y-4" onSubmit={(event) => { event.preventDefault(); void save(); }}>
      <label className="field-label">显示名称<input className="field-input" value={name} maxLength={200} disabled={busy} onChange={(event) => setName(event.target.value)} placeholder="可选" /></label>
      <label className="field-label">邮箱地址<input className="field-input" value={sender.email} readOnly /></label>
      {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
      <div className="flex justify-end gap-2 border-t border-border pt-3">
        <Button type="button" variant="outline" size="sm" disabled={busy} onClick={close}>取消</Button>
        <Button type="submit" size="sm" disabled={busy}>{busy ? "正在保存…" : "保存"}</Button>
      </div>
    </form>
  </Dialog>;
}

export function SenderContactAction({ messageId }: { messageId: string }) {
  const [sender, setSender] = useState<MessageContact | null>(null);
  const [saving, setSaving] = useState<MessageContact | null>(null);
  const contactRevision = useWorkspace((state) => state.contactRevision);
  const mailRevision = useWorkspace((state) => state.revision);
  const openContact = useWorkspace((state) => state.openContact);
  const accounts = useAppStore((state) => state.accounts);
  const setError = useAppStore((state) => state.setError);
  useEffect(() => {
    if (!native) return;
    let live = true;
    void command("get_message_contact", { messageId }).then((result) => { if (live) setSender(result); })
      .catch((reason: Error) => { if (live) { setSender(null); setError(reason.message); } });
    return () => { live = false; };
  }, [messageId, contactRevision, mailRevision, accounts, setError]);
  if (!sender) return null;
  return <>
    {sender.contact ? <button type="button" className="reader-contact-action" aria-label="查看联系人" title="查看联系人" onClick={() => openContact(sender.contact!.id)}><UsersRound size={14} aria-hidden="true" /></button>
      : <button type="button" className="reader-contact-action" aria-label="添加到联系人" title="添加到联系人" onClick={() => setSaving(sender)}><UserPlus size={14} aria-hidden="true" /></button>}
    {saving && <SaveSender messageId={messageId} sender={saving} close={() => setSaving(null)} saved={(contact) => { setSender({ ...saving, contact }); setSaving(null); }} />}
  </>;
}
