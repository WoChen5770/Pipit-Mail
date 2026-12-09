import { useLayoutEffect, useMemo, useRef, useState } from "react";
import { ArrowUpRight, ChevronRight, Clock, ListTodo, LoaderCircle, MailOpen, RefreshCw, Sparkles, Trash2 } from "lucide-react";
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
import { Dialog } from "./ui/dialog";
import { Select } from "./ui/select";

const windows = [
  { id: "today", label: "今天" }, { id: "3", label: "近 3 天" }, { id: "7", label: "近 7 天" },
  { id: "custom", label: "自定义日期段" },
] as const;
const timeFormat = new Intl.DateTimeFormat(undefined, { dateStyle: "short", timeStyle: "short" });
const senderOf = (item: SummaryItem) => item.sender_name || item.sender_address || "未知发件人";
const subjectOf = (item: SummaryItem) => item.subject || "无主题";

export function EmailSummaryWorkspace({ sourceOpen }: { sourceOpen: boolean }) {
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
  const scroller = useRef<HTMLDivElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const returnPoint = useRef<{ button: HTMLButtonElement; scroll: number } | null>(null);
  const live = useRef(false);
  const opening = useRef(false);
  const rangeProblem = windowId === "custom" ? dateRangeError(customRange) : null;
  const filter = useMemo<SummaryFilter>(() => {
    const window: SummaryWindow = windowId === "custom" ? customRange : windowId === "today"
      ? { type: "today" } : { type: "recent_days", days: windowId === "3" ? 3 : 7 };
    return { window, unread_only: unreadOnly, account_id: activeAccount };
  }, [activeAccount, unreadOnly, windowId, customRange]);

  useLayoutEffect(() => {
    live.current = true;
    return () => { live.current = false; };
  }, []);
  useLayoutEffect(() => {
    if (sourceOpen || !returnPoint.current) return;
    const { button, scroll } = returnPoint.current;
    returnPoint.current = null;
    if (scroller.current) scroller.current.scrollTop = scroll;
    (button.isConnected ? button : heading.current)?.focus({ preventScroll: true });
  }, [sourceOpen]);

  const openSource = async (item: SummaryItem, button: HTMLButtonElement) => {
    if (opening.current) return;
    opening.current = true;
    try {
      const folderId = await command("get_email_summary_source", { messageId: item.message_id });
      if (live.current && useWorkspace.getState().view === "ai-summary") {
        returnPoint.current = { button, scroll: scroller.current?.scrollTop ?? 0 };
        openSummarySource(item.message_id, folderId);
      }
    } catch (error) { if (live.current) setError((error as Error).message); }
    finally { opening.current = false; }
  };

  const toggleCategory = (category: DigestCategory) => setCollapsed((state) => {
    const next = new Set(state);
    if (next.has(category)) next.delete(category);
    else next.add(category);
    return next;
  });

  return <main className="ai-summary-pane" inert={sourceOpen} aria-labelledby="ai-summary-title">
    <header className="ai-summary-header" data-tauri-drag-region>
      <h1 id="ai-summary-title" ref={heading} tabIndex={-1}>AI 总结</h1>
      <div className="ai-summary-filters">
        <div className="ai-summary-segments" role="group" aria-label="时间范围">
          {windows.map(({ id, label }) => <button type="button" key={id} aria-pressed={id === windowId}
            onClick={() => setWindowId(id)}>{label}</button>)}
        </div>
        <div className="ai-summary-segments" role="group" aria-label="已读状态">
          <button type="button" aria-pressed={!unreadOnly} onClick={() => setUnreadOnly(false)}>全部</button>
          <button type="button" aria-pressed={unreadOnly} onClick={() => setUnreadOnly(true)}>仅未读</button>
        </div>
        {enabledAccounts.length > 1 && <Select ariaLabel="账户筛选" className="ai-summary-accounts"
          value={activeAccount ?? "all"} options={[{ value: "all", label: "全部账户" },
            ...enabledAccounts.map((account) => ({ value: account.id, label: account.display_name }))]}
          onValueChange={(value) => setAccountId(value === "all" ? null : value)} />}
      </div>
      {windowId === "custom" && <DigestDateInputs range={customRange} onChange={setCustomRange} />}
      {rangeProblem && <p className="email-ai-notice" role="alert">{rangeProblem}</p>}
    </header>
    <div ref={scroller} className="ai-summary-scroll">
      {!rangeProblem && <SummaryRange key={JSON.stringify(filter)} filter={filter} accounts={enabledAccounts}
        collapsed={collapsed} toggleCategory={toggleCategory} openSource={openSource}
        categoryFilter={categoryFilter} onCategoryChange={(category) => {
          setCategoryFilter(category);
          if (category && collapsed.has(category)) toggleCategory(category);
        }} />}
    </div>
  </main>;
}

