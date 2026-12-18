import type { MessageKey } from "../lib/i18n/types";
import { useI18n } from "../lib/i18n";
import { memo, useEffect, useEffectEvent, useMemo, useRef, useState, type ReactElement, type ReactNode, type RefObject } from "react";
import * as Tooltip from "@radix-ui/react-tooltip";
import { ArrowDown, ArrowUp, ArrowUpDown, EyeOff, MailCheck, Pencil, Search, Star, UserMinus, UserPlus, UsersRound, X } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { command, native } from "../lib/ipc";
import type { Contact, ContactDirectoryFilters, ContactDirectoryPage, ContactSort, ContactSource, CorrespondenceDirection, DirectoryContact, MailAddress } from "../lib/types";
import { useWorkspace } from "../store";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";

const PAGE_SIZE = 100;
const CONTACT_FULL_TIME_OPTS: Intl.DateTimeFormatOptions = { dateStyle: "long", timeStyle: "medium" };
const CONTACT_DAY_OPTS: Intl.DateTimeFormatOptions = { month: "2-digit", day: "2-digit" };
const sourceLabels: Record<ContactSource, MessageKey> = { saved: "contacts.saved", mail: "compose.recognized" };
type DirectoryLoad = "refresh" | "more";
const sortColumns: { field: ContactSort; label: MessageKey; className?: string }[] = [
  { field: "name", label: "contacts.nameOrEmail" },
  { field: "received", label: "mail.received", className: "contact-number" },
  { field: "unread", label: "mail.unread", className: "contact-number" },
  { field: "sent", label: "mail.sent", className: "contact-number" },
  { field: "recent", label: "contacts.recent", className: "contact-last" },
];

function DetailTooltip({ value, children }: { value: ReactNode; children: ReactElement }) {
  return <Tooltip.Root>
    <Tooltip.Trigger asChild>{children}</Tooltip.Trigger>
    <Tooltip.Portal>
      <Tooltip.Content className="contact-tooltip" sideOffset={6}>{value}</Tooltip.Content>
    </Tooltip.Portal>
  </Tooltip.Root>;
}

function CorrespondenceTime({ timestamp, today }: { timestamp: number | null; today: Date }) {
  const { t, formatDateTime, formatRelativeDate, formatTime } = useI18n();
  if (timestamp === null) return <span aria-label={t("contacts.noHistory")}>—</span>;
  const date = new Date(timestamp * 1000);
  const full = formatDateTime(date, CONTACT_FULL_TIME_OPTS);
  const day = formatRelativeDate(date, today, CONTACT_DAY_OPTS);
  return <DetailTooltip value={full}>
    <time className="contact-time" dateTime={date.toISOString()} tabIndex={0} aria-label={full}>{day} {formatTime(date)}</time>
  </DetailTooltip>;
}

