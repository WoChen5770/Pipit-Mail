import { useI18n } from "./lib/i18n";
import { lazy, memo, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { AttachmentCenter, MessageAttachments } from "./components/Attachments";
import type { ComposeRequest } from "./components/Composer";
import { changeMail, MailDeletionConfirmation } from "./components/MailActions";
import { ArrowLeft, Send, Undo2 } from "lucide-react";
import { Reader, type ReplyMode } from "./components/Reader";
import { Button } from "./components/ui/button";
import { Dialog } from "./components/ui/dialog";
import { MacWindowControls } from "./components/MacWindowControls";
import { MailboxPanes } from "./components/MessageList";
import { Sidebar } from "./components/Sidebar";
import { WindowsTitleBar } from "./components/WindowsTitleBar";
import { useAppLifecycle, useAppStore } from "./lib/app-state";
import { registerHeldSendQuitPreparation, registerQuitSafetyCheck } from "./lib/compose-quit";
import { draftItemKey, draftItemTarget, type DraftItem } from "./lib/drafts";
import { command, native, onCoreEvent } from "./lib/ipc";
import type { DraftEditor, MailAddress, QueuedSend, ReadingMessage } from "./lib/types";
import { useWorkspace } from "./store";

const Settings = lazy(() => import("./components/Settings").then((m) => ({ default: m.Settings })));
const AccountDialog = lazy(() => import("./components/Accounts").then((m) => ({ default: m.AccountDialog })));
const Composer = lazy(() => import("./components/Composer").then((m) => ({ default: m.Composer })));
const Outbox = lazy(() => import("./components/Composer").then((m) => ({ default: m.Outbox })));
const Contacts = lazy(() => import("./components/Contacts").then((m) => ({ default: m.Contacts })));
const Drafts = lazy(() => import("./components/Drafts").then((m) => ({ default: m.Drafts })));
const Todos = lazy(() => import("./components/Todos").then((m) => ({ default: m.Todos })));
const EmailSummaryWorkspace = lazy(() => import("./components/EmailSummaryWorkspace").then((m) => ({ default: m.EmailSummaryWorkspace })));

const renderMessageAttachments = (id: string) => <MessageAttachments key={id} messageId={id} />;

const UndoSendToast = memo(function UndoSendToast({ heldSends, offset, busy, onTick, onUndo, onSendNow }: {
  heldSends: QueuedSend[];
  offset: boolean;
  busy: boolean;
  onTick: (now: number) => void;
  onUndo: (id: string) => void;
  onSendNow: (id: string) => void;
}) {
  const { t, formatNumber } = useI18n();
  const [nowSec, setNowSec] = useState(() => Math.floor(Date.now() / 1000));
  useEffect(() => {
    setNowSec(Math.floor(Date.now() / 1000));
    const interval = window.setInterval(() => {
      const now = Math.floor(Date.now() / 1000);
      setNowSec(now);
      onTick(now);
    }, 1000);
    return () => window.clearInterval(interval);
  }, [heldSends.length, onTick]);
  const latest = heldSends[0];
  if (!latest) return null;
  const remaining = latest.hold_until !== null ? Math.max(0, latest.hold_until - nowSec) : 0;
  const text = heldSends.length > 1
    ? t("compose.undoToastMultiple", { count: formatNumber(heldSends.length), seconds: formatNumber(remaining) })
    : latest.send_separately && latest.recipient_count > 1
      ? t("compose.undoToastSeparate", { count: formatNumber(latest.recipient_count), seconds: formatNumber(remaining) })
      : t("compose.undoToastSingle", { seconds: formatNumber(remaining) });
  return <div role="status" aria-live="polite" className="undo-send-toast" data-offset={offset || undefined}>
    <span className="undo-send-toast-text">{text}</span>
    <div className="undo-send-toast-actions">
      <Button type="button" variant="outline" size="sm" disabled={busy} onClick={() => void onUndo(latest.id)}><Undo2 />{t("compose.undoSend")}</Button>
      <Button type="button" variant="ghost" size="sm" disabled={busy} onClick={() => void onSendNow(latest.id)}><Send />{t("compose.sendNow")}</Button>
    </div>
  </div>;
});

type Pane = "sidebar_width" | "list_width";
const MIN_SIDEBAR = 176;
const MIN_LIST = 260;
const MIN_READER = 350;

function maxListWidth(windowWidth: number, sidebarWidth: number, layoutGaps: number) {
  return Math.max(MIN_LIST, Math.min(600, windowWidth - sidebarWidth - MIN_READER - layoutGaps));
}

const ResizeHandle = memo(function ResizeHandle({ pane, width, min, max, onResize, onSave }: {
  pane: Pane;
  width: number;
  min: number;
  max: number;
  onResize: (width: number | null) => void;
  onSave: (width: number) => void;
}) {
  const { t } = useI18n();
  const drag = useRef<{ x: number; width: number; current: number } | null>(null);
  const raf = useRef<number | null>(null);
  const cancelFrame = () => {
    if (raf.current !== null) {
      window.cancelAnimationFrame(raf.current);
      raf.current = null;
    }
  };
  useEffect(() => cancelFrame, []);
  const clamp = (value: number) => Math.max(min, Math.min(max, value));
  return <div role="separator" tabIndex={0} aria-orientation="vertical" aria-label={pane === "sidebar_width" ? t("workspace.resizeSidebar") : t("workspace.resizeMailList")} aria-valuemin={min} aria-valuemax={max} aria-valuenow={width}
    className="pane-resizer"
    onPointerDown={(event) => {
      if (event.button !== 0) return;
      event.preventDefault();
      drag.current = { x: event.clientX, width, current: width };
      event.currentTarget.setPointerCapture(event.pointerId);
    }}
    onPointerMove={(event) => {
      const current = drag.current;
      if (!current) return;
      current.current = clamp(current.width + event.clientX - current.x);
      if (raf.current === null) {
        raf.current = window.requestAnimationFrame(() => {
          raf.current = null;
          if (drag.current) onResize(drag.current.current);
        });
      }
    }}
    onPointerUp={() => {
      cancelFrame();
      if (drag.current) onSave(drag.current.current);
      drag.current = null;
      onResize(null);
    }}
    onPointerCancel={() => { cancelFrame(); drag.current = null; onResize(null); }}
    onLostPointerCapture={() => { cancelFrame(); drag.current = null; onResize(null); }}
    onKeyDown={(event) => {
      if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
      event.preventDefault();
      onSave(clamp(width + (event.key === "ArrowLeft" ? -12 : 12)));
    }}
  />;
});

function useMailEvents() {
  const [pendingTodoCount, setPendingTodoCount] = useState<number | null>(null);
  useEffect(() => {
    if (!native) return;
    let disposed = false;
    let release: (() => void) | undefined;
    let timer: number | undefined;
    let version = 0;
    let todoCountVersion = 0;
    const runRefresh = (requested: number) => {
      void command("get_folders").then((folders) => {
        if (disposed || requested !== version) return;
        const store = useWorkspace.getState();
        store.setFolders(folders);
        if (store.view === "outbox" && folders.outbox_count === 0) store.setView("inbox");
        if (store.view === "folder" && !folders.folders.some((folder) => folder.id === store.folderId)) store.setView("inbox");
        const { account_id, folder_id } = store.draftScope ?? {};
        if (account_id && folder_id && !folders.folders.some((folder) => folder.id === folder_id && folder.selectable && folder.role === "drafts")) {
          store.setDraftView(account_id);
        }
        store.invalidate();
      }).catch((error: Error) => {
        if (disposed || requested !== version) return;
        useWorkspace.getState().invalidate();
        useAppStore.getState().setError(error.message);
      });
    };
    const refresh = (delay = 100) => {
      const requested = ++version;
      window.clearTimeout(timer);
      if (delay <= 0) runRefresh(requested);
      else timer = window.setTimeout(() => runRefresh(requested), delay);
    };
    const refreshTodoCount = () => {
      const requested = ++todoCountVersion;
      void command("count_pending_todos").then((count) => {
        if (!disposed && requested === todoCountVersion) setPendingTodoCount(count);
      }, () => {});
    };
    const activateTodo = () => {
      void command("take_todo_activation").then((id) => {
        if (id && !disposed) useWorkspace.getState().openTodo(id);
      }).catch((error: Error) => {
        if (!disposed) useAppStore.getState().setError(error.message);
      });
    };
    const activateMessage = (fallbackId?: string) => {
      void command("take_message_activation").then((id) => {
        const target = id ?? fallbackId;
        if (target && !disposed) useWorkspace.getState().openMessage(target);
      }).catch(() => {
        if (fallbackId && !disposed) useWorkspace.getState().openMessage(fallbackId);
      });
    };
    const onVisibilityChange = () => {
      if (document.visibilityState === "visible") {
        activateTodo();
        activateMessage();
      }
    };
    document.addEventListener("visibilitychange", onVisibilityChange);
    refresh(0);
    refreshTodoCount();
    activateTodo();
    activateMessage();
    void onCoreEvent((event) => {
      const store = useWorkspace.getState();
      if (event.type === "mail_changed" || event.type === "accounts_changed") refresh();
      if (event.type === "contacts_changed" || event.type === "accounts_changed") store.invalidateContacts();
      if (event.type === "sync_status") store.setSyncStatus(event);
      if (event.type === "open_message") activateMessage(event.message_id);
      if (event.type === "open_todo") activateTodo();
      if (event.type === "todos_changed") refreshTodoCount();
    }).then((unlisten) => {
      if (disposed) { unlisten(); return; }
      release = unlisten;
    }).catch((error: Error) => { if (!disposed) useAppStore.getState().setError(error.message); });
    return () => {
      disposed = true;
      release?.();
      window.clearTimeout(timer);
      document.removeEventListener("visibilitychange", onVisibilityChange);
    };
  }, []);
  return pendingTodoCount;
}

export function App() {
  const { t, formatNumber } = useI18n();
  useAppLifecycle();
  const pendingTodoCount = useMailEvents();
  const { error, setError, settingsOpen, preferences, updatePreferences, accounts, accountForm, setAccountForm } = useAppStore(useShallow((state) => ({
    error: state.error,
    setError: state.setError,
    settingsOpen: state.settingsOpen,
    preferences: state.preferences,
    updatePreferences: state.updatePreferences,
    accounts: state.accounts,
    accountForm: state.accountForm,
    setAccountForm: state.setAccountForm,
  })));
  const { view, draftScope, setView, todoSource, returnToTodo, summarySource, returnToSummary } = useWorkspace(useShallow((state) => ({
    view: state.view,
    draftScope: state.draftScope,
    setView: state.setView,
    todoSource: state.todoSource,
    returnToTodo: state.returnToTodo,
    summarySource: state.summarySource,
    returnToSummary: state.returnToSummary,
  })));
  const summaryVisible = view === "ai-summary";
  // Keep the summary task alive when another workspace is visible.
  const [summaryVisited, setSummaryVisited] = useState(summaryVisible);
  useEffect(() => {
    if (summaryVisible) setSummaryVisited(true);
  }, [summaryVisible]);
  const [summaryBusy, setSummaryBusy] = useState(false);
  const [settingsVisited, setSettingsVisited] = useState(settingsOpen);
  useEffect(() => {
    if (settingsOpen) setSettingsVisited(true);
  }, [settingsOpen]);
  const [accountDialogVisited, setAccountDialogVisited] = useState(accountForm !== null);
  useEffect(() => {
    if (accountForm !== null) setAccountDialogVisited(true);
  }, [accountForm]);
  const [composeRequest, setComposeRequest] = useState<ComposeRequest | null>(null);
  const [heldSends, setHeldSends] = useState<QueuedSend[]>([]);
  const heldSendsRef = useRef<QueuedSend[]>(heldSends);
  heldSendsRef.current = heldSends;
  const [heldActionBusy, setHeldActionBusy] = useState(false);
  const [quitHeldPrompt, setQuitHeldPrompt] = useState<{ count: number; resolve: (proceed: boolean) => void } | null>(null);
  const quitHeldBeginRef = useRef<(() => Promise<void>) | null>(null);
  const composeVersion = useRef(0);
  const pendingDraftOpens = useRef(new Set<string>());
  const [openingDrafts, setOpeningDrafts] = useState<ReadonlySet<string>>(() => new Set());
  const searchInput = useRef<HTMLInputElement>(null);
  const workspaceRef = useRef<HTMLDivElement>(null);
  const composeRequestRef = useRef(composeRequest);
  composeRequestRef.current = composeRequest;
  const [windowWidth, setWindowWidth] = useState(() => window.innerWidth);
  const setDragWidth = useCallback((variable: "--drag-sidebar-width" | "--drag-list-width", value: number | null) => {
    const el = workspaceRef.current;
    if (!el) return;
    if (value === null) el.style.removeProperty(variable);
    else el.style.setProperty(variable, `${Math.round(value)}px`);
  }, []);
  const resizeList = useCallback((value: number | null) => setDragWidth("--drag-list-width", value), [setDragWidth]);
  const pruneExpiredHeldSends = useCallback((now: number) => {
    const expired = heldSendsRef.current.some((item) => item.hold_until === null || item.hold_until <= now - 1);
    if (expired) {
      setHeldSends((current) => {
        const next = current.filter((item) => item.hold_until !== null && item.hold_until > now - 1);
        return next.length === current.length ? current : next;
      });
      useWorkspace.getState().invalidate();
    }
  }, []);
  useEffect(() => {
    return registerHeldSendQuitPreparation(async (signal, beginOperation, allowPrompt = true) => {
      const now = Math.floor(Date.now() / 1000);
      const active = heldSendsRef.current.filter((item) => item.hold_until !== null && item.hold_until > now);
      if (!active.length) return true;
      if (!allowPrompt) return false;
      quitHeldBeginRef.current = beginOperation;
      return await new Promise<boolean>((resolve) => {
        const onAbort = () => {
          quitHeldBeginRef.current = null;
          setQuitHeldPrompt(null);
          resolve(false);
        };
        signal.addEventListener("abort", onAbort, { once: true });
        setQuitHeldPrompt({
          count: active.length,
          resolve: (proceed) => {
            signal.removeEventListener("abort", onAbort);
            quitHeldBeginRef.current = null;
            setQuitHeldPrompt(null);
            resolve(proceed);
          },
        });
      });
    });
  }, []);
  useEffect(() => {
    let frame: number | null = null;
    const resize = () => {
      if (frame !== null) return;
      frame = window.requestAnimationFrame(() => {
        frame = null;
        setWindowWidth(window.innerWidth);
      });
    };
    window.addEventListener("resize", resize);
    return () => {
      if (frame !== null) window.cancelAnimationFrame(frame);
      window.removeEventListener("resize", resize);
    };
  }, []);
  useEffect(() => {
    if (draftScope?.account_id && !accounts.some(({ id }) => id === draftScope.account_id)) setView("drafts");
  }, [accounts, draftScope, setView]);
  useEffect(() => {
    if (!native) return;
    const timer = window.setTimeout(() => {
      void command("reveal_main_window").catch(() => {});
    }, 0);
    return () => window.clearTimeout(timer);
  }, []);
  const traySuspendBlocked = Boolean(composeRequest || settingsOpen || accountForm !== null || openingDrafts.size > 0 || summaryBusy || heldSends.length > 0 || quitHeldPrompt !== null);
  const updateRestartBlocked = Boolean(composeRequest || accountForm !== null || openingDrafts.size > 0 || summaryBusy || heldSends.length > 0 || quitHeldPrompt !== null);
  const updateRestartBlockedRef = useRef(updateRestartBlocked);
  updateRestartBlockedRef.current = updateRestartBlocked;
  useEffect(() => registerQuitSafetyCheck(() => !updateRestartBlockedRef.current), []);
  useEffect(() => {
    if (!native) return;
    void command("set_update_restart_blocked", { blocked: updateRestartBlocked }).catch(() => {});
  }, [updateRestartBlocked]);
  useEffect(() => {
    if (!native) return;
    void command("set_tray_suspend_blocked", { blocked: traySuspendBlocked }).catch(() => {});
  }, [traySuspendBlocked]);
  const uiStyle = preferences.ui_style;
  const layoutGaps = uiStyle === "floating_island" ? 40 : 2;
  const utilityView = view === "outbox" || view === "attachments" || view === "contacts" || view === "todos" || view === "ai-summary";
  const sidebarMax = utilityView ? 340 : Math.max(MIN_SIDEBAR, Math.min(340, windowWidth - MIN_LIST - MIN_READER - layoutGaps));
  const sidebarWidth = Math.max(MIN_SIDEBAR, Math.min(sidebarMax, preferences.sidebar_width));
  const listMax = maxListWidth(windowWidth, sidebarWidth, layoutGaps);
  const listWidth = Math.max(MIN_LIST, Math.min(listMax, preferences.list_width));
  const resizeSidebar = useCallback((value: number | null) => {
    setDragWidth("--drag-sidebar-width", value);
    resizeList(value === null ? null : Math.max(MIN_LIST, Math.min(
      maxListWidth(windowWidth, Math.round(value), layoutGaps), preferences.list_width,
    )));
  }, [layoutGaps, preferences.list_width, resizeList, setDragWidth, windowWidth]);
  const saveWidth = useCallback((pane: Pane, width: number) => {
    const settings = useAppStore.getState().preferences;
    const savedWidth = Math.round(width);
    if (settings[pane] !== savedWidth) void updatePreferences({ [pane]: savedWidth }).catch(() => {});
  }, [updatePreferences]);
  const saveSidebarWidth = useCallback((width: number) => saveWidth("sidebar_width", width), [saveWidth]);
  const saveListWidth = useCallback((width: number) => saveWidth("list_width", width), [saveWidth]);
  const showComposer = useCallback((request: ComposeRequest) => {
    composeVersion.current += 1;
    setComposeRequest(request);
  }, []);
  const compose = useCallback((request: ComposeRequest = { kind: "new" }) => {
    if (useAppStore.getState().accounts.length) showComposer(request);
    else setAccountForm("new");
  }, [setAccountForm, showComposer]);
  const openNewComposer = useCallback(() => compose(), [compose]);
  const handleReply = useCallback((kind: ReplyMode, message: ReadingMessage) => {
    compose({ kind, message });
  }, [compose]);
  const handleCompose = useCallback((recipient: MailAddress) => {
    compose({ kind: "new", recipient });
  }, [compose]);
  const editing = useCallback((editor: DraftEditor) => showComposer(editor), [showComposer]);
  const handleQueued = useCallback((queued: QueuedSend) => {
    if (queued.hold_until === null) return;
    setHeldSends((current) => [queued, ...current.filter((item) => item.id !== queued.id)]);
  }, []);
  const undoHeldSend = useCallback(async (id: string) => {
    setHeldActionBusy(true);
    try {
      const editor = await command("undo_held_send", { id });
      setHeldSends((current) => current.filter((item) => item.id !== id));
      useWorkspace.getState().invalidate();
      editing(editor);
    } catch (failure) {
      setHeldSends((current) => current.filter((item) => item.id !== id));
      useWorkspace.getState().invalidate();
      setError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setHeldActionBusy(false);
    }
  }, [editing, setError]);
  const sendHeldNow = useCallback(async (id: string) => {
    setHeldActionBusy(true);
    try {
      await command("send_held_now", { id });
      setHeldSends((current) => current.filter((item) => item.id !== id));
      useWorkspace.getState().invalidate();
    } catch (failure) {
      setHeldSends((current) => current.filter((item) => item.id !== id));
      useWorkspace.getState().invalidate();
      setError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setHeldActionBusy(false);
    }
  }, [setError]);
  const handleQuitHeldAction = useCallback(async (action: "send" | "revert") => {
    if (!quitHeldPrompt) return;
    setHeldActionBusy(true);
    try {
      await quitHeldBeginRef.current?.();
      if (action === "send") await command("send_all_held_now");
      else await command("revert_all_held_to_drafts");
      setHeldSends([]);
      useWorkspace.getState().invalidate();
      quitHeldPrompt.resolve(true);
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
      quitHeldPrompt.resolve(false);
    } finally {
      setHeldActionBusy(false);
    }
  }, [quitHeldPrompt, setError]);
  const openDraft = useCallback(async (item: DraftItem, isCurrent: () => boolean) => {
    const key = draftItemKey(item);
    const pending = pendingDraftOpens.current;
    if (pending.has(key) || composeRequestRef.current || !isCurrent()) return;
    const version = ++composeVersion.current;
    pending.add(key);
    setOpeningDrafts(new Set(pending));
    try {
      const editor = await command("open_draft_item", draftItemTarget(item));
      if (isCurrent() && version === composeVersion.current && !document.querySelector('[role="dialog"]')) {
        editing(editor);
        return editor.draft.id;
      } else {
        // Opening a server item can return a newly imported draft ID.
        await command("finish_draft_edit", { id: editor.draft.id, sessionId: editor.session.session_id }).catch((error: Error) => setError(error.message));
      }
    } finally {
      pending.delete(key);
      setOpeningDrafts(new Set(pending));
    }
  }, [editing, setError]);
  useEffect(() => {
    const keyboard = (event: KeyboardEvent) => {
      if (event.defaultPrevented || document.querySelector('[role="dialog"]')) return;
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "n") {
        event.preventDefault();
        compose();
      }
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "k" && searchInput.current?.getClientRects().length) {
        event.preventDefault();
        searchInput.current.focus();
        searchInput.current.select();
      }
      if (event.target instanceof HTMLElement && event.target.closest("input,textarea,select,[contenteditable]")) return;
      const ws = useWorkspace.getState();
      if (ws.view === "todos" || ws.view === "ai-summary") {
        const sourceId = ws.view === "todos" ? ws.todoSource?.message_id : ws.summarySource?.messageId;
        if (event.key === "Delete" && sourceId && !event.repeat) {
          event.preventDefault();
          void changeMail([sourceId], { type: "delete" });
        }
        return;
      }
      if (event.key === "Escape" && ws.selection.length) ws.clearSelection();
      if (event.key === "Delete" && !event.repeat && ws.view !== "drafts" && ws.view !== "outbox" && ws.view !== "attachments" && ws.view !== "contacts" && (ws.selection.length || ws.selectedMessageId)) {
        event.preventDefault();
        void changeMail(ws.selection.length ? ws.selection.map(({ id }) => id) : [ws.selectedMessageId!], { type: "delete" });
      }
    };
    window.addEventListener("keydown", keyboard);
    return () => window.removeEventListener("keydown", keyboard);
  }, [compose]);
  const listDivider = useMemo(
    () => <ResizeHandle pane="list_width" width={listWidth} min={MIN_LIST} max={listMax} onResize={resizeList} onSave={saveListWidth} />,
    [listMax, listWidth, resizeList, saveListWidth],
  );
  const macWindowControls = native && window.__PIPIT_MACOS_TITLE_BAR__ === true;
  const workspace = <div ref={workspaceRef} className="workspace" data-macos-titlebar={macWindowControls ? "" : undefined}>
    <Sidebar width={sidebarWidth} pendingTodoCount={pendingTodoCount} onCompose={openNewComposer} />
    <ResizeHandle pane="sidebar_width" width={sidebarWidth} min={MIN_SIDEBAR} max={sidebarMax} onResize={resizeSidebar} onSave={saveSidebarWidth} />
    <div className="workspace-content" data-crossfade-surface="workspace">
      {(summaryVisible || summaryVisited) && <div className="ai-summary-workspace" hidden={!summaryVisible}>
        <Suspense fallback={null}>
          <EmailSummaryWorkspace visible={summaryVisible} sourceOpen={Boolean(summarySource)} onBusyChange={setSummaryBusy} />
        </Suspense>
        {summaryVisible && summarySource && <div className="todo-source-reader ai-summary-source-reader" key={summarySource.messageId}>
          <div className="todo-back-bar" data-tauri-drag-region>
            <Button autoFocus variant="ghost" size="sm" onClick={returnToSummary}><ArrowLeft />{t("workspace.returnToSummary")}</Button>
          </div>
          <Reader id={summarySource.messageId} effectiveFolderId={summarySource.folderId} uiStyle={uiStyle} initialContent="body"
            onReply={handleReply} onCompose={handleCompose}
            renderAttachments={renderMessageAttachments} />
        </div>}
      </div>}
      {summaryVisible ? null : view === "todos" ? <>
        <Suspense fallback={null}><Todos searchInput={searchInput} /></Suspense>
        {todoSource && <div className="todo-source-reader" key={todoSource.todoId}>
          <div className="todo-back-bar" data-tauri-drag-region>
            <Button autoFocus variant="ghost" size="sm" onClick={returnToTodo}><ArrowLeft />{t("workspace.returnToTodo")}</Button>
          </div>
          <Reader id={todoSource.message_id} effectiveFolderId={todoSource.folder_id} uiStyle={uiStyle}
            onReply={handleReply} onCompose={handleCompose}
            renderAttachments={renderMessageAttachments} />
        </div>}
      </> : view === "outbox" ? <Suspense fallback={null}><Outbox onEdit={editing} onHeldResolved={(id) => setHeldSends((current) => current.filter((item) => item.id !== id))} /></Suspense> : view === "attachments" ? <AttachmentCenter /> : view === "contacts" ?
        <Suspense fallback={null}><Contacts searchInput={searchInput} onCompose={handleCompose} /></Suspense> : view === "drafts" ?
        draftScope && <Suspense fallback={null}><Drafts scope={draftScope} searchInput={searchInput} openingDrafts={openingDrafts} openDraft={openDraft} width={listWidth}
          divider={listDivider} /></Suspense> :
        <MailboxPanes view={view} width={listWidth} searchInput={searchInput} uiStyle={uiStyle} onReply={handleReply} onCompose={handleCompose}
          divider={listDivider} />}
    </div>
    {(settingsOpen || settingsVisited) && <Suspense fallback={null}><Settings /></Suspense>}
    {(accountForm !== null || accountDialogVisited) && <Suspense fallback={null}><AccountDialog /></Suspense>}
    {composeRequest && <Suspense fallback={null}><Composer request={composeRequest} onClose={() => setComposeRequest(null)} onQueued={handleQueued} /></Suspense>}
    {quitHeldPrompt && <Dialog open title={t("compose.quitHeldTitle")}
      description={t("compose.quitHeldDescription", { count: formatNumber(quitHeldPrompt.count) })}
      onOpenChange={(open) => { if (!open && !heldActionBusy) quitHeldPrompt.resolve(false); }}>
      <div className="flex flex-wrap justify-end gap-2">
        <Button type="button" variant="ghost" size="sm" disabled={heldActionBusy} onClick={() => quitHeldPrompt.resolve(false)}>{t("common.cancel")}</Button>
        <Button type="button" variant="outline" size="sm" disabled={heldActionBusy} onClick={() => void handleQuitHeldAction("revert")}>{t("compose.quitRevertToDrafts")}</Button>
        <Button type="button" size="sm" disabled={heldActionBusy} onClick={() => void handleQuitHeldAction("send")}>{t("compose.quitSendNow")}</Button>
      </div>
    </Dialog>}
    <MailDeletionConfirmation />
    {heldSends.length > 0 && <UndoSendToast heldSends={heldSends} offset={Boolean(error && !settingsOpen)} busy={heldActionBusy}
      onTick={pruneExpiredHeldSends} onUndo={undoHeldSend} onSendNow={sendHeldNow} />}
    {error && !settingsOpen && <div role="alert" className="app-error"><span>{error}</span><button className="text-muted-foreground" aria-label={t("workspace.dismissNotice")} onClick={() => setError(null)}>×</button></div>}
  </div>;
  if (native && "__PIPIT_WINDOWS_TITLE_BAR__" in window) {
    return <div className="windows-shell"><WindowsTitleBar />{workspace}</div>;
  }
  return <>{macWindowControls && <MacWindowControls />}{workspace}</>;
}
