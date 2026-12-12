mod account_commands;
mod attachment_commands;
mod compose_commands;
mod contact_commands;
mod desktop;
mod draft_commands;
mod email_ai_commands;
mod mail_commands;
mod rule_commands;
mod todo_commands;
#[cfg(target_os = "windows")]
mod windows_titlebar;

use pipit_core::{
    accounts::Accounts,
    blobs::BlobStore,
    config::{DataPaths, Preferences},
    database::Database,
    email_ai::EmailAi,
    error::IpcError,
    events::{CoreEvent, EVENT_NAME},
    i18n,
    search::{SearchHandle, SearchPage, SearchRequest},
    secrets::{OsSecretStore, SecretStore},
    sync::MailSync,
};
use serde::Serialize;
use tauri::{webview::NewWindowResponse, Emitter, Manager, State, WebviewWindowBuilder};
use tauri_plugin_opener::OpenerExt;

struct AppState {
    paths: DataPaths,
    database: std::sync::Arc<Database>,
    search: SearchHandle,
    accounts: std::sync::Arc<Accounts>,
    mail: std::sync::Arc<MailSync>,
    email_ai: std::sync::Mutex<Option<std::sync::Arc<EmailAi>>>,
    model_secrets: std::sync::Arc<dyn SecretStore>,
    preferences: std::sync::Mutex<Preferences>,
    exit: std::sync::atomic::AtomicU8,
    quit_preparation: desktop::QuitPreparation,
    todos: todo_commands::TodoRuntime,
}

impl AppState {
    fn email_ai(&self) -> Result<std::sync::Arc<EmailAi>, IpcError> {
        let mut current = self.email_ai.lock().map_err(|_| {
            IpcError::from(pipit_core::CoreError::Internal(
                i18n::pick("AI 设置锁不可用", "AI settings are temporarily unavailable").into(),
            ))
        })?;
        if current.is_none() {
            let ai = EmailAi::open(
                self.paths.root.join("email-ai-providers.toml"),
                self.model_secrets.clone(),
            )?;
            ai.attach_auto_digests(&self.mail);
            tauri::async_runtime::spawn(ai.clone().run_auto_digests(self.mail.clone()));
            *current = Some(std::sync::Arc::new(ai));
        }
        Ok(current.as_ref().unwrap().clone())
    }
}

#[tauri::command]
async fn search_messages(
    state: State<'_, AppState>,
    request: SearchRequest,
) -> Result<SearchPage, IpcError> {
    Ok(state.search.query(request).await?)
}

#[tauri::command]
async fn rebuild_search(state: State<'_, AppState>) -> Result<(), IpcError> {
    Ok(state.search.rebuild().await?)
}

#[derive(Serialize)]
struct Bootstrap {
    version: &'static str,
    paths: DataPaths,
    preferences: Preferences,
}

#[tauri::command]
fn get_bootstrap(state: State<'_, AppState>) -> Result<Bootstrap, IpcError> {
    let preferences = state
        .preferences
        .lock()
        .map_err(|_| {
            IpcError::from(pipit_core::CoreError::Internal(
                i18n::pick("设置锁不可用", "Settings are temporarily unavailable").into(),
            ))
        })?
        .clone();
    Ok(Bootstrap {
        version: env!("CARGO_PKG_VERSION"),
        paths: state.paths.clone(),
        preferences,
    })
}

