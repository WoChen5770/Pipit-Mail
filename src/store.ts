import { create } from "zustand";
import type { CoreEvent, Folder, FolderList, MailFilter, MailView, SelectableMessage } from "./lib/types";

export type View = MailView | "outbox" | "attachments";
export const labels: Record<View, string> = {
  inbox: "收件箱", starred: "星标邮件", drafts: "草稿", sent: "已发送",
  outbox: "发件箱", attachments: "附件中心", folder: "文件夹",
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
  selectedMessageId: string | null;
  selection: SelectableMessage[];
  search: string;
  filter: MailFilter;
  folders: FolderList;
  syncStatus: Record<string, Extract<CoreEvent, { type: "sync_status" }>>;
  revision: number;
  setView: (view: View, folderId?: string) => void;
  selectMessage: (id: string | null) => void;
  openMessage: (id: string) => void;
  setSelection: (selection: SelectableMessage[]) => void;
  toggleSelection: (message: SelectableMessage) => void;
  clearSelection: () => void;
  setSearch: (query: string) => void;
  setFilter: (filter: MailFilter) => void;
  setFolders: (folders: FolderList) => void;
  setSyncStatus: (status: Extract<CoreEvent, { type: "sync_status" }>) => void;
  invalidate: () => void;
};

export const useWorkspace = create<WorkspaceState>((set) => ({
  view: "inbox",
  folderId: null,
  selectedMessageId: null,
  selection: [],
  search: "",
  filter: "all",
  folders: { folders: [], inbox_unread: 0, outbox_count: 0 },
  syncStatus: {},
  revision: 0,
  setView: (view, folderId) => set({ view, folderId: folderId ?? null, selectedMessageId: null, selection: [], search: "", filter: "all" }),
  selectMessage: (selectedMessageId) => set({ selectedMessageId }),
  openMessage: (selectedMessageId) => set({ view: "inbox", folderId: null, selectedMessageId, selection: [], search: "", filter: "all" }),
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
}));
