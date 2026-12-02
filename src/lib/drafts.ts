export interface DraftScope {
  account_id?: string;
  folder_id?: string;
}

export interface DraftListRequest extends DraftScope {
  query?: string;
  offset?: number;
  limit?: number;
}

export interface DraftItem {
  id: string;
  account_id: string;
  folder_id: string | null;
  subject: string;
  updated_at: number;
  remote: boolean;
  sync_error: string | null;
  conflict_kind: "update" | "delete" | null;
}

export interface DraftPage {
  items: DraftItem[];
  total: number;
  matching: number;
}

export interface DraftMailbox {
  account_id: string;
  folder_id: string | null;
  total: number;
}

export interface DraftItemTarget {
  id: string;
  accountId: string;
  folderId?: string;
  remote: boolean;
}

export function draftItemTarget(item: DraftItem): DraftItemTarget {
  return { id: item.id, accountId: item.account_id, folderId: item.folder_id ?? undefined, remote: item.remote };
}

export function draftItemKey(item: DraftItem) {
  return item.remote ? JSON.stringify([item.account_id, item.folder_id, item.id]) : item.id;
}
