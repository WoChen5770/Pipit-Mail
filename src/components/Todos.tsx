import * as Dropdown from "@radix-ui/react-dropdown-menu";
import { ArrowLeft, ArrowUpRight, Ellipsis, ListTodo, Search, Trash2, X } from "lucide-react";
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";
import { command, native, onCoreEvent } from "../lib/ipc";
import {
  displayDeadline, displayMoment, draftFrom, getTodoFields, nowSeconds, reminderStatus, todoGroups, todoOverdue,
  type Todo, type TodoScope, type TodoSource,
} from "../lib/todos";
import { useWorkspace } from "../store";
import { TodoFields, useTodoClock } from "./TodoFields";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";

export function Todos({ searchInput }: { searchInput: RefObject<HTMLInputElement | null> }) {
  const activation = useWorkspace((state) => state.todoActivation);
  const source = useWorkspace((state) => state.todoSource);
  const setView = useWorkspace((state) => state.setView);
  const [todos, setTodos] = useState<Todo[] | null>(null);
  const [error, setError] = useState("");
  const [loadError, setLoadError] = useState("");
  const [scope, setScope] = useState<TodoScope>("pending");
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<string | null>(null);
  const [showDetail, setShowDetail] = useState(false);
  const [wide, setWide] = useState(false);
  const [busy, setBusy] = useState(false);
  const [edit, setEdit] = useState<Todo | null>(null);
  const [deleting, setDeleting] = useState<Todo | null>(null);
  const now = useTodoClock();
  const pane = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const detailTitle = useRef<HTMLHeadingElement>(null);
  const sourceButton = useRef<HTMLButtonElement>(null);
  const editButton = useRef<HTMLButtonElement>(null);
  const rowButtons = useRef(new Map<string, HTMLButtonElement>());
  const restoreScroll = useRef(0);
  const request = useRef(0);
  const previousSource = useRef(source);
  const focus = useRef<{ row: string | null } | "detail" | null>(null);
  const groups = todoGroups(todos ?? [], scope, query, now);
  const visible = groups.flatMap(({ items }) => items);
  const selectedTodo = visible.find(({ id }) => id === selected);
  const compactDetail = !wide && showDetail && Boolean(selectedTodo);

  useLayoutEffect(() => {
    const root = pane.current;
    if (!root) return;
    const observer = new ResizeObserver(([entry]) => {
      if (entry.contentRect.width > 0) setWide(entry.contentRect.width >= 720);
    });
    observer.observe(root);
    return () => observer.disconnect();
  }, []);

  const reload = useCallback(async () => {
    const version = ++request.current;
    try {
      const items = native ? await command("list_todos") : [];
      if (version === request.current) {
        setTodos(items);
        setLoadError("");
      }
    } catch (reason) {
      if (version === request.current) setLoadError((reason as Error).message);
    }
  }, []);

  useEffect(() => {
    let live = true;
    let release: (() => void) | undefined;
    void reload();
    void onCoreEvent((event) => { if (event.type === "todos_changed") void reload(); }).then((unlisten) => {
      if (live) { release = unlisten; void reload(); }
      else unlisten();
    }).catch((reason: Error) => { if (live) setLoadError(reason.message); });
    return () => {
      live = false;
      release?.();
      ++request.current;
    };
  }, [reload]);

  useLayoutEffect(() => {
    if (!activation || !todos) return;
    useWorkspace.getState().clearTodoActivation(activation);
    const todo = todos.find(({ id }) => id === activation.id);
    setScope(todo?.completed_at != null ? "completed" : "pending");
    setQuery("");
    setSelected(todo?.id ?? null);
    setShowDetail(Boolean(todo));
    focus.current = todo ? "detail" : { row: null };
  }, [activation, todos]);

  useLayoutEffect(() => {
    if (previousSource.current && !source) {
      if (list.current) list.current.scrollTop = restoreScroll.current;
      const button = sourceButton.current;
      (button && !button.disabled ? button : detailTitle.current ?? searchInput.current)?.focus({ preventScroll: true });
    }
    previousSource.current = source;
    const target = focus.current;
    if (!target || source || activation) return;
    focus.current = null;
    if (target === "detail") {
      if (detailTitle.current) detailTitle.current.focus();
      else searchInput.current?.focus();
    } else {
      if (list.current) list.current.scrollTop = restoreScroll.current;
      const row = target.row ? rowButtons.current.get(target.row) : null;
      if (row) {
        row.focus({ preventScroll: true });
        row.scrollIntoView({ block: "nearest" });
      } else searchInput.current?.focus({ preventScroll: true });
    }
  });

  const openDetail = (id: string) => {
    if (list.current) restoreScroll.current = list.current.scrollTop;
    setSelected(id);
    setShowDetail(true);
    setError("");
    if (!wide) focus.current = "detail";
  };

  const backToList = () => {
    focus.current = { row: selected };
    setShowDetail(false);
    setError("");
  };

  const changeScope = (next: TodoScope) => {
    if (scope === next) return;
    setScope(next);
    setSelected(null);
    setShowDetail(false);
    setError("");
    restoreScroll.current = 0;
    if (list.current) list.current.scrollTop = 0;
  };

  async function removeFromList(todo: Todo, operation: () => Promise<void>, dialog = false) {
    if (busy) return;
    setBusy(true);
    setError("");
    try {
      await operation();
      const index = visible.findIndex(({ id }) => id === todo.id);
      const adjacent = visible[index + 1]?.id ?? visible[index - 1]?.id ?? null;
      if (list.current && !compactDetail) restoreScroll.current = list.current.scrollTop;
      if (selected === todo.id) {
        setSelected(wide ? adjacent : null);
        setShowDetail(false);
      }
      setTodos((items) => items?.filter(({ id }) => id !== todo.id) ?? null);
      if (dialog) setDeleting(null);
      focus.current = { row: adjacent };
      void reload();
    } catch (reason) {
      setError((reason as Error).message);
    } finally {
      setBusy(false);
    }
  }

  function toggle(todo: Todo) {
    void removeFromList(todo, () => command("set_todo_completed", { id: todo.id, completed: todo.completed_at == null }));
  }

  const clearSearch = () => { setQuery(""); searchInput.current?.focus(); };
  const searchLabel = "搜索待办";

  return <div ref={pane} className="todo-workspace" data-wide={wide} hidden={Boolean(source)}>
    <section className="todo-list-pane" aria-label="待办列表" hidden={compactDetail}>
      <header className="pane-header" data-tauri-drag-region><h1>待办</h1></header>
      <div className="list-controls todo-list-controls">
        <div className="list-filters" role="group" aria-label="待办状态">
          <button type="button" aria-pressed={scope === "pending"} onClick={() => changeScope("pending")}>待处理</button>
          <button type="button" aria-pressed={scope === "completed"} onClick={() => changeScope("completed")}>已完成</button>
        </div>
        <div className="search-input"><Search size={15} aria-hidden="true" />
          <input ref={searchInput} value={query} placeholder={searchLabel} aria-label={searchLabel}
            onChange={(event) => { setQuery(event.target.value); setShowDetail(false); }} />
          {query && <button type="button" aria-label="清空搜索" onClick={clearSearch}><X size={14} /></button>}
        </div>
      </div>
      {loadError && <div className="todo-list-error" role="alert">
        <span>{loadError}</span><Button size="sm" variant="ghost" onClick={() => void reload()}>重试</Button>
      </div>}
      {error && !deleting && !compactDetail && <p role="alert" className="todo-list-error">{error}</p>}
      <div ref={list} className="todo-list-scroll" onScroll={(event) => {
        if (!source && !compactDetail) restoreScroll.current = event.currentTarget.scrollTop;
      }}>
        {groups.map((group) => <section className="todo-group" key={group.name}>
          {group.name && <h2>{group.name}</h2>}
          <ul>{group.items.map((todo) => {
            const completed = todo.completed_at != null;
            const overdue = !completed && todoOverdue(todo, now);
            return <li key={todo.id} className="todo-row" data-selected={selected === todo.id} data-completed={completed}>
              <input type="checkbox" checked={completed} disabled={busy}
                aria-label={`${completed ? "恢复待处理" : "标记完成"}：${todo.title}`} onChange={() => toggle(todo)} />
              <button type="button" className="todo-row-open" ref={(button) => {
                if (button) rowButtons.current.set(todo.id, button);
                else rowButtons.current.delete(todo.id);
              }} aria-current={selected === todo.id || undefined} onClick={() => openDetail(todo.id)}>
                <strong title={todo.title}>{todo.title}</strong>
                <span className={overdue ? "todo-row-date todo-overdue" : "todo-row-date"}>{displayDeadline(todo)}</span>
                <span className="todo-row-source" title={todo.source_subject}>{todo.source_subject || "无主题"}</span>
              </button>
            </li>;
          })}</ul>
        </section>)}
        {todos && !visible.length && <div className="empty-state todo-empty">
          <span className="empty-icon"><ListTodo size={24} strokeWidth={1.6} /></span>
          {query.trim() ? <><h2>没有匹配的待办</h2><Button size="sm" variant="outline" onClick={clearSearch}>清空搜索</Button></>
            : !todos.length ? <><h2>还没有待办</h2><p>可以从邮件的 AI 总结生成待办。</p>
              <Button size="sm" variant="outline" onClick={() => setView("inbox", undefined, true)}>去收件箱</Button></>
            : scope === "pending" ? <><h2>没有待处理的事项</h2><Button size="sm" variant="outline" onClick={() => changeScope("completed")}>查看已完成</Button></>
            : <h2>没有已完成的事项</h2>}
        </div>}
        {!todos && !loadError && <p className="todo-list-error todo-muted" role="status">正在加载待办…</p>}
      </div>
    </section>
    <section className="todo-detail-pane" aria-label="待办详情" hidden={!wide && !compactDetail}>
      {!wide && <div className="todo-back-bar" data-tauri-drag-region>
        <Button variant="ghost" size="sm" onClick={backToList}><ArrowLeft />返回待办</Button>
      </div>}
      {selectedTodo ? <TodoDetail key={selectedTodo.id} todo={selectedTodo} now={now} busy={busy}
        titleRef={detailTitle} sourceButton={sourceButton} editButton={editButton}
        onToggle={() => toggle(selectedTodo)} onEdit={() => setEdit(selectedTodo)}
        onDelete={() => { setError(""); setDeleting(selectedTodo); }}
        error={compactDetail && !deleting ? error : ""} /> : <div className="empty-state"><h2>选择一项待办</h2></div>}
    </section>
    {edit && <EditTodo todo={edit} close={() => setEdit(null)} saved={() => { setEdit(null); void reload(); }}
      restoreFocus={() => editButton.current?.focus()} />}
    {deleting && <Dialog open onOpenChange={(open) => { if (!open && !busy) setDeleting(null); }}
      onCloseAutoFocus={(event) => {
        event.preventDefault();
        if (selected === deleting.id) detailTitle.current?.focus();
      }}
      title="删除待办" description={`删除「${deleting.title}」？`}>
      {error && <p className="todo-overdue" role="alert">{error}</p>}
      <div className="todo-dialog-actions">
        <Button variant="outline" onClick={() => setDeleting(null)} disabled={busy}>取消</Button>
        <Button variant="destructive" disabled={busy}
          onClick={() => void removeFromList(deleting, () => command("delete_todo", { id: deleting.id }), true)}>删除</Button>
      </div>
    </Dialog>}
  </div>;
}

