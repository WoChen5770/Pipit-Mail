import { t, useI18n } from "../lib/i18n";
import * as Dropdown from "@radix-ui/react-dropdown-menu";
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { ArrowUpRight, ChevronDown, ChevronRight, Clock, ListTodo, LoaderCircle, MailOpen, Newspaper, RefreshCw, Sparkles, Trash2, X } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { selectedEmailAiModel } from "../lib/email-ai-context";
import { digestCategories, digestCategoryOrder, dateRangeError, groupDigests, summaryTextNodes, todayRange, type DigestedItem } from "../lib/email-ai-summary";
import { useEmailAiStore } from "../lib/email-ai-store";
import { command } from "../lib/ipc";
import { displayDeadline } from "../lib/todos";
import type { Account, DigestCategory, Mutation, SummaryFilter, SummaryItem, SummaryWindow } from "../lib/types";
import { useEmailSummary } from "../lib/use-email-summary";
import { useWorkspace } from "../store";
import { DigestDateInputs } from "./EmailAutoDigestSettings";
import { changeMail, type MailDeletionDetails } from "./MailActions";
import { TodoFormDialog } from "./TodoFields";
import { Button } from "./ui/button";
import { Select } from "./ui/select";

const windows = [
  { id: "today", label: "common.today" }, { id: "3", label: "summary.pastThree" }, { id: "7", label: "summary.pastSeven" },
  { id: "custom", label: "summary.customRange" },
] as const;
const overviewTitles = {
  today: "summary.daily", "3": "summary.threeDay", "7": "summary.sevenDay", custom: "navigation.summary",
} as const;
const senderOf = (item: SummaryItem) => item.sender_name || item.sender_address || t("mail.unknownSender");
const subjectOf = (item: SummaryItem) => item.subject || t("common.noSubject");

