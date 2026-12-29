import type { UnifiedView } from "./unified-views";

export type UiLanguage = "zh_cn" | "en";
export type UiStyle = "warm_editorial" | "quiet_paper" | "floating_island" | "obsidian_precision";
export type SidebarCountMode = "unread" | "all";
export type ReaderContent = "body" | "summary";
export interface Preferences {
  ui_style: UiStyle;
  ui_language: UiLanguage;
  show_list_avatars: boolean;
  hidden_unified_views: UnifiedView[];
  sidebar_count_mode: SidebarCountMode;
  group_matching_messages: boolean;
  reader_default_content: ReaderContent;
  full_sync_interval_minutes: number;
  fallback_poll_interval_seconds: number;
  draft_autosave_enabled: boolean;
  draft_autosave_interval_seconds: number | null;
  undo_send_seconds: number;
  pre_send_checks_enabled: boolean;
  load_remote_images: boolean;
  close_to_tray: boolean;
  close_to_tray_hint_shown: boolean;
  notifications_muted: boolean;
  auto_check_updates: boolean;
  auto_download_updates: boolean;
  gmail_client_id: string;
  outlook_client_id: string;
  sidebar_width: number;
  list_width: number;
}
export interface DataPaths { root: string; config: string; database: string; search_index: string; eml: string; attachments: string; avatars: string }
export interface Bootstrap { version: string; paths: DataPaths; preferences: Preferences }
export interface UpdateRelease {
  version: string;
  publishedAt: string | null;
  notes: string;
  releaseUrl: string;
}
export interface UpdateDetectionState {
  currentVersion: string;
  autoCheckUpdates: boolean;
  autoDownloadUpdates: boolean;
  checking: boolean;
  lastCheckedAt: number | null;
  release: UpdateRelease | null;
  updateAvailable: boolean;
  hasUnseenUpdate: boolean;
  error: string | null;
  download: UpdateDownloadState;
}
export type UpdateDownloadPhase = "idle" | "downloading" | "verifying" | "ready" | "installing" | "failed";
export interface UpdateDownloadState {
  phase: UpdateDownloadPhase;
  version: string | null;
  downloadedBytes: number;
  totalBytes: number | null;
  error: string | null;
}
export interface IpcError { code: "invalid_input" | "not_found" | "storage" | "authentication" | "network" | "internal"; message: string; retryable: boolean }
export type EmailAiAction = "translate" | "summarize";
export type TargetLanguage = "zh_cn" | "zh_tw" | "en" | "ja" | "ko" | "fr" | "de" | "es";
export interface EmailAiModel { model: string; enabled: boolean }
export interface EmailAiProvider { id: string; name: string; endpoint: string; models: EmailAiModel[]; has_api_key: boolean }
export interface EmailAiModelSelection { id: string; model: string }
export interface EmailAiFeatures { translation_enabled: boolean; summarization_enabled: boolean; target_language: TargetLanguage }
export interface AiScheduling { request_mode: "concurrent" | "queue"; max_concurrency: number }
export type DigestDateRange = { type: "date_range"; start_date: string; end_date: string };
export type AutoDigestScope = { type: "new_only" } | { type: "recent_days"; days: 1 | 3 | 7 } | DigestDateRange;
export interface AutoDigestSelection { enabled: boolean; scope: AutoDigestScope; confirmed?: boolean }
export interface AutoDigestPreview { pending: number; without_body: number }
export type EmailTranslationService = "ai_model" | "microsoft" | "yandex" | "azure" | "deepl";
export interface EmailTranslationProvider { name: string; endpoint: string; region: string; has_api_key: boolean }
export type EmailAiPrivacyCategory = "CUSTOM" | "PHONE" | "EMAIL" | "ID_CARD" | "PASSPORT" | "BANK_CARD" | "IP" | "ADDRESS" | "ACCOUNT" | "LINK";
export interface EmailAiPrivacyRule { kind: "literal" | "regex"; pattern: string; category: EmailAiPrivacyCategory }
export interface EmailAiPrivacyRules { custom_rules: EmailAiPrivacyRule[] }
export interface EmailAiSettings extends EmailAiFeatures, AiScheduling {
  privacy_mode: boolean;
  custom_rules: EmailAiPrivacyRule[];
  providers: EmailAiProvider[];
  translation_service: EmailTranslationService;
  azure_translation: EmailTranslationProvider;
  deepl_translation: EmailTranslationProvider;
  translation_version: string;
  summarization_version: string;
  cleanup_pending: number;
  auto_digest_enabled: boolean;
  auto_digest_scope: AutoDigestScope;
  auto_digest_since: number | null;
  auto_digest_error: string | null;
}
export type ModelCredentialUpdate = { mode: "keep" } | { mode: "replace"; key: string } | { mode: "remove" };
export interface EmailAiProviderDraft extends Omit<EmailAiProvider, "id" | "has_api_key"> { id: string | null; credential: ModelCredentialUpdate }
export type EmailTranslationProviderDraft =
  | { service: "azure"; endpoint: string; region: string; credential: ModelCredentialUpdate }
  | { service: "deepl"; credential: ModelCredentialUpdate };
