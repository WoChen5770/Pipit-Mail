import { useEffect, useRef, useState, type RefObject } from "react";
import { Pencil, Search, Trash2, UsersRound } from "lucide-react";
import { command, native } from "../lib/ipc";
import type { Contact } from "../lib/types";
import { useWorkspace } from "../store";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";

function ContactEditor({ contact, close, saved, remove }: {
  contact: Contact; close: () => void; saved: (contact: Contact) => void; remove: () => void;
}) {
  const [name, setName] = useState(contact.display_name);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const submit = async () => {
    if (busy) return;
    setBusy(true);
    setError("");
    try { saved(await command("rename_contact", { id: contact.id, displayName: name })); }
    catch (reason) { setError((reason as Error).message); setBusy(false); }
  };
  return <Dialog open onOpenChange={(open) => { if (!open && !busy) close(); }} title="编辑联系人">
    <form className="mt-4 space-y-4" onSubmit={(event) => { event.preventDefault(); void submit(); }}>
      <label className="field-label">显示名称<input className="field-input" value={name} maxLength={200} disabled={busy} onChange={(event) => setName(event.target.value)} placeholder="可选" /></label>
      <label className="field-label">邮箱地址<input className="field-input" value={contact.email} readOnly /></label>
      {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
      <div className="flex items-center justify-end gap-2 border-t border-border pt-3">
        <Button type="button" variant="ghost" size="sm" className="mr-auto text-destructive" disabled={busy} onClick={remove}><Trash2 />移除联系人</Button>
        <Button type="button" variant="outline" size="sm" disabled={busy} onClick={close}>取消</Button>
        <Button type="submit" size="sm" disabled={busy}>{busy ? "正在保存…" : "保存"}</Button>
      </div>
    </form>
  </Dialog>;
}

function RemoveContact({ contact, close, removed }: { contact: Contact; close: () => void; removed: () => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const remove = async () => {
    if (busy) return;
    setBusy(true);
    try { await command("remove_contact", { id: contact.id }); removed(); }
    catch (reason) { setError((reason as Error).message); setBusy(false); }
  };
  return <Dialog open onOpenChange={(open) => { if (!open && !busy) close(); }} title="移除联系人"
    description="移除后，后续邮件往来不会自动添加此地址。你可以在邮件中重新添加。">
    <p className="break-all text-sm">{contact.display_name && <strong className="mr-2">{contact.display_name}</strong>}{contact.email}</p>
    {error && <p role="alert" className="mt-3 text-sm text-destructive">{error}</p>}
    <div className="mt-5 flex justify-end gap-2">
      <Button variant="outline" size="sm" disabled={busy} onClick={close}>取消</Button>
      <Button variant="destructive" size="sm" disabled={busy} onClick={() => void remove()}>{busy ? "正在移除…" : "移除"}</Button>
    </div>
  </Dialog>;
}

export function Contacts({ searchInput }: { searchInput?: RefObject<HTMLInputElement | null> }) {
  const revision = useWorkspace((state) => state.contactRevision);
  const selectedId = useWorkspace((state) => state.selectedContactId);
  const select = useWorkspace((state) => state.selectContact);
  const [query, setQuery] = useState("");
  const [rows, setRows] = useState<Contact[]>([]);
  const [total, setTotal] = useState(0);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [retry, setRetry] = useState(0);
  const [active, setActive] = useState<Contact | null>(null);
  const [removing, setRemoving] = useState<Contact | null>(null);
  const generation = useRef(0);

  useEffect(() => {
    const requested = ++generation.current;
    if (!native) return;
    setLoading(true);
    setError("");
    setRows([]);
    setTotal(0);
    const timer = window.setTimeout(() => {
      void command("list_contacts", { request: { query, limit: 100 } }).then((page) => {
        if (requested !== generation.current) return;
        setRows(page.contacts);
        setTotal(page.total);
      }).catch((reason: Error) => { if (requested === generation.current) setError(reason.message); })
        .finally(() => { if (requested === generation.current) setLoading(false); });
    }, 130);
    return () => { ++generation.current; window.clearTimeout(timer); };
  }, [query, revision, retry]);

  useEffect(() => {
    setActive(null);
    if (!selectedId || !native) return;
    let live = true;
    void command("get_contact", { id: selectedId }).then((contact) => { if (live) setActive(contact); })
      .catch((reason: Error) => { if (live) { setError(reason.message); select(null); } });
    return () => { live = false; };
  }, [selectedId, select]);

  const more = async () => {
    if (loading) return;
    const requested = generation.current;
    setLoading(true);
    setError("");
    try {
      const page = await command("list_contacts", { request: { query, offset: rows.length, limit: 100 } });
      if (requested === generation.current) { setRows((previous) => [...previous, ...page.contacts]); setTotal(page.total); }
    } catch (reason) { if (requested === generation.current) setError((reason as Error).message); }
    finally { if (requested === generation.current) setLoading(false); }
  };
  return <main className="utility-pane contacts-pane">
    <header className="pane-header" data-tauri-drag-region><h1>联系人</h1><span className="ml-auto text-xs text-muted-foreground" role="status">{loading ? "正在载入…" : `${total} 位联系人`}</span></header>
    <div className="px-6 pb-3">
      <label className="search-input !m-0"><Search size={14.5} /><input ref={searchInput} value={query} aria-label="搜索联系人" placeholder="搜索姓名或邮箱地址" onChange={(event) => setQuery(event.target.value)} /></label>
    </div>
    {error && <div className="flex items-center gap-2 px-6 py-2"><p role="alert" className="text-sm text-destructive">{error}</p><Button variant="ghost" size="sm" onClick={() => setRetry((value) => value + 1)}>重试</Button></div>}
    {!rows.length && !error && <div className="empty-state"><UsersRound size={30} strokeWidth={1.4} /><h2>{loading ? "正在载入联系人…" : query.trim() ? "未找到联系人" : "还没有联系人"}</h2>
      <p>{!native ? "请在桌面应用中查看联系人" : query.trim() ? "试试其他姓名或邮箱地址" : "与同一账户双向往来后会自动添加，也可以在邮件中保存发件人。"}</p>
    </div>}
    {rows.length > 0 && <div className="utility-scroll contacts-scroll">
      <div className="contacts-list" role="list" aria-label="已保存的联系人">
        {rows.map((contact) => <article className="contact-row" key={contact.id} role="listitem">
          <button type="button" className="contact-choice" aria-label={"编辑 " + (contact.display_name || contact.email)} onClick={() => select(contact.id)}>
            <span className="contact-avatar" aria-hidden="true">{[...(contact.display_name || contact.email)][0]?.toUpperCase()}</span>
            <span className="min-w-0 flex-1"><strong className="block truncate text-sm font-medium">{contact.display_name || contact.email}</strong><span className="block truncate text-xs text-muted-foreground">{contact.email}</span></span>
            <Pencil size={14} className="contact-edit-icon" aria-hidden="true" />
          </button>
          <Button variant="ghost" size="icon" aria-label={"移除 " + (contact.display_name || contact.email)} title="移除联系人" onClick={() => setRemoving(contact)}><Trash2 /></Button>
        </article>)}
      </div>
      {rows.length < total && <Button className="mx-auto mt-4 block" variant="outline" size="sm" disabled={loading} onClick={() => void more()}>{loading ? "正在载入…" : "显示更多联系人"}</Button>}
    </div>}
    {active && active.id === selectedId && <ContactEditor key={active.id} contact={active} close={() => select(null)} saved={(contact) => { setRows((previous) => previous.map((row) => row.id === contact.id ? contact : row)); select(null); }} remove={() => { setRemoving(active); select(null); }} />}
    {removing && <RemoveContact contact={removing} close={() => setRemoving(null)} removed={() => {
      setRows((previous) => previous.filter((row) => row.id !== removing.id));
      setTotal((previous) => Math.max(0, previous - 1));
      if (selectedId === removing.id) select(null);
      setRemoving(null);
    }} />}
  </main>;
}
