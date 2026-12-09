import type { Draft, MailAddress, UiLanguage } from "./types";
import { translate } from "./i18n/catalog.ts";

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
  recipient_summary: string;
  snippet: string | null;
  attachment_count: number | null;
  preview_version: string;
  logical_id: string;
}

export interface DraftPreview {
  item: DraftItem;
  sender: MailAddress;
  to: MailAddress[];
  cc: MailAddress[];
  bcc: MailAddress[];
  recipient_input: NonNullable<Draft["recipient_input"]>;
  html: string;
  stylesheet: string;
  assets: { id: string; filename: string; mime_type: string; size: number; inline: boolean; missing: boolean }[];
  remote_images_blocked: boolean;
  remote_images_allowed: boolean;
  cached: boolean;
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

export function draftSubject(item: DraftItem, language: UiLanguage) {
  return item.subject.trim() || translate(language, "common.noSubject");
}
