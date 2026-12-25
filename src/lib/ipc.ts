import type { Todo, TodoFields, TodoSource } from "./todos";
import { invoke, isTauri, type Channel } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { DraftItemTarget, DraftListRequest, DraftMailbox, DraftPage, DraftPreview } from "./drafts";
import type { Account, AccountAvatar, AccountSettings, Bootstrap, CoreEvent, DomainDiscovery, FolderAction, FolderList, GroupedMessage, InboxCounts, IpcError, MailListRequest, MessageSummary, Mutation, Preferences, ReadingMessage, SearchPage, SearchRequest, SearchRows, SelectableMessage, SelectionScope, SetupMatch, SetupProfileId, SidebarTotals, UpdateDetectionState } from "./types";
import type { AccountSignature, AttachmentEntry, AttachmentPreview, AttachmentQuery, ComposeAsset, Draft, DraftEditSession, DraftEditor, Outgoing, QueuedSend, Rule, RuleResult } from "./types";
import type { EmailAiAction, EmailAiConnectionTest, EmailAiFeatures, EmailAiModelSelection, EmailAiProviderDraft, EmailAiResult, EmailAiSettings, EmailTranslationProviderDraft, EmailTranslationService, EmailTranslationUpdate } from "./types";
import type { EmailAiPrivacyRules } from "./types";
import type { AiScheduling, AutoDigestPreview, AutoDigestScope, AutoDigestSelection, EmailSummary, StoredEmailDigest, SummaryFilter, SummaryItem, SummaryOverviewSection, SummaryProgress } from "./types";
import type { Contact, ContactDirectoryPage, ContactDirectoryQuery, ContactHistory, ContactSuggestionQuery, ContactSuggestions, CorrespondenceScope, MessageContact } from "./types";
import type { AccountAlias, RecipientMatches } from "./types";
import { t } from "./i18n";

interface AccountDraft { id?: string; settings: AccountSettings; profile?: SetupProfileId }