function SummaryRange({ filter, accounts, collapsed, toggleCategory, openSource, categoryFilter, onCategoryChange }: {
  filter: SummaryFilter;
  accounts: Account[];
  collapsed: ReadonlySet<DigestCategory>;
  toggleCategory: (category: DigestCategory) => void;
  openSource: (item: SummaryItem, button: HTMLButtonElement) => void;
  categoryFilter: DigestCategory | null;
  onCategoryChange: (category: DigestCategory | null) => void;
}) {
  const { settings, loaded } = useEmailAiStore();
  const openSettings = useAppStore((state) => state.setSettingsOpen);
  const summary = useEmailSummary(filter);
  const [regenerate, setRegenerate] = useState(false);
  const [todo, setTodo] = useState<{ item: DigestedItem; button: HTMLButtonElement } | null>(null);
  const [mutating, setMutating] = useState(false);
  const canGenerate = settings.summarization_enabled && Boolean(selectedEmailAiModel(settings.providers));
  const items = summary.items ?? [];
  const groups = groupDigests(items);
  const missing = items.filter((item) => !item.digest);
  const digestedCount = items.length - missing.length;
  const visibleCategories = categoryFilter ? [categoryFilter] : digestCategoryOrder;
  const workRunning = Boolean(summary.progress?.running);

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
  const openTodo = (item: DigestedItem, button: HTMLButtonElement) => {
    if (item.todo_id) useWorkspace.getState().openTodo(item.todo_id);
    else setTodo({ item, button });
  };

  if (!summary.items) return <div className="ai-summary-placeholder">
    {summary.loadError ? <><p role="alert">{summary.loadError}</p><Button variant="outline" size="sm"
      onClick={() => void summary.refresh()}>重新读取</Button></> : <p role="status">正在读取收件箱摘要…</p>}
  </div>;
  return <div className="ai-summary-content">
    <div className="ai-summary-run-controls">
      <p role="status">
        {items.length > 0
          ? `${items.length} 封收件箱邮件 · ${missing.length ? `还有 ${missing.length} 封未生成摘要` : "摘要已齐全"}`
          : "当前范围没有收件箱邮件。"}
      </p>
      {canGenerate && items.length > 0 && <div className="ai-summary-actions">
        {missing.length > 0 && <Button type="button" size="sm" disabled={workRunning} onClick={() => void summary.runBatch(false)}>
          <Sparkles aria-hidden="true" />补齐缺失摘要
        </Button>}
        <Button type="button" size="sm" variant="outline" disabled={workRunning}
          onClick={() => setRegenerate(true)}><RefreshCw aria-hidden="true" />重新生成全部摘要</Button>
      </div>}
    </div>
    {loaded && !canGenerate && <div className="ai-summary-status">
      <p>请在偏好设置中选择模型并启用「摘要总结」。</p>
      <Button variant="outline" size="sm" onClick={() => openSettings(true, "summary")}>打开偏好设置</Button>
    </div>}
    {summary.progress && <div className="ai-summary-status">
      <p role="status">{summary.progress.running && summary.progress.cancelled ? "正在取消" : summary.progress.cancelled ? "已取消" : "处理进度"}
        {summary.progress.total > 0 && ` · ${summary.progress.completed}/${summary.progress.total} 封`}</p>
      {workRunning && <>
        <progress aria-label="邮件摘要处理进度" max={Math.max(1, summary.progress.total)} value={summary.progress.completed} />
        <Button size="sm" variant="outline" disabled={summary.progress.cancelled} onClick={summary.cancelBatch}>取消</Button>
      </>}
    </div>}
    {(summary.runError || summary.loadError) && <p className="email-ai-notice" role="alert">{summary.runError || summary.loadError}</p>}
    {digestedCount > 0 && <section className="ai-summary-overview" aria-label="全局总览">
      <header><h2><Sparkles size={16} aria-hidden="true" />全局总览</h2>
        {summary.overview.pending ? <Button size="sm" variant="outline" onClick={summary.cancelOverview}>取消总览</Button>
          : canGenerate && !workRunning && <Button size="sm" variant="outline" onClick={() => void summary.generateOverview()}>
            {summary.overview.error ? "重试总览" : summary.overview.text ? "刷新总览" : "生成总览"}
          </Button>}
      </header>
      {summary.overview.pending && <p role="status" className="ai-summary-loading"><LoaderCircle size={14} className="animate-spin" />正在生成总览…</p>}
      {summary.overview.error && <p role="alert" className="text-destructive">{summary.overview.error}</p>}
      {summary.overview.text && <p className="select-text">{summary.overview.text}</p>}
    </section>}
    <div className="ai-summary-totals" role="group" aria-label="摘要分类筛选">
      <button type="button" className="digest-category" aria-pressed={categoryFilter === null} onClick={() => onCategoryChange(null)}>
        全部 <strong>{digestedCount}</strong>
      </button>
      {digestCategoryOrder.map((category) => <button type="button" key={category} className="digest-category" data-category={category}
        aria-pressed={categoryFilter === category} onClick={() => onCategoryChange(category)}>
        {digestCategories[category]} <strong>{groups.get(category)?.length ?? 0}</strong>
      </button>)}
    </div>
    {categoryFilter && !groups.get(categoryFilter)?.length && <p role="status" className="ai-summary-status">当前范围没有「{digestCategories[categoryFilter]}」类摘要。</p>}
    {visibleCategories.map((category) => {
      const cards = groups.get(category) ?? [];
      if (!cards.length) return null;
      const unread = cards.filter((item) => !item.is_read);
      const open = !collapsed.has(category);
      return <section key={category} className="ai-summary-category" aria-label={digestCategories[category]}>
        <header className="ai-summary-category-header">
          <h2><button type="button" aria-expanded={open} onClick={() => toggleCategory(category)}>
            <ChevronRight className="tree-chevron" size={16} data-open={open} aria-hidden="true" />
            {digestCategories[category]} <span>{cards.length}</span>
          </button></h2>
          <div className="ai-summary-actions">
            {unread.length > 0 && <Button size="sm" variant="outline" disabled={mutating}
              onClick={() => void mutate(unread.map((item) => item.message_id), { type: "read", value: true })}>全部标为已读</Button>}
            <Button size="sm" variant="outline" className="text-destructive" disabled={mutating} onClick={() => {
              const items = cards.map((item) => ({
                id: item.message_id, subject: subjectOf(item), detail: `${senderOf(item)} · ${timeFormat.format(item.date * 1000)}`,
              }));
              void mutate(items.map(({ id }) => id), { type: "delete" }, { category: { label: digestCategories[category], items } });
            }}>批量删除</Button>
          </div>
        </header>
        {open && <div className="ai-summary-cards">{cards.map((item) => <DigestCard key={item.message_id} item={item}
          account={accounts.length > 1 ? accounts.find((account) => account.id === item.account_id) : undefined}
          canGenerate={canGenerate} error={summary.failures.get(item.message_id)} regenerating={summary.regenerating.has(item.message_id)}
          mutating={mutating} openTodo={openTodo} openSource={openSource}
          regenerate={() => void summary.regenerateItem(item.message_id)}
          changeRead={() => void mutate([item.message_id], { type: "read", value: !item.is_read })}
          remove={() => void mutate([item.message_id], { type: "delete" }, { subject: subjectOf(item) })} />)}</div>}
      </section>;
    })}
    {!categoryFilter && missing.some((item) => summary.failures.has(item.message_id)) && <section className="ai-summary-category" aria-label="未生成的摘要">
      <h2>未生成的摘要</h2>
      {missing.filter((item) => summary.failures.has(item.message_id)).map((item) => <div className="ai-summary-status" key={item.message_id}>
        <div><strong>{subjectOf(item)}</strong><p role="alert">{summary.failures.get(item.message_id)}</p></div>
        <Button size="sm" variant="outline" disabled={!canGenerate || summary.regenerating.has(item.message_id)}
          onClick={() => void summary.regenerateItem(item.message_id)}>重试</Button>
      </div>)}
    </section>}
    {regenerate && <Dialog open onOpenChange={(open) => { if (!open) setRegenerate(false); }}
      title="重新生成全部摘要" description={`将为当前筛选范围内的 ${items.length} 封邮件生成新摘要。此操作可能消耗大量 Token。`}>
      <div className="ai-summary-actions justify-end">
        <Button variant="outline" onClick={() => setRegenerate(false)}>取消</Button>
        <Button disabled={!canGenerate || !items.length} onClick={() => { setRegenerate(false); void summary.runBatch(true); }}>确认重新生成</Button>
      </div>
    </Dialog>}
    {todo && <TodoFormDialog original={todo.item.digest} title="加入待办" description="请核对摘要中的标题、详情和截止时间。"
      confirmLabel="加入待办" close={() => setTodo(null)} restoreFocus={() => todo.button.focus()}
      save={async (fields) => {
        const id = await command("save_email_todo", { messageId: todo.item.message_id, fields });
        summary.changeItems((items) => items.map((item) => item.message_id === todo.item.message_id ? { ...item, todo_id: id } : item));
        setTodo(null);
        void summary.refresh();
      }} />}
  </div>;
}

