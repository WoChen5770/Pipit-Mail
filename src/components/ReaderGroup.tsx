import { useI18n } from "../lib/i18n";
import { useEffect, useId, useMemo, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { ChevronRight, Layers2, Paperclip, Star } from "lucide-react";
import type { Account, MessageSummary } from "../lib/types";
import { crossfadeSurface } from "../lib/surface-motion";
import { changeMail, MailRowContext } from "./MailActions";
import { Button } from "./ui/button";

const ROW_HEIGHT = 42;
const HTML_FORMAT_NOTICE = /^\s*please\s+view\s+this\s+mail\s+in\s+html\s+format\.?\s*$/i;
const GROUP_TIME_OPTS: Intl.DateTimeFormatOptions = { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" };

export function ReaderGroup({
  count, unread, rows, accounts, activeId, selectedIds, selectionDisabled, loading, error, loadMore, retry, select, toggleSelection, markAllRead,
}: {
  count: number;
  unread: number;
  rows: MessageSummary[];
  accounts: Account[];
  activeId: string | null;
  selectedIds: ReadonlySet<string>;
  selectionDisabled: boolean;
  loading: boolean;
  error: string | null;
  loadMore?: () => void;
  retry: () => void;
  select: (row: MessageSummary) => void;
  toggleSelection: (row: MessageSummary) => void;
  markAllRead: () => Promise<boolean>;
}) {
  const { t, plural, formatNumber, formatDateTime } = useI18n();
  const [expanded, setExpanded] = useState(false);
  const [markingRead, setMarkingRead] = useState(false);
  const [markedUnread, setMarkedUnread] = useState<number | null>(null);
  const unreadRef = useRef(unread);
  unreadRef.current = unread;
  const listId = useId();
  const scroller = useRef<HTMLDivElement>(null);
  const virtual = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scroller.current,
    getItemKey: (index) => rows[index].id,
    estimateSize: () => ROW_HEIGHT,
    overscan: 5,
  });
  useEffect(() => {
    if (expanded) virtual.measure();
  }, [expanded, virtual]);
  useEffect(() => { if (unread === 0) setMarkedUnread(null); }, [unread]);
  const accountById = useMemo(() => new Map(accounts.map((entry) => [entry.id, entry])), [accounts]);
  const multipleSenders = useMemo(
    () => new Set(rows.map((row) => row.sender_address.trim().toLowerCase()).filter(Boolean)).size > 1,
    [rows],
  );
  const toggle = () => crossfadeSurface("reader", () => setExpanded((value) => !value));
  const handleMarkAllRead = async () => {
    if (markingRead || unread === 0) return;
    setMarkingRead(true);
    try {
      if (await markAllRead()) setMarkedUnread(unreadRef.current);
    } finally {
      setMarkingRead(false);
    }
  };

  return <section className="reader-group" aria-label={t("reader.group")}>
    <div className="reader-group-header" onClick={toggle}>
      <button type="button" className="reader-group-toggle" aria-controls={listId} aria-expanded={expanded}
        onClick={(event) => { event.stopPropagation(); toggle(); }}>
        <Layers2 size={15} aria-hidden="true" />
        <span>{t("reader.group")}</span><span className="message-group-count">{plural(count, "reader.groupCountOne", "reader.groupCount", { count: formatNumber(count) })}</span>
      </button>
      {unread > 0 && unread !== markedUnread && <button type="button" className="reader-group-mark-read" disabled={markingRead || selectionDisabled} aria-busy={markingRead || undefined}
        onClick={(event) => { event.stopPropagation(); void handleMarkAllRead(); }}>
        {markingRead ? t("mail.updating") : t("reader.markGroupRead")}
      </button>}
      <ChevronRight size={15} className="reader-group-chevron" data-expanded={expanded ? "true" : "false"} aria-hidden="true" />
    </div>
    <div className="reader-group-collapse" data-expanded={expanded ? "true" : "false"} aria-hidden={!expanded}>
      <div className="reader-group-scroll" id={listId} ref={scroller}>
      <div className="relative w-full" style={{ height: virtual.getTotalSize() }}>
        {expanded && virtual.getVirtualItems().map((item) => {
          const row = rows[item.index];
          const preview = HTML_FORMAT_NOTICE.test(row.preview) ? "" : row.preview;
          const account = accountById.get(row.account_id);
          const active = row.id === activeId;
          const checked = selectedIds.has(row.id);
          const date = new Date(row.date * 1000);
          const time = formatDateTime(date, GROUP_TIME_OPTS);
          return <div key={row.id} className="virtual-row" style={{ height: item.size, transform: "translateY(" + item.start + "px)" }}>
            <MailRowContext ids={[row.id]} isRead={row.is_read} isStarred={row.is_starred} accountId={row.account_id}>
              <div className={"reader-group-member" + (active ? " active" : "") + (checked ? " checked" : "")}>
                <div className="message-select">
                  {!row.is_read && <span className="unread-dot" role="img" aria-label={t("mail.unread")} />}
                  <input type="checkbox" aria-label={t("reader.selectGroupMessage", { subject: row.subject || t("common.noSubject"), time })} checked={checked} disabled={selectionDisabled} onChange={() => toggleSelection(row)} />
                </div>
                <button type="button" className="reader-group-message" aria-current={active ? "true" : undefined} onClick={() => select(row)}>
                  <time dateTime={date.toISOString()}>{time}</time>
                  {multipleSenders && <span className="reader-group-sender truncate" title={row.sender_address}>{row.sender_name || row.sender_address || t("mail.unknownSender")}</span>}
                  <span className="truncate">{preview || row.subject || row.sender_name || row.sender_address}</span>
                  {row.has_attachments && <Paperclip size={12} aria-label={t("mail.hasAttachments")} role="img" />}
                  {account && <span className="account-badge" title={account.email}><span className="account-dot" style={{ background: account.color }} /><span className="truncate">{account.display_name}</span></span>}
                </button>
                <button type="button" className={"star-button reader-group-star" + (row.is_starred ? " starred" : "")}
                  aria-label={row.is_starred ? t("mail.unstar") : t("mail.star")} aria-pressed={row.is_starred}
                  onClick={() => void changeMail([row.id], { type: "star", value: !row.is_starred })}>
                  <Star size={13} fill={row.is_starred ? "currentColor" : "none"} />
                </button>
              </div>
            </MailRowContext>
          </div>;
        })}
      </div>
      {(loading || error || loadMore) && <div className="reader-group-status">
        {loading ? <span role="status">{t("reader.loadingGroup")}</span> : error
          ? <><span role="alert">{error}</span><Button size="sm" variant="ghost" onClick={retry}>{t("common.retry")}</Button></>
          : <Button size="sm" variant="ghost" onClick={loadMore}>{t("reader.loadGroup")}</Button>}
      </div>}
      </div>
    </div>
  </section>;
}
