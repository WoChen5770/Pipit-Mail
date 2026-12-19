import { getCurrentWindow } from "@tauri-apps/api/window";
import { useEffect, useState, type MouseEvent as ReactMouseEvent } from "react";
import { createPortal } from "react-dom";
import { useAppStore } from "../lib/app-state";
import { useI18n } from "../lib/i18n";

const FULLSCREEN_REVEAL_MAX_X = 96;
const FULLSCREEN_REVEAL_MAX_Y = 36;
const FULLSCREEN_HIDE_DELAY_MS = 1400;

function ControlGlyph({ kind }: { kind: "close" | "minimize" | "fullscreen" }) {
  if (kind === "close") {
    return <svg className="mac-window-control-glyph" viewBox="0 0 10 10" aria-hidden="true">
      <path d="M2.6 2.6 7.4 7.4M7.4 2.6 2.6 7.4" fill="none" stroke="currentColor" strokeWidth="1.25" strokeLinecap="round" />
    </svg>;
  }
  if (kind === "minimize") {
    return <svg className="mac-window-control-glyph" viewBox="0 0 10 10" aria-hidden="true">
      <path d="M2.5 5h5" fill="none" stroke="currentColor" strokeWidth="1.25" strokeLinecap="round" />
    </svg>;
  }
  return <svg className="mac-window-control-glyph" viewBox="0 0 10 10" aria-hidden="true">
    <path d="M1.4 1.4h4.2L1.4 5.6zM8.6 8.6H4.4l4.2-4.2z" fill="currentColor" />
  </svg>;
}

export function MacWindowControls() {
  const { t } = useI18n();
  const [mainWindow] = useState(getCurrentWindow);
  const [active, setActive] = useState(true);
  const [fullscreen, setFullscreen] = useState(false);
  const [fullscreenRevealed, setFullscreenRevealed] = useState(false);

  useEffect(() => {
    let disposed = false;
    let focusRevision = 0;
    let fullscreenRevision = 0;
    let fullscreenSyncTimer: number | undefined;
    const syncFocus = () => {
      const request = ++focusRevision;
      void mainWindow.isFocused().then((focused) => {
        if (!disposed && request === focusRevision) setActive(focused);
      }).catch(() => {});
    };
    const syncFullscreen = () => {
      const request = ++fullscreenRevision;
      void mainWindow.isFullscreen().then((value) => {
        if (!disposed && request === fullscreenRevision) setFullscreen(value);
      }).catch(() => {});
    };
    const scheduleFullscreenSync = () => {
      if (fullscreenSyncTimer !== undefined) window.clearTimeout(fullscreenSyncTimer);
      fullscreenSyncTimer = window.setTimeout(() => {
        fullscreenSyncTimer = undefined;
        if (!disposed) syncFullscreen();
      }, 160);
    };
    const subscriptions = [
      mainWindow.onFocusChanged(({ payload }) => {
        if (!disposed) {
          focusRevision++;
          setActive(payload);
        }
      }).then((release) => {
        if (!disposed) syncFocus();
        return release;
      }).catch(() => undefined),
      mainWindow.onResized(scheduleFullscreenSync).then((release) => {
        if (!disposed) syncFullscreen();
        return release;
      }).catch(() => undefined),
    ];
    syncFocus();
    syncFullscreen();
    return () => {
      disposed = true;
      if (fullscreenSyncTimer !== undefined) window.clearTimeout(fullscreenSyncTimer);
      for (const subscription of subscriptions) {
        void subscription.then((release) => release?.());
      }
    };
  }, [mainWindow]);

  useEffect(() => {
    setFullscreenRevealed(false);
    if (!fullscreen) return;
    let hideTimer: number | undefined;
    const cancelHide = () => {
      if (hideTimer !== undefined) {
        window.clearTimeout(hideTimer);
        hideTimer = undefined;
      }
    };
    const hideLater = () => {
      if (hideTimer === undefined) {
        hideTimer = window.setTimeout(() => {
          hideTimer = undefined;
          setFullscreenRevealed(false);
        }, FULLSCREEN_HIDE_DELAY_MS);
      }
    };
    const onPointerMove = (event: PointerEvent) => {
      if (event.clientX <= FULLSCREEN_REVEAL_MAX_X && event.clientY <= FULLSCREEN_REVEAL_MAX_Y) {
        cancelHide();
        setFullscreenRevealed(true);
      } else {
        hideLater();
      }
    };
    window.addEventListener("pointermove", onPointerMove, { passive: true });
    document.documentElement.addEventListener("pointerleave", hideLater);
    return () => {
      cancelHide();
      window.removeEventListener("pointermove", onPointerMove);
      document.documentElement.removeEventListener("pointerleave", hideLater);
    };
  }, [fullscreen]);

  useEffect(() => {
    if (!active) setFullscreenRevealed(false);
  }, [active]);

  const reportFailure = () => useAppStore.getState().setError(t("window.operationFailed"));
  const run = (operation: () => Promise<void>) => {
    void operation().catch(reportFailure);
  };
  const onFullscreenClick = (event: ReactMouseEvent<HTMLButtonElement>) => {
    if (event.altKey) {
      run(() => mainWindow.toggleMaximize());
      return;
    }
    const previous = fullscreen;
    const next = !previous;
    setFullscreenRevealed(false);
    setFullscreen(next);
    void mainWindow.setFullscreen(next).catch(() => {
      setFullscreen(previous);
      reportFailure();
    });
  };
  const fullscreenLabel = fullscreen ? t("window.exitFullScreen") : t("window.enterFullScreen");
  const visible = !fullscreen || fullscreenRevealed;

  return createPortal(
    <div
      className="mac-window-controls"
      role="group"
      aria-label={t("window.controls")}
      data-active={active ? "true" : "false"}
      data-visible={visible ? "true" : "false"}
      data-tauri-drag-region="deep"
    >
      <button type="button" className="mac-window-control" data-kind="close" aria-label={t("window.close")} tabIndex={-1} onClick={() => run(() => mainWindow.close())}>
        <span className="mac-window-control-dot"><ControlGlyph kind="close" /></span>
      </button>
      <button type="button" className="mac-window-control" data-kind="minimize" aria-label={t("window.minimize")} tabIndex={-1} onClick={() => run(() => mainWindow.minimize())}>
        <span className="mac-window-control-dot"><ControlGlyph kind="minimize" /></span>
      </button>
      <button type="button" className="mac-window-control" data-kind="fullscreen" aria-label={fullscreenLabel} tabIndex={-1} onClick={onFullscreenClick}>
        <span className="mac-window-control-dot"><ControlGlyph kind="fullscreen" /></span>
      </button>
    </div>,
    document.body,
  );
}
