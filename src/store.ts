import type { TodoSource } from "./lib/todos";
import { create } from "zustand";
import type { DraftMailbox, DraftScope } from "./lib/drafts";
import { getUiLanguage, t } from "./lib/i18n";
import type { MessageKey } from "./lib/i18n/types";
import { cancelPendingCrossfade, cancelSurfaceCrossfade, crossfadeSurface } from "./lib/surface-motion";
import type { ContactDirectoryFilters, CoreEvent, CorrespondenceDirection, CorrespondenceScope, Folder, FolderList, MailFilter, MailView, SelectableMessage } from "./lib/types";

export type View = MailView | "outbox" | "attachments" | "contacts" | "correspondence" | "todos" | "ai-summary";
const viewLabels: Record<View, MessageKey> = {
  inbox: "navigation.inbox", starred: "navigation.starred", drafts: "navigation.drafts", sent: "navigation.sent",
  outbox: "navigation.outbox", attachments: "navigation.attachments", contacts: "navigation.contacts", folder: "navigation.folder",
  correspondence: "navigation.correspondence", todos: "navigation.todos", "ai-summary": "navigation.summary",
};

const folderRoles: ReadonlyMap<string, MessageKey> = new Map(Object.entries({
  inbox: viewLabels.inbox, sent: viewLabels.sent, drafts: viewLabels.drafts, starred: viewLabels.starred,
  junk: "navigation.junk", trash: "navigation.trash", archive: "navigation.archive", all: "navigation.all",
} satisfies Record<string, MessageKey>));

export function viewLabel(view: View, language = getUiLanguage()) {
  return t(viewLabels[view], undefined, language);
}

export function folderLabel(folder: Folder, language = getUiLanguage(), fallback = folder.name) {
  const key = folder.role ? folderRoles.get(folder.role) : undefined;
  return key ? t(key, undefined, language) : fallback;
}

type TodoActivation = { id: string };

type WorkspaceState = {
  view: View;
  folderId: string | null;
  draftScope: DraftScope | null;
  draftMailboxes: DraftMailbox[] | null;
  selectedMessageId: string | null;
  selectedContactId: string | null;
  selection: SelectableMessage[];
  search: string;
  filter: MailFilter;
  folders: FolderList;
  syncStatus: Record<string, Extract<CoreEvent, { type: "sync_status" }>>;
  revision: number;
  contactRevision: number;
  contactDirectory: ContactDirectoryFilters;
  correspondence: CorrespondenceScope | null;
  todoSource: (TodoSource & { todoId: string }) | null;
  summarySource: { messageId: string; folderId: string } | null;
  todoActivation: TodoActivation | null;
  openTodo: (id: string) => void;
  clearTodoActivation: (activation: TodoActivation) => void;
  openTodoSource: (todoId: string, source: TodoSource) => void;
  returnToTodo: () => void;
  openSummarySource: (messageId: string, folderId: string) => void;
  returnToSummary: () => void;
  setView: (view: Exclude<View, "correspondence">, folderId?: string, animate?: boolean) => void;
  setDraftView: (accountId: string, animate?: boolean) => void;
  setDraftMailboxes: (mailboxes: DraftMailbox[]) => void;
  selectMessage: (id: string | null) => void;
  openMessage: (id: string, animate?: boolean) => void;
  openContact: (id: string) => void;
  setContactDirectory: (filters: Partial<ContactDirectoryFilters>) => void;
  openCorrespondence: (id: string, direction: CorrespondenceDirection, filter?: "all" | "unread") => void;
  setCorrespondenceDirection: (direction: CorrespondenceDirection, filter?: "all" | "unread") => void;
  selectContact: (id: string | null) => void;
  setSelection: (selection: SelectableMessage[]) => void;
  toggleSelection: (message: SelectableMessage) => void;
  clearSelection: () => void;
  setSearch: (query: string) => void;
  setFilter: (filter: MailFilter) => void;
  setFolders: (folders: FolderList) => void;
  setSyncStatus: (status: Extract<CoreEvent, { type: "sync_status" }>) => void;
  invalidate: () => void;
  invalidateContacts: () => void;
};

const emptyMailView = {
  folderId: null, draftScope: null, selectedMessageId: null,
  selectedContactId: null, search: "", filter: "all", todoSource: null, todoActivation: null, summarySource: null,
} as const;
const defaultContactDirectory: ContactDirectoryFilters = { query: "", source: "saved", sort: "recent", order: "desc" };

type WorkspaceRoute = Pick<WorkspaceState, "view" | "folderId" | "draftScope">;

function navigateWorkspace(state: WorkspaceState, route: WorkspaceRoute, animate: boolean, update: () => void) {
  const same = state.view === route.view && state.folderId === route.folderId
    && state.draftScope?.account_id === route.draftScope?.account_id && state.draftScope?.folder_id === route.draftScope?.folder_id;
  if (!same && animate) {
    crossfadeSurface("workspace", update);
    return;
  }
  if (same) cancelPendingCrossfade();
  else cancelSurfaceCrossfade();
  update();
}

