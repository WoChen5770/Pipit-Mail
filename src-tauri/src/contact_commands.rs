use crate::AppState;
use pipit_core::{
    contacts::{self, Contact, ContactPage, ContactQuery, MessageContact},
    error::IpcError,
    events::CoreEvent,
};
use tauri::State;

#[tauri::command]
pub fn list_contacts(
    state: State<'_, AppState>,
    request: ContactQuery,
) -> Result<ContactPage, IpcError> {
    Ok(contacts::search(&state.database, &request)?)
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
pub fn remove_contact(state: State<'_, AppState>, id: String) -> Result<(), IpcError> {
    contacts::remove(&state.database, &id)?;
    state.mail.emit(CoreEvent::ContactsChanged);
    Ok(())
}