function TodoDetail({ todo, now, busy, titleRef, sourceButton, editButton, onToggle, onEdit, onDelete, error }: {
  todo: Todo; now: number; busy: boolean; titleRef: RefObject<HTMLHeadingElement | null>;
  sourceButton: RefObject<HTMLButtonElement | null>; editButton: RefObject<HTMLButtonElement | null>;
  onToggle: () => void; onEdit: () => void; onDelete: () => void; error: string;
}) {
  const revision = useWorkspace((state) => state.revision);
  const [source, setSource] = useState<TodoSource | null | undefined>(undefined);
  const [errorSource, setErrorSource] = useState("");
  const [opening, setOpening] = useState(false);
  const mounted = useRef(false);
  const completed = todo.completed_at != null;
  useLayoutEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  useEffect(() => {
    let current = true;
    void command("get_todo_source", { id: todo.id }).then((result) => {
      if (!current) return;
      setSource(result);
      setErrorSource("");
      const workspace = useWorkspace.getState();
      if (workspace.todoSource?.todoId === todo.id) {
        if (!result) workspace.returnToTodo();
        else if (result.folder_id !== workspace.todoSource.folder_id) workspace.openTodoSource(todo.id, result);
      }
    }).catch((error: Error) => { if (current) setErrorSource(error.message); });
    return () => { current = false; };
  }, [todo.id, revision]);

  async function openSource() {
    if (opening) return;
    setOpening(true);
    setErrorSource("");
    try {
      const link = await command("get_todo_source", { id: todo.id });
      if (mounted.current) {
        setSource(link);
        if (link) useWorkspace.getState().openTodoSource(todo.id, link);
      }
    } catch (error) {
      if (mounted.current) setErrorSource((error as Error).message);
    } finally {
      if (mounted.current) setOpening(false);
    }
  }

  const status = reminderStatus(todo.reminder_status);
  const overdue = !completed && todoOverdue(todo, now);
  return <div className="todo-detail-scroll">
    <header>
      <p className={overdue ? "todo-overdue" : "todo-muted"}>{completed ? "已完成" : overdue ? "逾期" : "待处理"}</p>
      <h2 tabIndex={-1} ref={titleRef}>{todo.title}</h2>
    </header>
    <dl className="todo-detail-fields">
      <dt>截止时间</dt><dd>{displayDeadline(todo)}</dd>
      <dt>提醒</dt><dd>{todo.reminder_at == null ? "关闭" : `${todo.reminder_mode === "relative" ? "提前 6 小时" : "自定义"} · ${displayMoment(todo.reminder_at)}`}
        {status && <p className={todo.reminder_status === "denied" ? "todo-overdue" : "todo-muted"}>{status}</p>}
        {completed && todo.reminder_at != null && !status && <p className="todo-muted">完成期间暂停提醒</p>}
      </dd>
      <dt>来源邮件</dt><dd>
        <p>{todo.source_subject || "无主题"}</p>
        <blockquote>{todo.action_excerpt}</blockquote>
        {source === null ? <p className="todo-muted">原邮件已不可用</p> : <Button ref={sourceButton} variant="outline" size="sm"
          disabled={(source === undefined && !errorSource) || opening} onClick={() => void openSource()}>
          <ArrowUpRight />打开原邮件
        </Button>}
        {errorSource && <p className="todo-overdue" role="alert">{errorSource}</p>}
      </dd>
    </dl>
    {error && <p className="todo-overdue" role="alert">{error}</p>}
    <div className="todo-detail-actions">
      <Button onClick={onToggle} disabled={busy}>{completed ? "恢复待处理" : "标记完成"}</Button>
      <Button ref={editButton} variant="outline" onClick={onEdit} disabled={busy}>编辑</Button>
      <Dropdown.Root>
        <Dropdown.Trigger asChild><Button variant="ghost" size="icon" aria-label="更多待办操作" title="更多待办操作" disabled={busy}><Ellipsis /></Button></Dropdown.Trigger>
        <Dropdown.Portal><Dropdown.Content align="end" sideOffset={5} className="mail-menu">
          <Dropdown.Item className="mail-menu-item todo-overdue" onSelect={onDelete}><Trash2 size={14} />删除待办</Dropdown.Item>
        </Dropdown.Content></Dropdown.Portal>
      </Dropdown.Root>
    </div>
  </div>;
}