function DigestCard({ item, account, canGenerate, regenerating, mutating, error, openTodo, openSource, regenerate, changeRead, remove }: {
  item: DigestedItem; account?: Account; canGenerate: boolean; regenerating: boolean; mutating: boolean; error?: string;
  openTodo: (item: DigestedItem, button: HTMLButtonElement) => void;
  openSource: (item: DigestedItem, button: HTMLButtonElement) => void;
  regenerate: () => void;
  changeRead: () => void;
  remove: () => void;
}) {
  const { digest } = item;
  const received = new Date(item.date * 1000);
  return <article className="ai-summary-card">
    <div className="ai-summary-meta">
      <span className="ai-summary-read" data-unread={!item.is_read}>{item.is_read ? "已读" : "未读"}</span>
      {account && <span className="ai-summary-account" title={account.email}><span className="account-dot" style={{ background: account.color }} />{account.display_name}</span>}
      <span title={item.sender_address}>{senderOf(item)}</span>
      <time dateTime={received.toISOString()}>{timeFormat.format(received)}</time>
    </div>
    <h3><button type="button" className="ai-summary-title-button"
      onClick={(event) => openSource(item, event.currentTarget)}>{digest.title}</button></h3>
    <p className="ai-summary-subject">原主题 · <button type="button" className="ai-summary-title-button"
      onClick={(event) => openSource(item, event.currentTarget)}>{subjectOf(item)}</button></p>
    {digest.details && <p className="ai-summary-details">{summaryTextNodes(digest.details)}</p>}
    {(digest.deadline_date || digest.deadline_at !== null) && <p className="ai-summary-deadline">
      <Clock size={14} aria-hidden="true" />{displayDeadline(digest)}
    </p>}
    {error && <p role="alert" className="email-ai-notice">{error}</p>}
    <div className="ai-summary-actions">
      <Button size="sm" variant="outline" onClick={(event) => openTodo(item, event.currentTarget)}>
        <ListTodo aria-hidden="true" />{item.todo_id ? "已在待办" : "加入待办"}
      </Button>
      <Button size="sm" variant="outline" disabled={mutating} onClick={changeRead}>
        <MailOpen aria-hidden="true" />{item.is_read ? "标为未读" : "标为已读"}
      </Button>
      <Button size="sm" variant="outline" onClick={(event) => openSource(item, event.currentTarget)}>
        <ArrowUpRight aria-hidden="true" />查看原文
      </Button>
      <Button size="sm" variant="outline" disabled={!canGenerate || regenerating} onClick={regenerate}>
        <RefreshCw aria-hidden="true" className={regenerating ? "animate-spin" : undefined} />{regenerating ? "正在生成" : "重新生成"}
      </Button>
      <Button size="sm" variant="outline" className="text-destructive" disabled={mutating} onClick={remove}>
        <Trash2 aria-hidden="true" />删除
      </Button>
    </div>
  </article>;
}
