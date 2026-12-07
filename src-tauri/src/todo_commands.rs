use crate::AppState;
use pipit_core::{
    error::IpcError,
    events::{CoreEvent, EVENT_NAME},
    todos::{self, Todo, TodoFields, TodoSource},
};
use std::{
    sync::{atomic::AtomicBool, Arc, Mutex as SyncMutex},
    time::{SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Emitter, State};
use tokio::sync::Mutex;

#[derive(Default)]
pub(crate) struct TodoRuntime {
    pub(crate) submission: Mutex<()>,
    pub(crate) wake: Arc<crate::desktop::TodoWake>,
    pub(crate) stopping: AtomicBool,
    pub(crate) activation: SyncMutex<Option<String>>,
}

pub(crate) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |value| value.as_secs() as i64)
}

impl TodoRuntime {
    fn changed(&self, app: &AppHandle) {
        self.wake.changed.notify_one();
        let _ = app.emit(EVENT_NAME, CoreEvent::TodosChanged);
    }
}

#[tauri::command]
pub fn take_todo_activation(state: State<'_, AppState>) -> Option<String> {
    state.todos.activation.lock().ok()?.take()
}

#[tauri::command]
pub fn list_todos(state: State<'_, AppState>) -> Result<Vec<Todo>, IpcError> {
    Ok(todos::list(&state.database)?)
}

#[tauri::command]
pub fn count_pending_todos(state: State<'_, AppState>) -> Result<i64, IpcError> {
    Ok(todos::count_pending(&state.database)?)
}

#[tauri::command]
pub async fn save_email_todo(
    app: AppHandle,
    state: State<'_, AppState>,
    message_id: String,
    fields: TodoFields,
) -> Result<String, IpcError> {
    let _submission = state.todos.submission.lock().await;
    let id = todos::save_for_message(&state.database, &message_id, &fields, now())?;
    state.todos.changed(&app);
    Ok(id)
}

#[tauri::command]
pub async fn edit_todo(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    fields: TodoFields,
) -> Result<(), IpcError> {
    let _submission = state.todos.submission.lock().await;
    todos::edit(&state.database, &id, &fields, now())?;
    state.todos.changed(&app);
    Ok(())
}

#[tauri::command]
pub async fn set_todo_completed(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    completed: bool,
) -> Result<(), IpcError> {
    let _submission = state.todos.submission.lock().await;
    todos::set_completed(&state.database, &id, completed, now())?;
    state.todos.changed(&app);
    Ok(())
}

#[tauri::command]
pub async fn delete_todo(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), IpcError> {
    let _submission = state.todos.submission.lock().await;
    todos::delete(&state.database, &id)?;
    state.todos.changed(&app);
    Ok(())
}

#[tauri::command]
pub fn get_todo_source(
    state: State<'_, AppState>,
    id: String,
) -> Result<Option<TodoSource>, IpcError> {
    Ok(todos::source(&state.database, &id)?)
}