const ContactRow = memo(function ContactRow({ contact, showSource, today, edit, cancelSave, open, onCompose }: {
  contact: DirectoryContact;
  showSource: boolean;
  today: Date;
  edit: (id: string) => void;
  cancelSave: (contact: DirectoryContact) => void;
  open: (id: string, direction: CorrespondenceDirection, filter?: "unread") => void;
  onCompose: (recipient: MailAddress) => void;
}) {
  const { t, formatNumber: formatCount } = useI18n();
  const [updating, setUpdating] = useState(false);
  const name = contact.display_name || contact.email;
  const saved = contact.source === "saved";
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
        {t("contacts.compose")}
        <span className="mt-0.5 block text-muted-foreground" aria-hidden="true">{contact.email}</span>
      </>}>
        <button type="button" className="contact-address truncate" data-named={Boolean(contact.display_name)}
          onClick={() => onCompose({ name: contact.display_name, address: contact.email })}>{contact.email}</button>
      </DetailTooltip>
      {showSource && <span className="contact-source">{t(sourceLabels[contact.source])}</span>}
    </div></td>
    <td className="contact-number"><button type="button" className="contact-count" aria-label={t("contacts.receivedCount", { name, count: formatCount(contact.received_count) })} onClick={() => open(contact.id, "received")}>{formatCount(contact.received_count)}</button></td>
    <td className="contact-number"><button type="button" className="contact-count contact-unread" data-unread={contact.unread_count > 0}
      aria-label={t("contacts.unreadCount", { name, count: formatCount(contact.unread_count) })} onClick={() => open(contact.id, "received", "unread")}>{formatCount(contact.unread_count)}</button></td>
    <td className="contact-number"><button type="button" className="contact-count" aria-label={t("contacts.sentCount", { name, count: formatCount(contact.sent_count) })} onClick={() => open(contact.id, "sent")}>{formatCount(contact.sent_count)}</button></td>
    <td className="contact-last"><CorrespondenceTime timestamp={contact.last_correspondence_at} today={today} /></td>
    <td><div className="contact-actions">
      {saved && <button type="button" className="contact-action" aria-pressed={contact.is_starred} aria-disabled={updating}
        title={contact.is_starred ? t("contacts.unstar") : t("contacts.star")} aria-label={t("contacts.starNamed", { name })}
        onClick={() => void updateFlags(() => command("set_contact_starred", { contactId: contact.id, starred: !contact.is_starred }))}>
        <Star size={15} fill={contact.is_starred ? "currentColor" : "none"} aria-hidden="true" />
      </button>}
      <button type="button" className="contact-action" title={t("contacts.markAllRead")} aria-label={t("contacts.contactAction", { name, action: t("contacts.markAllRead") })} aria-disabled={!canMarkRead}
        onClick={() => { if (canMarkRead) void updateFlags(() => command("mark_contact_received_read", { contactId: contact.id })); }}>
        <MailCheck size={15} aria-hidden="true" />
      </button>
      <button type="button" className="contact-action" title={saved ? t("contacts.edit") : t("contacts.save")}
        aria-label={t("contacts.contactAction", { name, action: t(saved ? "contacts.edit" : "contacts.save") })} onClick={() => edit(contact.id)}>
        {saved ? <Pencil size={14} aria-hidden="true" /> : <UserPlus size={15} aria-hidden="true" />}
      </button>
      <button type="button" className="contact-action contact-action-delete" title={saved ? t("contacts.unsave") : t("contacts.hide")}
        aria-label={t("contacts.contactAction", { name, action: t(saved ? "contacts.unsave" : "contacts.hide") })} aria-disabled={updating}
        onClick={() => {
          if (updating) return;
          if (saved) cancelSave(contact);
          else void updateFlags(() => command("hide_recognized_contact", { id: contact.id }));
        }}>
        {saved ? <UserMinus size={15} aria-hidden="true" /> : <EyeOff size={15} aria-hidden="true" />}
      </button>
    </div></td>
  </tr>;
});