function EditTodo({ todo, close, saved, restoreFocus }: { todo: Todo; close: () => void; saved: () => void; restoreFocus: () => void }) {
  const now = useTodoClock();
  const [draft, setDraft] = useState(() => draftFrom(todo, now));
  const [attempted, setAttempted] = useState(false);
  const [error, setError] = useState("");
  const [saving, setSaving] = useState(false);
  async function save() {
    if (saving) return;
    setAttempted(true);
    setError("");
    const { fields, error } = getTodoFields(draft, todo, nowSeconds());
    if (error) return;
    setSaving(true);
    try {
      await command("edit_todo", { id: todo.id, fields });
      saved();
    } catch (reason) {
      setError((reason as Error).message);
      setSaving(false);
    }
  }
  return <Dialog open onOpenChange={(open) => { if (!open && !saving) close(); }}
    onCloseAutoFocus={(event) => { event.preventDefault(); restoreFocus(); }} title="编辑待办">
    <form onSubmit={(event) => { event.preventDefault(); void save(); }}>
      <fieldset disabled={saving}><TodoFields draft={draft} original={todo} now={now} change={setDraft} showError={attempted} /></fieldset>
      {error && <p className="todo-overdue" role="alert">{error}</p>}
      <div className="todo-dialog-actions">
        <Button type="button" variant="outline" onClick={close} disabled={saving}>取消</Button>
        <Button type="submit" disabled={saving}>{saving ? "正在保存…" : "保存"}</Button>
      </div>
    </form>
  </Dialog>;
}
