import { flushSync } from "react-dom";

type CrossfadeSurface = "workspace" | "sidebar" | "settings" | "message-list" | "reader" | "draft";
type Crossfade = { surface: CrossfadeSurface; committed: boolean; transition?: ViewTransition };
let currentCrossfade: Crossfade | undefined;

function clearCrossfade(crossfade: Crossfade) {
  if (currentCrossfade !== crossfade) return;
  currentCrossfade = undefined;
  delete document.documentElement.dataset.crossfade;
  delete document.documentElement.dataset.crossfadeTiming;
}

export function cancelSurfaceCrossfade(surface?: CrossfadeSurface) {
  const crossfade = currentCrossfade;
  if (!crossfade || (surface && crossfade.surface !== surface)) return;
  clearCrossfade(crossfade);
  crossfade.transition?.skipTransition();
}

export function cancelPendingCrossfade(surface?: CrossfadeSurface) {
  if (!currentCrossfade?.committed) cancelSurfaceCrossfade(surface);
}

export function crossfadeSurface(surface: CrossfadeSurface, update: () => void, timing: "menu" | "mail" = "menu") {
  cancelSurfaceCrossfade();
  if (typeof document.startViewTransition !== "function"
      || document.visibilityState !== "visible"
      || window.matchMedia("(prefers-reduced-motion: reduce)").matches
      || !document.querySelector(`[data-crossfade-surface="${surface}"]`)?.getClientRects().length) {
    update();
    return;
  }

  const crossfade: Crossfade = { surface, committed: false };
  currentCrossfade = crossfade;
  document.documentElement.dataset.crossfade = surface;
  document.documentElement.dataset.crossfadeTiming = timing;
  const transition = document.startViewTransition(() => {
    // A skipped transition still runs its update callback.
    if (currentCrossfade !== crossfade) return;
    crossfade.committed = true;
    flushSync(update);
  });
  crossfade.transition = transition;
  void transition.ready.catch(() => {});
  void transition.finished.then(() => clearCrossfade(crossfade), () => clearCrossfade(crossfade));
}
