import { useI18n } from "../lib/i18n";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Copy, Minus, Square, X } from "lucide-react";
import { useEffect, useState } from "react";
import { useAppStore } from "../lib/app-state";

type SnapButtonAppearance = "idle" | "hovered" | "pressed";

export function WindowsTitleBar() {
  const { t } = useI18n();
  const [mainWindow] = useState(getCurrentWindow);
  const [maximized, setMaximized] = useState(false);
  const [snapButtonAppearance, setSnapButtonAppearance] = useState<SnapButtonAppearance>("idle");

  useEffect(() => {
    let disposed = false;
    let revision = 0;
    const syncMaximized = () => {
      const request = ++revision;
      void mainWindow.isMaximized().then((value) => {
        if (!disposed && revision === request) setMaximized(value);
      }).catch(() => {});
    };
    const subscriptions = [
      mainWindow.onResized(syncMaximized).then((release) => {
        if (!disposed) syncMaximized();
        return release;
      }).catch(() => undefined),
      mainWindow.listen<SnapButtonAppearance>("windows-snap-button", ({ payload }) => {
        if (!disposed) setSnapButtonAppearance(payload);
      }).catch(() => undefined),
    ];
    return () => {
      disposed = true;
      for (const subscription of subscriptions) {
        void subscription.then((release) => release?.());
      }
    };
  }, [mainWindow]);

  const run = (action: "minimize" | "toggleMaximize" | "close") => {
    void mainWindow[action]().catch(() => useAppStore.getState().setError(t("window.operationFailed")));
  };
  const maximizeLabel = maximized ? t("window.restore") : t("window.maximize");
  const MaximizeIcon = maximized ? Copy : Square;

  return <div className="window-titlebar" role="group" aria-label={t("window.controls")}>
    <div className="window-titlebar-drag" data-tauri-drag-region />
    <button type="button" aria-label={t("window.minimize")} title={t("window.minimize")} onClick={() => run("minimize")}><Minus size={15} strokeWidth={1.5} aria-hidden /></button>
    <button type="button" aria-label={maximizeLabel} title={maximizeLabel} data-snap-appearance={snapButtonAppearance} onClick={() => run("toggleMaximize")}><MaximizeIcon size={13} strokeWidth={1.5} aria-hidden /></button>
    <button type="button" className="window-titlebar-close" aria-label={t("window.close")} title={t("window.close")} onClick={() => run("close")}><X size={15} strokeWidth={1.5} aria-hidden /></button>
  </div>;
}
