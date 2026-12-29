use crate::{contact_commands::query_correspondence, AppState};
use pipit_core::i18n;
use pipit_core::{
    contacts::correspondence::{self, MailScope},
    error::IpcError,
    mailbox::{
        self, FolderList, GroupedMessage, InboxCounts, MailListPage, MailListRequest,
        MailListScope, MessageSummary, RecipientMatches, SelectableMessage, SidebarTotals,
    },
    reader::ReadingMessage,
    search::SearchRequest,
    sync::{FolderAction, Mutation},
    CoreError,
};
use serde::{Deserialize, Serialize};
use tauri::{http, AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;

async fn query_db<T: Send + 'static>(
    state: &AppState,
    query: impl FnOnce(&pipit_core::database::Database) -> pipit_core::Result<T> + Send + 'static,
) -> Result<T, IpcError> {
    let database = state.database.clone();
    Ok(
        tauri::async_runtime::spawn_blocking(move || query(&database))
            .await
            .map_err(|_| {
                CoreError::Internal(
                    i18n::pick(
                        "无法读取本地邮件数据，请重试",
                        "Could not read local mailbox data. Try again.",
                    )
                    .into(),
                )
            })??,
    )
}

#[tauri::command]
pub async fn get_folders(state: State<'_, AppState>) -> Result<FolderList, IpcError> {
    query_db(&state, mailbox::folders).await
}

#[tauri::command]
pub async fn change_folder(
    state: State<'_, AppState>,
    account_id: String,
    action: FolderAction,
) -> Result<(), IpcError> {
    Ok(state.mail.change_folder(&account_id, action).await?)
}

#[tauri::command]
pub async fn get_sidebar_totals(state: State<'_, AppState>) -> Result<SidebarTotals, IpcError> {
    query_db(&state, mailbox::sidebar_totals).await
}

#[tauri::command]
pub async fn list_messages(
    state: State<'_, AppState>,
    request: MailListRequest,
) -> Result<MailListPage<MessageSummary>, IpcError> {
    query_db(&state, move |db| mailbox::messages_page(db, &request)).await
}