export const useWorkspace = create<WorkspaceState>((set, get) => ({
  view: "inbox",
  folderId: null,
  draftScope: null,
  draftMailboxes: null,
  selectedMessageId: null,
  selectedContactId: null,
  selection: [],
  search: "",
  filter: "all",
  folders: { folders: [], inbox_unread: 0, outbox_count: 0 },
  syncStatus: {},
  revision: 0,
  contactRevision: 0,
  contactDirectory: defaultContactDirectory,
  correspondence: null,
  todoSource: null,
  summarySource: null,
  todoActivation: null,
  openTodo: (id) => {
    cancelSurfaceCrossfade();
    set({ ...emptyMailView, view: "todos", selection: [], correspondence: null, todoActivation: { id } });
  },
  clearTodoActivation: (activation) => set((state) => state.todoActivation === activation ? { todoActivation: null } : state),
  openTodoSource: (todoId, source) => set((state) => state.view === "todos"
    ? { todoSource: { ...source, todoId }, folderId: source.folder_id } : state),
  returnToTodo: () => set({ todoSource: null, folderId: null }),
  openSummarySource: (messageId, folderId) => set((state) => state.view === "ai-summary"
    ? { summarySource: { messageId, folderId }, folderId } : state),
  returnToSummary: () => set({ summarySource: null, folderId: null }),
  setView: (view, folderId, animate = false) => {
    const state = get();
    const { folders, draftMailboxes } = state;
    const route: WorkspaceRoute = { view, folderId: folderId ?? null, draftScope: null };
    if (view === "drafts") {
      route.folderId = null;
      route.draftScope = {};
    }
    if (view === "folder" && folderId) {
      const folder = folders.folders.find((entry) => entry.id === folderId);
      if (folder?.selectable) {
        const primary = draftMailboxes?.some((mailbox) => mailbox.account_id === folder.account_id && mailbox.folder_id === folderId);
        if (primary || folder.role === "drafts") {
          route.view = "drafts";
          route.folderId = null;
          route.draftScope = { account_id: folder.account_id, folder_id: primary ? undefined : folderId };
        }
      }
    }
    navigateWorkspace(state, route, animate, () => set(({ view: previous, contactDirectory }) => ({
      ...emptyMailView, ...route, selection: [], correspondence: null,
      contactDirectory: route.view === "contacts" && previous !== "contacts" && previous !== "correspondence"
        ? defaultContactDirectory : contactDirectory,
    })));
  },
  setDraftView: (accountId, animate = false) => {
    const route = { view: "drafts", folderId: null, draftScope: { account_id: accountId } } as const;
    navigateWorkspace(get(), route, animate, () => set({ ...emptyMailView, ...route, selection: [], correspondence: null }));
  },
  setDraftMailboxes: (draftMailboxes) => set(({ draftScope }) => {
    const becamePrimary = draftScope?.folder_id && draftMailboxes.some((mailbox) =>
      mailbox.account_id === draftScope.account_id && mailbox.folder_id === draftScope.folder_id);
    return { draftMailboxes, draftScope: becamePrimary ? { account_id: draftScope.account_id } : draftScope };
  }),
  selectMessage: (selectedMessageId) => {
    cancelPendingCrossfade("reader");
    set((state) => state.selectedMessageId === selectedMessageId ? state : { selectedMessageId });
  },
  openMessage: (selectedMessageId, animate = false) => {
    const route = { view: "inbox", folderId: null, draftScope: null } as const;
    navigateWorkspace(get(), route, animate, () => set({ ...emptyMailView, ...route, selectedMessageId, selection: [], correspondence: null }));
  },
  openContact: (selectedContactId) => {
    cancelSurfaceCrossfade();
    set({
      ...emptyMailView, view: "contacts", selectedContactId, selection: [], correspondence: null,
      contactDirectory: defaultContactDirectory,
    });
  },
  setContactDirectory: (filters) => set(({ contactDirectory }) => ({ contactDirectory: { ...contactDirectory, ...filters } })),
  openCorrespondence: (contact_id, direction, filter = "all") => {
    crossfadeSurface("workspace", () => set({
      ...emptyMailView, view: "correspondence", filter, selection: [], correspondence: { contact_id, direction },
    }));
  },
  setCorrespondenceDirection: (direction, filter = "all") => set((state) => {
    const current = state.correspondence;
    if (!current || (current.direction === direction && state.filter === filter)) return state;
    cancelPendingCrossfade("reader");
    return { correspondence: { ...current, direction }, filter, selectedMessageId: null, selection: [] };
  }),
  selectContact: (selectedContactId) => set({ selectedContactId }),
  setSelection: (selection) => set({ selection }),
  toggleSelection: (message) => set(({ selection }) => ({
    selection: selection.some(({ id }) => id === message.id)
      ? selection.filter(({ id }) => id !== message.id)
      : [...selection, message],
  })),
  clearSelection: () => set({ selection: [] }),
  setSearch: (search) => {
    cancelPendingCrossfade();
    set({ search, selection: [] });
  },
  setFilter: (filter) => {
    cancelPendingCrossfade("reader");
    set({ filter, selection: [] });
  },
  setFolders: (folders) => set({ folders }),
  setSyncStatus: (status) => set(({ syncStatus }) => ({ syncStatus: { ...syncStatus, [status.account_id]: status } })),
  invalidate: () => set(({ revision }) => ({ revision: revision + 1 })),
  invalidateContacts: () => set(({ contactRevision }) => ({ contactRevision: contactRevision + 1 })),
}));