export function EmailSummaryWorkspace({ visible, sourceOpen, onBusyChange }: { visible: boolean; sourceOpen: boolean; onBusyChange?: (busy: boolean) => void }) {
  const { t, language } = useI18n();
  const accounts = useAppStore((state) => state.accounts);
  const setError = useAppStore((state) => state.setError);
  const openSummarySource = useWorkspace((state) => state.openSummarySource);
  const enabledAccounts = useMemo(() => accounts.filter((account) => account.enabled), [accounts]);
  const [windowId, setWindowId] = useState<typeof windows[number]["id"]>("today");
  const [customRange, setCustomRange] = useState(todayRange);
  const [unreadOnly, setUnreadOnly] = useState(false);
  const [accountId, setAccountId] = useState<string | null>(null);
  const [categoryFilter, setCategoryFilter] = useState<DigestCategory | null>(null);
  const activeAccount = enabledAccounts.some((account) => account.id === accountId) ? accountId : null;
  const [collapsed, setCollapsed] = useState<ReadonlySet<DigestCategory>>(new Set());
  const [overviewActionHost, setOverviewActionHost] = useState<HTMLDivElement | null>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const returnPoint = useRef<{ button: HTMLButtonElement; scroll: number } | null>(null);
  const opening = useRef<symbol | null>(null);
  const rangeProblem = windowId === "custom" ? dateRangeError(customRange, language) : null;
  const filter = useMemo<SummaryFilter>(() => {
    const window: SummaryWindow = windowId === "custom" ? customRange : windowId === "today"
      ? { type: "today" } : { type: "recent_days", days: windowId === "3" ? 3 : 7 };
    return { window, unread_only: unreadOnly, account_id: activeAccount };
  }, [activeAccount, unreadOnly, windowId, customRange]);

  useLayoutEffect(() => () => {
    opening.current = null;
    returnPoint.current = null;
  }, [visible]);
  useLayoutEffect(() => {
    if (sourceOpen || !returnPoint.current) return;
    const { button, scroll } = returnPoint.current;
    returnPoint.current = null;
    if (scroller.current) scroller.current.scrollTop = scroll;
    (button.isConnected ? button : heading.current)?.focus({ preventScroll: true });
  }, [sourceOpen]);

  const openSource = useCallback(async (item: SummaryItem, button: HTMLButtonElement) => {
    if (opening.current) return;
    const request = Symbol();
    opening.current = request;
    try {
      const folderId = await command("get_email_summary_source", { messageId: item.message_id });
      if (opening.current === request && useWorkspace.getState().view === "ai-summary") {
        returnPoint.current = { button, scroll: scroller.current?.scrollTop ?? 0 };
        openSummarySource(item.message_id, folderId);
      }
    } catch (error) { if (opening.current === request) setError((error as Error).message); }
    finally { if (opening.current === request) opening.current = null; }
  }, [openSummarySource, setError]);

  const toggleCategory = useCallback((category: DigestCategory) => setCollapsed((state) => {
    const next = new Set(state);
    if (next.has(category)) next.delete(category);
    else next.add(category);
    return next;
  }), []);

  return <main className="ai-summary-pane" inert={sourceOpen} aria-labelledby="ai-summary-title">
    <header className="ai-summary-header" data-tauri-drag-region>
      <h1 id="ai-summary-title" ref={heading} tabIndex={-1}>{t("navigation.summary")}</h1>
      <div className="ai-summary-filters">
        <div className="ai-summary-segments" role="group" aria-label={t("summary.range")}>
          {windows.map(({ id, label }) => <button type="button" key={id} aria-pressed={id === windowId}
            onClick={() => setWindowId(id)}>{t(label)}</button>)}
        </div>
        <div className="ai-summary-segments" role="group" aria-label={t("summary.readStatus")}>
          <button type="button" aria-pressed={!unreadOnly} onClick={() => setUnreadOnly(false)}>{t("mail.all")}</button>
          <button type="button" aria-pressed={unreadOnly} onClick={() => setUnreadOnly(true)}>{t("summary.unreadOnly")}</button>
        </div>
        <div className="ai-summary-account-actions">
          {enabledAccounts.length > 1 && <Select ariaLabel={t("summary.accountFilter")} className="ai-summary-accounts"
            value={activeAccount ?? "all"} options={[{ value: "all", label: t("attachments.allAccounts") },
              ...enabledAccounts.map((account) => ({ value: account.id, label: account.display_name }))]}
            onValueChange={(value) => setAccountId(value === "all" ? null : value)} />}
          <div ref={setOverviewActionHost} />
        </div>
      </div>
      {windowId === "custom" && <DigestDateInputs range={customRange} onChange={setCustomRange} />}
      {rangeProblem && <p className="email-ai-notice" role="alert">{rangeProblem}</p>}
    </header>
    <div ref={scroller} className="ai-summary-scroll">
      {!rangeProblem && <SummaryRange key={JSON.stringify(filter)} filter={filter} visible={visible} onBusyChange={onBusyChange} accounts={enabledAccounts}
        overviewTitle={t(overviewTitles[windowId])}
        overviewActionHost={overviewActionHost} revealOverview={() => scroller.current?.scrollTo({ top: 0 })}
        collapsed={collapsed} toggleCategory={toggleCategory} openSource={openSource}
        categoryFilter={categoryFilter} onCategoryChange={(category) => {
          setCategoryFilter(category);
          if (category && collapsed.has(category)) toggleCategory(category);
        }} />}
    </div>
  </main>;
}

interface SummaryRangeProps {
  filter: SummaryFilter;
  accounts: Account[];
  collapsed: ReadonlySet<DigestCategory>;
  toggleCategory: (category: DigestCategory) => void;
  openSource: (item: SummaryItem, button: HTMLButtonElement) => void;
  categoryFilter: DigestCategory | null;
  onCategoryChange: (category: DigestCategory | null) => void;
  overviewTitle: string;
  overviewActionHost: HTMLDivElement | null;
  revealOverview: () => void;
}

function SummaryRange({ visible, onBusyChange, ...props }: SummaryRangeProps & { visible: boolean; onBusyChange?: (busy: boolean) => void }) {
  const summary = useEmailSummary(props.filter, visible);
  const busy = Boolean(summary.progress?.running || summary.overview.pending || summary.regenerating.size > 0);
  useEffect(() => {
    onBusyChange?.(busy);
    return () => { onBusyChange?.(false); };
  }, [busy, onBusyChange]);
  return visible && <SummaryRangeContent {...props} summary={summary} />;
}

