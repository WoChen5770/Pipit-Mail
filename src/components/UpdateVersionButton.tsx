import { AlertCircle, ArrowRight, ArrowUpRight, CheckCircle2, Clock3, Download, LoaderCircle, RefreshCw, RotateCcw } from "lucide-react";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { useAppStore } from "../lib/app-state";
import { useI18n } from "../lib/i18n";
import { command, native, onUpdateState } from "../lib/ipc";
import { parseInlineNotes, parseReleaseNotes } from "../lib/release-notes";
import type { UpdateDetectionState, UpdateRelease } from "../lib/types";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";

function emptyState(version: string): UpdateDetectionState {
  return {
    currentVersion: version,
    autoCheckUpdates: true,
    autoDownloadUpdates: true,
    autoRestartUpdates: false,
    checking: false,
    lastCheckedAt: null,
    release: null,
    updateAvailable: false,
    hasUnseenUpdate: false,
    error: null,
    download: {
      phase: "idle",
      version: null,
      downloadedBytes: 0,
      totalBytes: null,
      error: null,
    },
  };
}

function officialReleaseUrl(release: UpdateRelease): string | null {
  try {
    const url = new URL(release.releaseUrl);
    const prefix = "/WoChen5770/Pipit-Mail/releases/tag/";
    const expected = new Set([`${prefix}${release.version}`, `${prefix}v${release.version}`]);
    if (url.protocol !== "https:" || url.hostname !== "github.com" || url.port || url.username || url.password || url.search || url.hash || !expected.has(url.pathname)) {
      return null;
    }
    return url.href;
  } catch {
    return null;
  }
}

function validDate(value: string | null): Date | null {
  if (!value) return null;
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? null : date;
}

function checkedDate(value: number | null): Date | null {
  if (value === null || !Number.isFinite(value) || value < 0) return null;
  const date = new Date(value * 1000);
  return Number.isNaN(date.getTime()) ? null : date;
}

function ReleaseNotes({ notes, emptyLabel }: { notes: string; emptyLabel: string }) {
  const blocks = parseReleaseNotes(notes);
  if (!blocks.length) return <p className="update-dialog-notes-empty">{emptyLabel}</p>;
  return <>
    {blocks.map((block, index) => {
      if (block.kind === "heading") return <h4 key={index}><InlineNotes text={block.text} /></h4>;
      if (block.kind === "paragraph") return <p key={index}>{block.lines.map((line, lineIndex) => <span key={lineIndex}>{lineIndex > 0 && <br />}<InlineNotes text={line} /></span>)}</p>;
      if (block.kind === "code") return <pre key={index}><code>{block.text}</code></pre>;
      const items = block.items.map((item, itemIndex) => <li key={itemIndex}><InlineNotes text={item} /></li>);
      return block.kind === "ordered-list" ? <ol key={index}>{items}</ol> : <ul key={index}>{items}</ul>;
    })}
  </>;
}

function InlineNotes({ text, depth = 0 }: { text: string; depth?: number }) {
  return <>{parseInlineNotes(text).map((node, index) => {
    if (node.kind === "strong") return <strong key={index}>{depth < 3 ? <InlineNotes text={node.text} depth={depth + 1} /> : node.text}</strong>;
    if (node.kind === "code") return <code key={index}>{node.text}</code>;
    return <span key={index}>{node.text}</span>;
  })}</>;
}

function EmptyUpdateState({ icon, title, description }: { icon: ReactNode; title: string; description: string }) {
  return <section className="update-dialog-empty" role="status" aria-live="polite">
    <span className="update-dialog-empty-icon" aria-hidden="true">{icon}</span>
    <div><h3>{title}</h3><p>{description}</p></div>
  </section>;
}

interface UpdateActivityModel {
  tone: "busy" | "ready" | "error" | "idle";
  title: string;
  description: string;
  progress?: {
    indeterminate: boolean;
    percent: number | null;
    label: string;
  };
  note?: string;
}

