import { getCurrentWindow } from "@tauri-apps/api/window";
import { Copy, Minus, Square, X } from "lucide-react";
import { useEffect, useState } from "react";
import { useAppStore } from "../lib/app-state";

type SnapButtonAppearance = "idle" | "hovered" | "pressed";

export function WindowsTitleBar() {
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
    void mainWindow[action]().catch(() => useAppStore.getState().setError("无法执行窗口操作"));
  };
  const maximizeLabel = maximized ? "还原窗口" : "最大化窗口";
  const MaximizeIcon = maximized ? Copy : Square;

  return <div className="window-titlebar" role="group" aria-label="窗口控制">
    <div className="window-titlebar-drag" data-tauri-drag-region />
    <button type="button" aria-label="最小化窗口" title="最小化窗口" onClick={() => run("minimize")}><Minus size={15} strokeWidth={1.5} aria-hidden /></button>
    <button type="button" aria-label={maximizeLabel} title={maximizeLabel} data-snap-appearance={snapButtonAppearance} onClick={() => run("toggleMaximize")}><MaximizeIcon size={13} strokeWidth={1.5} aria-hidden /></button>
    <button type="button" className="window-titlebar-close" aria-label="关闭窗口" title="关闭窗口" onClick={() => run("close")}><X size={15} strokeWidth={1.5} aria-hidden /></button>
  </div>;
}
