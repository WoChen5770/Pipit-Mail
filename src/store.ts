import { create } from "zustand";
import type { DraftMailbox, DraftScope } from "./lib/drafts";
import type { ContactDirectoryFilters, CoreEvent, CorrespondenceDirection, CorrespondenceScope, Folder, FolderList, MailFilter, MailView, SelectableMessage } from "./lib/types";

export type View = MailView | "outbox" | "attachments" | "contacts" | "correspondence";
export const labels: Record<View, string> = {
  inbox: "收件箱", starred: "星标邮件", drafts: "草稿", sent: "已发送",
  outbox: "发件箱", attachments: "附件中心", contacts: "联系人", folder: "文件夹",
  correspondence: "联系人往来",
};

const folderRoles: Record<string, string> = {
  inbox: labels.inbox, sent: labels.sent, drafts: labels.drafts, starred: labels.starred,
  junk: "垃圾邮件", trash: "已删除", archive: "归档", all: "所有邮件",
};

export function folderLabel(folder: Folder, fallback = folder.name) {
  return (folder.role && folderRoles[folder.role]) || fallback;
}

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
  setView: (view: Exclude<View, "correspondence">, folderId?: string) => void;
  setDraftView: (accountId: string) => void;
  setDraftMailboxes: (mailboxes: DraftMailbox[]) => void;
  selectMessage: (id: string | null) => void;
  openMessage: (id: string) => void;
  openContact: (id: string) => void;
  setContactDirectory: (filters: Partial<ContactDirectoryFilters>) => void;
  openCorrespondence: (id: string, direction: CorrespondenceDirection) => void;
  setCorrespondenceDirection: (direction: CorrespondenceDirection) => void;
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

const emptyMailView = { folderId: null, draftScope: null, selectedMessageId: null, selectedContactId: null, search: "", filter: "all" } as const;

export const useWorkspace = create<WorkspaceState>((set) => ({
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
  contactDirectory: { query: "", sort: "recent", order: "desc" },
  correspondence: null,
  setView: (view, folderId) => set(({ folders, draftMailboxes }) => {
    if (view === "drafts") return { ...emptyMailView, view, draftScope: {}, selection: [], correspondence: null };
    if (view === "folder" && folderId) {
      const folder = folders.folders.find((entry) => entry.id === folderId);
      if (folder?.selectable) {
        const primary = draftMailboxes?.some((mailbox) => mailbox.account_id === folder.account_id && mailbox.folder_id === folderId);
        if (primary || folder.role === "drafts") {
          return { ...emptyMailView, view: "drafts", draftScope: { account_id: folder.account_id, folder_id: primary ? undefined : folderId }, selection: [], correspondence: null };
        }
      }
    }
    return { ...emptyMailView, view, folderId: folderId ?? null, selection: [], correspondence: null };
  }),
  setDraftView: (accountId) => set({ ...emptyMailView, view: "drafts", draftScope: { account_id: accountId }, selection: [], correspondence: null }),
  setDraftMailboxes: (draftMailboxes) => set(({ draftScope }) => {
    const becamePrimary = draftScope?.folder_id && draftMailboxes.some((mailbox) =>
      mailbox.account_id === draftScope.account_id && mailbox.folder_id === draftScope.folder_id);
    return { draftMailboxes, draftScope: becamePrimary ? { account_id: draftScope.account_id } : draftScope };
  }),
  selectMessage: (selectedMessageId) => set({ selectedMessageId }),
  openMessage: (selectedMessageId) => set({ ...emptyMailView, view: "inbox", selectedMessageId, selection: [], correspondence: null }),
  openContact: (selectedContactId) => set({ ...emptyMailView, view: "contacts", selectedContactId, selection: [], correspondence: null }),
  setContactDirectory: (filters) => set(({ contactDirectory }) => ({ contactDirectory: { ...contactDirectory, ...filters } })),
  openCorrespondence: (contact_id, direction) => set({ ...emptyMailView, view: "correspondence", selection: [], correspondence: { contact_id, direction } }),
  setCorrespondenceDirection: (direction) => set((state) => {
    const current = state.correspondence;
    if (!current || current.direction === direction) return state;
    return { correspondence: { ...current, direction }, selectedMessageId: null, selection: [] };
  }),
  selectContact: (selectedContactId) => set({ selectedContactId }),
  setSelection: (selection) => set({ selection }),
  toggleSelection: (message) => set(({ selection }) => ({
    selection: selection.some(({ id }) => id === message.id)
      ? selection.filter(({ id }) => id !== message.id)
      : [...selection, message],
  })),
  clearSelection: () => set({ selection: [] }),
  setSearch: (search) => set({ search, selection: [] }),
  setFilter: (filter) => set({ filter, selection: [] }),
  setFolders: (folders) => set({ folders }),
  setSyncStatus: (status) => set(({ syncStatus }) => ({ syncStatus: { ...syncStatus, [status.account_id]: status } })),
  invalidate: () => set(({ revision }) => ({ revision: revision + 1 })),
  invalidateContacts: () => set(({ contactRevision }) => ({ contactRevision: contactRevision + 1 })),
}));