export interface EmailAiConnectionTest { model: string; endpoint_host: string }
export interface EmailBodyTextEdit { index: number; source: string; text: string }
export interface EmailTranslationUpdate { translated_subject: string | null; body_edits: EmailBodyTextEdit[] }
export interface EmailSummary {
  category: DigestCategory;
  title: string;
  details: string | null;
  deadline_date: string | null;
  deadline_at: number | null;
  source_excerpted?: boolean;
}
export type DigestCategory = "important" | "personal" | "notification" | "newsletter" | "promotion" | "other";
export interface StoredEmailDigest extends EmailSummary {
  message_id: string;
  target_language: TargetLanguage;
  created_at: number;
  updated_at: number;
  todo_id: string | null;
}
export type SummaryWindow = { type: "today" } | { type: "recent_days"; days: 3 | 7 } | DigestDateRange;
export interface SummaryFilter { window: SummaryWindow; unread_only: boolean; account_id: string | null }
export interface SummaryItem {
  message_id: string;
  account_id: string;
  sender_name: string;
  sender_address: string;
  subject: string;
  date: number;
  is_read: boolean;
  digest: EmailSummary | null;
  todo_id: string | null;
}
export type SummaryProgress =
  | { type: "started"; total: number }
  | { type: "item"; message_id: string; completed: number; total: number; digest: EmailSummary | null; error: IpcError | null };
export interface SummaryOverviewSection { category: DigestCategory; highlights: string[] }
export type EmailAiResult = {
  message_id: string; configuration_version: string; provider_id: string; provider_name: string; model: string; endpoint_host: string;
} & (
  | ({ action: "translate" } & EmailTranslationUpdate)
  | ({ action: "summarize" } & EmailSummary)
);
export interface SearchRequest { query: string; account_id?: string; folder_id?: string; correspondence?: CorrespondenceScope; has_attachment?: boolean; date_from?: number; date_to?: number; unread_only?: boolean; retained_read_ids?: string[]; starred_only?: boolean; offset?: number; limit?: number }
export interface SearchPage { hits: { id: string; score: number; snippet: string }[]; total: number; rebuilding: boolean; indexing_error: string | null }
export type Provider = "qq" | "generic" | "gmail" | "outlook";
export type AuthType = "password" | "oauth2";
export interface Endpoint { host: string; port: number; tls: "tls" | "starttls" }
export type SetupProfileId = "qq" | "gmail" | "google_workspace" | "outlook_com" | "microsoft365" | "icloud" | "yahoo" | "netease";
export interface SetupSignIn {
  auth_type: AuthType;
  label: string;
  guidance: string;
  help_url: string;
}
export interface SetupProfile {
  id: SetupProfileId;
  name: string;
  provider: Provider;
  imap: Endpoint;
  smtp: Endpoint;
  sign_in: SetupSignIn[];
  localized?: Record<UiLanguage, { name: string; sign_in: SetupSignIn[] }>;
  allow_username_override: boolean;
}
export interface SetupMatch { email: string; domain: string; profile: SetupProfile | null; hosted_profiles: SetupProfile[] }
export type DiscoveredEndpoint =
  | { status: "detected"; endpoint: Endpoint; source: "dns_published" | "protocol_detected" }
  | { status: "external"; endpoint: Endpoint }
  | { status: "missing" | "timed_out" };
