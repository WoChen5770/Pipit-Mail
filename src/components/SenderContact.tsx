import { useI18n } from "../lib/i18n";
import { useEffect, useRef, useState } from "react";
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
  const { t } = useI18n();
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
  return <Dialog open onOpenChange={(open) => { if (!open && !busy) close(); }} title={t("contacts.addSender")}>
    <form className="mt-4 space-y-4" onSubmit={(event) => { event.preventDefault(); void save(); }}>
      <label className="field-label">{t("contacts.displayName")}<input className="field-input" value={name} maxLength={200} disabled={busy} onChange={(event) => setName(event.target.value)} placeholder={t("contacts.optional")} /></label>
      <label className="field-label">{t("contacts.email")}<input className="field-input" value={sender.email} readOnly /></label>
      {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
      <div className="flex justify-end gap-2 border-t border-border pt-3">
        <Button type="button" variant="outline" size="sm" disabled={busy} onClick={close}>{t("common.cancel")}</Button>
        <Button type="submit" size="sm" disabled={busy}>{busy ? t("common.saving") : t("common.save")}</Button>
      </div>
    </form>
  </Dialog>;
}

export function SenderContactAction({ messageId }: { messageId: string }) {
  const { t } = useI18n();
  const [sender, setSender] = useState<MessageContact | null>(null);
  const [saving, setSaving] = useState<MessageContact | null>(null);
  const lastMessageId = useRef(messageId);
  const contactRevision = useWorkspace((state) => state.contactRevision);
  const openContact = useWorkspace((state) => state.openContact);
  const accounts = useAppStore((state) => state.accounts);
  const setError = useAppStore((state) => state.setError);
  useEffect(() => {
    if (lastMessageId.current !== messageId) {
      lastMessageId.current = messageId;
      setSender(null);
      setSaving(null);
    }
    if (!native) return;
    let live = true;
    void command("get_message_contact", { messageId }).then((result) => { if (live) setSender(result); })
      .catch((reason: Error) => { if (live) { setSender(null); setError(reason.message); } });
    return () => { live = false; };
  }, [messageId, contactRevision, accounts, setError]);
  if (!sender) return null;
  return <>
    {sender.contact ? <button type="button" className="reader-contact-action" aria-label={t("contacts.viewContact")} title={t("contacts.viewContact")} onClick={() => openContact(sender.contact!.id)}><UsersRound size={14} aria-hidden="true" /></button>
      : <button type="button" className="reader-contact-action" aria-label={t("contacts.addSender")} title={t("contacts.addSender")} onClick={() => setSaving(sender)}><UserPlus size={14} aria-hidden="true" /></button>}
    {saving && <SaveSender messageId={messageId} sender={saving} close={() => setSaving(null)} saved={(contact) => { setSender({ ...saving, contact }); setSaving(null); }} />}
  </>;
}