function SummaryRangeContent({ filter, accounts, collapsed, toggleCategory, openSource, categoryFilter, onCategoryChange,
  overviewTitle, overviewActionHost, revealOverview, summary }:
  SummaryRangeProps & { summary: ReturnType<typeof useEmailSummary> }) {
  const { t, formatNumber, formatDateTime, plural } = useI18n();
  const { settings, loaded } = useEmailAiStore();
  const openSettings = useAppStore((state) => state.setSettingsOpen);
  const [todo, setTodo] = useState<{ item: DigestedItem; button: HTMLButtonElement } | null>(null);
  const [mutating, setMutating] = useState(false);
  const overviewTrigger = useRef<HTMLButtonElement>(null);
  const canGenerate = settings.summarization_enabled && Boolean(selectedEmailAiModel(settings.providers));
  const items = summary.items ?? [];
  const groups = useMemo(() => groupDigests(items), [items]);
  const missing = useMemo(() => items.filter((item) => !item.digest), [items]);
  const accountById = useMemo(() => new Map(accounts.map((account) => [account.id, account])), [accounts]);
  const digestedCount = items.length - missing.length;
  const visibleCategories = categoryFilter ? [categoryFilter] : digestCategoryOrder;
  const workRunning = Boolean(summary.progress?.running);
  const overview = summary.overview;
  const showOverview = summary.overviewOpen && Boolean(overview.pending || overview.error || overview.sections?.length);
  const progressTotal = summary.progress?.total ?? 0;
  const progressCompleted = summary.progress?.completed ?? 0;
  const progressPercent = progressTotal > 0 ? Math.min(100, Math.round((progressCompleted / progressTotal) * 100)) : 0;

  const mutateRef = useRef<(ids: string[], action: Mutation, deletion?: MailDeletionDetails) => Promise<boolean>>(async () => false);
  const mutate = async (ids: string[], action: Mutation, deletion?: MailDeletionDetails) => {
    if (!ids.length || mutating) return false;
    setMutating(true);
    try {
      if (!await changeMail(ids, action, deletion)) return false;
      if (action.type === "read") {
        const selected = new Set(ids);
        summary.changeItems((items) => items.flatMap((item) => !selected.has(item.message_id)
          ? [item] : filter.unread_only && action.value ? [] : [{ ...item, is_read: action.value }]));
      }
      void summary.refresh();
      return true;
    } finally { setMutating(false); }
  };
  mutateRef.current = mutate;
  const openTodo = useCallback((item: DigestedItem, button: HTMLButtonElement) => {
    if (item.todo_id) useWorkspace.getState().openTodo(item.todo_id);
    else setTodo({ item, button });
  }, []);
  const handleRegenerate = useCallback((messageId: string) => {
    void summary.regenerateItem(messageId);
  }, [summary.regenerateItem]);
  const handleChangeRead = useCallback((item: DigestedItem) => {
    void mutateRef.current([item.message_id], { type: "read", value: !item.is_read });
  }, []);
  const handleRemove = useCallback((item: DigestedItem) => {
    void mutateRef.current([item.message_id], { type: "delete" }, { subject: subjectOf(item) });
  }, []);

  if (!summary.items) return <div className="ai-summary-placeholder">
    {summary.loadError ? <><p role="alert">{summary.loadError}</p><Button variant="outline" size="sm"
      onClick={() => void summary.refresh()}>{t("summary.reload")}</Button></> : <p role="status">{t("summary.readingInbox")}</p>}
  </div>;
  return <div className="ai-summary-content">
    {overviewActionHost && createPortal(<button ref={overviewTrigger} type="button"
      className="field-input select-trigger ai-summary-overview-trigger" aria-label={t("summary.generateDigest")} title={t("summary.generateDigest")}
      aria-controls={showOverview ? "ai-summary-overview" : undefined}
      disabled={!canGenerate || !digestedCount || workRunning || overview.pending}
      onClick={() => { revealOverview(); void summary.generateOverview(); }}>
      <Newspaper size={16} aria-hidden="true" />
    </button>, overviewActionHost)}
    <p className="ai-summary-count" role="status">
      {items.length > 0
        ? `${plural(items.length, "summary.inboxCountOne", "summary.inboxCount", { count: formatNumber(items.length) })} · ${missing.length ? plural(missing.length, "summary.missingCountOne", "summary.missingCount", { count: formatNumber(missing.length) }) : t("summary.allReady")}`
        : t("summary.emptyRange")}
    </p>
    {loaded && !canGenerate && <div className="ai-summary-status">
      <p>{t("summary.enableSummary")}</p>
      <Button variant="outline" size="sm" onClick={() => openSettings(true, "summary")}>{t("summary.openSettings")}</Button>
    </div>}
    {showOverview && <section id="ai-summary-overview" className="ai-summary-overview" aria-labelledby="ai-summary-overview-title">
      <header><h2 id="ai-summary-overview-title"><Sparkles size={16} aria-hidden="true" />{overviewTitle}</h2>
        <div className="ai-summary-actions">
          {overview.pending && <Button size="sm" variant="outline" onClick={summary.cancelOverview}>{t("summary.cancelGeneration")}</Button>}
          <Button type="button" size="icon" variant="ghost" aria-label={t("summary.closeDigest")} title={t("summary.closeDigest")} onClick={() => {
            summary.closeOverview();
            overviewTrigger.current?.focus({ preventScroll: true });
          }}><X aria-hidden="true" /></Button>
        </div>
      </header>
      {overview.pending && <p role="status" className="ai-summary-loading"><LoaderCircle size={14} className="animate-spin" aria-hidden="true" />{t("summary.generatingDigest")}</p>}
      {overview.error && <p role="alert" className="text-destructive">{overview.error}</p>}
      {overview.sections && <div className="ai-summary-overview-sections">
        {digestCategoryOrder.map((category) => {
          const section = overview.sections?.find((entry) => entry.category === category);
          return section && <section key={category} className="ai-summary-overview-section" aria-labelledby={`overview-${category}`}>
            <h3 id={`overview-${category}`} className="digest-category" data-category={category}>{t(digestCategories[category])}</h3>
            <ul className="select-text">{section.highlights.map((highlight, index) => <li key={index}>{highlight}</li>)}</ul>
          </section>;
        })}
      </div>}
    </section>}
    <div className="ai-summary-toolbar">
      <div className="ai-summary-category-filters" role="group" aria-label={t("summary.categoryControls")}>
        <button type="button" className="digest-category" aria-pressed={categoryFilter === null} onClick={() => onCategoryChange(null)}>
          {t("mail.all")} <strong>{formatNumber(digestedCount)}</strong>
        </button>
        {digestCategoryOrder.map((category) => <button type="button" key={category} className="digest-category" data-category={category}
          aria-pressed={categoryFilter === category} onClick={() => onCategoryChange(category)}>
          {t(digestCategories[category])} <strong>{formatNumber(groups.get(category)?.length ?? 0)}</strong>
        </button>)}
      </div>
      {canGenerate && items.length > 0 && <div className="ai-summary-batch-actions" role="group" aria-label={t("summary.generateSummaries")}>
        <Dropdown.Root>
          <Dropdown.Trigger asChild>
            <button type="button" className="ai-summary-batch-trigger" disabled={workRunning}>
              {workRunning ? <LoaderCircle size={14} className="animate-spin" aria-hidden="true" />
                : missing.length ? <Sparkles size={14} aria-hidden="true" /> : <RefreshCw size={14} aria-hidden="true" />}
              <span>{workRunning ? t("summary.generating") : missing.length ? t("summary.fillMissing") : t("summary.regenerateAll")}</span>
              {!workRunning && missing.length > 0 && <span className="ai-summary-batch-count">{formatNumber(missing.length)}</span>}
              {!workRunning && <ChevronDown size={14} className="ai-summary-batch-chevron" aria-hidden="true" />}
            </button>
          </Dropdown.Trigger>
          <Dropdown.Portal>
            <Dropdown.Content className="mail-menu ai-summary-batch-menu" align="end" sideOffset={5} collisionPadding={8}>
              <Dropdown.Label className="px-2.5 py-1.5 text-xs text-muted-foreground">{t("summary.chooseScope")}</Dropdown.Label>
              <Dropdown.Item className="mail-menu-item select-menu-item" disabled={!missing.length}
                onSelect={() => void summary.runBatch(false)}>
                <span className="flex min-w-0 items-center gap-2"><Sparkles size={14} aria-hidden="true" />{t("summary.fillMissing")}</span>
                <span className="text-muted-foreground tabular-nums">{plural(missing.length, "reader.groupCountOne", "reader.groupCount", { count: formatNumber(missing.length) })}</span>
              </Dropdown.Item>
              <Dropdown.Item className="mail-menu-item select-menu-item" aria-describedby="ai-summary-batch-note"
                onSelect={() => void summary.runBatch(true)}>
                <span className="flex min-w-0 items-center gap-2"><RefreshCw size={14} aria-hidden="true" />{t("summary.regenerateAll")}</span>
                <span className="text-muted-foreground tabular-nums">{plural(items.length, "reader.groupCountOne", "reader.groupCount", { count: formatNumber(items.length) })}</span>
              </Dropdown.Item>
              <p id="ai-summary-batch-note" className="px-2.5 py-1.5 text-xs text-muted-foreground">{t("summary.tokenWarning")}</p>
            </Dropdown.Content>
          </Dropdown.Portal>
        </Dropdown.Root>
      </div>}
    </div>
    {summary.progress && workRunning && <section className="ai-summary-progress" aria-busy="true" data-cancelling={summary.progress.cancelled || undefined}>
      <div className="ai-summary-progress-header">
        <p role="status" className="ai-summary-progress-status">
          <LoaderCircle size={14} className="animate-spin" aria-hidden="true" />
          <strong>{summary.progress.cancelled ? t("summary.cancelling") : t("summary.progress")}</strong>
          {progressTotal > 0 && <span>{t("summary.progressCount", { completed: formatNumber(progressCompleted), total: formatNumber(progressTotal) })}</span>}
        </p>
        <div className="ai-summary-progress-actions">
          {progressTotal > 0 && <span className="ai-summary-progress-percent">{progressPercent}%</span>}
          <Button size="sm" variant="outline" className="ai-summary-progress-cancel" disabled={summary.progress.cancelled} onClick={summary.cancelBatch}>{t("common.cancel")}</Button>
        </div>
      </div>
      <div className="ai-summary-progress-track" role="progressbar" aria-label={t("summary.progressLabel")}
        aria-valuemin={0} aria-valuemax={progressTotal > 0 ? progressTotal : undefined} aria-valuenow={progressTotal > 0 ? progressCompleted : undefined}
        data-indeterminate={progressTotal === 0 || undefined}>
        <span className="ai-summary-progress-fill" style={{ width: progressTotal > 0 ? `${progressPercent}%` : undefined }} />
      </div>
    </section>}
    {(summary.runError || summary.loadError) && <p className="email-ai-notice" role="alert">{summary.runError || summary.loadError}</p>}
    {categoryFilter && !groups.get(categoryFilter)?.length && <p role="status" className="ai-summary-status">{t("summary.categoryEmpty", { category: t(digestCategories[categoryFilter]) })}</p>}
    {visibleCategories.map((category) => {
      const cards = groups.get(category) ?? [];
      if (!cards.length) return null;
      const unread = cards.filter((item) => !item.is_read);
      const open = !collapsed.has(category);
      return <section key={category} className="ai-summary-category" aria-label={t(digestCategories[category])}>
        <header className="ai-summary-category-header">
          <h2><button type="button" aria-expanded={open} onClick={() => toggleCategory(category)}>
            <ChevronRight className="tree-chevron" size={16} data-open={open} aria-hidden="true" />
            {t(digestCategories[category])} <span>{formatNumber(cards.length)}</span>
          </button></h2>
          <div className="ai-summary-actions">
            {unread.length > 0 && <Button size="sm" variant="outline" disabled={mutating}
              onClick={() => void mutate(unread.map((item) => item.message_id), { type: "read", value: true })}>{t("summary.markAllRead")}</Button>}
            <Button size="sm" variant="outline" className="text-destructive" disabled={mutating} onClick={() => {
              const items = cards.map((item) => ({
                id: item.message_id, subject: subjectOf(item), detail: `${senderOf(item)} · ${formatDateTime(item.date * 1000)}`,
              }));
              void mutate(items.map(({ id }) => id), { type: "delete" }, { category: { label: t(digestCategories[category]), items } });
            }}>{t("summary.bulkDelete")}</Button>
          </div>
        </header>
        {open && <div className="ai-summary-cards">{cards.map((item) => <DigestCard key={item.message_id} item={item}
          account={accounts.length > 1 ? accountById.get(item.account_id) : undefined}
          canGenerate={canGenerate} error={summary.failures.get(item.message_id)} regenerating={summary.regenerating.has(item.message_id)}
          mutating={mutating} openTodo={openTodo} openSource={openSource}
          regenerate={handleRegenerate}
          changeRead={handleChangeRead}
          remove={handleRemove} />)}</div>}
      </section>;
    })}
    {!categoryFilter && missing.some((item) => summary.failures.has(item.message_id)) && <section className="ai-summary-category" aria-label={t("summary.missing")}>
      <h2>{t("summary.missing")}</h2>
      {missing.filter((item) => summary.failures.has(item.message_id)).map((item) => <div className="ai-summary-status" key={item.message_id}>
        <div><strong>{subjectOf(item)}</strong><p role="alert">{summary.failures.get(item.message_id)}</p></div>
        <Button size="sm" variant="outline" disabled={!canGenerate || summary.regenerating.has(item.message_id)}
          onClick={() => void summary.regenerateItem(item.message_id)}>{t("common.retry")}</Button>
      </div>)}
    </section>}
    {todo && <TodoFormDialog original={todo.item.digest} title={t("summary.addTodo")} description={t("summary.verifyTodo")}
      confirmLabel={t("summary.addTodo")} close={() => setTodo(null)} restoreFocus={() => todo.button.focus()}
      save={async (fields) => {
        const id = await command("save_email_todo", { messageId: todo.item.message_id, fields });
        summary.changeItems((items) => items.map((item) => item.message_id === todo.item.message_id ? { ...item, todo_id: id } : item));
        setTodo(null);
        void summary.refresh();
      }} />}
  </div>;
}

