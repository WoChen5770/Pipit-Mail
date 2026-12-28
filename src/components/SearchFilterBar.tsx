import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useI18n } from "../lib/i18n";
import type { MessageKey } from "../lib/i18n/types";
import {
  activeDatePreset,
  clearSearchFilters,
  dateRangeDraft,
  dateRangeLabel,
  parseSearchFilters,
  setAccountFilter,
  setAttachmentFilter,
  setDatePreset,
  setDateRange,
  setReadFilter,
  setStarredFilter,
} from "../lib/search-filters";
import type { Account } from "../lib/types";

type Props = {
  query: string;
  onChange: (query: string) => void;
  accounts: Account[];
  showAccount: boolean;
};

const datePresets: { days: number; label: MessageKey }[] = [
  { days: 7, label: "mail.searchLast7Days" },
  { days: 30, label: "mail.searchLast30Days" },
  { days: 365, label: "mail.searchLastYear" },
];

export function SearchFilterBar({ query, onChange, accounts, showAccount }: Props) {
  const { t } = useI18n();
  const filters = useMemo(() => parseSearchFilters(query), [query]);
  const activePreset = activeDatePreset(filters);
  const dateLabel = activePreset
    ? t(datePresets.find(({ days }) => days === activePreset)!.label)
    : filters.after || filters.before
      ? dateRangeLabel(filters) || t("mail.searchCustomDate")
      : t("mail.searchDate");
  const selectedAccount = accounts.find((account) =>
    account.email.toLowerCase() === filters.account?.toLowerCase() || account.id === filters.account,
  )?.email ?? "";
  const hasFilters = filters.attachment !== null || filters.read !== null || filters.starred !== null
    || filters.after !== null || filters.before !== null || filters.account !== null;
  const [dateOpen, setDateOpen] = useState(false);
  const [draft, setDraft] = useState({ after: "", before: "" });
  const [panelPosition, setPanelPosition] = useState<{ top: number; left: number } | null>(null);
  const dateRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!dateOpen) return;
    const close = (event: PointerEvent) => {
      if (event.target instanceof Node
        && !dateRef.current?.contains(event.target)
        && !panelRef.current?.contains(event.target)) {
        setDateOpen(false);
      }
    };
    document.addEventListener("pointerdown", close);
    return () => document.removeEventListener("pointerdown", close);
  }, [dateOpen]);

  useLayoutEffect(() => {
    if (!dateOpen) return;
    const updatePosition = () => {
      const trigger = triggerRef.current;
      if (!trigger) return;
      const rect = trigger.getBoundingClientRect();
      const margin = 12;
      const panel = panelRef.current;
      const width = panel?.offsetWidth ?? Math.min(252, window.innerWidth - margin * 2);
      const height = panel?.offsetHeight ?? 0;
      const left = Math.max(margin, Math.min(rect.left, window.innerWidth - margin - width));
      let top = rect.bottom + 6;
      if (height > 0 && top + height > window.innerHeight - margin) {
        const above = rect.top - height - 6;
        top = above >= margin ? above : Math.max(margin, window.innerHeight - margin - height);
      }
      setPanelPosition({ top, left });
    };
    updatePosition();
    window.addEventListener("resize", updatePosition);
    return () => window.removeEventListener("resize", updatePosition);
  }, [dateOpen]);

  function toggleDatePanel() {
    if (!dateOpen) {
      setDraft(dateRangeDraft(filters));
      setPanelPosition(null);
    }
    setDateOpen((open) => !open);
  }

  function choosePreset(days: number) {
    onChange(setDatePreset(query, activePreset === days ? null : days));
    setDateOpen(false);
  }

  const invalidDateRange = Boolean(draft.after && draft.before && draft.after > draft.before);

  return <div className="search-filter-bar" role="group" aria-label={t("mail.searchFilters")}>
    <button type="button" className="search-filter-chip" aria-pressed={filters.attachment !== null}
      onClick={() => onChange(setAttachmentFilter(query, filters.attachment === null ? "include" : null))}>
      {filters.attachment === "exclude" ? t("mail.searchWithoutAttachment") : t("mail.searchWithAttachment")}
    </button>
    <button type="button" className="search-filter-chip" aria-pressed={filters.read !== null}
      onClick={() => onChange(setReadFilter(query, filters.read === null ? "unread" : null))}>
      {filters.read === "read" ? t("mail.searchRead") : t("mail.searchUnread")}
    </button>
    <button type="button" className="search-filter-chip" aria-pressed={filters.starred !== null}
      onClick={() => onChange(setStarredFilter(query, filters.starred === null ? "starred" : null))}>
      {filters.starred === "unstarred"
        ? t("mail.searchUnstarred")
        : filters.starred === "starred" ? t("mail.searchStarred") : t("mail.starred")}
    </button>
    <div className="search-date-filter" ref={dateRef} onKeyDown={(event) => { if (event.key === "Escape") setDateOpen(false); }}>
      <button ref={triggerRef} type="button" className="search-filter-chip search-date-trigger"
        aria-pressed={filters.after !== null || filters.before !== null}
        aria-expanded={dateOpen} onClick={toggleDatePanel} title={dateLabel}>
        <span className="search-filter-chip-label">{dateLabel}</span>
      </button>
      {dateOpen && createPortal(<div ref={panelRef} className="search-date-panel" role="dialog" aria-label={t("mail.searchCustomDate")}
        style={{ top: panelPosition?.top ?? 0, left: panelPosition?.left ?? 0, visibility: panelPosition ? "visible" : "hidden" }}>
        <div className="search-date-presets">
          {datePresets.map(({ days, label }) =>
            <button key={days} type="button" aria-pressed={activePreset === days} onClick={() => choosePreset(days)}>
              {t(label)}
            </button>)}
        </div>
        <div className="search-date-fields">
          <label>
            <span>{t("mail.searchDateFrom")}</span>
            <input type="date" value={draft.after} onChange={(event) => setDraft((value) => ({ ...value, after: event.target.value }))} />
          </label>
          <label>
            <span>{t("mail.searchDateTo")}</span>
            <input type="date" value={draft.before} onChange={(event) => setDraft((value) => ({ ...value, before: event.target.value }))} />
          </label>
        </div>
        <div className="search-date-actions">
          <button type="button" onClick={() => { onChange(setDatePreset(query, null)); setDateOpen(false); }}>
            {t("mail.searchClearDate")}
          </button>
          <button type="button" className="search-date-apply" disabled={invalidDateRange}
            onClick={() => { onChange(setDateRange(query, draft.after, draft.before)); setDateOpen(false); }}>
            {t("mail.searchApplyDate")}
          </button>
        </div>
      </div>, document.body)}
    </div>
    {showAccount && accounts.length > 1 && <label className={"search-account-filter" + (filters.account ? " is-active" : "")}>
      <span className="sr-only">{t("mail.searchAccount")}</span>
      <select aria-label={t("mail.searchAccount")} value={selectedAccount}
        onChange={(event) => onChange(setAccountFilter(query, event.target.value || null))}>
        <option value="">{t("mail.searchAllAccounts")}</option>
        {accounts.map((account) =>
          <option key={account.id} value={account.email}>{account.display_name || account.email}</option>)}
      </select>
    </label>}
    {hasFilters && <button type="button" className="search-filter-clear" onClick={() => onChange(clearSearchFilters(query))}>
      {t("mail.searchClearFilters")}
    </button>}
  </div>;
}
