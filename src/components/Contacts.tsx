import { useEffect, useEffectEvent, useRef, useState, type ReactElement, type ReactNode, type RefObject } from "react";
import * as Tooltip from "@radix-ui/react-tooltip";
import { ArrowDown, ArrowUp, MailCheck, Pencil, Search, Star, Trash2, UsersRound, X } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { command, native } from "../lib/ipc";
import type { Contact, ContactDirectoryFilters, ContactDirectoryPage, ContactSort, CorrespondenceDirection, DirectoryContact, MailAddress } from "../lib/types";
import { useWorkspace } from "../store";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";
import { Select } from "./ui/select";

const PAGE_SIZE = 100;
type DirectoryLoad = "refresh" | "more";
const sortOptions: { value: ContactSort; label: string }[] = [
  { value: "added", label: "添加时间" },
  { value: "recent", label: "最近往来" },
  { value: "count", label: "往来邮件数" },
];
const formatCount = new Intl.NumberFormat("zh-CN").format;
const fullDate = new Intl.DateTimeFormat("zh-CN", { dateStyle: "long", timeStyle: "medium" });
const shortTime = new Intl.DateTimeFormat("zh-CN", { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
const shortDate = new Intl.DateTimeFormat("sv-SE", { month: "2-digit", day: "2-digit" });

function DetailTooltip({ value, children }: { value: ReactNode; children: ReactElement }) {
  return <Tooltip.Root>
    <Tooltip.Trigger asChild>{children}</Tooltip.Trigger>
    <Tooltip.Portal>
      <Tooltip.Content className="contact-tooltip" sideOffset={6}>{value}</Tooltip.Content>
    </Tooltip.Portal>
  </Tooltip.Root>;
}

function CorrespondenceTime({ timestamp }: { timestamp: number | null }) {
  if (timestamp === null) return <span aria-label="暂无往来">—</span>;
  const date = new Date(timestamp * 1000);
  const full = fullDate.format(date);
  const day = date.toDateString() === new Date().toDateString() ? "今天" : shortDate.format(date);
  return <DetailTooltip value={full}>
    <time className="contact-time" dateTime={date.toISOString()} tabIndex={0} aria-label={full}>{day} {shortTime.format(date)}</time>
  </DetailTooltip>;
}

function ContactRow({ contact, edit, remove, open, onCompose }: {
  contact: DirectoryContact;
  edit: () => void;
  remove: () => void;
  open: (direction: CorrespondenceDirection) => void;
  onCompose: (recipient: MailAddress) => void;
}) {
  const [updating, setUpdating] = useState(false);
  const name = contact.display_name || contact.email;
  const canMarkRead = contact.unread_count > 0 && !updating;
  async function updateFlags(action: () => Promise<void>) {
    if (updating) return;
    setUpdating(true);
    try {
      await action();
      useWorkspace.getState().invalidateContacts();
    } catch (reason) {
      useAppStore.getState().setError((reason as Error).message);
    } finally {
      setUpdating(false);
    }
  }
  return <tr className="contact-row">
    <td><div className="contact-identity">
      {contact.display_name && <span className="contact-name truncate" title={contact.display_name}>{contact.display_name}</span>}
      <DetailTooltip value={<>
        点击向此地址写邮件
        <span className="mt-0.5 block text-muted-foreground" aria-hidden="true">{contact.email}</span>
      </>}>
        <button type="button" className="contact-address truncate" data-named={Boolean(contact.display_name)}
          onClick={() => onCompose({ name: contact.display_name, address: contact.email })}>{contact.email}</button>
      </DetailTooltip>
    </div></td>
    <td className="contact-number"><button type="button" className="contact-count" aria-label={`${name}，来信 ${formatCount(contact.received_count)} 封`} onClick={() => open("received")}>{formatCount(contact.received_count)}</button></td>
    <td className="contact-number"><span className="contact-unread" data-unread={contact.unread_count > 0}>{formatCount(contact.unread_count)}</span></td>
    <td className="contact-number"><button type="button" className="contact-count" aria-label={`${name}，发信 ${formatCount(contact.sent_count)} 封`} onClick={() => open("sent")}>{formatCount(contact.sent_count)}</button></td>
    <td className="contact-last"><CorrespondenceTime timestamp={contact.last_correspondence_at} /></td>
    <td><div className="contact-actions">
      <button type="button" className="contact-action" aria-pressed={contact.is_starred} aria-disabled={updating}
        title={contact.is_starred ? "取消星标联系人" : "标为星标联系人"} aria-label={name + "，星标联系人"}
        onClick={() => void updateFlags(() => command("set_contact_starred", { contactId: contact.id, starred: !contact.is_starred }))}>
        <Star size={15} fill={contact.is_starred ? "currentColor" : "none"} aria-hidden="true" />
      </button>
      <button type="button" className="contact-action" title="将来信全部标为已读" aria-label={name + "，将来信全部标为已读"} aria-disabled={!canMarkRead}
        onClick={() => { if (canMarkRead) void updateFlags(() => command("mark_contact_received_read", { contactId: contact.id })); }}>
        <MailCheck size={15} aria-hidden="true" />
      </button>
      <button type="button" className="contact-action" title="编辑联系人" aria-label={name + "，编辑联系人"} onClick={edit}>
        <Pencil size={14} aria-hidden="true" />
      </button>
      <button type="button" className="contact-action contact-action-delete" title="删除联系人" aria-label={name + "，删除联系人"} onClick={remove}>
        <Trash2 size={14} aria-hidden="true" />
      </button>
    </div></td>
  </tr>;
}

function ContactEditor({ contact, close, saved, remove }: {
  contact: Contact; close: () => void; saved: () => void; remove: () => void;
}) {
  const [name, setName] = useState(contact.display_name);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const submit = async () => {
    if (busy) return;
    setBusy(true);
    setError("");
    try { await command("rename_contact", { id: contact.id, displayName: name }); saved(); }
    catch (reason) { setError((reason as Error).message); setBusy(false); }
  };
  return <Dialog open onOpenChange={(open) => { if (!open && !busy) close(); }} title="编辑联系人">
    <form className="mt-4 space-y-4" onSubmit={(event) => { event.preventDefault(); void submit(); }}>
      <label className="field-label">显示名称<input className="field-input" value={name} maxLength={200} disabled={busy} onChange={(event) => setName(event.target.value)} placeholder="可选" /></label>
      <label className="field-label">邮箱地址<input className="field-input" value={contact.email} readOnly /></label>
      {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
      <div className="flex items-center justify-end gap-2 border-t border-border pt-3">
        <Button type="button" variant="ghost" size="sm" className="mr-auto text-destructive" disabled={busy} onClick={remove}><Trash2 />删除联系人</Button>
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
  return <Dialog open onOpenChange={(open) => { if (!open && !busy) close(); }} title="删除联系人"
    description="删除会停止此地址的自动添加。你可以在邮件中重新添加。">
    <p className="break-all text-sm">{contact.display_name && <strong className="mr-2">{contact.display_name}</strong>}{contact.email}</p>
    {error && <p role="alert" className="mt-3 text-sm text-destructive">{error}</p>}
    <div className="mt-5 flex justify-end gap-2">
      <Button variant="outline" size="sm" disabled={busy} onClick={close}>取消</Button>
      <Button variant="destructive" size="sm" disabled={busy} onClick={() => void remove()}>{busy ? "正在删除…" : "删除"}</Button>
    </div>
  </Dialog>;
}

export function Contacts({ searchInput, onCompose }: {
  searchInput?: RefObject<HTMLInputElement | null>;
  onCompose: (recipient: MailAddress) => void;
}) {
  const mailRevision = useWorkspace((state) => state.revision);
  const contactRevision = useWorkspace((state) => state.contactRevision);
  const selectedId = useWorkspace((state) => state.selectedContactId);
  const select = useWorkspace((state) => state.selectContact);
  const filters = useWorkspace((state) => state.contactDirectory);
  const setFilters = useWorkspace((state) => state.setContactDirectory);
  const openCorrespondence = useWorkspace((state) => state.openCorrespondence);
  const { query, sort, order } = filters;
  const [retry, setRetry] = useState(0);
  const [active, setActive] = useState<Contact | null>(null);
  const [removing, setRemoving] = useState<Contact | null>(null);
  const [editorError, setEditorError] = useState("");
  const refreshKey = `${mailRevision}:${contactRevision}:${retry}`;
  const [result, setResult] = useState<{
    filters: ContactDirectoryFilters;
    refreshKey: string;
    page: ContactDirectoryPage | null;
    pending: DirectoryLoad | null;
    error: string;
  }>({ filters, refreshKey, page: null, pending: native ? "refresh" : null, error: "" });
  const current = result.filters === filters ? result : null;
  const page = current?.page;
  const rows = page?.contacts ?? [];
  const busy = native && (current?.refreshKey !== refreshKey || Boolean(current.pending));
  const loading = busy && !page;
  const error = editorError || (current?.refreshKey === refreshKey ? current.error : "");
  const more = useRef<() => void>(null);
  const readCurrentResult = useEffectEvent(() => current);

  useEffect(() => {
    if (!native) return;
    const previous = readCurrentResult();
    let live = true;
    let busy = false;
    let loaded = previous?.page ?? null;
    async function load(start: number, end: number, pending: DirectoryLoad) {
      if (busy || !live) return;
      busy = true;
      setResult({ filters, refreshKey, page: loaded, pending, error: "" });
      try {
        const contacts = new Map<string, DirectoryContact>();
        if (start > 0) {
          for (const contact of loaded?.contacts ?? []) contacts.set(contact.id, contact);
        }
        let offset = start;
        let next: ContactDirectoryPage;
        do {
          const limit = Math.min(PAGE_SIZE, end - offset);
          next = await command("list_contact_directory", { request: { ...filters, offset, limit } });
          if (!live) return;
          for (const contact of next.contacts) contacts.set(contact.id, contact);
          offset += next.contacts.length;
        } while (offset < end && offset < next.total && next.contacts.length > 0);
        loaded = { ...next, contacts: [...contacts.values()] };
        setResult({ filters, refreshKey, page: loaded, pending: null, error: "" });
      } catch (reason) {
        if (live) setResult({ filters, refreshKey, page: loaded, pending: null, error: (reason as Error).message });
      } finally {
        busy = false;
      }
    }
    more.current = () => {
      if (!loaded) return;
      const start = loaded.contacts.length;
      if (start < loaded.total) void load(start, start + PAGE_SIZE, "more");
    };
    // Refresh all visible pages together, including a page the user just requested.
    const loadingMore = previous?.pending === "more";
    const loadedCount = Math.max(PAGE_SIZE, loaded?.contacts.length ?? 0);
    const end = loadedCount + (loadingMore ? PAGE_SIZE : 0);
    const timer = window.setTimeout(() => void load(0, end, loadingMore ? "more" : "refresh"), 130);
    return () => { live = false; more.current = null; window.clearTimeout(timer); };
  }, [filters, refreshKey]);

  useEffect(() => {
    setActive(null);
    if (!selectedId || !native) return;
    setEditorError("");
    let live = true;
    void command("get_contact", { id: selectedId }).then((contact) => { if (live) setActive(contact); })
      .catch((reason: Error) => { if (live) { setEditorError(reason.message); select(null); } });
    return () => { live = false; };
  }, [selectedId, select]);

  const orderHint = order === "desc" ? "当前为降序，切换为升序" : "当前为升序，切换为降序";
  return <main className="utility-pane contacts-pane">
    <header className="pane-header contacts-header" data-tauri-drag-region>
      <div className="contacts-heading"><h1>联系人</h1><span className="list-subtitle" role="status">{page ? `${formatCount(page.total)} 位联系人` : loading ? "正在载入…" : ""}</span></div>
      <div className="contacts-toolbar" role="group" aria-label="搜索和排序联系人">
        <div className="search-input contacts-search"><Search size={14.5} aria-hidden="true" />
          <input ref={searchInput} value={query} aria-label="搜索联系人" placeholder="搜索名称或邮箱" onChange={(event) => setFilters({ query: event.target.value })} />
          {query && <button type="button" aria-label="清空联系人搜索" onClick={() => { setFilters({ query: "" }); searchInput?.current?.focus(); }}><X size={14} /></button>}
        </div>
        <Select value={sort} onValueChange={(value) => setFilters({ sort: value as ContactSort })} options={sortOptions} ariaLabel="联系人排序方式" className="contacts-sort" align="end" />
        <button type="button" className="contacts-order" aria-label={orderHint} title={orderHint} onClick={() => setFilters({ order: order === "desc" ? "asc" : "desc" })}>
          {order === "desc" ? <ArrowDown size={16} aria-hidden="true" /> : <ArrowUp size={16} aria-hidden="true" />}
        </button>
      </div>
    </header>
    {page?.preparing && <p className="contacts-status" role="status">正在整理本地往来邮件，件数和时间会在完成后更新。</p>}
    {error && <div className="contacts-status flex items-center gap-2"><p role="alert" className="text-destructive">{error}</p><Button variant="ghost" size="sm" onClick={() => { setEditorError(""); setRetry((value) => value + 1); }}>重试</Button></div>}
    {!rows.length && !error && <div className="empty-state"><UsersRound size={30} strokeWidth={1.4} /><h2>{loading ? "正在载入联系人…" : query.trim() ? "未找到联系人" : "还没有联系人"}</h2>
      {!loading && <p>{!native ? "请在桌面应用中查看联系人" : query.trim() ? "试试其他名称或邮箱地址" : "与同一账户双向往来后会自动添加，也可以在邮件中保存发件人。"}</p>}
    </div>}
    {page && rows.length > 0 && <div className="utility-scroll contacts-scroll">
      <Tooltip.Provider delayDuration={350}>
        <table className="contacts-list" aria-label="已保存的联系人" aria-busy={busy}>
          <colgroup><col /><col className="contact-number-col" span={3} /><col className="contact-last-col" /><col className="contact-actions-col" /></colgroup>
          <thead><tr>
            <th scope="col">名称 / 邮箱</th>
            <th scope="col" className="contact-number">来信</th>
            <th scope="col" className="contact-number">未读</th>
            <th scope="col" className="contact-number">发信</th>
            <th scope="col" className="contact-last">最近往来</th>
            <th scope="col"><span className="sr-only">联系人操作</span></th>
          </tr></thead>
          <tbody>{rows.map((contact) => <ContactRow key={contact.id} contact={contact} onCompose={onCompose}
            edit={() => select(contact.id)} remove={() => setRemoving(contact)} open={(direction) => openCorrespondence(contact.id, direction)} />)}</tbody>
        </table>
      </Tooltip.Provider>
      {rows.length < page.total && <Button className="mx-auto mt-4 block" variant="outline" size="sm" aria-disabled={busy}
        onClick={() => { if (!busy) more.current?.(); }}>{current?.pending === "more" ? "正在载入…" : "显示更多联系人"}</Button>}
    </div>}
    {active && active.id === selectedId && <ContactEditor key={active.id} contact={active} close={() => select(null)} saved={() => { select(null); useWorkspace.getState().invalidateContacts(); }} remove={() => { setRemoving(active); select(null); }} />}
    {removing && <RemoveContact contact={removing} close={() => setRemoving(null)} removed={() => {
      if (selectedId === removing.id) select(null);
      setRemoving(null);
      useWorkspace.getState().invalidateContacts();
    }} />}
  </main>;
}
