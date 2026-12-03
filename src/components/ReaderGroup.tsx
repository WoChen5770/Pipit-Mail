import { useEffect, useId, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { ChevronRight, Layers2, Paperclip, Star } from "lucide-react";
import type { Account, MessageSummary } from "../lib/types";
import { crossfadeSurface } from "../lib/surface-motion";
import { changeMail, MailRowContext } from "./MailActions";
import { Button } from "./ui/button";

const ROW_HEIGHT = 42;
const HTML_FORMAT_NOTICE = /^\s*please\s+view\s+this\s+mail\s+in\s+html\s+format\.?\s*$/i;
const formatCount = new Intl.NumberFormat("zh-CN").format;
const mailTime = new Intl.DateTimeFormat([], { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" });

export function ReaderGroup({
  count, rows, accounts, activeId, selectedIds, selectionDisabled, loading, error, loadMore, retry, select, toggleSelection,
}: {
  count: number;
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
}) {
  const [expanded, setExpanded] = useState(false);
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
  const multipleSenders = new Set(rows.map((row) => row.sender_address.trim().toLowerCase()).filter(Boolean)).size > 1;

  return <section className="reader-group" aria-label="聚合邮件">
    <button type="button" className="reader-group-toggle" aria-controls={listId} aria-expanded={expanded}
      onClick={() => crossfadeSurface("reader", () => setExpanded(!expanded))}>
      <Layers2 size={15} aria-hidden="true" />
      <span>聚合邮件</span><span className="message-group-count">{formatCount(count)} 封</span>
      <ChevronRight size={15} className="reader-group-chevron" data-expanded={expanded ? "true" : "false"} aria-hidden="true" />
    </button>
    <div className="reader-group-collapse" data-expanded={expanded ? "true" : "false"} aria-hidden={!expanded}>
      <div className="reader-group-scroll" id={listId} ref={scroller}>
      <div className="relative w-full" style={{ height: virtual.getTotalSize() }}>
        {virtual.getVirtualItems().map((item) => {
          const row = rows[item.index];
          const preview = HTML_FORMAT_NOTICE.test(row.preview) ? "" : row.preview;
          const account = accounts.find(({ id }) => id === row.account_id);
          const active = row.id === activeId;
          const checked = selectedIds.has(row.id);
          const date = new Date(row.date * 1000);
          const time = mailTime.format(date);
          return <div key={row.id} className="virtual-row" style={{ height: item.size, transform: "translateY(" + item.start + "px)" }}>
            <MailRowContext ids={[row.id]} isRead={row.is_read} isStarred={row.is_starred} accountId={row.account_id}>
              <div className={"reader-group-member" + (active ? " active" : "") + (checked ? " checked" : "")}>
                <div className="message-select">
                  {!row.is_read && <span className="unread-dot" role="img" aria-label="未读" />}
                  <input type="checkbox" aria-label={"选择 " + row.subject + " " + time} checked={checked} disabled={selectionDisabled} onChange={() => toggleSelection(row)} />
                </div>
                <button type="button" className="reader-group-message" aria-current={active ? "true" : undefined} onClick={() => select(row)}>
                  <time dateTime={date.toISOString()}>{time}</time>
                  {multipleSenders && <span className="reader-group-sender truncate" title={row.sender_address}>{row.sender_name || row.sender_address || "未知发件人"}</span>}
                  <span className="truncate">{preview || row.subject || row.sender_name || row.sender_address}</span>
                  {row.has_attachments && <Paperclip size={12} aria-label="有附件" role="img" />}
                  {account && <span className="account-badge" title={account.email}><span className="account-dot" style={{ background: account.color }} /><span className="truncate">{account.display_name}</span></span>}
                </button>
                <button type="button" className={"star-button reader-group-star" + (row.is_starred ? " starred" : "")}
                  aria-label={row.is_starred ? "取消星标" : "添加星标"} aria-pressed={row.is_starred}
                  onClick={() => void changeMail([row.id], { type: "star", value: !row.is_starred })}>
                  <Star size={13} fill={row.is_starred ? "currentColor" : "none"} />
                </button>
              </div>
            </MailRowContext>
          </div>;
        })}
      </div>
      {(loading || error || loadMore) && <div className="reader-group-status">
        {loading ? <span role="status">正在加载聚合邮件…</span> : error
          ? <><span role="alert">{error}</span><Button size="sm" variant="ghost" onClick={retry}>重试</Button></>
          : <Button size="sm" variant="ghost" onClick={loadMore}>加载更多聚合邮件</Button>}
      </div>}
      </div>
    </div>
  </section>;
}