interface Commands {
  get_bootstrap: { args: undefined; result: Bootstrap };
  save_preferences: { args: { preferences: Preferences }; result: void };
  get_autostart_enabled: { args: undefined; result: boolean };
  set_autostart_enabled: { args: { enabled: boolean }; result: boolean };
  get_update_detection_state: { args: undefined; result: UpdateDetectionState };
  check_for_updates: { args: undefined; result: UpdateDetectionState };
  mark_update_seen: { args: { version: string }; result: UpdateDetectionState };
  download_update: { args: undefined; result: UpdateDetectionState };
  install_update: { args: undefined; result: UpdateDetectionState };
  set_update_restart_blocked: { args: { blocked: boolean }; result: void };
  get_email_ai_settings: { args: undefined; result: EmailAiSettings };
  save_email_ai_provider: { args: { draft: EmailAiProviderDraft }; result: EmailAiSettings };
  delete_email_ai_provider: { args: { id: string }; result: EmailAiSettings };
  select_email_ai_model: { args: { selection: EmailAiModelSelection | null }; result: EmailAiSettings };
  select_email_ai_features: { args: { selection: EmailAiFeatures }; result: EmailAiSettings };
  select_email_ai_privacy: { args: { selection: { privacy_mode: boolean; confirmed?: boolean } }; result: EmailAiSettings };
  save_email_ai_privacy_rules: { args: { selection: EmailAiPrivacyRules }; result: EmailAiSettings };
  restore_email_ai_digests: { args: undefined; result: number };
  select_email_ai_scheduling: { args: { selection: AiScheduling }; result: EmailAiSettings };
  select_auto_digest_scope: { args: { selection: AutoDigestSelection }; result: EmailAiSettings };
  resume_auto_digests: { args: undefined; result: EmailAiSettings };
  preview_auto_digest_scope: { args: { scope: AutoDigestScope }; result: AutoDigestPreview };
  get_email_ai_digest: { args: { messageId: string }; result: StoredEmailDigest | null };
  count_email_ai_digests: { args: undefined; result: number };
  clear_email_ai_digests: { args: undefined; result: number };
  query_email_summary: { args: { filter: SummaryFilter }; result: SummaryItem[] };
  get_email_summary_source: { args: { messageId: string }; result: string };
  run_email_summary: { args: { filter: SummaryFilter; runId: string; configurationVersion: string; regenerate: boolean; onProgress: Channel<SummaryProgress> }; result: { cancelled: boolean } };
  cancel_email_summary: { args: { runId: string }; result: void };
  regenerate_email_summary_item: { args: { messageId: string; configurationVersion: string }; result: EmailSummary };
  generate_email_summary_overview: { args: { filter: SummaryFilter; runId: string; configurationVersion: string; onStarted: Channel<null> }; result: SummaryOverviewSection[] | null };
  select_email_translation_service: { args: { service: EmailTranslationService }; result: EmailAiSettings };
  save_email_translation_provider: { args: { draft: EmailTranslationProviderDraft }; result: EmailAiSettings };
  test_email_translation_connection: { args: { draft: EmailTranslationProviderDraft }; result: EmailAiConnectionTest };
  retry_email_ai_cleanup: { args: undefined; result: EmailAiSettings };
  list_email_ai_models: { args: Pick<EmailAiProviderDraft, "id" | "endpoint" | "credential">; result: string[] };
  test_email_ai_connection: { args: { draft: EmailAiProviderDraft; model: string }; result: EmailAiConnectionTest };
  run_email_ai: { args: { messageId: string; action: EmailAiAction; configurationVersion: string; onBatch?: Channel<EmailTranslationUpdate> }; result: EmailAiResult };
  take_todo_activation: { args: undefined; result: string | null };
  list_todos: { args: undefined; result: Todo[] };
  count_pending_todos: { args: undefined; result: number };
  save_email_todo: { args: { messageId: string; fields: TodoFields }; result: string };
  edit_todo: { args: { id: string; fields: TodoFields }; result: void };
  set_todo_completed: { args: { id: string; completed: boolean }; result: void };
  delete_todo: { args: { id: string }; result: void };
  get_todo_source: { args: { id: string }; result: TodoSource | null };
  test_desktop_notification: { args: undefined; result: boolean };
  search_messages: { args: { request: SearchRequest }; result: SearchPage };
  rebuild_search: { args: undefined; result: void };
  list_accounts: { args: undefined; result: Account[] };
  list_account_aliases: { args: undefined; result: AccountAlias[] };
  save_account_alias: { args: { alias: AccountAlias }; result: AccountAlias };
  delete_account_alias: { args: { accountId: string; id: string }; result: void };
  match_account_setup: { args: { email: string }; result: SetupMatch };
  discover_account_servers: { args: { domain: string }; result: DomainDiscovery };
  test_account: { args: AccountDraft & { password?: string }; result: void };
  save_account: { args: AccountDraft & { password?: string }; result: Account };
  begin_account_authorization: { args: undefined; result: string };
  cancel_account_authorization: { args: { attemptId: string }; result: boolean };
  authorize_account: { args: AccountDraft & { attemptId: string; clientSecret?: string }; result: Account };
  delete_account: { args: { id: string }; result: void };
  get_account_avatar: { args: { id: string }; result: AccountAvatar | null };
  upload_account_avatar: { args: { id: string; path: string }; result: AccountAvatar | null };
  refresh_account_avatar: { args: { id: string }; result: AccountAvatar | null };
  reset_account_avatar: { args: { id: string }; result: AccountAvatar | null };
  get_folders: { args: undefined; result: FolderList };
  change_folder: { args: { accountId: string; action: FolderAction }; result: void };
  get_sidebar_totals: { args: undefined; result: SidebarTotals };
  list_messages: { args: { request: MailListRequest }; result: MessageSummary[] };
  list_message_groups: { args: { request: MailListRequest }; result: GroupedMessage[] };
  list_selectable_messages: { args: { scope: SelectionScope }; result: SelectableMessage[] };
  get_inbox_counts: { args: { folderId?: string }; result: InboxCounts };
  search_rows: { args: { request: SearchRequest }; result: SearchRows };
  sync_mailboxes: { args: { accountId?: string }; result: void };
  mutate_messages: { args: { ids: string[]; action: Mutation; folderId?: string; correspondence?: boolean }; result: void };
  read_message: { args: { id: string; loadImages: boolean }; result: ReadingMessage };
  get_recipient_matches: { args: { id: string }; result: RecipientMatches };
  trust_sender: { args: { id: string }; result: void };
  export_message: { args: { id: string }; result: boolean };
  suggest_contacts: { args: { request: ContactSuggestionQuery }; result: ContactSuggestions };
  list_contact_directory: { args: { request: ContactDirectoryQuery }; result: ContactDirectoryPage };
  get_contact_history: { args: { contactId: string }; result: ContactHistory };
  mark_contact_received_read: { args: { contactId: string }; result: void };
  set_contact_starred: { args: { contactId: string; starred: boolean }; result: void };
  list_contact_messages: { args: { scope: CorrespondenceScope; offset: number; limit: number }; result: MessageSummary[] };
  get_contact: { args: { id: string }; result: Contact };
  find_contact: { args: { email: string }; result: Contact | null };
  get_message_contact: { args: { messageId: string }; result: MessageContact | null };
  save_message_contact: { args: { messageId: string; displayName: string }; result: Contact };
  rename_contact: { args: { id: string; displayName: string }; result: Contact };
  save_recognized_contact: { args: { id: string; displayName: string }; result: Contact };
  cancel_contact_save: { args: { id: string }; result: void };
  hide_recognized_contact: { args: { id: string }; result: void };
  list_account_signatures: { args: undefined; result: AccountSignature[] };
  save_account_signature: { args: { accountId: string; html: string }; result: AccountSignature | null };
  get_global_signature: { args: undefined; result: string };
  save_global_signature: { args: { html: string }; result: string };
  list_drafts: { args: { accountId?: string }; result: Draft[] };
  list_draft_items: { args: { request: DraftListRequest }; result: DraftPage };
  get_draft_mailboxes: { args: undefined; result: DraftMailbox[] };
  open_draft_item: { args: DraftItemTarget; result: DraftEditor };
  get_draft_preview: { args: DraftItemTarget & { loadImages: boolean }; result: DraftPreview };
  delete_draft_item: { args: DraftItemTarget; result: void };
  resolve_draft_conflict: { args: { id: string; accountId: string; useServer: boolean }; result: void };
  begin_draft_edit: { args: { draft: Draft }; result: DraftEditSession };
  finish_draft_edit: { args: { id: string; sessionId: string }; result: void };
  accept_draft_edit: { args: { draft: Draft; sessionId: string }; result: void };
  discard_draft_edit: { args: { id: string; sessionId: string }; result: void };
  save_draft: { args: { draft: Draft; immediate: boolean; sessionId: string }; result: void };
  delete_draft: { args: { id: string }; result: void };
  list_compose_assets: { args: { composeId: string }; result: ComposeAsset[] };
  select_compose_assets: { args: { composeId: string; accountId: string; inline: boolean; assetIds: string[] }; result: ComposeAsset[] };
  remove_compose_asset: { args: { composeId: string; id: string }; result: void };
  queue_send: { args: { draft: Draft; sessionId: string }; result: QueuedSend };
  undo_held_send: { args: { id: string }; result: DraftEditor };
  send_held_now: { args: { id: string }; result: void };
  send_all_held_now: { args: undefined; result: number };
  revert_all_held_to_drafts: { args: undefined; result: number };
  begin_quit_operation: { args: { requestId: number }; result: void };
  complete_quit_preparation: { args: { requestId: number; error?: string; cancelled?: boolean }; result: void };
  reveal_main_window: { args: undefined; result: void };
  set_tray_suspend_blocked: { args: { blocked: boolean }; result: void };
  take_message_activation: { args: undefined; result: string | null };
  list_outbox: { args: undefined; result: Outgoing[] };
  retry_outbox: { args: { id: string }; result: void };
  edit_outbox: { args: { id: string }; result: DraftEditor };
  list_attachments: { args: { request: AttachmentQuery }; result: AttachmentEntry[] };
  preview_attachment: { args: { id: string }; result: AttachmentPreview };
  save_attachment: { args: { id: string }; result: boolean };
  open_attachment: { args: { id: string }; result: void };
  list_rules: { args: undefined; result: Rule[] };
  save_rule: { args: { rule: Rule }; result: Rule };
  delete_rule: { args: { id: string }; result: void };
  reorder_rules: { args: { ids: string[] }; result: void };
  run_rules: { args: { folderId: string }; result: RuleResult };
}

export class CommandError extends Error {
  readonly code: string;
  readonly retryable: boolean;
  constructor(error: IpcError) { super(error.message); this.code = error.code; this.retryable = error.retryable; }
}

export const native = isTauri();
export async function command<K extends keyof Commands>(name: K, ...parameters: Commands[K]["args"] extends undefined ? [] : [Commands[K]["args"]]): Promise<Commands[K]["result"]> {
  if (!native) throw new CommandError({ code: "internal", message: t("common.desktopOnly"), retryable: false });
  try { return await invoke(name, parameters[0] as Record<string, unknown> | undefined); }
  catch (error) {
    if (typeof error === "object" && error && "message" in error) throw new CommandError(error as IpcError);
    throw new CommandError({ code: "internal", message: String(error), retryable: false });
  }
}

export async function onCoreEvent(handler: (event: CoreEvent) => void) {
  if (!native) return () => {};
  return listen<CoreEvent>("pipit:event", (event) => handler(event.payload));
}

export async function onUpdateState(handler: (state: UpdateDetectionState) => void) {
  if (!native) return () => {};
  return listen<UpdateDetectionState>("pipit:update-state", (event) => handler(event.payload));
}