export interface DomainDiscovery { imap: DiscoveredEndpoint; smtp: DiscoveredEndpoint }
export interface AccountSettings {
  display_name: string;
  email: string;
  username: string;
  provider: Provider;
  auth_type: AuthType;
  imap: Endpoint;
  smtp: Endpoint;
  auto_saves_sent: boolean;
  sync_window_days: number;
  color: string;
  enabled: boolean;
  muted: boolean;
}
export interface Account extends AccountSettings { id: string; auth_state: "ready" | "reauth_required" }
export interface AccountAlias { id: string; account_id: string; email: string; display_name: string; send_enabled: boolean }
export interface AccountAvatar { account_id: string; source: string; data_url: string; updated_at: number }
export interface Folder {
  id: string; account_id: string; name: string; delimiter: string | null; role: string | null;
  unread_count: number; selectable: boolean;
}
export interface FolderList { folders: Folder[]; inbox_unread: number; outbox_count: number }
export type FolderAction =
  | { type: "create"; name: string; parent_id?: string }
  | { type: "rename"; folder_id: string; name: string }
  | { type: "delete"; folder_id: string };
export interface SidebarTotals { inbox: number; account_inboxes: Record<string, number>; folders: Record<string, number> }
export type MailView = "inbox" | "starred" | "drafts" | "sent" | "folder";
export type MailFilter = "all" | "unread" | "starred";
export type InboxCounts = Record<MailFilter, number>;
export interface SenderSubject { sender_address: string; subject: string }
export interface MessageGroup extends SenderSubject { count: number; unread: number }
export interface MailListScope { view: MailView; folder_id?: string; filter: MailFilter; retained_read_ids?: string[]; group?: SenderSubject }
export interface MailListRequest extends MailListScope { offset: number; limit: number }
export type SelectionScope = ({ type: "mailbox" } & MailListScope) | ({ type: "correspondence" } & CorrespondenceScope) | ({ type: "search" } & SearchRequest);
export type SelectableMessage = Pick<MessageSummary, "id" | "account_id" | "is_read" | "is_starred"> & { group_key?: SenderSubject };
export interface MessageSummary {
  id: string; account_id: string; subject: string; sender_name: string; sender_address: string;
  date: number; preview: string; is_read: boolean; is_starred: boolean; has_attachments: boolean; folder_id?: string;
}
export type GroupedMessage = MessageSummary & { group?: MessageGroup; group_key?: SenderSubject };
export interface MailListPage<T> { rows: T[]; total: number }
export interface MailAddress { name: string; address: string }
export type ContactSource = "saved" | "mail";
export interface Contact { id: string; email: string; display_name: string; source: ContactSource }
export interface ContactSuggestionQuery { query: string; exclude: string[]; include_mail: boolean }
export interface ContactSuggestions { saved: Contact[]; mail: Contact[] }
export type ContactSort = "name" | "received" | "unread" | "sent" | "recent";
export interface ContactDirectoryFilters { query: string; source: ContactSource; sort: ContactSort; order: "asc" | "desc" }
export interface ContactDirectoryQuery extends ContactDirectoryFilters { offset?: number; limit?: number }
export interface DirectoryContact extends Contact {
  created_at: number;
  received_count: number;
  sent_count: number;
  unread_count: number;
  last_correspondence_at: number | null;
  is_starred: boolean;
}
export interface ContactDirectoryPage { contacts: DirectoryContact[]; total: number; preparing: boolean }
export interface ContactHistory { contact: DirectoryContact; preparing: boolean }
export type CorrespondenceDirection = "received" | "sent";
export interface CorrespondenceScope {
  contact_id: string;
  direction: CorrespondenceDirection;
  unread_only?: boolean;
  retained_read_ids?: string[];
}
export interface MessageContact { email: string; display_name: string; contact: Contact | null }
export interface MatchedAlias { id: string; email: string }
export interface RecipientMatches { matched_aliases: MatchedAlias[]; primary_recipient: boolean }
export interface MessageHeaders extends MessageSummary, RecipientMatches {
  to: MailAddress[]; cc: MailAddress[]; reply_to: MailAddress[]; message_id_header: string | null;
}
export interface ReadingMessage {
  headers: MessageHeaders; html: string; stylesheet: string; text: string; references: string[];
  remote_images_blocked: boolean; remote_images_allowed: boolean;
}
export interface SearchRows { messages: MessageSummary[]; snippets: Record<string, string>; total: number; rebuilding: boolean; indexing_error: string | null }
export type Mutation = { type: "read" | "star"; value: boolean } | { type: "move"; folder_id: string } | { type: "archive" | "delete" };
export interface AccountSignature { id: string; account_id: string; html: string }
export type ComposeKind = "new" | "reply" | "reply_all" | "forward";
export interface DraftSender { alias_id: string | null; email: string; display_name: string }
export interface Draft {
  id: string; account_id: string; subject: string; to: MailAddress[]; cc: MailAddress[]; bcc: MailAddress[];
  html: string; asset_ids: string[]; in_reply_to: string | null; references: string[];
  signature_id: string | null; signature_html: string; kind: ComposeKind; updated_at: number;
  sender?: DraftSender | null;
  signature_automatic?: boolean | null;
  send_separately?: boolean;
  recipient_input?: { to: string; cc: string; bcc: string };
}
export interface ComposeAsset { id: string; filename: string; mime_type: string; size: number; inline: boolean }
export interface DraftEditSession { session_id: string; draft_id: string; original: Draft | null }
export interface DraftEditor { draft: Draft; session: DraftEditSession }
export interface Outgoing { id: string; account_id: string; draft: Draft; state: string; last_error: string | null; smtp_accepted: boolean; hold_until: number | null; batch_id: string | null }
export interface QueuedSend { id: string; account_id: string; subject: string; recipient_count: number; send_separately: boolean; hold_until: number | null }
export type AttachmentCategory = "all" | "documents" | "images" | "archives" | "other";
export type AttachmentSort = "newest" | "oldest" | "name" | "size";
export interface AttachmentQuery { query?: string; account_id?: string; message_id?: string; category?: AttachmentCategory; sort?: AttachmentSort; offset?: number; limit: number }
export interface AttachmentEntry {
  id: string; message_id: string; account_id: string; filename: string; mime_type: string; size: number;
  sender_name: string; sender_address: string; subject: string; date: number; downloaded: boolean;
}
export interface AttachmentPreview { mime_type: string; url: string }
export type RuleField = "account" | "sender" | "recipient" | "subject" | "body" | "has_attachment";
export interface RuleCondition { field: RuleField; operator: "contains" | "equals"; value: string }
export type RuleAction = { type: "move"; folder_id: string } | { type: "mark_read" | "star" | "mute_notification" | "delete" };
export interface Rule { id: string; name: string; enabled: boolean; priority: number; match_mode: "all" | "any"; conditions: RuleCondition[]; actions: RuleAction[] }
export interface RuleResult { matched: number; skipped: number }
export type CoreEvent =
  | { type: "accounts_changed" }
  | { type: "contacts_changed" }
  | { type: "todos_changed" }
  | { type: "open_todo"; todo_id: string }
  | { type: "mail_changed"; account_id: string }
  | { type: "sync_status"; account_id: string; phase: string; message: string | null; language?: UiLanguage }
  | { type: "attachment_progress"; attachment_id: string; downloaded: number; total: number }
  | { type: "open_message"; message_id: string }
  | { type: "unread_changed"; count: number }
  | { type: "preferences_changed" }
  | { type: "email_ai_settings_changed" }
  | { type: "email_ai_digest_changed"; message_id: string }
  | { type: "email_ai_digest_cache_cleared" }
  | { type: "new_mail"; messages: { message_id: string; account_id: string; subject: string; sender: string }[] };
