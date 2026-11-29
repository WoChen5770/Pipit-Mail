use crate::AppState;
use pipit_core::{
    error::IpcError,
    rules::{self, Rule, RunResult},
};
use tauri::State;

#[tauri::command]
pub fn list_rules(state: State<'_, AppState>) -> Result<Vec<Rule>, IpcError> {
    Ok(rules::list(&state.database)?)
}

#[tauri::command]
pub fn save_rule(state: State<'_, AppState>, rule: Rule) -> Result<Rule, IpcError> {
    Ok(rules::save(&state.database, rule)?)
}

#[tauri::command]
pub fn delete_rule(state: State<'_, AppState>, id: String) -> Result<(), IpcError> {
    Ok(rules::delete(&state.database, &id)?)
}

#[tauri::command]
pub fn reorder_rules(state: State<'_, AppState>, ids: Vec<String>) -> Result<(), IpcError> {
    Ok(rules::reorder(&state.database, &ids)?)
}

#[tauri::command]
pub async fn run_rules(
    state: State<'_, AppState>,
    folder_id: String,
) -> Result<RunResult, IpcError> {
    Ok(state.mail.run_rules(&folder_id).await?)
}
