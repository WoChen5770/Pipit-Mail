use pipit_core::{error::IpcError, i18n, CoreError};
use reqwest::{
    header::{HeaderValue, ACCEPT, USER_AGENT},
    redirect::Policy,
};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    fs,
    future::Future,
    io::Write,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::sync::{watch, Notify};

pub const UPDATE_STATE_EVENT: &str = "pipit:update-state";
const GITHUB_RELEASE_API: &str =
    "https://api.github.com/repos/WoChen5770/Pipit-Mail/releases/latest";
const RELEASE_TAG_PATH: &str = "/WoChen5770/Pipit-Mail/releases/tag/";
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const MAX_RELEASE_NOTES_BYTES: usize = 32 * 1024;
const MAX_TIMESTAMP_BYTES: usize = 64;
const MAX_STATE_FILE_BYTES: u64 = 256 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const STARTUP_CHECK_DELAY: Duration = Duration::from_secs(8);
const AUTO_CHECK_INTERVAL_SECS: i64 = 24 * 60 * 60;
const UPDATE_STATE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckTrigger {
    Automatic,
    Manual,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateRelease {
    pub version: String,
    pub published_at: Option<String>,
    pub notes: String,
    pub release_url: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateDetectionState {
    pub current_version: String,
    pub auto_check_updates: bool,
    pub auto_download_updates: bool,
    pub checking: bool,
    pub last_checked_at: Option<i64>,
    pub release: Option<UpdateRelease>,
    pub update_available: bool,
    pub has_unseen_update: bool,
    pub error: Option<String>,
    pub download: UpdateDownloadState,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum UpdateDownloadPhase {
    #[default]
    Idle,
    Downloading,
    Verifying,
    Ready,
    Installing,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct UpdateDownloadState {
    pub phase: UpdateDownloadPhase,
    pub version: Option<String>,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    body: Option<String>,
    html_url: String,
    #[serde(default)]
    published_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RemoteRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    body: Option<String>,
    html_url: String,
    published_at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FetchError {
    Network,
    Http(u16),
    ResponseTooLarge,
    InvalidResponse,
}

type FetchFuture<'a> = Pin<Box<dyn Future<Output = Result<RemoteRelease, FetchError>> + Send + 'a>>;

trait ReleaseFetcher: Send + Sync {
    fn fetch(&self) -> FetchFuture<'_>;
}

struct GithubReleaseFetcher {
    client: reqwest::Client,
    user_agent: HeaderValue,
}

impl GithubReleaseFetcher {
    fn new() -> Self {
        let client = reqwest::Client::builder()
            .redirect(Policy::none())
            .timeout(REQUEST_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let user_agent = HeaderValue::from_str(&format!("PipitMail/{}", env!("CARGO_PKG_VERSION")))
            .unwrap_or_else(|_| HeaderValue::from_static("PipitMail"));
        Self { client, user_agent }
    }

    async fn fetch_inner(&self) -> Result<RemoteRelease, FetchError> {
        let response = self
            .client
            .get(GITHUB_RELEASE_API)
            .header(USER_AGENT, self.user_agent.clone())
            .header(ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|_| FetchError::Network)?;
        if !response.status().is_success() {
            return Err(FetchError::Http(response.status().as_u16()));
        }
        if response
            .content_length()
            .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
        {
            return Err(FetchError::ResponseTooLarge);
        }
        let mut body = Vec::new();
        let mut response = response;
        while let Some(chunk) = response.chunk().await.map_err(|_| FetchError::Network)? {
            if body.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                return Err(FetchError::ResponseTooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        let release: GithubRelease =
            serde_json::from_slice(&body).map_err(|_| FetchError::InvalidResponse)?;
        Ok(RemoteRelease {
            tag_name: release.tag_name,
            draft: release.draft,
            prerelease: release.prerelease,
            body: release.body,
            html_url: release.html_url,
            published_at: release.published_at,
        })
    }
}

impl ReleaseFetcher for GithubReleaseFetcher {
    fn fetch(&self) -> FetchFuture<'_> {
        Box::pin(self.fetch_inner())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DownloadProgressEvent {
    Chunk { downloaded: u64, total: Option<u64> },
    Verifying,
}

type DownloadProgressHandler = Arc<dyn Fn(DownloadProgressEvent) + Send + Sync>;
type PreparedUpdateFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Arc<dyn PreparedUpdate>, String>> + Send + 'a>>;

trait PreparedUpdate: Send + Sync {
    fn size_bytes(&self) -> u64;
    fn install(&self, restart_after_install: bool) -> Result<(), String>;
}

trait UpdateDownloader: Send + Sync {
    fn download<'a>(
        &'a self,
        version: &'a str,
        progress: DownloadProgressHandler,
    ) -> PreparedUpdateFuture<'a>;
}

struct PluginPreparedUpdate {
    update: Update,
    bytes: Vec<u8>,
}

impl PreparedUpdate for PluginPreparedUpdate {
    fn size_bytes(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn install(&self, restart_after_install: bool) -> Result<(), String> {
        self.update
            .clone()
            .restart_after_install(restart_after_install)
            .install(&self.bytes)
            .map_err(|error| {
                eprintln!("Could not launch update installer: {error}");
                install_failure_message()
            })
    }
}

struct PluginUpdateDownloader {
    app: AppHandle,
}

impl PluginUpdateDownloader {
    fn new(app: AppHandle) -> Self {
        Self { app }
    }

    async fn download_inner(
        &self,
        release_version: &str,
        progress: DownloadProgressHandler,
    ) -> Result<Arc<dyn PreparedUpdate>, String> {
        let builder = self.app.updater_builder().configure_client(|client| {
            client
                .connect_timeout(Duration::from_secs(15))
                .read_timeout(Duration::from_secs(60))
        });
        #[cfg(target_os = "windows")]
        let builder = {
            let database = self.app.state::<crate::AppState>().database.clone();
            builder.on_before_exit(move || {
                if let Err(error) = database.checkpoint() {
                    eprintln!(
                        "Could not checkpoint the database before applying an update: {error}"
                    );
                }
            })
        };
        let updater = builder.build().map_err(|error| {
            eprintln!("Could not initialize the update downloader: {error}");
            download_failure_message()
        })?;
        let Some(update) = updater.check().await.map_err(|error| {
            eprintln!("Could not read the signed update manifest: {error}");
            download_failure_message()
        })?
        else {
            return Err(update_not_ready_message());
        };
        let Some(announced) = stable_version(&update.version) else {
            return Err(update_not_ready_message());
        };
        let Some(expected) = stable_version(release_version) else {
            return Err(update_not_ready_message());
        };
        if announced != expected {
            return Err(update_version_mismatch_message());
        }

        let progress_chunk = progress.clone();
        let progress_finish = progress;
        let mut downloaded = 0u64;
        let mut known_total = None;
        let bytes = update
            .download(
                move |chunk_length, content_length| {
                    downloaded = downloaded.saturating_add(chunk_length as u64);
                    if content_length.is_some() {
                        known_total = content_length;
                    }
                    progress_chunk(DownloadProgressEvent::Chunk {
                        downloaded,
                        total: known_total,
                    });
                },
                move || progress_finish(DownloadProgressEvent::Verifying),
            )
            .await
            .map_err(|error| {
                eprintln!("Could not verify or download the update package: {error}");
                download_failure_message()
            })?;
        Ok(Arc::new(PluginPreparedUpdate { update, bytes }))
    }
}

impl UpdateDownloader for PluginUpdateDownloader {
    fn download<'a>(
        &'a self,
        version: &'a str,
        progress: DownloadProgressHandler,
    ) -> PreparedUpdateFuture<'a> {
        Box::pin(async move { self.download_inner(version, progress).await })
    }
}

struct UnavailableUpdateDownloader;

impl UpdateDownloader for UnavailableUpdateDownloader {
    fn download<'a>(
        &'a self,
        _version: &'a str,
        _progress: DownloadProgressHandler,
    ) -> PreparedUpdateFuture<'a> {
        Box::pin(async { Err(download_failure_message()) })
    }
}

fn stable_version(raw: &str) -> Option<Version> {
    let trimmed = raw.strip_prefix('v').unwrap_or(raw);
    let version = Version::parse(trimmed).ok()?;
    version.pre.is_empty().then_some(version)
}

fn official_release_url(raw: &str, version: &Version) -> bool {
    let Ok(url) = reqwest::Url::parse(raw) else {
        return false;
    };
    if url.scheme() != "https"
        || url.host_str() != Some("github.com")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return false;
    }
    let path = url.path();
    path == format!("{RELEASE_TAG_PATH}{version}")
        || path == format!("{RELEASE_TAG_PATH}v{version}")
}

fn truncate_utf8(raw: &str, max_bytes: usize, suffix: &str) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    if normalized.len() <= max_bytes {
        return normalized;
    }
    let mut end = max_bytes.saturating_sub(suffix.len());
    while end > 0 && !normalized.is_char_boundary(end) {
        end -= 1;
    }
    let mut result = normalized[..end].to_string();
    result.push_str(suffix);
    result
}

fn bounded_notes(raw: &str) -> String {
    truncate_utf8(raw, MAX_RELEASE_NOTES_BYTES, "\n…")
}

fn bounded_timestamp(raw: &str) -> Option<String> {
    let value = raw.trim();
    if value.is_empty() {
        return None;
    }
    Some(truncate_utf8(value, MAX_TIMESTAMP_BYTES, "…"))
}

fn evaluate_release(
    current: &Version,
    remote: &RemoteRelease,
) -> Result<Option<UpdateRelease>, FetchError> {
    if remote.draft || remote.prerelease {
        return Ok(None);
    }
    let Some(version) = stable_version(&remote.tag_name) else {
        return Ok(None);
    };
    if version.cmp_precedence(current) != Ordering::Greater {
        return Ok(None);
    }
    if !official_release_url(&remote.html_url, &version) {
        return Err(FetchError::InvalidResponse);
    }
    Ok(Some(UpdateRelease {
        version: version.to_string(),
        published_at: remote.published_at.as_deref().and_then(bounded_timestamp),
        notes: bounded_notes(remote.body.as_deref().unwrap_or("")),
        release_url: remote.html_url.trim().to_string(),
    }))
}

fn fetch_error_message(error: FetchError) -> String {
    let _ = error;
    i18n::pick(
        "无法检查更新，请稍后重试",
        "Could not check for updates. Try again later.",
    )
    .into()
}

fn download_failure_message() -> String {
    i18n::pick(
        "下载或验证更新失败，请检查网络后重试。",
        "Could not download or verify the update. Check your connection and try again.",
    )
    .into()
}

fn update_not_ready_message() -> String {
    i18n::pick(
        "这个版本的签名更新包尚未就绪，请稍后重试。",
        "A signed update package is not available for this release yet. Try again later.",
    )
    .into()
}

fn update_version_mismatch_message() -> String {
    i18n::pick(
        "最新签名更新与当前检测到的版本不一致，请重新检查更新。",
        "The signed update does not match the detected version. Check for updates again.",
    )
    .into()
}

fn install_failure_message() -> String {
    i18n::pick(
        "无法启动更新安装程序，请稍后重试。",
        "Could not start the update installer. Try again later.",
    )
    .into()
}

fn update_not_downloaded_message() -> String {
    i18n::pick(
        "更新尚未下载完成。",
        "The update has not finished downloading.",
    )
    .into()
}

fn storage_error() -> IpcError {
    IpcError::from(CoreError::Storage(
        i18n::pick("无法保存更新状态", "Could not save update status").into(),
    ))
}

fn invalid_version_error() -> IpcError {
    IpcError::from(CoreError::InvalidInput(
        i18n::pick("更新版本无效", "Invalid update version").into(),
    ))
}

fn default_schema_version() -> u32 {
    UPDATE_STATE_SCHEMA_VERSION
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
struct PersistedUpdateState {
    #[serde(default = "default_schema_version")]
    schema_version: u32,
    last_attempt_at: Option<i64>,
    last_checked_at: Option<i64>,
    last_seen_version: Option<String>,
    release: Option<UpdateRelease>,
}

impl Default for PersistedUpdateState {
    fn default() -> Self {
        Self {
            schema_version: UPDATE_STATE_SCHEMA_VERSION,
            last_attempt_at: None,
            last_checked_at: None,
            last_seen_version: None,
            release: None,
        }
    }
}

impl PersistedUpdateState {
    fn sanitize(mut self, current: &Version) -> Self {
        if self.schema_version != UPDATE_STATE_SCHEMA_VERSION {
            return Self::default();
        }
        self.last_checked_at = self.last_checked_at.filter(|value| *value >= 0);
        self.last_attempt_at = self
            .last_attempt_at
            .filter(|value| *value >= 0)
            .or(self.last_checked_at);
        self.last_seen_version = self
            .last_seen_version
            .as_deref()
            .and_then(stable_version)
            .map(|version| version.to_string());
        self.release = self.release.and_then(|mut release| {
            let version = stable_version(&release.version)?;
            if version.cmp_precedence(current) != Ordering::Greater
                || !official_release_url(&release.release_url, &version)
            {
                return None;
            }
            release.version = version.to_string();
            release.notes = bounded_notes(&release.notes);
            release.published_at = release.published_at.as_deref().and_then(bounded_timestamp);
            Some(release)
        });
        self
    }
}

struct UpdateStateStore {
    path: PathBuf,
}

impl UpdateStateStore {
    fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn load(&self, current: &Version) -> PersistedUpdateState {
        let Ok(metadata) = fs::metadata(&self.path) else {
            return PersistedUpdateState::default();
        };
        if metadata.len() > MAX_STATE_FILE_BYTES {
            return PersistedUpdateState::default();
        }
        let Ok(data) = fs::read(&self.path) else {
            return PersistedUpdateState::default();
        };
        serde_json::from_slice::<PersistedUpdateState>(&data)
            .map(|state| state.sanitize(current))
            .unwrap_or_default()
    }

    fn save(&self, state: &PersistedUpdateState) -> std::io::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let data = serde_json::to_vec_pretty(state)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        let temp = self
            .path
            .with_file_name(format!(".update-state.{}.tmp", uuid::Uuid::new_v4()));
        let write_result = (|| -> std::io::Result<()> {
            let mut options = fs::OpenOptions::new();
            options.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&temp)?;
            file.write_all(&data)?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(error) = write_result {
            let _ = fs::remove_file(&temp);
            return Err(error);
        }
        if let Err(error) = fs::rename(&temp, &self.path) {
            let _ = fs::remove_file(&temp);
            return Err(error);
        }
        Ok(())
    }
}

trait Clock: Send + Sync {
    fn now_unix(&self) -> i64;
}

struct SystemClock;

impl Clock for SystemClock {
    fn now_unix(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_secs() as i64)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FlightState {
    Running,
    Finished(Result<(), String>),
}

#[derive(Clone)]
struct Flight {
    id: u64,
    receiver: watch::Receiver<FlightState>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DownloadFlightState {
    Running,
    Finished(Result<(), String>),
}

#[derive(Clone)]
struct DownloadFlight {
    id: u64,
    version: Version,
    receiver: watch::Receiver<DownloadFlightState>,
    sender: watch::Sender<DownloadFlightState>,
}

struct DownloadRuntime {
    generation: u64,
    phase: UpdateDownloadPhase,
    version: Option<Version>,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
    error: Option<String>,
    prepared: Option<Arc<dyn PreparedUpdate>>,
    flight: Option<DownloadFlight>,
    flight_sequence: u64,
    auto_download_attempted_for: Option<Version>,
    applied: bool,
    last_progress_emit: Option<Instant>,
}

impl Default for DownloadRuntime {
    fn default() -> Self {
        Self {
            generation: 0,
            phase: UpdateDownloadPhase::Idle,
            version: None,
            downloaded_bytes: 0,
            total_bytes: None,
            error: None,
            prepared: None,
            flight: None,
            flight_sequence: 0,
            auto_download_attempted_for: None,
            applied: false,
            last_progress_emit: None,
        }
    }
}

struct RuntimeState {
    auto_check_updates: bool,
    auto_download_updates: bool,
    checking: bool,
    error: Option<String>,
    last_attempt_at: Option<i64>,
    last_checked_at: Option<i64>,
    last_seen_version: Option<Version>,
    release: Option<UpdateRelease>,
    flight: Option<Flight>,
    flight_sequence: u64,
    download: DownloadRuntime,
}

struct Inner {
    current_version: Version,
    store: UpdateStateStore,
    fetcher: Arc<dyn ReleaseFetcher>,
    downloader: Arc<dyn UpdateDownloader>,
    clock: Arc<dyn Clock>,
    runtime: Mutex<RuntimeState>,
    app: Option<AppHandle>,
    auto_changed: Notify,
}

#[derive(Clone)]
pub struct UpdateDetection {
    inner: Arc<Inner>,
}

impl UpdateDetection {
    pub fn new(
        root: impl AsRef<Path>,
        auto_check_updates: bool,
        auto_download_updates: bool,
        app: Option<AppHandle>,
    ) -> Self {
        let current_version = Version::parse(env!("CARGO_PKG_VERSION"))
            .expect("application package version must be valid SemVer");
        let downloader: Arc<dyn UpdateDownloader> = app
            .clone()
            .map(|app| Arc::new(PluginUpdateDownloader::new(app)) as Arc<dyn UpdateDownloader>)
            .unwrap_or_else(|| Arc::new(UnavailableUpdateDownloader));
        Self::with_update_dependencies(
            root.as_ref(),
            auto_check_updates,
            auto_download_updates,
            current_version,
            Arc::new(SystemClock),
            Arc::new(GithubReleaseFetcher::new()),
            downloader,
            app,
        )
    }

    #[cfg(test)]
    fn with_dependencies(
        root: &Path,
        auto_check_updates: bool,
        current_version: Version,
        clock: Arc<dyn Clock>,
        fetcher: Arc<dyn ReleaseFetcher>,
        app: Option<AppHandle>,
    ) -> Self {
        Self::with_update_dependencies(
            root,
            auto_check_updates,
            false,
            current_version,
            clock,
            fetcher,
            Arc::new(UnavailableUpdateDownloader),
            app,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn with_update_dependencies(
        root: &Path,
        auto_check_updates: bool,
        auto_download_updates: bool,
        current_version: Version,
        clock: Arc<dyn Clock>,
        fetcher: Arc<dyn ReleaseFetcher>,
        downloader: Arc<dyn UpdateDownloader>,
        app: Option<AppHandle>,
    ) -> Self {
        let store = UpdateStateStore::new(root.join("update-state.json"));
        let persisted = store.load(&current_version);
        Self {
            inner: Arc::new(Inner {
                current_version,
                store,
                fetcher,
                downloader,
                clock,
                runtime: Mutex::new(RuntimeState {
                    auto_check_updates,
                    auto_download_updates,
                    checking: false,
                    error: None,
                    last_attempt_at: persisted.last_attempt_at,
                    last_checked_at: persisted.last_checked_at,
                    last_seen_version: persisted
                        .last_seen_version
                        .as_deref()
                        .and_then(stable_version),
                    release: persisted.release,
                    flight: None,
                    flight_sequence: 0,
                    download: DownloadRuntime::default(),
                }),
                app,
                auto_changed: Notify::new(),
            }),
        }
    }

    fn locked(&self) -> MutexGuard<'_, RuntimeState> {
        self.inner
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn state_from(&self, runtime: &RuntimeState) -> UpdateDetectionState {
        let has_unseen_update = runtime.release.as_ref().is_some_and(|release| {
            Version::parse(&release.version).is_ok_and(|latest| {
                runtime
                    .last_seen_version
                    .as_ref()
                    .is_none_or(|seen| latest.cmp_precedence(seen) == Ordering::Greater)
            })
        });
        UpdateDetectionState {
            current_version: self.inner.current_version.to_string(),
            auto_check_updates: runtime.auto_check_updates,
            auto_download_updates: runtime.auto_download_updates,
            checking: runtime.checking,
            last_checked_at: runtime.last_checked_at,
            update_available: runtime.release.is_some(),
            release: runtime.release.clone(),
            has_unseen_update,
            error: runtime.error.clone(),
            download: UpdateDownloadState {
                phase: runtime.download.phase,
                version: runtime.download.version.as_ref().map(ToString::to_string),
                downloaded_bytes: runtime.download.downloaded_bytes,
                total_bytes: runtime.download.total_bytes,
                error: runtime.download.error.clone(),
            },
        }
    }

    pub fn state(&self) -> UpdateDetectionState {
        let runtime = self.locked();
        self.state_from(&runtime)
    }

    fn persisted_from(&self, runtime: &RuntimeState) -> PersistedUpdateState {
        PersistedUpdateState {
            schema_version: UPDATE_STATE_SCHEMA_VERSION,
            last_attempt_at: runtime.last_attempt_at,
            last_checked_at: runtime.last_checked_at,
            last_seen_version: runtime.last_seen_version.as_ref().map(ToString::to_string),
            release: runtime.release.clone(),
        }
    }

    fn emit_state(&self) {
        if let Some(app) = &self.inner.app {
            let _ = app.emit(UPDATE_STATE_EVENT, self.state());
        }
    }

    pub fn set_preferences(&self, auto_check_updates: bool, auto_download_updates: bool) {
        let (changed, auto_check_changed, download_enabled) = {
            let mut runtime = self.locked();
            let auto_check_changed = runtime.auto_check_updates != auto_check_updates;
            let auto_download_changed = runtime.auto_download_updates != auto_download_updates;
            runtime.auto_check_updates = auto_check_updates;
            runtime.auto_download_updates = auto_download_updates;
            if auto_download_changed && auto_download_updates {
                runtime.download.auto_download_attempted_for = None;
            }
            (
                auto_check_changed || auto_download_changed,
                auto_check_changed,
                auto_download_updates,
            )
        };
        if !changed {
            return;
        }
        if auto_check_changed {
            self.inner.auto_changed.notify_one();
        }
        self.emit_state();
        if download_enabled {
            self.maybe_start_auto_download();
        }
    }

    pub fn mark_seen(&self, raw_version: &str) -> Result<UpdateDetectionState, IpcError> {
        let Some(version) = stable_version(raw_version) else {
            return Err(invalid_version_error());
        };
        let mut runtime = self.locked();
        let Some(release) = runtime.release.as_ref() else {
            return Ok(self.state_from(&runtime));
        };
        let Ok(release_version) = Version::parse(&release.version) else {
            return Ok(self.state_from(&runtime));
        };
        if release_version != version
            || runtime
                .last_seen_version
                .as_ref()
                .is_some_and(|seen| seen.cmp_precedence(&version) != Ordering::Less)
        {
            return Ok(self.state_from(&runtime));
        }
        let previous = runtime.last_seen_version.replace(version);
        let persisted = self.persisted_from(&runtime);
        if self.inner.store.save(&persisted).is_err() {
            runtime.last_seen_version = previous;
            return Err(storage_error());
        }
        let state = self.state_from(&runtime);
        drop(runtime);
        self.emit_state();
        Ok(state)
    }

    fn reset_download(runtime: &mut RuntimeState) {
        runtime.download.generation = runtime.download.generation.wrapping_add(1);
        if let Some(flight) = runtime.download.flight.take() {
            let _ = flight
                .sender
                .send_replace(DownloadFlightState::Finished(Err(
                    download_failure_message(),
                )));
        }
        runtime.download.phase = UpdateDownloadPhase::Idle;
        runtime.download.version = None;
        runtime.download.downloaded_bytes = 0;
        runtime.download.total_bytes = None;
        runtime.download.error = None;
        runtime.download.prepared = None;
        runtime.download.auto_download_attempted_for = None;
        runtime.download.applied = false;
        runtime.download.last_progress_emit = None;
    }

    pub fn maybe_start_auto_download(&self) {
        let should_start = {
            let mut runtime = self.locked();
            if !runtime.auto_download_updates {
                return;
            }
            let Some(version) = runtime
                .release
                .as_ref()
                .and_then(|release| stable_version(&release.version))
            else {
                return;
            };
            if matches!(
                runtime.download.phase,
                UpdateDownloadPhase::Downloading
                    | UpdateDownloadPhase::Verifying
                    | UpdateDownloadPhase::Ready
                    | UpdateDownloadPhase::Installing
            ) {
                return;
            }
            if runtime.download.auto_download_attempted_for.as_ref() == Some(&version) {
                return;
            }
            runtime.download.auto_download_attempted_for = Some(version);
            true
        };
        if should_start {
            let update = self.clone();
            tauri::async_runtime::spawn(async move {
                let _ = update.download_update().await;
            });
        }
    }

    #[cfg(not(target_os = "windows"))]
    fn start_auto_apply(&self) {
        let update = self.clone();
        tauri::async_runtime::spawn(async move {
            update.apply_downloaded_update().await;
        });
    }

    #[cfg(not(target_os = "windows"))]
    async fn apply_downloaded_update(&self) {
        let (prepared, generation, version) = {
            let runtime = self.locked();
            if runtime.download.phase != UpdateDownloadPhase::Installing {
                return;
            }
            let Some(prepared) = runtime.download.prepared.clone() else {
                return;
            };
            let Some(version) = runtime.download.version.clone() else {
                return;
            };
            (prepared, runtime.download.generation, version)
        };
        let result = prepared.install(false);
        let restart_download = {
            let mut runtime = self.locked();
            if runtime.download.generation != generation
                || runtime.download.phase != UpdateDownloadPhase::Installing
                || runtime.download.version.as_ref() != Some(&version)
            {
                return;
            }
            let mut restart_download = false;
            match result {
                Ok(()) => {
                    runtime.download.phase = UpdateDownloadPhase::Ready;
                    runtime.download.applied = true;
                    runtime.download.error = None;
                    let release_version = runtime
                        .release
                        .as_ref()
                        .and_then(|release| stable_version(&release.version));
                    if runtime.download.version != release_version {
                        Self::reset_download(&mut runtime);
                        restart_download = true;
                    }
                }
                Err(message) => {
                    runtime.download.phase = UpdateDownloadPhase::Ready;
                    runtime.download.applied = false;
                    runtime.download.error = Some(message);
                }
            }
            restart_download
        };
        self.emit_state();
        if restart_download {
            self.maybe_start_auto_download();
        }
    }

    pub async fn download_update(&self) -> Result<UpdateDetectionState, IpcError> {
        enum Role {
            Leader {
                sender: watch::Sender<DownloadFlightState>,
                flight_id: u64,
                version: Version,
                generation: u64,
            },
            Follower {
                receiver: watch::Receiver<DownloadFlightState>,
            },
        }

        let role = {
            let mut runtime = self.locked();
            let Some(version) = runtime
                .release
                .as_ref()
                .and_then(|release| stable_version(&release.version))
            else {
                return Ok(self.state_from(&runtime));
            };
            if runtime.download.phase == UpdateDownloadPhase::Installing {
                return Ok(self.state_from(&runtime));
            }
            if runtime.download.phase == UpdateDownloadPhase::Ready
                && runtime.download.version.as_ref() == Some(&version)
                && runtime.download.prepared.is_some()
            {
                return Ok(self.state_from(&runtime));
            }
            if let Some(flight) = runtime
                .download
                .flight
                .as_ref()
                .filter(|flight| flight.version == version)
            {
                Role::Follower {
                    receiver: flight.receiver.clone(),
                }
            } else {
                runtime.download.flight_sequence = runtime.download.flight_sequence.wrapping_add(1);
                let flight_id = runtime.download.flight_sequence;
                let (sender, receiver) = watch::channel(DownloadFlightState::Running);
                let generation = runtime.download.generation;
                runtime.download.flight = Some(DownloadFlight {
                    id: flight_id,
                    version: version.clone(),
                    receiver,
                    sender: sender.clone(),
                });
                runtime.download.phase = UpdateDownloadPhase::Downloading;
                runtime.download.version = Some(version.clone());
                runtime.download.downloaded_bytes = 0;
                runtime.download.total_bytes = None;
                runtime.download.error = None;
                runtime.download.prepared = None;
                runtime.download.applied = false;
                runtime.download.last_progress_emit = None;
                Role::Leader {
                    sender,
                    flight_id,
                    version,
                    generation,
                }
            }
        };

        match role {
            Role::Follower { mut receiver } => {
                if let Err(message) = wait_for_download_flight(&mut receiver).await {
                    return Err(IpcError::from(CoreError::Network(message)));
                }
                Ok(self.state())
            }
            Role::Leader {
                sender,
                flight_id,
                version,
                generation,
            } => {
                self.emit_state();
                self.run_download(sender, flight_id, version, generation)
                    .await
            }
        }
    }

    fn apply_download_progress(
        &self,
        flight_id: u64,
        generation: u64,
        event: DownloadProgressEvent,
    ) {
        let should_emit = {
            let mut runtime = self.locked();
            let current = runtime
                .download
                .flight
                .as_ref()
                .is_some_and(|flight| flight.id == flight_id)
                && runtime.download.generation == generation;
            if !current {
                return;
            }
            match event {
                DownloadProgressEvent::Chunk { downloaded, total } => {
                    if !matches!(
                        runtime.download.phase,
                        UpdateDownloadPhase::Downloading | UpdateDownloadPhase::Verifying
                    ) {
                        return;
                    }
                    runtime.download.downloaded_bytes = downloaded;
                    if total.is_some() {
                        runtime.download.total_bytes = total;
                    }
                    let due = runtime
                        .download
                        .last_progress_emit
                        .is_none_or(|instant| instant.elapsed() >= Duration::from_millis(100))
                        || runtime
                            .download
                            .total_bytes
                            .is_some_and(|total| downloaded >= total);
                    if due {
                        runtime.download.last_progress_emit = Some(Instant::now());
                    }
                    due
                }
                DownloadProgressEvent::Verifying => {
                    if runtime.download.phase == UpdateDownloadPhase::Installing {
                        false
                    } else {
                        runtime.download.phase = UpdateDownloadPhase::Verifying;
                        true
                    }
                }
            }
        };
        if should_emit {
            self.emit_state();
        }
    }

    async fn run_download(
        &self,
        sender: watch::Sender<DownloadFlightState>,
        flight_id: u64,
        version: Version,
        generation: u64,
    ) -> Result<UpdateDetectionState, IpcError> {
        let update = self.clone();
        let progress: DownloadProgressHandler = Arc::new(move |event| {
            update.apply_download_progress(flight_id, generation, event);
        });
        let mut guard = DownloadLeaderGuard {
            update: self.clone(),
            sender: Some(sender),
            flight_id,
            version: version.clone(),
            generation,
        };
        let version_text = version.to_string();
        let download = self.inner.downloader.download(&version_text, progress);
        let result = download.await;
        guard.finish(result)
    }

    fn restore_ready_after_install(&self, error: Option<String>) -> UpdateDetectionState {
        let (state, restart_download) = {
            let mut runtime = self.locked();
            let mut restart_download = false;
            if runtime.download.phase == UpdateDownloadPhase::Installing {
                let release_version = runtime
                    .release
                    .as_ref()
                    .and_then(|release| stable_version(&release.version));
                if runtime.download.version.is_some() && runtime.download.version != release_version
                {
                    Self::reset_download(&mut runtime);
                    restart_download = true;
                } else {
                    runtime.download.phase = UpdateDownloadPhase::Ready;
                    runtime.download.error = error;
                }
            }
            (self.state_from(&runtime), restart_download)
        };
        self.emit_state();
        if restart_download {
            self.maybe_start_auto_download();
        }
        state
    }

    fn finish_test_install(
        &self,
        result: Result<(), String>,
    ) -> Result<UpdateDetectionState, IpcError> {
        match result {
            Ok(()) => {
                let state = {
                    let mut runtime = self.locked();
                    Self::reset_download(&mut runtime);
                    self.state_from(&runtime)
                };
                self.emit_state();
                Ok(state)
            }
            Err(message) => {
                let state = self.restore_ready_after_install(Some(message.clone()));
                let _ = state;
                Err(IpcError::from(CoreError::Internal(message)))
            }
        }
    }

    pub async fn install_update(&self) -> Result<UpdateDetectionState, IpcError> {
        let (prepared, applied) = {
            let mut runtime = self.locked();
            if runtime.download.phase == UpdateDownloadPhase::Installing {
                return Ok(self.state_from(&runtime));
            }
            if runtime.download.phase != UpdateDownloadPhase::Ready {
                return Err(IpcError::from(CoreError::Internal(
                    update_not_downloaded_message(),
                )));
            }
            let Some(prepared) = runtime.download.prepared.clone() else {
                return Err(IpcError::from(CoreError::Internal(
                    update_not_downloaded_message(),
                )));
            };
            let applied = runtime.download.applied;
            runtime.download.phase = UpdateDownloadPhase::Installing;
            runtime.download.error = None;
            (prepared, applied)
        };
        self.emit_state();
        self.run_restart(prepared, applied).await
    }

    async fn run_restart(
        &self,
        prepared: Arc<dyn PreparedUpdate>,
        applied: bool,
    ) -> Result<UpdateDetectionState, IpcError> {
        let Some(app) = self.inner.app.clone() else {
            let result = if applied {
                Ok(())
            } else {
                prepared.install(false)
            };
            return self.finish_test_install(result);
        };
        if let Err(message) = crate::desktop::begin_update_exit(&app) {
            let _ = self.restore_ready_after_install(Some(message.clone()));
            return Err(IpcError::from(CoreError::Internal(message)));
        }
        let state = app.state::<crate::AppState>();
        match crate::desktop::prepare_quit(&app, &state.quit_preparation, true, true).await {
            Ok(true) => {}
            Ok(false) => {
                crate::desktop::cancel_update_exit(&app, true);
                return Ok(self.restore_ready_after_install(None));
            }
            Err(message) => {
                crate::desktop::cancel_update_exit(&app, true);
                let _ = self.restore_ready_after_install(Some(message.clone()));
                return Err(IpcError::from(CoreError::Internal(message)));
            }
        }

        #[cfg(target_os = "windows")]
        {
            if let Err(message) = prepared.install(true) {
                crate::desktop::cancel_update_exit(&app, true);
                let _ = self.restore_ready_after_install(Some(message.clone()));
                return Err(IpcError::from(CoreError::Internal(message)));
            }
            let message = install_failure_message();
            crate::desktop::cancel_update_exit(&app, true);
            let _ = self.restore_ready_after_install(Some(message.clone()));
            Err(IpcError::from(CoreError::Internal(message)))
        }

        #[cfg(not(target_os = "windows"))]
        {
            if !applied {
                if let Err(message) = prepared.install(false) {
                    crate::desktop::cancel_update_exit(&app, true);
                    let _ = self.restore_ready_after_install(Some(message.clone()));
                    return Err(IpcError::from(CoreError::Internal(message)));
                }
            }
            crate::desktop::finish_update_exit(&app).await;
            app.request_restart();
            Ok(self.state())
        }
    }

    pub async fn check(&self, trigger: CheckTrigger) -> Result<UpdateDetectionState, IpcError> {
        enum Role {
            Leader {
                sender: watch::Sender<FlightState>,
                flight_id: u64,
            },
            Follower {
                flight_id: u64,
                receiver: watch::Receiver<FlightState>,
            },
        }

        let role = {
            let mut runtime = self.locked();
            if trigger == CheckTrigger::Automatic
                && (!runtime.auto_check_updates
                    || !automatic_check_due(runtime.last_attempt_at, self.inner.clock.now_unix()))
            {
                return Ok(self.state_from(&runtime));
            }
            let existing = runtime
                .flight
                .as_ref()
                .map(|flight| (flight.id, flight.receiver.clone()));
            if let Some((flight_id, receiver)) = existing {
                Role::Follower {
                    flight_id,
                    receiver,
                }
            } else {
                runtime.flight_sequence = runtime.flight_sequence.wrapping_add(1);
                let flight_id = runtime.flight_sequence;
                let (sender, receiver) = watch::channel(FlightState::Running);
                runtime.flight = Some(Flight {
                    id: flight_id,
                    receiver: receiver.clone(),
                });
                runtime.checking = true;
                runtime.error = None;
                Role::Leader { sender, flight_id }
            }
        };

        match role {
            Role::Follower {
                flight_id,
                mut receiver,
            } => {
                let outcome = wait_for_flight(&mut receiver).await;
                if let Err(message) = outcome {
                    if trigger == CheckTrigger::Manual {
                        self.record_joined_error(flight_id, &message);
                    }
                    return Err(IpcError::from(CoreError::Network(message)));
                }
                Ok(self.state())
            }
            Role::Leader { sender, flight_id } => self.run_leader(trigger, sender, flight_id).await,
        }
    }

    async fn run_leader(
        &self,
        trigger: CheckTrigger,
        sender: watch::Sender<FlightState>,
        flight_id: u64,
    ) -> Result<UpdateDetectionState, IpcError> {
        let mut guard = LeaderGuard {
            update: self.clone(),
            sender: Some(sender),
            flight_id,
            trigger,
        };
        self.emit_state();
        let evaluation = self
            .inner
            .fetcher
            .fetch()
            .await
            .and_then(|remote| evaluate_release(&self.inner.current_version, &remote));
        let now = self.inner.clock.now_unix();
        guard.finish(evaluation, now)
    }

    fn complete_flight(
        &self,
        trigger: CheckTrigger,
        flight_id: u64,
        sender: watch::Sender<FlightState>,
        evaluation: Result<Option<UpdateRelease>, FetchError>,
        now: i64,
    ) -> Result<UpdateDetectionState, IpcError> {
        let message = evaluation.as_ref().err().copied().map(fetch_error_message);
        let mut should_auto_download = false;

        let (outcome, state) = {
            let mut runtime = self.locked();
            if runtime.flight.as_ref().map(|flight| flight.id) != Some(flight_id) {
                let message = fetch_error_message(FetchError::Network);
                let _ = sender.send_replace(FlightState::Finished(Err(message.clone())));
                return Err(IpcError::from(CoreError::Network(message)));
            }
            runtime.flight = None;
            runtime.checking = false;
            runtime.last_attempt_at = Some(now);
            let outcome = match evaluation {
                Ok(release) => {
                    runtime.last_checked_at = Some(now);
                    let previous_version = runtime
                        .release
                        .as_ref()
                        .and_then(|release| stable_version(&release.version));
                    let next_version = release
                        .as_ref()
                        .and_then(|release| stable_version(&release.version));
                    runtime.release = release;
                    runtime.error = None;
                    if runtime.download.phase == UpdateDownloadPhase::Installing {
                        // Keep the in-flight apply state; it reconciles with the refreshed
                        // release as soon as it finishes.
                    } else if next_version.is_none() {
                        let has_download_state = runtime.download.phase
                            != UpdateDownloadPhase::Idle
                            || runtime.download.version.is_some()
                            || runtime.download.flight.is_some()
                            || runtime.download.auto_download_attempted_for.is_some();
                        if has_download_state {
                            Self::reset_download(&mut runtime);
                        }
                    } else if previous_version != next_version
                        || runtime
                            .download
                            .version
                            .as_ref()
                            .is_some_and(|version| Some(version) != next_version.as_ref())
                    {
                        Self::reset_download(&mut runtime);
                    }
                    should_auto_download = next_version.is_some()
                        && runtime.auto_download_updates
                        && runtime.download.phase != UpdateDownloadPhase::Installing;
                    Ok(())
                }
                Err(_) => {
                    let message =
                        message.unwrap_or_else(|| fetch_error_message(FetchError::Network));
                    if trigger == CheckTrigger::Manual {
                        runtime.error = Some(message.clone());
                    }
                    Err(message)
                }
            };
            let persisted = self.persisted_from(&runtime);
            if self.inner.store.save(&persisted).is_err() {
                eprintln!("Could not persist update detection state");
            }
            let state = self.state_from(&runtime);
            let _ = sender.send_replace(FlightState::Finished(outcome.clone()));
            (outcome, state)
        };

        self.emit_state();
        if should_auto_download {
            self.maybe_start_auto_download();
        }
        match outcome {
            Ok(()) => Ok(state),
            Err(message) => Err(IpcError::from(CoreError::Network(message))),
        }
    }

    fn record_joined_error(&self, flight_id: u64, message: &str) {
        let mut runtime = self.locked();
        if runtime.checking || runtime.flight_sequence != flight_id {
            return;
        }
        if runtime.error.as_deref() == Some(message) {
            return;
        }
        runtime.error = Some(message.to_string());
        let persisted = self.persisted_from(&runtime);
        if self.inner.store.save(&persisted).is_err() {
            eprintln!("Could not persist update detection state");
        }
        drop(runtime);
        self.emit_state();
    }

    fn automatic_due(&self) -> bool {
        let runtime = self.locked();
        runtime.auto_check_updates
            && automatic_check_due(runtime.last_attempt_at, self.inner.clock.now_unix())
    }

    fn next_automatic_delay(&self) -> Option<Duration> {
        let runtime = self.locked();
        if !runtime.auto_check_updates {
            return None;
        }
        let now = self.inner.clock.now_unix();
        let Some(last) = runtime.last_attempt_at else {
            return Some(Duration::ZERO);
        };
        if now < last {
            return Some(Duration::ZERO);
        }
        let elapsed = now.saturating_sub(last);
        let remaining = AUTO_CHECK_INTERVAL_SECS.saturating_sub(elapsed);
        Some(Duration::from_secs(remaining as u64))
    }
}

fn automatic_check_due(last_checked_at: Option<i64>, now: i64) -> bool {
    last_checked_at
        .is_none_or(|last| now < last || now.saturating_sub(last) >= AUTO_CHECK_INTERVAL_SECS)
}

struct LeaderGuard {
    update: UpdateDetection,
    sender: Option<watch::Sender<FlightState>>,
    flight_id: u64,
    trigger: CheckTrigger,
}

struct DownloadLeaderGuard {
    update: UpdateDetection,
    sender: Option<watch::Sender<DownloadFlightState>>,
    flight_id: u64,
    version: Version,
    generation: u64,
}

impl DownloadLeaderGuard {
    fn finish(
        &mut self,
        result: Result<Arc<dyn PreparedUpdate>, String>,
    ) -> Result<UpdateDetectionState, IpcError> {
        let Some(sender) = self.sender.take() else {
            return Ok(self.update.state());
        };
        let (outcome, state) = {
            let mut runtime = self.update.locked();
            let current = runtime
                .download
                .flight
                .as_ref()
                .is_some_and(|flight| flight.id == self.flight_id)
                && runtime.download.generation == self.generation;
            if !current {
                let _ = sender.send_replace(DownloadFlightState::Finished(Err(
                    download_failure_message(),
                )));
                return Ok(self.update.state_from(&runtime));
            }
            runtime.download.flight = None;
            let outcome = match result {
                Ok(prepared) => {
                    let size = prepared.size_bytes();
                    runtime.download.version = Some(self.version.clone());
                    runtime.download.downloaded_bytes = size;
                    runtime.download.total_bytes = Some(size);
                    runtime.download.error = None;
                    runtime.download.prepared = Some(prepared);
                    runtime.download.applied = false;
                    #[cfg(not(target_os = "windows"))]
                    {
                        runtime.download.phase = UpdateDownloadPhase::Installing;
                    }
                    #[cfg(target_os = "windows")]
                    {
                        runtime.download.phase = UpdateDownloadPhase::Ready;
                    }
                    Ok(())
                }
                Err(message) => {
                    runtime.download.phase = UpdateDownloadPhase::Failed;
                    runtime.download.version = Some(self.version.clone());
                    runtime.download.error = Some(message.clone());
                    runtime.download.prepared = None;
                    Err(message)
                }
            };
            let _ = sender.send_replace(DownloadFlightState::Finished(outcome.clone()));
            (outcome, self.update.state_from(&runtime))
        };
        self.update.emit_state();
        match outcome {
            Ok(()) => {
                #[cfg(not(target_os = "windows"))]
                self.update.start_auto_apply();
                let _ = state;
                Ok(self.update.state())
            }
            Err(message) => Err(IpcError::from(CoreError::Network(message))),
        }
    }
}

impl Drop for DownloadLeaderGuard {
    fn drop(&mut self) {
        if self.sender.is_some() {
            let _ = self.finish(Err(download_failure_message()));
        }
    }
}

impl LeaderGuard {
    fn finish(
        &mut self,
        evaluation: Result<Option<UpdateRelease>, FetchError>,
        now: i64,
    ) -> Result<UpdateDetectionState, IpcError> {
        let Some(sender) = self.sender.take() else {
            return Err(IpcError::from(CoreError::Network(fetch_error_message(
                FetchError::Network,
            ))));
        };
        self.update
            .complete_flight(self.trigger, self.flight_id, sender, evaluation, now)
    }
}

impl Drop for LeaderGuard {
    fn drop(&mut self) {
        if self.sender.is_some() {
            let now = self.update.inner.clock.now_unix();
            let _ = self.finish(Err(FetchError::Network), now);
        }
    }
}

async fn wait_for_flight(receiver: &mut watch::Receiver<FlightState>) -> Result<(), String> {
    loop {
        let outcome = match &*receiver.borrow() {
            FlightState::Running => None,
            FlightState::Finished(result) => Some(result.clone()),
        };
        if let Some(result) = outcome {
            return result;
        }
        if receiver.changed().await.is_err() {
            return Err(fetch_error_message(FetchError::Network));
        }
    }
}

async fn wait_for_download_flight(
    receiver: &mut watch::Receiver<DownloadFlightState>,
) -> Result<(), String> {
    loop {
        let outcome = match &*receiver.borrow() {
            DownloadFlightState::Running => None,
            DownloadFlightState::Finished(result) => Some(result.clone()),
        };
        if let Some(result) = outcome {
            return result;
        }
        if receiver.changed().await.is_err() {
            return Err(download_failure_message());
        }
    }
}

pub fn start_scheduler(app: AppHandle) {
    let update = app.state::<crate::AppState>().update_detection.clone();
    update.maybe_start_auto_download();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(STARTUP_CHECK_DELAY).await;
        loop {
            if update.automatic_due() {
                let _ = update.check(CheckTrigger::Automatic).await;
                continue;
            }
            match update.next_automatic_delay() {
                Some(delay) => {
                    tokio::select! {
                        _ = tokio::time::sleep(delay) => {},
                        _ = update.inner.auto_changed.notified() => {},
                    }
                }
                None => update.inner.auto_changed.notified().await,
            }
        }
    });
}

#[tauri::command]
pub fn get_update_detection_state(state: State<'_, crate::AppState>) -> UpdateDetectionState {
    state.update_detection.state()
}

#[tauri::command]
pub async fn check_for_updates(
    state: State<'_, crate::AppState>,
) -> Result<UpdateDetectionState, IpcError> {
    state.update_detection.check(CheckTrigger::Manual).await
}

#[tauri::command]
pub fn mark_update_seen(
    state: State<'_, crate::AppState>,
    version: String,
) -> Result<UpdateDetectionState, IpcError> {
    state.update_detection.mark_seen(&version)
}

#[tauri::command]
pub async fn download_update(
    state: State<'_, crate::AppState>,
) -> Result<UpdateDetectionState, IpcError> {
    state.update_detection.download_update().await
}

#[tauri::command]
pub async fn install_update(
    state: State<'_, crate::AppState>,
) -> Result<UpdateDetectionState, IpcError> {
    state.update_detection.install_update().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use pipit_core::config::DataPaths;
    use std::{
        collections::VecDeque,
        sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering as AtomicOrdering},
    };

    struct FakeClock {
        now: AtomicI64,
    }

    impl FakeClock {
        fn new(now: i64) -> Arc<Self> {
            Arc::new(Self {
                now: AtomicI64::new(now),
            })
        }

        fn advance(&self, seconds: i64) {
            self.now.fetch_add(seconds, AtomicOrdering::SeqCst);
        }
    }

    impl Clock for FakeClock {
        fn now_unix(&self) -> i64 {
            self.now.load(AtomicOrdering::SeqCst)
        }
    }

    struct FakeFetcher {
        calls: AtomicUsize,
        responses: Mutex<VecDeque<Result<RemoteRelease, FetchError>>>,
        block_next: AtomicBool,
        started: Notify,
        release: Notify,
    }

    impl FakeFetcher {
        fn new(responses: Vec<Result<RemoteRelease, FetchError>>) -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                responses: Mutex::new(responses.into()),
                block_next: AtomicBool::new(false),
                started: Notify::new(),
                release: Notify::new(),
            })
        }

        fn block_next(&self) {
            self.block_next.store(true, AtomicOrdering::SeqCst);
        }

        fn calls(&self) -> usize {
            self.calls.load(AtomicOrdering::SeqCst)
        }
    }

    impl ReleaseFetcher for FakeFetcher {
        fn fetch(&self) -> FetchFuture<'_> {
            Box::pin(async move {
                self.calls.fetch_add(1, AtomicOrdering::SeqCst);
                self.started.notify_one();
                if self.block_next.swap(false, AtomicOrdering::SeqCst) {
                    self.release.notified().await;
                }
                self.responses
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or(Err(FetchError::Network))
            })
        }
    }

    fn remote_release(version: &str) -> RemoteRelease {
        RemoteRelease {
            tag_name: format!("v{version}"),
            draft: false,
            prerelease: false,
            body: Some(format!("## Pipit Mail v{version}\n\n- Updated feature")),
            html_url: format!("https://github.com/WoChen5770/Pipit-Mail/releases/tag/v{version}"),
            published_at: Some("2026-12-19T08:00:00Z".into()),
        }
    }

    fn service(
        root: &Path,
        auto: bool,
        current: &str,
        clock: Arc<dyn Clock>,
        fetcher: &Arc<FakeFetcher>,
    ) -> UpdateDetection {
        let fetcher: Arc<dyn ReleaseFetcher> = fetcher.clone();
        UpdateDetection::with_dependencies(
            root,
            auto,
            Version::parse(current).unwrap(),
            clock,
            fetcher,
            None,
        )
    }

    #[derive(Clone)]
    struct FakeDownloader {
        calls: Arc<AtomicUsize>,
        versions: Arc<Mutex<Vec<String>>>,
        block: Arc<AtomicBool>,
        started: Arc<Notify>,
        release: Arc<Notify>,
        progress_steps: Arc<Mutex<VecDeque<DownloadProgressEvent>>>,
        download_error: Arc<Mutex<Option<String>>>,
        prepared_size: u64,
        installs: Arc<AtomicUsize>,
        restart_flags: Arc<Mutex<Vec<bool>>>,
        install_result: Arc<Mutex<Result<(), String>>>,
    }

    impl FakeDownloader {
        fn new() -> Self {
            Self {
                calls: Arc::new(AtomicUsize::new(0)),
                versions: Arc::new(Mutex::new(Vec::new())),
                block: Arc::new(AtomicBool::new(false)),
                started: Arc::new(Notify::new()),
                release: Arc::new(Notify::new()),
                progress_steps: Arc::new(Mutex::new(VecDeque::new())),
                download_error: Arc::new(Mutex::new(None)),
                prepared_size: 4096,
                installs: Arc::new(AtomicUsize::new(0)),
                restart_flags: Arc::new(Mutex::new(Vec::new())),
                install_result: Arc::new(Mutex::new(Ok(()))),
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(AtomicOrdering::SeqCst)
        }

        fn installs(&self) -> usize {
            self.installs.load(AtomicOrdering::SeqCst)
        }

        fn push_progress(&self, event: DownloadProgressEvent) {
            self.progress_steps.lock().unwrap().push_back(event);
        }

        fn set_download_error(&self, message: Option<&str>) {
            *self.download_error.lock().unwrap() = message.map(ToString::to_string);
        }
    }

    struct FakePreparedUpdate {
        size: u64,
        installs: Arc<AtomicUsize>,
        restart_flags: Arc<Mutex<Vec<bool>>>,
        install_result: Arc<Mutex<Result<(), String>>>,
    }

    impl PreparedUpdate for FakePreparedUpdate {
        fn size_bytes(&self) -> u64 {
            self.size
        }

        fn install(&self, restart_after_install: bool) -> Result<(), String> {
            self.installs.fetch_add(1, AtomicOrdering::SeqCst);
            self.restart_flags
                .lock()
                .unwrap()
                .push(restart_after_install);
            self.install_result.lock().unwrap().clone()
        }
    }

    impl UpdateDownloader for FakeDownloader {
        fn download<'a>(
            &'a self,
            version: &'a str,
            progress: DownloadProgressHandler,
        ) -> PreparedUpdateFuture<'a> {
            let downloader = self.clone();
            let version = version.to_string();
            Box::pin(async move {
                downloader.calls.fetch_add(1, AtomicOrdering::SeqCst);
                downloader.versions.lock().unwrap().push(version);
                downloader.started.notify_one();
                let steps = std::mem::take(&mut *downloader.progress_steps.lock().unwrap());
                for step in steps {
                    progress(step);
                }
                if downloader.block.load(AtomicOrdering::SeqCst) {
                    downloader.release.notified().await;
                }
                if let Some(message) = downloader.download_error.lock().unwrap().clone() {
                    return Err(message);
                }
                Ok(Arc::new(FakePreparedUpdate {
                    size: downloader.prepared_size,
                    installs: downloader.installs.clone(),
                    restart_flags: downloader.restart_flags.clone(),
                    install_result: downloader.install_result.clone(),
                }) as Arc<dyn PreparedUpdate>)
            })
        }
    }

    fn service_with_downloader(
        root: &Path,
        auto_check: bool,
        auto_download: bool,
        current: &str,
        clock: Arc<dyn Clock>,
        fetcher: &Arc<FakeFetcher>,
        downloader: &FakeDownloader,
    ) -> UpdateDetection {
        let fetcher: Arc<dyn ReleaseFetcher> = fetcher.clone();
        UpdateDetection::with_update_dependencies(
            root,
            auto_check,
            auto_download,
            Version::parse(current).unwrap(),
            clock,
            fetcher,
            Arc::new(downloader.clone()),
            None,
        )
    }

    async fn wait_for(mut condition: impl FnMut() -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            if condition() {
                return;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("timed out waiting for update state");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn assert_prepared_in_background(downloader: &FakeDownloader) {
        if cfg!(target_os = "windows") {
            assert_eq!(downloader.installs(), 0);
            assert!(downloader.restart_flags.lock().unwrap().is_empty());
        } else {
            assert_eq!(downloader.installs(), 1);
            assert_eq!(*downloader.restart_flags.lock().unwrap(), vec![false]);
        }
    }

    #[test]
    fn release_evaluation_accepts_only_newer_stable_versions() {
        let current = Version::parse("0.1.1").unwrap();
        let newer = remote_release("0.2.0");
        let candidate = evaluate_release(&current, &newer).unwrap().unwrap();
        assert_eq!(candidate.version, "0.2.0");
        assert!(candidate.notes.contains("Updated feature"));
        assert_eq!(
            candidate.release_url,
            "https://github.com/WoChen5770/Pipit-Mail/releases/tag/v0.2.0"
        );

        for version in ["0.1.1", "0.1.0"] {
            assert!(evaluate_release(&current, &remote_release(version))
                .unwrap()
                .is_none());
        }

        let mut draft = newer.clone();
        draft.draft = true;
        assert!(evaluate_release(&current, &draft).unwrap().is_none());

        let mut prerelease = newer.clone();
        prerelease.prerelease = true;
        assert!(evaluate_release(&current, &prerelease).unwrap().is_none());

        for tag in ["v0.2.0-beta.1", "latest", "v0.2"] {
            let mut invalid = newer.clone();
            invalid.tag_name = tag.into();
            assert!(evaluate_release(&current, &invalid).unwrap().is_none());
        }

        let mut invalid_url = newer;
        invalid_url.html_url =
            "https://example.com/WoChen5770/Pipit-Mail/releases/tag/v0.2.0".into();
        assert_eq!(
            evaluate_release(&current, &invalid_url),
            Err(FetchError::InvalidResponse)
        );
    }

    #[test]
    fn release_notes_and_urls_are_bounded_and_official() {
        let version = Version::parse("0.2.0").unwrap();
        for valid in [
            "https://github.com/WoChen5770/Pipit-Mail/releases/tag/v0.2.0",
            "https://github.com/WoChen5770/Pipit-Mail/releases/tag/0.2.0",
        ] {
            assert!(official_release_url(valid, &version));
        }
        for invalid in [
            "http://github.com/WoChen5770/Pipit-Mail/releases/tag/v0.2.0",
            "https://github.com/WoChen5770/other/releases/tag/v0.2.0",
            "https://github.com/WoChen5770/Pipit-Mail/releases/tag/v0.2.1",
            "https://github.com/WoChen5770/Pipit-Mail/releases/tag/v0.2.0?from=app",
            "https://github.com/WoChen5770/Pipit-Mail/releases/tag/v0.2.0#notes",
        ] {
            assert!(!official_release_url(invalid, &version));
        }

        let text = format!("{}中文", "a".repeat(MAX_RELEASE_NOTES_BYTES + 20));
        let bounded = bounded_notes(&text);
        assert!(bounded.len() <= MAX_RELEASE_NOTES_BYTES);
        assert!(bounded.ends_with('…'));
        assert!(bounded.is_char_boundary(bounded.len()));
    }

    #[test]
    fn automatic_checks_are_throttled_and_manual_checks_bypass_interval() {
        let temp = tempfile::tempdir().unwrap();
        let clock = FakeClock::new(100_000);
        let fetcher = FakeFetcher::new(vec![
            Ok(remote_release("0.2.0")),
            Ok(remote_release("0.2.0")),
        ]);
        let update = service(temp.path(), true, "0.1.1", clock.clone(), &fetcher);
        let runtime = tokio::runtime::Runtime::new().unwrap();

        runtime.block_on(async {
            update.check(CheckTrigger::Automatic).await.unwrap();
            assert_eq!(fetcher.calls(), 1);
            assert_eq!(update.state().last_checked_at, Some(100_000));

            clock.advance(AUTO_CHECK_INTERVAL_SECS - 1);
            update.check(CheckTrigger::Automatic).await.unwrap();
            assert_eq!(fetcher.calls(), 1);

            update.check(CheckTrigger::Manual).await.unwrap();
            assert_eq!(fetcher.calls(), 2);
        });

        let disabled_fetcher = FakeFetcher::new(vec![Ok(remote_release("0.2.0"))]);
        let disabled = service(
            temp.path(),
            false,
            "0.1.1",
            FakeClock::new(200_000),
            &disabled_fetcher,
        );
        runtime.block_on(async {
            disabled.check(CheckTrigger::Automatic).await.unwrap();
            assert_eq!(disabled_fetcher.calls(), 0);
            disabled.check(CheckTrigger::Manual).await.unwrap();
            assert_eq!(disabled_fetcher.calls(), 1);
        });
    }

    #[test]
    fn unseen_update_persists_across_restart_offline_and_preference_writes() {
        let temp = tempfile::tempdir().unwrap();
        let clock = FakeClock::new(100_000);
        let fetcher = FakeFetcher::new(vec![Ok(remote_release("0.2.0"))]);
        let update = service(temp.path(), true, "0.1.1", clock.clone(), &fetcher);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            update.check(CheckTrigger::Manual).await.unwrap();
        });
        assert!(update.state().has_unseen_update);

        let offline = service(
            temp.path(),
            true,
            "0.1.1",
            clock.clone(),
            &FakeFetcher::new(Vec::new()),
        );
        let cached = offline.state();
        assert_eq!(
            cached
                .release
                .as_ref()
                .map(|release| release.version.as_str()),
            Some("0.2.0")
        );
        assert!(cached.has_unseen_update);

        offline.mark_seen("0.2.0").unwrap();
        assert!(!offline.state().has_unseen_update);

        let paths = DataPaths::initialize(temp.path()).unwrap();
        let mut preferences = paths.preferences().unwrap();
        preferences.ui_style = pipit_core::config::UiStyle::WarmEditorial;
        paths.save_preferences(&preferences).unwrap();

        let restarted = service(
            temp.path(),
            true,
            "0.1.1",
            clock.clone(),
            &FakeFetcher::new(Vec::new()),
        );
        assert!(!restarted.state().has_unseen_update);

        let newer = FakeFetcher::new(vec![Ok(remote_release("0.3.0"))]);
        let next = service(temp.path(), true, "0.1.1", clock, &newer);
        runtime.block_on(async {
            next.check(CheckTrigger::Manual).await.unwrap();
        });
        assert!(next.state().has_unseen_update);
    }

    #[test]
    fn successful_refresh_clears_an_obsolete_candidate() {
        let temp = tempfile::tempdir().unwrap();
        let fetcher = FakeFetcher::new(vec![
            Ok(remote_release("0.2.0")),
            Ok(remote_release("0.1.1")),
        ]);
        let clock = FakeClock::new(100_000);
        let update = service(temp.path(), true, "0.1.1", clock, &fetcher);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            update.check(CheckTrigger::Manual).await.unwrap();
            assert!(update.state().update_available);
            update.check(CheckTrigger::Manual).await.unwrap();
            let state = update.state();
            assert!(!state.update_available);
            assert!(!state.has_unseen_update);
            assert!(state.release.is_none());
        });
    }

    #[test]
    fn manual_failures_are_visible_while_automatic_failures_are_silent() {
        let temp = tempfile::tempdir().unwrap();
        let clock = FakeClock::new(100_000);
        let manual_fetcher = FakeFetcher::new(vec![Err(FetchError::Network)]);
        let manual = service(temp.path(), true, "0.1.1", clock.clone(), &manual_fetcher);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            assert!(manual.check(CheckTrigger::Manual).await.is_err());
            assert!(manual.check(CheckTrigger::Automatic).await.is_ok());
        });
        assert!(manual.state().error.is_some());
        assert!(!manual.state().checking);
        assert!(manual.state().last_checked_at.is_none());
        assert_eq!(manual_fetcher.calls(), 1);

        let auto_dir = tempfile::tempdir().unwrap();
        let auto_fetcher = FakeFetcher::new(vec![Err(FetchError::Http(503))]);
        let automatic = service(
            auto_dir.path(),
            true,
            "0.1.1",
            FakeClock::new(100_000),
            &auto_fetcher,
        );
        runtime.block_on(async {
            assert!(automatic.check(CheckTrigger::Automatic).await.is_err());
        });
        assert!(automatic.state().error.is_none());
        assert!(!automatic.state().update_available);
        assert!(automatic.state().last_checked_at.is_none());

        let cached_dir = tempfile::tempdir().unwrap();
        let cached_fetcher =
            FakeFetcher::new(vec![Ok(remote_release("0.2.0")), Err(FetchError::Network)]);
        let cached_clock = FakeClock::new(100_000);
        let cached = service(
            cached_dir.path(),
            true,
            "0.1.1",
            cached_clock.clone(),
            &cached_fetcher,
        );
        runtime.block_on(async {
            cached.check(CheckTrigger::Manual).await.unwrap();
            cached_clock.advance(AUTO_CHECK_INTERVAL_SECS);
            assert!(cached.check(CheckTrigger::Automatic).await.is_err());
        });
        let state = cached.state();
        assert!(state.update_available);
        assert!(state.has_unseen_update);
        assert!(state.error.is_none());
        assert_eq!(state.last_checked_at, Some(100_000));
    }

    #[test]
    fn concurrent_checks_share_one_network_request() {
        let temp = tempfile::tempdir().unwrap();
        let clock = FakeClock::new(100_000);
        let fetcher = FakeFetcher::new(vec![Ok(remote_release("0.2.0"))]);
        fetcher.block_next();
        let update = service(temp.path(), true, "0.1.1", clock, &fetcher);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let first_update = update.clone();
            let first =
                tokio::spawn(async move { first_update.check(CheckTrigger::Automatic).await });
            fetcher.started.notified().await;

            let second_update = update.clone();
            let second =
                tokio::spawn(async move { second_update.check(CheckTrigger::Manual).await });
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert_eq!(fetcher.calls(), 1);

            fetcher.release.notify_one();
            first.await.unwrap().unwrap();
            second.await.unwrap().unwrap();
            assert_eq!(fetcher.calls(), 1);
            assert_eq!(
                update
                    .state()
                    .release
                    .as_ref()
                    .map(|release| release.version.as_str()),
                Some("0.2.0")
            );
        });
    }

    #[test]
    fn corrupt_state_recovers_without_blocking_startup() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(
            temp.path().join("update-state.json"),
            b"{ this is not valid json",
        )
        .unwrap();
        let fetcher = FakeFetcher::new(vec![Ok(remote_release("0.2.0"))]);
        let update = service(
            temp.path(),
            true,
            "0.1.1",
            FakeClock::new(100_000),
            &fetcher,
        );
        let state = update.state();
        assert!(state.last_checked_at.is_none());
        assert!(state.release.is_none());
        assert!(!state.checking);

        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            update.check(CheckTrigger::Manual).await.unwrap();
        });
        assert!(update.state().update_available);
        let persisted: PersistedUpdateState =
            serde_json::from_slice(&fs::read(temp.path().join("update-state.json")).unwrap())
                .unwrap();
        assert_eq!(persisted.schema_version, UPDATE_STATE_SCHEMA_VERSION);
    }

    #[test]
    fn oversized_state_file_is_ignored() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(
            temp.path().join("update-state.json"),
            vec![b' '; MAX_STATE_FILE_BYTES as usize + 1],
        )
        .unwrap();
        let update = service(
            temp.path(),
            true,
            "0.1.1",
            FakeClock::new(100_000),
            &FakeFetcher::new(Vec::new()),
        );
        assert!(update.state().last_checked_at.is_none());
        assert!(update.state().release.is_none());
        assert!(!update.state().checking);
    }

    #[test]
    fn largest_release_notes_survive_state_round_trip() {
        let temp = tempfile::tempdir().unwrap();
        let mut release = remote_release("0.2.0");
        release.body = Some("\u{0001}".repeat(MAX_RELEASE_NOTES_BYTES));
        let clock = FakeClock::new(100_000);
        let update = service(
            temp.path(),
            true,
            "0.1.1",
            clock.clone(),
            &FakeFetcher::new(vec![Ok(release)]),
        );
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            update.check(CheckTrigger::Manual).await.unwrap();
        });
        assert!(
            fs::metadata(temp.path().join("update-state.json"))
                .unwrap()
                .len()
                <= MAX_STATE_FILE_BYTES
        );

        let restarted = service(
            temp.path(),
            true,
            "0.1.1",
            clock,
            &FakeFetcher::new(Vec::new()),
        );
        let state = restarted.state();
        assert_eq!(
            state
                .release
                .as_ref()
                .map(|release| release.version.as_str()),
            Some("0.2.0")
        );
        assert!(state.has_unseen_update);
    }

    #[test]
    fn automatic_interval_boundary_is_twenty_four_hours() {
        assert!(automatic_check_due(None, 100));
        assert!(!automatic_check_due(
            Some(100),
            100 + AUTO_CHECK_INTERVAL_SECS - 1
        ));
        assert!(automatic_check_due(
            Some(100),
            100 + AUTO_CHECK_INTERVAL_SECS
        ));
        assert!(automatic_check_due(Some(500), 100));
    }

    #[test]
    fn cancelled_leader_releases_single_flight() {
        let temp = tempfile::tempdir().unwrap();
        let fetcher = FakeFetcher::new(vec![Ok(remote_release("0.2.0"))]);
        fetcher.block_next();
        let update = service(
            temp.path(),
            true,
            "0.1.1",
            FakeClock::new(100_000),
            &fetcher,
        );
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let first_update = update.clone();
            let first = tokio::spawn(async move { first_update.check(CheckTrigger::Manual).await });
            fetcher.started.notified().await;
            first.abort();
            let _ = first.await;

            let interrupted = update.state();
            assert!(!interrupted.checking);
            assert!(!interrupted.update_available);
            assert!(interrupted.error.is_some());

            let next = update.check(CheckTrigger::Manual).await.unwrap();
            assert!(next.update_available);
            assert!(next.has_unseen_update);
            assert!(next.error.is_none());
            assert_eq!(fetcher.calls(), 2);
        });
    }

    #[test]
    fn stale_follower_error_does_not_overwrite_newer_check() {
        let temp = tempfile::tempdir().unwrap();
        let fetcher = FakeFetcher::new(vec![Err(FetchError::Network), Ok(remote_release("0.2.0"))]);
        let update = service(
            temp.path(),
            true,
            "0.1.1",
            FakeClock::new(100_000),
            &fetcher,
        );
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            assert!(update.check(CheckTrigger::Manual).await.is_err());
            fetcher.started.notified().await;
            let older_flight = update.locked().flight_sequence;

            fetcher.block_next();
            let next_update = update.clone();
            let next = tokio::spawn(async move { next_update.check(CheckTrigger::Manual).await });
            fetcher.started.notified().await;
            update.record_joined_error(older_flight, "stale error");
            fetcher.release.notify_one();
            next.await.unwrap().unwrap();
            update.record_joined_error(older_flight, "stale error");
        });
        let state = update.state();
        assert!(state.update_available);
        assert!(state.error.is_none());
        assert_eq!(fetcher.calls(), 2);
    }

    #[test]
    fn automatic_download_runs_once_and_reaches_ready() {
        let temp = tempfile::tempdir().unwrap();
        let fetcher = FakeFetcher::new(vec![
            Ok(remote_release("0.2.0")),
            Ok(remote_release("0.2.0")),
        ]);
        let downloader = FakeDownloader::new();
        downloader.push_progress(DownloadProgressEvent::Chunk {
            downloaded: 1024,
            total: Some(4096),
        });
        downloader.push_progress(DownloadProgressEvent::Chunk {
            downloaded: 4096,
            total: Some(4096),
        });
        downloader.push_progress(DownloadProgressEvent::Verifying);
        let update = service_with_downloader(
            temp.path(),
            true,
            true,
            "0.1.1",
            FakeClock::new(100_000),
            &fetcher,
            &downloader,
        );
        let runtime = tokio::runtime::Runtime::new().unwrap();

        runtime.block_on(async {
            update.check(CheckTrigger::Manual).await.unwrap();
            wait_for(|| update.state().download.phase == UpdateDownloadPhase::Ready).await;
        });

        let state = update.state();
        assert_eq!(state.download.version.as_deref(), Some("0.2.0"));
        assert_eq!(state.download.downloaded_bytes, 4096);
        assert_eq!(state.download.total_bytes, Some(4096));
        assert_eq!(state.download.error, None);
        assert_eq!(downloader.calls(), 1);
        assert_prepared_in_background(&downloader);
        assert_eq!(
            downloader
                .versions
                .lock()
                .unwrap()
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["0.2.0"]
        );

        runtime.block_on(async {
            update.check(CheckTrigger::Manual).await.unwrap();
            tokio::time::sleep(Duration::from_millis(30)).await;
        });
        assert_eq!(downloader.calls(), 1);
        assert_prepared_in_background(&downloader);
        assert_eq!(update.state().download.phase, UpdateDownloadPhase::Ready);
    }

    #[test]
    fn download_reports_verifying_before_finishing() {
        let temp = tempfile::tempdir().unwrap();
        let fetcher = FakeFetcher::new(vec![Ok(remote_release("0.2.0"))]);
        let downloader = FakeDownloader::new();
        downloader.block.store(true, AtomicOrdering::SeqCst);
        downloader.push_progress(DownloadProgressEvent::Verifying);
        let update = service_with_downloader(
            temp.path(),
            true,
            false,
            "0.1.1",
            FakeClock::new(100_000),
            &fetcher,
            &downloader,
        );
        let runtime = tokio::runtime::Runtime::new().unwrap();

        runtime.block_on(async {
            update.check(CheckTrigger::Manual).await.unwrap();
            let downloading = update.clone();
            let task = tokio::spawn(async move { downloading.download_update().await });
            downloader.started.notified().await;
            wait_for(|| update.state().download.phase == UpdateDownloadPhase::Verifying).await;
            assert_eq!(
                update.state().download.phase,
                UpdateDownloadPhase::Verifying
            );
            downloader.block.store(false, AtomicOrdering::SeqCst);
            downloader.release.notify_one();
            task.await.unwrap().unwrap();
            wait_for(|| update.state().download.phase == UpdateDownloadPhase::Ready).await;
        });
        assert_prepared_in_background(&downloader);
    }

    #[test]
    fn failed_automatic_download_waits_for_manual_retry() {
        let temp = tempfile::tempdir().unwrap();
        let fetcher = FakeFetcher::new(vec![
            Ok(remote_release("0.2.0")),
            Ok(remote_release("0.2.0")),
        ]);
        let downloader = FakeDownloader::new();
        downloader.set_download_error(Some("offline"));
        let update = service_with_downloader(
            temp.path(),
            true,
            true,
            "0.1.1",
            FakeClock::new(100_000),
            &fetcher,
            &downloader,
        );
        let runtime = tokio::runtime::Runtime::new().unwrap();

        runtime.block_on(async {
            update.check(CheckTrigger::Manual).await.unwrap();
            wait_for(|| update.state().download.phase == UpdateDownloadPhase::Failed).await;
            assert_eq!(downloader.calls(), 1);
            assert_eq!(update.state().download.error.as_deref(), Some("offline"));

            update.check(CheckTrigger::Manual).await.unwrap();
            tokio::time::sleep(Duration::from_millis(30)).await;
            assert_eq!(downloader.calls(), 1);

            downloader.set_download_error(None);
            update.download_update().await.unwrap();
            wait_for(|| update.state().download.phase == UpdateDownloadPhase::Ready).await;
            assert_eq!(downloader.calls(), 2);
            assert_prepared_in_background(&downloader);
        });
    }

    #[test]
    fn downloaded_update_is_prepared_once_and_restart_does_not_reinstall() {
        let temp = tempfile::tempdir().unwrap();
        let fetcher = FakeFetcher::new(vec![Ok(remote_release("0.2.0"))]);
        let downloader = FakeDownloader::new();
        let update = service_with_downloader(
            temp.path(),
            true,
            true,
            "0.1.1",
            FakeClock::new(100_000),
            &fetcher,
            &downloader,
        );
        let runtime = tokio::runtime::Runtime::new().unwrap();

        runtime.block_on(async {
            update.check(CheckTrigger::Manual).await.unwrap();
            wait_for(|| update.state().download.phase == UpdateDownloadPhase::Ready).await;
            assert_eq!(update.state().download.error, None);
            if cfg!(target_os = "windows") {
                assert_eq!(downloader.installs(), 0);
                assert!(!update.locked().download.applied);
            } else {
                wait_for(|| downloader.installs() == 1).await;
                {
                    let mut runtime = update.locked();
                    runtime.download.phase = UpdateDownloadPhase::Installing;
                }
                let restored = update.restore_ready_after_install(None);
                assert_eq!(restored.download.phase, UpdateDownloadPhase::Ready);
                assert!(update.locked().download.applied);
            }

            let restarted = update.install_update().await.unwrap();
            assert_eq!(restarted.download.phase, UpdateDownloadPhase::Idle);
        });

        assert_eq!(downloader.installs(), 1);
        assert_eq!(*downloader.restart_flags.lock().unwrap(), vec![false]);
    }

    #[test]
    fn failed_update_preparation_restores_ready_for_manual_retry() {
        let temp = tempfile::tempdir().unwrap();
        let fetcher = FakeFetcher::new(vec![Ok(remote_release("0.2.0"))]);
        let downloader = FakeDownloader::new();
        *downloader.install_result.lock().unwrap() = Err("boom".into());
        let update = service_with_downloader(
            temp.path(),
            true,
            true,
            "0.1.1",
            FakeClock::new(100_000),
            &fetcher,
            &downloader,
        );
        let runtime = tokio::runtime::Runtime::new().unwrap();

        runtime.block_on(async {
            update.check(CheckTrigger::Manual).await.unwrap();
            wait_for(|| update.state().download.phase == UpdateDownloadPhase::Ready).await;
            if cfg!(target_os = "windows") {
                assert_eq!(downloader.installs(), 0);
                assert_eq!(update.state().download.error, None);
                assert!(update.install_update().await.is_err());
                wait_for(|| update.state().download.phase == UpdateDownloadPhase::Ready).await;
                assert_eq!(downloader.installs(), 1);
                assert_eq!(update.state().download.error.as_deref(), Some("boom"));
            } else {
                wait_for(|| downloader.installs() == 1).await;
                tokio::time::sleep(Duration::from_millis(30)).await;
                assert_eq!(downloader.installs(), 1);
                assert_eq!(update.state().download.error.as_deref(), Some("boom"));
            }

            *downloader.install_result.lock().unwrap() = Ok(());
            let state = update.install_update().await.unwrap();
            assert_eq!(state.download.phase, UpdateDownloadPhase::Idle);
            assert_eq!(state.download.error, None);
        });
        assert_eq!(downloader.installs(), 2);
        assert_eq!(
            *downloader.restart_flags.lock().unwrap(),
            vec![false, false]
        );
    }

    #[test]
    fn new_release_replaces_an_old_ready_download() {
        let temp = tempfile::tempdir().unwrap();
        let fetcher = FakeFetcher::new(vec![
            Ok(remote_release("0.2.0")),
            Ok(remote_release("0.3.0")),
        ]);
        let downloader = FakeDownloader::new();
        let update = service_with_downloader(
            temp.path(),
            true,
            false,
            "0.1.1",
            FakeClock::new(100_000),
            &fetcher,
            &downloader,
        );
        let runtime = tokio::runtime::Runtime::new().unwrap();

        runtime.block_on(async {
            update.check(CheckTrigger::Manual).await.unwrap();
            update.download_update().await.unwrap();
            wait_for(|| {
                let state = update.state();
                state.download.phase == UpdateDownloadPhase::Ready
                    && state.download.version.as_deref() == Some("0.2.0")
            })
            .await;
            assert_prepared_in_background(&downloader);

            update.check(CheckTrigger::Manual).await.unwrap();
            let refreshed = update.state();
            assert_eq!(
                refreshed
                    .release
                    .as_ref()
                    .map(|release| release.version.as_str()),
                Some("0.3.0")
            );
            assert_eq!(refreshed.download.phase, UpdateDownloadPhase::Idle);
            assert_eq!(refreshed.download.version, None);

            update.download_update().await.unwrap();
            wait_for(|| {
                let state = update.state();
                state.download.phase == UpdateDownloadPhase::Ready
                    && state.download.version.as_deref() == Some("0.3.0")
            })
            .await;

            let restarted = update.install_update().await.unwrap();
            assert_eq!(restarted.download.phase, UpdateDownloadPhase::Idle);
        });
        assert_eq!(downloader.calls(), 2);
        if cfg!(target_os = "windows") {
            assert_eq!(downloader.installs(), 1);
            assert_eq!(*downloader.restart_flags.lock().unwrap(), vec![false]);
        } else {
            assert_eq!(downloader.installs(), 2);
            assert_eq!(
                *downloader.restart_flags.lock().unwrap(),
                vec![false, false]
            );
        }
        assert_eq!(
            downloader
                .versions
                .lock()
                .unwrap()
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["0.2.0", "0.3.0"]
        );
    }

    #[test]
    fn release_refresh_during_install_reconciles_after_cancel() {
        let temp = tempfile::tempdir().unwrap();
        let fetcher = FakeFetcher::new(vec![
            Ok(remote_release("0.2.0")),
            Ok(remote_release("0.3.0")),
        ]);
        let downloader = FakeDownloader::new();
        let update = service_with_downloader(
            temp.path(),
            true,
            true,
            "0.1.1",
            FakeClock::new(100_000),
            &fetcher,
            &downloader,
        );
        let runtime = tokio::runtime::Runtime::new().unwrap();

        runtime.block_on(async {
            update.check(CheckTrigger::Manual).await.unwrap();
            wait_for(|| update.state().download.phase == UpdateDownloadPhase::Ready).await;
            update.locked().download.phase = UpdateDownloadPhase::Installing;

            update.check(CheckTrigger::Manual).await.unwrap();
            let refreshed = update.state();
            assert_eq!(
                refreshed
                    .release
                    .as_ref()
                    .map(|release| release.version.as_str()),
                Some("0.3.0")
            );
            assert_eq!(refreshed.download.phase, UpdateDownloadPhase::Installing);
            assert_eq!(refreshed.download.version.as_deref(), Some("0.2.0"));

            update.restore_ready_after_install(None);
            wait_for(|| {
                let state = update.state();
                state.download.phase == UpdateDownloadPhase::Ready
                    && state.download.version.as_deref() == Some("0.3.0")
            })
            .await;
        });
        assert_eq!(downloader.calls(), 2);
        if cfg!(target_os = "windows") {
            assert_eq!(downloader.installs(), 0);
            assert!(downloader.restart_flags.lock().unwrap().is_empty());
        } else {
            assert_eq!(downloader.installs(), 2);
            assert_eq!(
                *downloader.restart_flags.lock().unwrap(),
                vec![false, false]
            );
        }
        assert_eq!(
            downloader
                .versions
                .lock()
                .unwrap()
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["0.2.0", "0.3.0"]
        );
    }

    #[test]
    fn concurrent_download_requests_share_one_transfer() {
        let temp = tempfile::tempdir().unwrap();
        let fetcher = FakeFetcher::new(vec![Ok(remote_release("0.2.0"))]);
        let downloader = FakeDownloader::new();
        downloader.block.store(true, AtomicOrdering::SeqCst);
        let update = service_with_downloader(
            temp.path(),
            true,
            false,
            "0.1.1",
            FakeClock::new(100_000),
            &fetcher,
            &downloader,
        );
        let runtime = tokio::runtime::Runtime::new().unwrap();

        runtime.block_on(async {
            update.check(CheckTrigger::Manual).await.unwrap();
            let first_update = update.clone();
            let first = tokio::spawn(async move { first_update.download_update().await });
            downloader.started.notified().await;
            let second_update = update.clone();
            let second = tokio::spawn(async move { second_update.download_update().await });
            tokio::time::sleep(Duration::from_millis(30)).await;
            assert_eq!(downloader.calls(), 1);

            downloader.block.store(false, AtomicOrdering::SeqCst);
            downloader.release.notify_one();
            let first_state = first.await.unwrap().unwrap();
            let second_state = second.await.unwrap().unwrap();
            assert!(matches!(
                first_state.download.phase,
                UpdateDownloadPhase::Installing | UpdateDownloadPhase::Ready
            ));
            assert!(matches!(
                second_state.download.phase,
                UpdateDownloadPhase::Installing | UpdateDownloadPhase::Ready
            ));
            wait_for(|| update.state().download.phase == UpdateDownloadPhase::Ready).await;
            assert_eq!(downloader.calls(), 1);
            assert_prepared_in_background(&downloader);
        });
    }

    #[test]
    fn cancelled_download_leader_marks_failed_and_allows_retry() {
        let temp = tempfile::tempdir().unwrap();
        let fetcher = FakeFetcher::new(vec![Ok(remote_release("0.2.0"))]);
        let downloader = FakeDownloader::new();
        downloader.block.store(true, AtomicOrdering::SeqCst);
        let update = service_with_downloader(
            temp.path(),
            true,
            false,
            "0.1.1",
            FakeClock::new(100_000),
            &fetcher,
            &downloader,
        );
        let runtime = tokio::runtime::Runtime::new().unwrap();

        runtime.block_on(async {
            update.check(CheckTrigger::Manual).await.unwrap();
            let downloading = update.clone();
            let task = tokio::spawn(async move { downloading.download_update().await });
            downloader.started.notified().await;
            task.abort();
            let _ = task.await;
            wait_for(|| update.state().download.phase == UpdateDownloadPhase::Failed).await;
            assert!(update.locked().download.flight.is_none());

            downloader.block.store(false, AtomicOrdering::SeqCst);
            update.download_update().await.unwrap();
            wait_for(|| update.state().download.phase == UpdateDownloadPhase::Ready).await;
        });
        assert_eq!(downloader.calls(), 2);
        assert_prepared_in_background(&downloader);
    }

    #[test]
    fn preference_changes_trigger_auto_download_and_preparation() {
        let temp = tempfile::tempdir().unwrap();
        let fetcher = FakeFetcher::new(vec![Ok(remote_release("0.2.0"))]);
        let downloader = FakeDownloader::new();
        let update = service_with_downloader(
            temp.path(),
            true,
            false,
            "0.1.1",
            FakeClock::new(100_000),
            &fetcher,
            &downloader,
        );
        let runtime = tokio::runtime::Runtime::new().unwrap();

        runtime.block_on(async {
            update.check(CheckTrigger::Manual).await.unwrap();
            assert_eq!(update.state().download.phase, UpdateDownloadPhase::Idle);
            assert_eq!(downloader.calls(), 0);

            update.set_preferences(true, true);
            wait_for(|| update.state().download.phase == UpdateDownloadPhase::Ready).await;
            if cfg!(target_os = "windows") {
                assert_eq!(downloader.installs(), 0);
            } else {
                wait_for(|| downloader.installs() == 1).await;
            }

            update.set_preferences(true, false);
            update.set_preferences(true, true);
            tokio::time::sleep(Duration::from_millis(30)).await;
            assert_eq!(downloader.calls(), 1);
            assert_eq!(
                downloader.installs(),
                if cfg!(target_os = "windows") { 0 } else { 1 }
            );

            let restarted = update.install_update().await.unwrap();
            assert_eq!(restarted.download.phase, UpdateDownloadPhase::Idle);
        });
        assert_eq!(downloader.calls(), 1);
        assert_eq!(downloader.installs(), 1);
        assert_eq!(*downloader.restart_flags.lock().unwrap(), vec![false]);
    }
}