#[tauri::command]
pub async fn list_message_groups(
    state: State<'_, AppState>,
    request: MailListRequest,
) -> Result<MailListPage<GroupedMessage>, IpcError> {
    query_db(&state, move |db| mailbox::message_groups_page(db, &request)).await
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SelectionScope {
    Mailbox(MailListScope),
    Correspondence(MailScope),
    Search(SearchRequest),
}

#[tauri::command]
pub async fn list_selectable_messages(
    state: State<'_, AppState>,
    scope: SelectionScope,
) -> Result<Vec<SelectableMessage>, IpcError> {
    Ok(match scope {
        SelectionScope::Mailbox(request) => {
            query_db(&state, move |db| mailbox::selectable_messages(db, &request)).await?
        }
        SelectionScope::Correspondence(scope) => {
            query_correspondence(&state, move |db| {
                correspondence::selectable(db, &scope, None)
            })
            .await?
        }
        SelectionScope::Search(request) => {
            let scope = request.correspondence.clone();
            let ids = state.search.matching_ids(request).await?;
            if let Some(scope) = scope {
                query_correspondence(&state, move |db| {
                    correspondence::selectable(db, &scope, Some(&ids))
                })
                .await?
            } else {
                query_db(&state, move |db| {
                    mailbox::selectable_search_messages(db, &ids)
                })
                .await?
            }
        }
    })
}

#[tauri::command]
pub async fn get_inbox_counts(
    state: State<'_, AppState>,
    folder_id: Option<String>,
) -> Result<InboxCounts, IpcError> {
    query_db(&state, move |db| {
        mailbox::inbox_counts(db, folder_id.as_deref())
    })
    .await
}

#[derive(Serialize)]
pub struct SearchRows {
    messages: Vec<MessageSummary>,
    snippets: std::collections::HashMap<String, String>,
    total: usize,
    rebuilding: bool,
    indexing_error: Option<String>,
}

#[tauri::command]
pub async fn search_rows(
    state: State<'_, AppState>,
    request: SearchRequest,
) -> Result<SearchRows, IpcError> {
    let scope = request.correspondence.clone();
    let page = state.search.query(request).await?;
    let ids = page
        .hits
        .iter()
        .map(|hit| hit.id.clone())
        .collect::<Vec<_>>();
    let messages = if let Some(scope) = scope {
        query_correspondence(&state, move |db| {
            correspondence::search_summaries(db, &scope, &ids)
        })
        .await?
    } else {
        query_db(&state, move |db| mailbox::summaries(db, &ids)).await?
    };
    let snippets = page
        .hits
        .into_iter()
        .map(|hit| (hit.id, hit.snippet))
        .collect();
    Ok(SearchRows {
        messages,
        snippets,
        total: page.total,
        rebuilding: page.rebuilding,
        indexing_error: page.indexing_error,
    })
}

#[tauri::command]
pub async fn sync_mailboxes(
    state: State<'_, AppState>,
    account_id: Option<String>,
) -> Result<(), IpcError> {
    state.accounts.retry_credential_access();
    state.mail.wake(account_id.as_deref()).await;
    Ok(())
}

#[tauri::command]
pub async fn mutate_messages(
    state: State<'_, AppState>,
    ids: Vec<String>,
    action: Mutation,
    folder_id: Option<String>,
    correspondence: Option<bool>,
) -> Result<(), IpcError> {
    if correspondence.unwrap_or(false) {
        state.mail.mutate_correspondence(&ids, &action).await?;
    } else {
        state
            .mail
            .mutate(&ids, &action, folder_id.as_deref())
            .await?;
    }
    Ok(())
}

#[tauri::command]
pub async fn read_message(
    state: State<'_, AppState>,
    id: String,
    load_images: bool,
) -> Result<ReadingMessage, IpcError> {
    let load_images = load_images
        || state
            .preferences
            .lock()
            .map_err(|_| {
                CoreError::Internal(
                    i18n::pick("设置锁不可用", "Settings are temporarily unavailable").into(),
                )
            })?
            .load_remote_images;
    let origin = if cfg!(target_os = "windows") {
        "http://pipit-cid.localhost"
    } else {
        "pipit-cid://localhost"
    };
    Ok(state.mail.read_message(&id, load_images, origin).await?)
}

#[tauri::command]
pub async fn get_recipient_matches(
    state: State<'_, AppState>,
    id: String,
) -> Result<RecipientMatches, IpcError> {
    query_db(&state, move |db| mailbox::recipient_matches(db, &id)).await
}

#[tauri::command]
pub async fn trust_sender(state: State<'_, AppState>, id: String) -> Result<(), IpcError> {
    let mail = state.mail.clone();
    Ok(
        tauri::async_runtime::spawn_blocking(move || mail.trust_sender(&id))
            .await
            .map_err(|_| {
                CoreError::Internal(
                    i18n::pick(
                        "无法更新发件人信任状态，请重试",
                        "Could not update trusted sender. Try again.",
                    )
                    .into(),
                )
            })??,
    )
}

#[tauri::command]
pub async fn export_message(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<bool, IpcError> {
    let header_id = id.clone();
    let headers = query_db(&state, move |db| mailbox::headers(db, &header_id)).await?;
    let title = safe_filename(&headers.summary.subject, "message");
    let dialog_app = app.clone();
    let Some(destination) = tauri::async_runtime::spawn_blocking(move || {
        dialog_app
            .dialog()
            .file()
            .set_file_name(format!("{title}.eml"))
            .add_filter("EML", &["eml"])
            .blocking_save_file()
    })
    .await
    .map_err(|_| {
        CoreError::Internal(i18n::pick("无法打开导出对话框", "Could not open export dialog").into())
    })?
    else {
        return Ok(false);
    };
    let destination = destination.into_path().map_err(|_| {
        CoreError::InvalidInput(i18n::pick("请选择本地文件路径", "Choose a local file path").into())
    })?;
    let mail = state.mail.clone();
    let check_id = id.clone();
    let cached = tauri::async_runtime::spawn_blocking(move || mail.cached_path(&check_id))
        .await
        .map_err(|_| {
            CoreError::Internal(
                i18n::pick(
                    "无法检查邮件缓存，请重试",
                    "Could not check message cache. Try again.",
                )
                .into(),
            )
        })?;
    let path = match cached {
        Ok(path) => path,
        Err(_) => {
            state.mail.raw_message(&id).await?;
            let mail = state.mail.clone();
            tauri::async_runtime::spawn_blocking(move || mail.cached_path(&id))
                .await
                .map_err(|_| {
                    CoreError::Internal(
                        i18n::pick(
                            "无法读取邮件缓存，请重试",
                            "Could not read message cache. Try again.",
                        )
                        .into(),
                    )
                })??
        }
    };
    let blobs = state.mail.blobs.clone();
    tauri::async_runtime::spawn_blocking(move || blobs.export_eml(&path, &destination))
        .await
        .map_err(|_| {
            CoreError::Internal(
                i18n::pick(
                    "导出邮件任务异常中断",
                    "Exporting the message was interrupted",
                )
                .into(),
            )
        })??;
    Ok(true)
}

pub fn cid_response(app: &AppHandle, request: http::Request<Vec<u8>>) -> http::Response<Vec<u8>> {
    let Ok((mime, bytes)) = (|| -> pipit_core::Result<_> {
        if request.method() != http::Method::GET {
            return Err(CoreError::NotFound(
                i18n::pick("图片不存在", "Image not found").into(),
            ));
        }
        let (id, part) = request
            .uri()
            .path()
            .trim_start_matches('/')
            .split_once('/')
            .ok_or_else(|| {
                CoreError::NotFound(i18n::pick("图片不存在", "Image not found").into())
            })?;
        if id == "attachment" {
            return app.state::<AppState>().mail.preview_cached_attachment(part);
        }
        if id == "compose" {
            return app.state::<AppState>().mail.compose_inline(part);
        }
        let part = part
            .parse::<u32>()
            .map_err(|_| CoreError::NotFound(i18n::pick("图片不存在", "Image not found").into()))?;
        app.state::<AppState>().mail.cached_inline_image(id, part)
    })() else {
        return http::Response::builder()
            .status(404)
            .body(Vec::new())
            .unwrap();
    };
    http::Response::builder()
        .header(http::header::CONTENT_TYPE, mime)
        .header("X-Content-Type-Options", "nosniff")
        .header("Content-Security-Policy", "default-src 'none'")
        .header("Cache-Control", "private, max-age=300")
        .body(bytes)
        .unwrap_or_else(|_| http::Response::new(Vec::new()))
}

pub(crate) fn safe_filename(name: &str, fallback: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|ch| {
            if ch.is_control() || ['<', '>', ':', '"', '/', '\\', '|', '?', '*'].contains(&ch) {
                '_'
            } else {
                ch
            }
        })
        .take(100)
        .collect();
    let cleaned = cleaned.trim_matches(|ch: char| ch.is_whitespace() || ch == '.');
    let stem = cleaned
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit())
    {
        return format!("_{cleaned}");
    }
    if cleaned.is_empty() {
        fallback.into()
    } else {
        cleaned.into()
    }
}
