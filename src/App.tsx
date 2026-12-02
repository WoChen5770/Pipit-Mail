import { useEffect, useRef, useState } from "react";
import { AttachmentCenter } from "./components/Attachments";
import { Composer, DraftRows, Outbox, type ComposeRequest } from "./components/Composer";
import { Contacts } from "./components/Contacts";
import { AccountDialog } from "./components/Accounts";
import { changeMail } from "./components/MailActions";
import { MailboxPanes } from "./components/MessageList";
import { Settings } from "./components/Settings";
import { Sidebar } from "./components/Sidebar";
import { WindowsTitleBar } from "./components/WindowsTitleBar";
import { useAppLifecycle, useAppStore } from "./lib/app-state";
import { command, native, onCoreEvent } from "./lib/ipc";
import type { Draft } from "./lib/types";
import { useWorkspace } from "./store";

type Pane = "sidebar_width" | "list_width";
const MIN_SIDEBAR = 176;
const MIN_LIST = 260;
const MIN_READER = 350;

function ResizeHandle({ pane, width, min, max, onResize, onSave }: {
  pane: Pane;
  width: number;
  min: number;
  max: number;
  onResize: (width: number | null) => void;
  onSave: (width: number) => void;
}) {
  const drag = useRef<{ x: number; width: number; current: number } | null>(null);
  const clamp = (value: number) => Math.max(min, Math.min(max, value));
  return <div role="separator" tabIndex={0} aria-orientation="vertical" aria-label={pane === "sidebar_width" ? "调整侧栏宽度" : "调整邮件列表宽度"} aria-valuemin={min} aria-valuemax={max} aria-valuenow={width}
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
      onResize(current.current);
    }}
    onPointerUp={() => {
      if (drag.current) onSave(drag.current.current);
      drag.current = null;
      onResize(null);
    }}
    onPointerCancel={() => { drag.current = null; onResize(null); }}
    onLostPointerCapture={() => { drag.current = null; onResize(null); }}
    onKeyDown={(event) => {
      if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
      event.preventDefault();
      onSave(clamp(width + (event.key === "ArrowLeft" ? -12 : 12)));
    }}
  />;
}

function useMailEvents() {
  useEffect(() => {
    if (!native) return;
    let disposed = false;
    let release: (() => void) | undefined;
    let timer: number | undefined;
    let version = 0;
    const refresh = () => {
      const requested = ++version;
      window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        void command("get_folders").then((folders) => {
          if (disposed || requested !== version) return;
          const store = useWorkspace.getState();
          store.setFolders(folders);
          if (store.view === "outbox" && folders.outbox_count === 0) store.setView("inbox");
          if (store.view === "folder" && !folders.folders.some((folder) => folder.id === store.folderId)) store.setView("inbox");
          store.invalidate();
        }).catch((error: Error) => { if (!disposed && requested === version) useAppStore.getState().setError(error.message); });
      }, 100);
    };
    void onCoreEvent((event) => {
      const store = useWorkspace.getState();
      if (event.type === "mail_changed" || event.type === "accounts_changed") refresh();
      if (event.type === "contacts_changed") store.invalidateContacts();
      if (event.type === "sync_status") store.setSyncStatus(event);
      if (event.type === "open_message") store.openMessage(event.message_id);
    }).then((unlisten) => {
      if (disposed) unlisten();
      else { release = unlisten; refresh(); }
    }).catch((error: Error) => { if (!disposed) useAppStore.getState().setError(error.message); });
    return () => {
      disposed = true;
      release?.();
      window.clearTimeout(timer);
    };
  }, []);
}