#[tauri::command]
fn save_preferences(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    mut preferences: Preferences,
) -> Result<(), IpcError> {
    let mut current = state.preferences.lock().map_err(|_| {
        IpcError::from(pipit_core::CoreError::Internal(
            i18n::pick("设置锁不可用", "Settings are temporarily unavailable").into(),
        ))
    })?;
    preferences.close_to_tray_hint_shown |= current.close_to_tray_hint_shown;
    preferences.normalize_sync_intervals();
    state.paths.save_preferences(&preferences)?;
    state.mail.set_sync_intervals(&preferences);
    let language_changed = current.ui_language != preferences.ui_language;
    *current = preferences;
    i18n::set_language(current.ui_language);
    drop(current);
    if language_changed {
        desktop::refresh_tray_language(&app);
    }
    let _ = app.emit(EVENT_NAME, CoreEvent::PreferencesChanged);
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let context = tauri::generate_context!();
    #[cfg(all(target_os = "windows", not(debug_assertions)))]
    desktop::set_windows_app_id(&context.config().identifier);

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .register_uri_scheme_protocol("pipit-cid", |context, request| {
            mail_commands::cid_response(context.app_handle(), request)
        })
        .setup(|app| {
            let paths = DataPaths::initialize(app.path().app_data_dir()?)?;
            let preferences = paths.preferences()?;
            i18n::set_language(preferences.ui_language);
            let database = std::sync::Arc::new(Database::open(&paths.database)?);
            let blobs = BlobStore::new(paths.clone(), database.clone());
            let model_secrets =
                std::sync::Arc::new(OsSecretStore::new_model(&app.config().identifier));
            let accounts = std::sync::Arc::new(Accounts::new(
                database.clone(),
                blobs.clone(),
                std::sync::Arc::new(OsSecretStore::new(&app.config().identifier)),
            )?);
            let search =
                SearchHandle::start(paths.search_index.clone(), database.clone(), blobs.clone())?;
            let event_app = app.handle().clone();
            let notices = desktop::notifications(app.handle());
            let mail =
                MailSync::new(
                    database.clone(),
                    blobs,
                    accounts.clone(),
                    move |event| match event {
                        CoreEvent::NewMail { messages } => {
                            let _ = notices.send(messages);
                        }
                        CoreEvent::UnreadChanged { count } => {
                            desktop::update_tray(&event_app, count);
                            let _ = event_app.emit(EVENT_NAME, CoreEvent::UnreadChanged { count });
                        }
                        event => {
                            let _ = event_app.emit(EVENT_NAME, event);
                        }
                    },
                );
            pipit_core::compose::recover_outbox(&database)?;
            pipit_core::compose::recover_draft_editing(&database)?;
            mail.set_sync_intervals(&preferences);
            app.manage(AppState {
                paths,
                database,
                search,
                accounts,
                mail: mail.clone(),
                email_ai: std::sync::Mutex::new(None),
                model_secrets,
                preferences: std::sync::Mutex::new(preferences),
                exit: desktop::exit_state(),
                quit_preparation: desktop::QuitPreparation::default(),
                todos: todo_commands::TodoRuntime::default(),
            });
            attachment_commands::cleanup_opened(&app.state::<AppState>());
            let main = app
                .config()
                .app
                .windows
                .iter()
                .find(|window| window.label == "main")
                .ok_or("Missing main window configuration")?;
            let opener_app = app.handle().clone();
            let main_window = WebviewWindowBuilder::from_config(app, main)?
                .initialization_script_for_all_frames(
                "window.addEventListener('contextmenu', event => event.preventDefault(), true);",
            );
            #[cfg(target_os = "windows")]
            let main_window = main_window
                .decorations(false)
                .initialization_script("window.__PIPIT_WINDOWS_TITLE_BAR__ = true;");
            let _main_window = main_window
                .on_new_window(move |url, _| {
                    if matches!(url.scheme(), "https" | "http" | "mailto")
                        && url.username().is_empty()
                        && url.password().is_none()
                    {
                        let _ = opener_app.opener().open_url(url.as_str(), None::<&str>);
                    }
                    NewWindowResponse::Deny
                })
                .build()?;
            #[cfg(target_os = "windows")]
            _main_window.with_webview(|webview| {
                // SAFETY: Tauri runs this callback on the UI thread that owns the controller.
                let result = unsafe {
                    webview
                        .controller()
                        .CoreWebView2()
                        .and_then(|webview| webview.Settings())
                        .and_then(|settings| settings.SetAreDefaultContextMenusEnabled(false))
                };
                if let Err(error) = result {
                    eprintln!("Could not disable browser context menus: {error}");
                }
            })?;
            #[cfg(target_os = "windows")]
            if let Err(error) = windows_titlebar::attach(&_main_window) {
                eprintln!("Could not enable the Windows snap layout button: {error}");
            }
            desktop::setup(app.handle())?;
            desktop::start_todo_reminders(app.handle());
            let _ = app.state::<AppState>().email_ai();
            tauri::async_runtime::spawn(async move {
                let _ = mail.start().await;
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_bootstrap,
            desktop::test_desktop_notification,
            save_preferences,
            email_ai_commands::get_email_ai_settings,
            email_ai_commands::save_email_ai_provider,
            email_ai_commands::delete_email_ai_provider,
            email_ai_commands::select_email_ai_model,
            email_ai_commands::select_email_ai_features,
            email_ai_commands::select_email_ai_privacy,
            email_ai_commands::save_email_ai_privacy_rules,
            email_ai_commands::restore_email_ai_digests,
            email_ai_commands::select_email_ai_scheduling,
            email_ai_commands::select_auto_digest_scope,
            email_ai_commands::resume_auto_digests,
            email_ai_commands::preview_auto_digest_scope,
            email_ai_commands::get_email_ai_digest,
            email_ai_commands::count_email_ai_digests,
            email_ai_commands::clear_email_ai_digests,
            email_ai_commands::query_email_summary,
            email_ai_commands::get_email_summary_source,
            email_ai_commands::run_email_summary,
            email_ai_commands::cancel_email_summary,
            email_ai_commands::regenerate_email_summary_item,
            email_ai_commands::generate_email_summary_overview,
            email_ai_commands::select_email_translation_service,
            email_ai_commands::save_email_translation_provider,
            email_ai_commands::test_email_translation_connection,
            email_ai_commands::retry_email_ai_cleanup,
            email_ai_commands::list_email_ai_models,
            email_ai_commands::test_email_ai_connection,
            email_ai_commands::run_email_ai,
            search_messages,
            rebuild_search,
            account_commands::list_accounts,
            account_commands::match_account_setup,
            account_commands::discover_account_servers,
            account_commands::test_account,
            account_commands::save_account,
            account_commands::list_account_aliases,
            account_commands::save_account_alias,
            account_commands::delete_account_alias,
            account_commands::begin_account_authorization,
            account_commands::cancel_account_authorization,
            account_commands::authorize_account,
            account_commands::delete_account,
            account_commands::get_account_avatar,
            account_commands::upload_account_avatar,
            account_commands::refresh_account_avatar,
            account_commands::reset_account_avatar,
            todo_commands::take_todo_activation,
            todo_commands::list_todos,
            todo_commands::count_pending_todos,
            todo_commands::save_email_todo,
            todo_commands::edit_todo,
            todo_commands::set_todo_completed,
            todo_commands::delete_todo,
            todo_commands::get_todo_source,
            mail_commands::get_folders,
            mail_commands::change_folder,
            mail_commands::get_sidebar_totals,
            mail_commands::list_messages,
            mail_commands::list_message_groups,
            mail_commands::list_selectable_messages,
            mail_commands::get_inbox_counts,
            mail_commands::search_rows,
            mail_commands::sync_mailboxes,
            mail_commands::mutate_messages,
            mail_commands::read_message,
            mail_commands::get_recipient_matches,
            mail_commands::trust_sender,
            mail_commands::export_message,
            contact_commands::suggest_contacts,
            contact_commands::list_contact_directory,
            contact_commands::get_contact_history,
            contact_commands::mark_contact_received_read,
            contact_commands::set_contact_starred,
            contact_commands::list_contact_messages,
            contact_commands::get_contact,
            contact_commands::find_contact,
            contact_commands::get_message_contact,
            contact_commands::save_message_contact,
            contact_commands::rename_contact,
            contact_commands::save_recognized_contact,
            contact_commands::cancel_contact_save,
            contact_commands::hide_recognized_contact,
            compose_commands::list_account_signatures,
            compose_commands::get_global_signature,
            compose_commands::save_global_signature,
            compose_commands::save_account_signature,
            compose_commands::list_drafts,
            compose_commands::save_draft,
            compose_commands::begin_draft_edit,
            compose_commands::accept_draft_edit,
            compose_commands::discard_draft_edit,
            compose_commands::delete_draft,
            compose_commands::finish_draft_edit,
            compose_commands::list_compose_assets,
            compose_commands::select_compose_assets,
            compose_commands::remove_compose_asset,
            compose_commands::queue_send,
            compose_commands::list_outbox,
            compose_commands::retry_outbox,
            compose_commands::edit_outbox,
            desktop::complete_quit_preparation,
            desktop::begin_quit_operation,
            draft_commands::list_draft_items,
            draft_commands::open_draft_item,
            draft_commands::get_draft_preview,
            draft_commands::delete_draft_item,
            draft_commands::resolve_draft_conflict,
            draft_commands::get_draft_mailboxes,
            attachment_commands::list_attachments,
            attachment_commands::preview_attachment,
            attachment_commands::save_attachment,
            attachment_commands::open_attachment,
            rule_commands::list_rules,
            rule_commands::save_rule,
            rule_commands::delete_rule,
            rule_commands::reorder_rules,
            rule_commands::run_rules,
        ])
        .on_window_event(desktop::window_event)
        .build(context)
        .expect("failed to start Pipit Mail")
        .run(desktop::run_event);
}