function ContactEditor({ contact, close, saved, cancelSave }: {
  contact: Contact; close: () => void; saved: () => void; cancelSave: () => void;
}) {
  const { t } = useI18n();
  const editing = contact.source === "saved";
  const [name, setName] = useState(contact.display_name);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const submit = async () => {
    if (busy) return;
    setBusy(true);
    setError("");
    try {
      await command(editing ? "rename_contact" : "save_recognized_contact", { id: contact.id, displayName: name });
      saved();
    }
    catch (reason) { setError((reason as Error).message); setBusy(false); }
  };
  return <Dialog open onOpenChange={(open) => { if (!open && !busy) close(); }} title={editing ? t("contacts.edit") : t("contacts.save")}>
    <form className="mt-4 space-y-4" onSubmit={(event) => { event.preventDefault(); void submit(); }}>
      <label className="field-label">{t("contacts.displayName")}<input className="field-input" value={name} maxLength={200} disabled={busy} onChange={(event) => setName(event.target.value)} placeholder={t("contacts.optional")} /></label>
      <label className="field-label">{t("contacts.email")}<input className="field-input" value={contact.email} readOnly /></label>
      {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
      <div className="flex items-center justify-end gap-2 border-t border-border pt-3">
        {editing && <Button type="button" variant="ghost" size="sm" className="mr-auto text-destructive" disabled={busy} onClick={cancelSave}><UserMinus />{t("contacts.unsave")}</Button>}
        <Button type="button" variant="outline" size="sm" disabled={busy} onClick={close}>{t("common.cancel")}</Button>
        <Button type="submit" size="sm" disabled={busy}>{busy ? t("common.saving") : t("common.save")}</Button>
      </div>
    </form>
  </Dialog>;
}

function CancelContactSave({ contact, close, canceled }: { contact: Contact; close: () => void; canceled: () => void }) {
  const { t } = useI18n();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const cancelSave = async () => {
    if (busy) return;
    setBusy(true);
    try { await command("cancel_contact_save", { id: contact.id }); canceled(); }
    catch (reason) { setError((reason as Error).message); setBusy(false); }
  };
  return <Dialog open onOpenChange={(open) => { if (!open && !busy) close(); }} title={t("contacts.unsaveTitle")}
    description={t("contacts.unsaveHint")}>
    <p className="break-all text-sm">{contact.display_name && <strong className="mr-2">{contact.display_name}</strong>}{contact.email}</p>
    {error && <p role="alert" className="mt-3 text-sm text-destructive">{error}</p>}
    <div className="mt-5 flex justify-end gap-2">
      <Button variant="outline" size="sm" disabled={busy} onClick={close}>{t("common.cancel")}</Button>
      <Button variant="destructive" size="sm" disabled={busy} onClick={() => void cancelSave()}>{busy ? t("folders.working") : t("contacts.unsave")}</Button>
    </div>
  </Dialog>;
}

export function Contacts({ searchInput, onCompose }: {
  searchInput?: RefObject<HTMLInputElement | null>;
  onCompose: (recipient: MailAddress) => void;
}) {
  const { t, plural, formatNumber } = useI18n();
  const mailRevision = useWorkspace((state) => state.revision);
  const contactRevision = useWorkspace((state) => state.contactRevision);
  const selectedId = useWorkspace((state) => state.selectedContactId);
  const select = useWorkspace((state) => state.selectContact);
  const filters = useWorkspace((state) => state.contactDirectory);
  const setFilters = useWorkspace((state) => state.setContactDirectory);
  const openCorrespondence = useWorkspace((state) => state.openCorrespondence);
  const { query, source, sort, order } = filters;
  const searching = Boolean(query.trim());
  const [retry, setRetry] = useState(0);
  const [active, setActive] = useState<Contact | null>(null);
  const [canceling, setCanceling] = useState<Contact | null>(null);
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
  // Keep the table mounted when only the order changes so its header retains focus.
  const sameSearch = result.filters.query === query && result.filters.source === source;
  const page = current?.page ?? (sameSearch ? result.page : null);
  const rows = page?.contacts ?? [];
  const busy = native && (current?.refreshKey !== refreshKey || Boolean(current.pending));
  const loading = busy && !page;
  const error = editorError || (current?.refreshKey === refreshKey ? current.error : "");
  const more = useRef<() => void>(null);
  const lastTriggerRef = useRef({ filters, contactRevision, retry, mailRevision });
  const readCurrentResult = useEffectEvent(() => current);

  useEffect(() => {
    if (!native) return;
    const prevTrigger = lastTriggerRef.current;
    const onlyMailSyncChanged = prevTrigger.filters === filters
      && prevTrigger.contactRevision === contactRevision
      && prevTrigger.retry === retry
      && prevTrigger.mailRevision !== mailRevision;
    lastTriggerRef.current = { filters, contactRevision, retry, mailRevision };
    const previous = readCurrentResult();
    let live = true;
    let busy = false;
    let loaded = previous?.page ?? null;
    async function load(start: number, end: number, pending: DirectoryLoad) {
      if (busy || !live) return;
      busy = true;
      if (loaded) setResult({ filters, refreshKey, page: loaded, pending, error: "" });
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
    const delayMs = onlyMailSyncChanged ? 300 : 130;
    const timer = window.setTimeout(() => void load(0, end, loadingMore ? "more" : "refresh"), delayMs);
    return () => { live = false; more.current = null; window.clearTimeout(timer); };
  }, [filters, refreshKey, contactRevision, retry, mailRevision]);

  useEffect(() => {
    setActive(null);
    if (!selectedId || !native) return;
    setEditorError("");
    let live = true;
    void command("get_contact", { id: selectedId }).then((contact) => { if (live) setActive(contact); })
      .catch((reason: Error) => { if (live) { setEditorError(reason.message); select(null); } });
    return () => { live = false; };
  }, [selectedId, select]);

  const now = new Date();
  const todayStartMs = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  const today = useMemo(() => new Date(todayStartMs), [todayStartMs]);

  return <main className="utility-pane contacts-pane">
    <header className="pane-header contacts-header" data-tauri-drag-region>
      <div className="contacts-heading"><h1>{t("navigation.contacts")}</h1><span className="list-subtitle" role="status">{page ? plural(page.total, "contacts.totalOne", "contacts.total", { count: formatNumber(page.total) }) : loading ? t("drafts.loadingMore") : ""}</span></div>
      <div className="search-input contacts-search"><Search size={14.5} aria-hidden="true" />
        <input ref={searchInput} value={query} aria-label={t("contacts.search")} placeholder={t("contacts.searchHint")} onChange={(event) => setFilters({ query: event.target.value })} />
        {query && <button type="button" aria-label={t("contacts.clearSearch")} onClick={() => { setFilters({ query: "" }); searchInput?.current?.focus(); }}><X size={14} /></button>}
      </div>
    </header>
    {!searching && <div className="contacts-categories" role="group" aria-label={t("contacts.source")}>
      {(["saved", "mail"] as const).map((category) => <button type="button" key={category}
        aria-pressed={source === category} onClick={() => setFilters({ source: category })}>{t(sourceLabels[category])}</button>)}
    </div>}
    {page?.preparing && <p className="contacts-status" role="status">{t("contacts.preparing")}</p>}
    {error && <div className="contacts-status flex items-center gap-2"><p role="alert" className="text-destructive">{error}</p><Button variant="ghost" size="sm" onClick={() => { setEditorError(""); setRetry((value) => value + 1); }}>{t("common.retry")}</Button></div>}
    {!rows.length && !error && <div className="empty-state"><UsersRound size={30} strokeWidth={1.4} /><h2>{loading ? t("contacts.loading") : searching ? t("contacts.noResults") : source === "saved" ? t("contacts.noSaved") : t("contacts.noRecognized")}</h2>
      {!loading && <p>{!native ? t("contacts.desktopOnly") : searching ? t("contacts.searchAgain") : source === "saved" ? t("contacts.howToSave") : t("contacts.howToRecognize")}</p>}
    </div>}
    {page && rows.length > 0 && <div className="utility-scroll contacts-scroll">
      <Tooltip.Provider delayDuration={350}>
        <table className="contacts-list" aria-label={searching ? t("contacts.results") : t(sourceLabels[source])} aria-busy={busy}>
          <colgroup><col /><col className="contact-number-col" span={3} /><col className="contact-last-col" /><col className="contact-actions-col" /></colgroup>
          <thead><tr>
            {sortColumns.map(({ field, label, className }) => {
              const sorted = sort === field;
              const direction = order === "asc" ? "ascending" : "descending";
              const nextOrder = sorted ? (order === "asc" ? "desc" : "asc") : (field === "name" ? "asc" : "desc");
              const Icon = sorted ? (order === "asc" ? ArrowUp : ArrowDown) : ArrowUpDown;
              return <th key={field} scope="col" className={className} aria-sort={sorted ? direction : undefined}>
                <button type="button" className="contact-column-sort" title={t(nextOrder === "asc" ? "contacts.sortAsc" : "contacts.sortDesc", { label: t(label) })}
                  onClick={() => setFilters({ sort: field, order: nextOrder })}>
                  <span>{t(label)}</span><Icon size={11} aria-hidden="true" />
                </button>
              </th>;
            })}
            <th scope="col"><span className="sr-only">{t("contacts.actions")}</span></th>
          </tr></thead>
          <tbody>{rows.map((contact) => <ContactRow key={contact.id} contact={contact} showSource={searching} today={today} onCompose={onCompose}
            edit={select} cancelSave={setCanceling} open={openCorrespondence} />)}</tbody>
        </table>
      </Tooltip.Provider>
      {rows.length < page.total && <Button className="mx-auto mt-4 block" variant="outline" size="sm" aria-disabled={busy}
        onClick={() => { if (!busy) more.current?.(); }}>{current?.pending === "more" ? t("drafts.loadingMore") : t("contacts.loadMore")}</Button>}
    </div>}
    {active && active.id === selectedId && <ContactEditor key={active.id} contact={active} close={() => select(null)}
      saved={() => { select(null); useWorkspace.getState().invalidateContacts(); }} cancelSave={() => { setCanceling(active); select(null); }} />}
    {canceling && <CancelContactSave contact={canceling} close={() => setCanceling(null)} canceled={() => {
      if (selectedId === canceling.id) select(null);
      setCanceling(null);
      useWorkspace.getState().invalidateContacts();
    }} />}
  </main>;
}