const DigestCard = memo(function DigestCard({ item, account, canGenerate, regenerating, mutating, error, openTodo, openSource, regenerate, changeRead, remove }: {
  item: DigestedItem; account?: Account; canGenerate: boolean; regenerating: boolean; mutating: boolean; error?: string;
  openTodo: (item: DigestedItem, button: HTMLButtonElement) => void;
  openSource: (item: DigestedItem, button: HTMLButtonElement) => void;
  regenerate: (messageId: string) => void;
  changeRead: (item: DigestedItem) => void;
  remove: (item: DigestedItem) => void;
}) {
  const { t, language, formatDateTime } = useI18n();
  const { digest } = item;
  const received = new Date(item.date * 1000);
  return <article className="ai-summary-card">
    <div className="ai-summary-meta">
      <span className="ai-summary-read" data-unread={!item.is_read}>{item.is_read ? t("summary.read") : t("mail.unread")}</span>
      {account && <span className="ai-summary-account" title={account.email}><span className="account-dot" style={{ background: account.color }} />{account.display_name}</span>}
      <span title={item.sender_address}>{senderOf(item)}</span>
      <time dateTime={received.toISOString()}>{formatDateTime(received)}</time>
    </div>
    <div className="ai-summary-title-line">
      <h3><button type="button" className="ai-summary-title-button"
        onClick={(event) => openSource(item, event.currentTarget)}>{digest.title}</button></h3>
      <span className="ai-summary-subject">{t("summary.originalSubject")} <button type="button" className="ai-summary-title-button"
        onClick={(event) => openSource(item, event.currentTarget)}>{subjectOf(item)}</button></span>
    </div>
    {digest.details && <p className="ai-summary-details">{summaryTextNodes(digest.details)}</p>}
    {(digest.deadline_date || digest.deadline_at !== null) && <p className="ai-summary-deadline">
      <Clock size={14} aria-hidden="true" />{displayDeadline(digest, language)}
    </p>}
    {error && <p role="alert" className="email-ai-notice">{error}</p>}
    <div className="ai-summary-actions">
      <Button size="sm" variant="outline" onClick={(event) => openTodo(item, event.currentTarget)}>
        <ListTodo aria-hidden="true" />{item.todo_id ? t("summary.inTodos") : t("summary.addTodo")}
      </Button>
      <Button size="sm" variant="outline" disabled={mutating} onClick={() => changeRead(item)}>
        <MailOpen aria-hidden="true" />{item.is_read ? t("mail.markUnread") : t("mail.markRead")}
      </Button>
      <Button size="sm" variant="outline" onClick={(event) => openSource(item, event.currentTarget)}>
        <ArrowUpRight aria-hidden="true" />{t("reader.showOriginal")}
      </Button>
      <Button size="sm" variant="outline" disabled={!canGenerate || regenerating} onClick={() => regenerate(item.message_id)}>
        <RefreshCw aria-hidden="true" className={regenerating ? "animate-spin" : undefined} />{regenerating ? t("summary.generating") : t("summary.regenerate")}
      </Button>
      <Button size="sm" variant="outline" className="text-destructive" disabled={mutating} onClick={() => remove(item)}>
        <Trash2 aria-hidden="true" />{t("common.delete")}
      </Button>
    </div>
  </article>;
});