function UpdateActivity({ activity }: { activity: UpdateActivityModel }) {
  const icon = activity.tone === "busy"
    ? activity.progress
      ? <Download size={20} aria-hidden="true" />
      : <LoaderCircle size={20} className="motion-safe:animate-spin" aria-hidden="true" />
    : activity.tone === "ready"
      ? <CheckCircle2 size={20} aria-hidden="true" />
      : activity.tone === "error"
        ? <AlertCircle size={20} aria-hidden="true" />
        : <Download size={20} aria-hidden="true" />;
  return <section
    className="update-dialog-activity"
    data-tone={activity.tone}
    role={activity.tone === "error" ? "alert" : undefined}
  >
    <span className="update-dialog-activity-icon" aria-hidden="true">{icon}</span>
    <div className="update-dialog-activity-body">
      <div role={activity.tone === "error" ? undefined : "status"} aria-live={activity.tone === "error" ? undefined : "polite"}>
        <h3>{activity.title}</h3>
        <p>{activity.description}</p>
      </div>
      {activity.progress && <div className="update-dialog-progress">
        <div
          className="update-dialog-progress-track"
          role="progressbar"
          aria-label={activity.progress.label}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={activity.progress.indeterminate ? undefined : activity.progress.percent ?? undefined}
        >
          <span
            data-indeterminate={activity.progress.indeterminate || undefined}
            style={activity.progress.indeterminate ? undefined : { width: `${activity.progress.percent ?? 0}%` }}
          />
        </div>
        <span className="update-dialog-progress-label">{activity.progress.label}</span>
      </div>}
      {activity.note && <p className="update-dialog-activity-note">{activity.note}</p>}
    </div>
  </section>;
}

