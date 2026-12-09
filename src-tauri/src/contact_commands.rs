use crate::AppState;
use pipit_core::i18n;
use pipit_core::{
    contacts::{
        self,
        correspondence::{self, ContactHistory, DirectoryPage, DirectoryQuery, MailScope},
        Contact, MessageContact, SuggestionQuery, Suggestions,
    },
    database::Database,
    error::IpcError,
    events::CoreEvent,
    mailbox::MessageSummary,
    CoreError,
};
use std::collections::BTreeSet;
use tauri::State;

pub(crate) async fn query_correspondence<T: Send + 'static>(
    state: &AppState,
    query: impl FnOnce(&Database) -> pipit_core::Result<T> + Send + 'static,
) -> Result<T, IpcError> {
    let database = state.database.clone();
    Ok(
        tauri::async_runtime::spawn_blocking(move || query(&database))
            .await
            .map_err(|_| {
                CoreError::Internal(
                    i18n::pick(
                        "无法处理联系人往来，请重试",
                        "Could not process contact correspondence. Try again.",
                    )
                    .into(),
                )
            })??,
    )
}

#[tauri::command]
pub async fn list_contact_directory(
    state: State<'_, AppState>,
    request: DirectoryQuery,
) -> Result<DirectoryPage, IpcError> {
    query_correspondence(&state, move |db| correspondence::directory(db, &request)).await
}

#[tauri::command]
pub async fn get_contact_history(
    state: State<'_, AppState>,
    contact_id: String,
) -> Result<ContactHistory, IpcError> {
    query_correspondence(&state, move |db| correspondence::history(db, &contact_id)).await
}

#[tauri::command]
pub async fn mark_contact_received_read(
    state: State<'_, AppState>,
    contact_id: String,
) -> Result<(), IpcError> {
    let accounts = query_correspondence(&state, move |db| {
        correspondence::mark_received_read(db, &contact_id)
    })
    .await?;
    publish_contact_flags(&state, accounts).await;
    Ok(())
}

#[tauri::command]
pub async fn set_contact_starred(
    state: State<'_, AppState>,
    contact_id: String,
    starred: bool,
) -> Result<(), IpcError> {
    let accounts = query_correspondence(&state, move |db| {
        correspondence::set_starred(db, &contact_id, starred)
    })
    .await?;
    publish_contact_flags(&state, accounts).await;
    Ok(())
}

async fn publish_contact_flags(state: &AppState, accounts: BTreeSet<String>) {
    state.mail.emit(CoreEvent::ContactsChanged);
    for account in accounts {
        state.mail.changed(&account);
        state.mail.wake(Some(&account)).await;
    }
}

#[tauri::command]
pub async fn list_contact_messages(
    state: State<'_, AppState>,
    scope: MailScope,
    offset: usize,
    limit: usize,
) -> Result<Vec<MessageSummary>, IpcError> {
    query_correspondence(&state, move |db| {
        correspondence::messages(db, &scope, offset, limit)
    })
    .await
}

#[tauri::command]
pub async fn suggest_contacts(
    state: State<'_, AppState>,
    request: SuggestionQuery,
) -> Result<Suggestions, IpcError> {
    query_correspondence(&state, move |db| contacts::suggest(db, &request)).await
}

#[tauri::command]
pub fn get_contact(state: State<'_, AppState>, id: String) -> Result<Contact, IpcError> {
    Ok(contacts::get(&state.database, &id)?)
}

#[tauri::command]
pub fn find_contact(
    state: State<'_, AppState>,
    email: String,
) -> Result<Option<Contact>, IpcError> {
    Ok(contacts::find(&state.database, &email)?)
}

#[tauri::command]
pub fn get_message_contact(
    state: State<'_, AppState>,
    message_id: String,
) -> Result<Option<MessageContact>, IpcError> {
    Ok(contacts::message_sender(&state.database, &message_id)?)
}

#[tauri::command]
pub fn save_message_contact(
    state: State<'_, AppState>,
    message_id: String,
    display_name: String,
) -> Result<Contact, IpcError> {
    let contact = contacts::save_message_sender(&state.database, &message_id, &display_name)?;
    state.mail.emit(CoreEvent::ContactsChanged);
    Ok(contact)
}

#[tauri::command]
pub fn rename_contact(
    state: State<'_, AppState>,
    id: String,
    display_name: String,
) -> Result<Contact, IpcError> {
    let contact = contacts::rename(&state.database, &id, &display_name)?;
    state.mail.emit(CoreEvent::ContactsChanged);
    Ok(contact)
}

#[tauri::command]
pub fn save_recognized_contact(
    state: State<'_, AppState>,
    id: String,
    display_name: String,
) -> Result<Contact, IpcError> {
    let contact = contacts::save_recognized(&state.database, &id, &display_name)?;
    state.mail.emit(CoreEvent::ContactsChanged);
    Ok(contact)
}

#[tauri::command]
pub fn cancel_contact_save(state: State<'_, AppState>, id: String) -> Result<(), IpcError> {
    contacts::cancel_save(&state.database, &id)?;
    state.mail.emit(CoreEvent::ContactsChanged);
    Ok(())
}

#[tauri::command]
pub fn hide_recognized_contact(state: State<'_, AppState>, id: String) -> Result<(), IpcError> {
    contacts::hide(&state.database, &id)?;
    state.mail.emit(CoreEvent::ContactsChanged);
    Ok(())
}