export function App() {
  useAppLifecycle();
  useMailEvents();
  const { error, setError, preferences, updatePreferences, accounts, setAccountForm } = useAppStore();
  const { view, folderId, folders, selectedMessageId, selection, clearSelection } = useWorkspace();
  const [composeRequest, setComposeRequest] = useState<ComposeRequest | null>(null);
  const searchInput = useRef<HTMLInputElement>(null);
  const [sidebar, setSidebar] = useState<number | null>(null);
  const [list, setList] = useState<number | null>(null);
  const [windowWidth, setWindowWidth] = useState(() => window.innerWidth);
  useEffect(() => {
    const resize = () => setWindowWidth(window.innerWidth);
    window.addEventListener("resize", resize);
    return () => window.removeEventListener("resize", resize);
  }, []);
  const uiStyle = preferences.ui_style;
  const utilityView = view === "outbox" || view === "attachments" || view === "contacts";
  const sidebarMax = utilityView ? 340 : Math.max(MIN_SIDEBAR, Math.min(340, windowWidth - MIN_LIST - MIN_READER - 2));
  const sidebarWidth = Math.max(MIN_SIDEBAR, Math.min(sidebarMax, sidebar ?? preferences.sidebar_width));
  const listMax = Math.max(MIN_LIST, Math.min(600, windowWidth - sidebarWidth - MIN_READER - 2));
  const listWidth = Math.max(MIN_LIST, Math.min(listMax, list ?? preferences.list_width));
  const saveWidth = (pane: Pane, width: number) => {
    const settings = useAppStore.getState().preferences;
    const savedWidth = Math.round(width);
    if (settings[pane] !== savedWidth) void updatePreferences({ ...settings, [pane]: savedWidth }).catch(() => {});
  };
  const compose = (request: ComposeRequest = { kind: "new" }) => {
    if (accounts.length) setComposeRequest(request);
    else setAccountForm("new");
  };
  const editing = (draft: Draft) => setComposeRequest({ draft });
  const folder = folders.folders.find((entry) => entry.id === folderId);
  const drafts = view === "drafts" || folder?.role === "drafts"
    ? <DraftRows accountId={folder?.account_id} onEdit={editing} /> : undefined;
  useEffect(() => {
    const keyboard = (event: KeyboardEvent) => {
      if (event.defaultPrevented || document.querySelector('[role="dialog"]')) return;
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "n") {
        event.preventDefault();
        compose();
      }
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "k" && searchInput.current) {
        event.preventDefault();
        searchInput.current.focus();
        searchInput.current.select();
      }
      if (event.target instanceof HTMLElement && event.target.closest("input,textarea,select,[contenteditable]")) return;
      if (event.key === "Escape" && selection.length) clearSelection();
      if (event.key === "Delete" && (selection.length || selectedMessageId)) {
        event.preventDefault();
        void changeMail(selection.length ? selection.map(({ id }) => id) : [selectedMessageId!], { type: "delete" });
      }
    };
    window.addEventListener("keydown", keyboard);
    return () => window.removeEventListener("keydown", keyboard);
  }, [selection, selectedMessageId, clearSelection, accounts, setAccountForm]);
  const workspace = <div className="workspace">
    <Sidebar width={sidebarWidth} onCompose={() => compose()} />
    <ResizeHandle pane="sidebar_width" width={sidebarWidth} min={MIN_SIDEBAR} max={sidebarMax} onResize={setSidebar} onSave={(width) => saveWidth("sidebar_width", width)} />
    {view === "outbox" ? <Outbox onEdit={editing} /> : view === "attachments" ? <AttachmentCenter /> : view === "contacts" ?
      <Contacts searchInput={searchInput} onCompose={(recipient) => compose({ kind: "new", recipient })} /> :
      <MailboxPanes view={view} width={listWidth} searchInput={searchInput} extra={drafts} uiStyle={uiStyle} onReply={(kind, message) => compose({ kind, message })}
        divider={<ResizeHandle pane="list_width" width={listWidth} min={MIN_LIST} max={listMax} onResize={setList} onSave={(width) => saveWidth("list_width", width)} />} />}
    <Settings />
    <AccountDialog />
    {composeRequest && <Composer request={composeRequest} onClose={() => setComposeRequest(null)} />}
    {error && <div role="alert" className="app-error"><span>{error}</span><button className="text-muted-foreground" aria-label="关闭提示" onClick={() => setError(null)}>×</button></div>}
  </div>;
  return native && "__PIPIT_WINDOWS_TITLE_BAR__" in window
    ? <div className="windows-shell"><WindowsTitleBar />{workspace}</div>
    : workspace;
}