export function UpdateVersionButton({ version }: { version: string }) {
  const { t, formatDateTime, formatNumber, formatBytes } = useI18n();
  const autoCheckUpdates = useAppStore((state) => state.preferences.auto_check_updates);
  const autoDownloadUpdates = useAppStore((state) => state.preferences.auto_download_updates);
  const autoRestartUpdates = useAppStore((state) => state.preferences.auto_restart_updates);
  const updatePreferences = useAppStore((state) => state.updatePreferences);
  const [detection, setDetection] = useState<UpdateDetectionState | null>(null);
  const [open, setOpen] = useState(false);
  const [markFailed, setMarkFailed] = useState(false);
  const opener = useRef<HTMLButtonElement>(null);
  const checkOnOpen = useRef(false);
  const stateRevision = useRef(0);

  useEffect(() => {
    if (!native) {
      setDetection(emptyState(version));
      return;
    }
    let disposed = false;
    let stop: (() => void) | undefined;
    const sync = async () => {
      const revision = ++stateRevision.current;
      try {
        const next = await command("get_update_detection_state");
        if (!disposed && revision === stateRevision.current) setDetection(next);
      } catch (error) {
        if (!disposed && revision === stateRevision.current) {
          setDetection((current) => current ?? {
            ...emptyState(version),
            error: error instanceof Error && error.message ? error.message : t("updates.stateUnavailable"),
          });
        }
      }
    };
    void sync();
    void onUpdateState((next) => {
      if (disposed) return;
      stateRevision.current++;
      setDetection(next);
    }).then((unlisten) => {
      if (disposed) unlisten();
      else {
        stop = unlisten;
        void sync();
      }
    }).catch(() => {});
    const refreshWhenVisible = () => {
      if (document.visibilityState === "visible") void sync();
    };
    document.addEventListener("visibilitychange", refreshWhenVisible);
    window.addEventListener("focus", refreshWhenVisible);
    return () => {
      disposed = true;
      stop?.();
      document.removeEventListener("visibilitychange", refreshWhenVisible);
      window.removeEventListener("focus", refreshWhenVisible);
    };
  }, [t, version]);

  useEffect(() => {
    if (!detection?.hasUnseenUpdate) setMarkFailed(false);
  }, [detection?.hasUnseenUpdate]);

  const currentVersion = detection?.currentVersion || version;
  const release = detection?.release ?? null;
  const checking = detection?.checking ?? false;
  const lastChecked = checkedDate(detection?.lastCheckedAt ?? null);
  const published = validDate(release?.publishedAt ?? null);
  const error = detection?.error || null;
  const releaseUrl = release ? officialReleaseUrl(release) : null;
  const downloadState = detection?.download ?? emptyState(version).download;
  const downloadMatchesRelease = Boolean(release && downloadState.version === release.version);
  const phase = downloadMatchesRelease ? downloadState.phase : "idle";
  const downloadError = downloadMatchesRelease ? downloadState.error : null;
  const downloadedBytes = downloadMatchesRelease ? downloadState.downloadedBytes : 0;
  const totalBytes = downloadMatchesRelease ? downloadState.totalBytes : null;
  const percent = totalBytes && totalBytes > 0
    ? Math.max(0, Math.min(100, Math.round((downloadedBytes / totalBytes) * 100)))
    : null;
  const downloadProgressLabel = percent !== null && totalBytes !== null
    ? t("updates.downloadProgress", {
      downloaded: formatBytes(downloadedBytes),
      total: formatBytes(totalBytes),
      percent: formatNumber(percent),
    })
    : t("updates.downloadProgressUnknown", { downloaded: formatBytes(downloadedBytes) });

  const runManualCheck = useCallback(async () => {
    if (!native) return;
    const revision = ++stateRevision.current;
    setDetection((current) => ({ ...(current ?? emptyState(version)), checking: true, error: null }));
    try {
      const next = await command("check_for_updates");
      if (revision === stateRevision.current) setDetection(next);
    } catch (checkError) {
      if (revision !== stateRevision.current) return;
      const message = checkError instanceof Error && checkError.message ? checkError.message : t("updates.checkFailedDescription");
      setDetection((current) => ({ ...(current ?? emptyState(version)), checking: false, error: message }));
    }
  }, [t, version]);

  const runDownload = useCallback(async () => {
    if (!native) return;
    try {
      const next = await command("download_update");
      setDetection(next);
    } catch (downloadFailure) {
      const message = downloadFailure instanceof Error && downloadFailure.message
        ? downloadFailure.message
        : t("updates.downloadFailedDescription");
      setDetection((current) => {
        if (!current) return current;
        if (current.download.phase === "ready" || current.download.phase === "installing" || (current.download.phase === "failed" && current.download.error)) {
          return current;
        }
        return {
          ...current,
          download: {
            ...current.download,
            phase: "failed",
            version: current.release?.version ?? current.download.version,
            error: message,
          },
        };
      });
    }
  }, [t]);

  const runInstall = useCallback(async () => {
    if (!native) return;
    try {
      const next = await command("install_update");
      setDetection(next);
    } catch (installFailure) {
      const message = installFailure instanceof Error && installFailure.message
        ? installFailure.message
        : t("updates.installErrorUnknown");
      setDetection((current) => {
        if (!current || (current.download.phase !== "ready" && current.download.phase !== "installing")) return current;
        return { ...current, download: { ...current.download, phase: "ready", error: message } };
      });
    }
  }, [t]);

  useEffect(() => {
    if (!open) {
      checkOnOpen.current = false;
      return;
    }
    if (!native || !checkOnOpen.current || !detection) return;
    if (detection.checking || detection.lastCheckedAt !== null) {
      checkOnOpen.current = false;
      return;
    }
    checkOnOpen.current = false;
    void runManualCheck();
  }, [detection, open, runManualCheck]);

  const markSeen = useCallback(async (candidateVersion: string) => {
    if (!native) return;
    const revision = ++stateRevision.current;
    setMarkFailed(false);
    try {
      const next = await command("mark_update_seen", { version: candidateVersion });
      if (revision === stateRevision.current) setDetection(next);
    } catch {
      if (revision === stateRevision.current) setMarkFailed(true);
    }
  }, []);

  useEffect(() => {
    if (open && release?.version && detection?.hasUnseenUpdate) void markSeen(release.version);
  }, [detection?.hasUnseenUpdate, markSeen, open, release?.version]);

  const openDialog = () => {
    checkOnOpen.current = true;
    setMarkFailed(false);
    setOpen(true);
  };
  const closeDialog = () => {
    checkOnOpen.current = false;
    stateRevision.current++;
    setMarkFailed(false);
    setOpen(false);
  };

  const label = detection?.hasUnseenUpdate && release
    ? t("updates.versionButtonUnread", { version: currentVersion || "—", latest: release.version })
    : t("updates.versionButton", { version: currentVersion || "—" });

  let activity: UpdateActivityModel | null = null;
  if (phase === "installing") {
    activity = {
      tone: "busy",
      title: t("updates.installing"),
      description: t("updates.installingDescription"),
    };
  } else if (checking) {
    const note = phase === "downloading"
      ? t("updates.downloading")
      : phase === "verifying"
        ? t("updates.verifying")
        : phase === "ready"
          ? t("updates.downloadReady")
          : phase === "failed"
            ? downloadError || t("updates.downloadFailed")
            : undefined;
    activity = {
      tone: "busy",
      title: t("updates.checking"),
      description: t("updates.checkingDescription"),
      ...(note ? { note } : {}),
    };
  } else if (phase === "downloading") {
    activity = {
      tone: "busy",
      title: t("updates.downloading"),
      description: t("updates.downloadingDescription"),
      progress: { indeterminate: percent === null, percent, label: downloadProgressLabel },
    };
  } else if (phase === "verifying") {
    activity = {
      tone: "busy",
      title: t("updates.verifying"),
      description: t("updates.verifyingDescription"),
    };
  } else if (phase === "failed") {
    activity = {
      tone: "error",
      title: t("updates.downloadFailed"),
      description: downloadError || t("updates.downloadFailedDescription"),
    };
  } else if (phase === "ready") {
    activity = downloadError
      ? { tone: "error", title: t("updates.installFailed"), description: downloadError || t("updates.installErrorUnknown") }
      : {
        tone: "ready",
        title: t("updates.downloadReady"),
        description: autoRestartUpdates ? t("updates.downloadReadyAuto") : t("updates.downloadReadyDescription"),
      };
  } else if (release) {
    activity = { tone: "idle", title: t("updates.availableTitle"), description: t("updates.availableDescription") };
  } else if (error) {
    activity = { tone: "error", title: t("updates.checkFailed"), description: error || t("updates.checkFailedDescription") };
  }

  const emptyTitle = lastChecked ? t("updates.latest") : t("updates.notChecked");
  const emptyDescription = lastChecked
    ? t("updates.latestDescription", { version: currentVersion || "—" })
    : t("updates.notCheckedDescription");
  const refreshLabel = checking
    ? t("updates.checkingShort")
    : error
      ? t("common.retry")
      : lastChecked
        ? t("updates.checkAgain")
        : t("updates.checkNow");
  const showMeta = Boolean(release || lastChecked);

  let primaryAction: ReactNode = null;
  if (release && phase === "idle") {
    primaryAction = <Button type="button" size="sm" disabled={!native || checking} onClick={() => void runDownload()}>
      <Download size={14} aria-hidden="true" />
      {t("updates.downloadUpdate")}
    </Button>;
  } else if (release && phase === "failed") {
    primaryAction = <Button type="button" size="sm" disabled={!native || checking} onClick={() => void runDownload()}>
      <Download size={14} aria-hidden="true" />
      {t("updates.retryDownload")}
    </Button>;
  } else if (release && phase === "ready") {
    primaryAction = <Button type="button" size="sm" disabled={!native || checking} onClick={() => void runInstall()}>
      <RotateCcw size={14} aria-hidden="true" />
      {t("updates.installAndRestart")}
    </Button>;
  }

  return <>
    <button ref={opener} type="button" className="update-version-button" aria-label={label} title={label} onClick={openDialog}>
      <span>v{currentVersion || "—"}</span>
      {detection?.hasUnseenUpdate && release && <span className="update-version-dot" aria-hidden="true" />}
    </button>
    <Dialog
      open={open}
      onOpenChange={(next) => { if (!next) closeDialog(); }}
      onCloseAutoFocus={(event) => {
        event.preventDefault();
        requestAnimationFrame(() => opener.current?.focus());
      }}
      title={t("updates.dialogTitle")}
    >
      <div className="update-dialog">
        <section className="update-dialog-hero" data-state={release ? "available" : checking ? "checking" : error ? "error" : "current"}>
          <div className="update-dialog-version">
            <span>{t("updates.currentVersion")}</span>
            <strong>v{currentVersion || "—"}</strong>
          </div>
          {release ? <>
            <ArrowRight className="update-dialog-route-arrow" size={18} aria-hidden="true" />
            <div className="update-dialog-version update-dialog-version-new">
              <span>{t("updates.availableVersion")}</span>
              <strong>v{release.version}</strong>
            </div>
          </> : <span className="update-dialog-hero-icon" aria-hidden="true">
            {error ? <AlertCircle size={20} /> : checking ? <RefreshCw size={20} /> : lastChecked ? <CheckCircle2 size={20} /> : <Clock3 size={20} />}
          </span>}
        </section>

        {showMeta && <div className="update-dialog-meta" role="status" aria-live="polite">
          {release && (published
            ? <span>{t("updates.published")} <time dateTime={published.toISOString()}>{formatDateTime(published)}</time></span>
            : <span>{t("updates.publishedUnknown")}</span>)}
          {lastChecked && <span>{t("updates.lastChecked")} <time dateTime={lastChecked.toISOString()}>{formatDateTime(lastChecked)}</time></span>}
        </div>}

        {error && release && <div className="update-dialog-alert" role="alert">
          <AlertCircle size={16} aria-hidden="true" />
          <p>{error}</p>
        </div>}

        {activity && <UpdateActivity activity={activity} />}

        {release ? <section className="update-dialog-release">
          <div className="update-dialog-section-heading">
            <h3>{t("updates.releaseNotes")}</h3>
            <span>v{release.version}</span>
          </div>
          <div className="update-dialog-notes" tabIndex={0} role="region" aria-label={t("updates.releaseNotes")}>
            <ReleaseNotes notes={release.notes} emptyLabel={t("updates.emptyNotes")} />
          </div>
        </section> : !activity && <EmptyUpdateState
          icon={lastChecked ? <CheckCircle2 size={22} aria-hidden="true" /> : <Clock3 size={22} aria-hidden="true" />}
          title={emptyTitle}
          description={emptyDescription}
        />}

        {markFailed && <div className="update-dialog-alert update-dialog-mark-alert" role="alert">
          <AlertCircle size={16} aria-hidden="true" />
          <p>{t("updates.markSeenFailed")}</p>
          {release && <button type="button" onClick={() => void markSeen(release.version)}>{t("common.retry")}</button>}
        </div>}

        <div className="update-dialog-options" role="group" aria-label={t("updates.automation")}>
          <label className="settings-toggle update-dialog-option">
            <span>
              <strong>{t("updates.autoCheck")}</strong>
              <small>{t("updates.autoCheckDescription")}</small>
            </span>
            <input
              type="checkbox"
              role="switch"
              checked={autoCheckUpdates}
              disabled={!native || phase === "installing"}
              onChange={(event) => { void updatePreferences({ auto_check_updates: event.target.checked }).catch(() => {}); }}
            />
          </label>
          <label className="settings-toggle update-dialog-option">
            <span>
              <strong>{t("updates.autoDownload")}</strong>
              <small>{t("updates.autoDownloadDescription")}</small>
            </span>
            <input
              type="checkbox"
              role="switch"
              checked={autoDownloadUpdates}
              disabled={!native || phase === "installing"}
              onChange={(event) => { void updatePreferences({ auto_download_updates: event.target.checked }).catch(() => {}); }}
            />
          </label>
          <label className="settings-toggle update-dialog-option">
            <span>
              <strong>{t("updates.autoRestart")}</strong>
              <small>{t("updates.autoRestartDescription")}</small>
            </span>
            <input
              type="checkbox"
              role="switch"
              checked={autoRestartUpdates}
              disabled={!native || phase === "installing"}
              onChange={(event) => { void updatePreferences({ auto_restart_updates: event.target.checked }).catch(() => {}); }}
            />
          </label>
        </div>

        <div className="update-dialog-actions">
          {releaseUrl && <a className="update-dialog-release-link" href={releaseUrl} target="_blank" rel="noreferrer">
            <span>{t("updates.releaseLink")}</span>
            <ArrowUpRight size={14} aria-hidden="true" />
          </a>}
          <Button type="button" size="sm" variant="outline" disabled={checking || phase === "installing" || !native} onClick={() => void runManualCheck()}>
            <RefreshCw size={14} aria-hidden="true" />
            {refreshLabel}
          </Button>
          {primaryAction}
        </div>
      </div>
    </Dialog>
  </>;
}
