const installed = new WeakSet<Document>();
const DEFAULT_HIDE_DELAY_MS = 3000;
const EDGE_HIT_PX = 14;

function isHtmlElement(value: unknown): value is HTMLElement {
  return value !== null && typeof value === "object" && (value as Node).nodeType === 1 && "dataset" in value;
}

function canScrollAxis(overflow: string) {
  return overflow === "auto" || overflow === "scroll" || overflow === "overlay";
}

const SCROLLABILITY_CACHE_TTL_MS = 1000;

type ScrollabilityEntry = {
  scrollableX: boolean;
  scrollableY: boolean;
  checkedAt: number;
};

function getScrollability(
  el: HTMLElement,
  win: Window | null,
  cache: WeakMap<HTMLElement, ScrollabilityEntry>,
  now: number,
): ScrollabilityEntry {
  const cached = cache.get(el);
  if (cached && now - cached.checkedAt < SCROLLABILITY_CACHE_TTL_MS) {
    return cached;
  }
  const style = win?.getComputedStyle(el);
  const entry: ScrollabilityEntry = style
    ? {
      scrollableX: canScrollAxis(style.overflowX),
      scrollableY: canScrollAxis(style.overflowY),
      checkedAt: now,
    }
    : { scrollableX: true, scrollableY: true, checkedAt: now };
  cache.set(el, entry);
  return entry;
}

function findScrollbarEdgeTarget(
  doc: Document,
  event: PointerEvent,
  cache: WeakMap<HTMLElement, ScrollabilityEntry>,
): HTMLElement | null {
  const win = doc.defaultView;
  const root = doc.documentElement;
  const now = Date.now();
  let current: Node | null = event.target as Node | null;
  while (current && current !== doc) {
    if (isHtmlElement(current)) {
      if (current === root) {
        if (win) {
          const canY = root.scrollHeight > root.clientHeight + 1;
          const canX = root.scrollWidth > root.clientWidth + 1;
          if ((canY && win.innerWidth - event.clientX <= EDGE_HIT_PX)
              || (canX && win.innerHeight - event.clientY <= EDGE_HIT_PX)) {
            return root;
          }
        }
        break;
      }
      const { scrollableX, scrollableY } = getScrollability(current, win, cache, now);
      if (scrollableY || scrollableX) {
        const canY = scrollableY && current.scrollHeight > current.clientHeight + 1;
        const canX = scrollableX && current.scrollWidth > current.clientWidth + 1;
        if (canY || canX) {
          const rect = current.getBoundingClientRect();
          const nearRight = canY && event.clientX >= rect.right - EDGE_HIT_PX && event.clientX <= rect.right + 2
            && event.clientY >= rect.top && event.clientY <= rect.bottom;
          const nearBottom = canX && event.clientY >= rect.bottom - EDGE_HIT_PX && event.clientY <= rect.bottom + 2
            && event.clientX >= rect.left && event.clientX <= rect.right;
          if (nearRight || nearBottom) {
            return current;
          }
        }
      }
    }
    current = current.parentNode;
  }
  return null;
}

export function installAutoHideScrollbars(doc: Document, hideDelayMs = DEFAULT_HIDE_DELAY_MS): () => void {
  if (installed.has(doc)) return () => {};
  installed.add(doc);

  const root = doc.documentElement;
  const win = doc.defaultView;
  root.dataset.autoHideScrollbars = "true";

  const scrollabilityCache = new WeakMap<HTMLElement, ScrollabilityEntry>();
  const timers = new Map<HTMLElement, ReturnType<typeof setTimeout>>();
  const timerResetAt = new Map<HTMLElement, number>();
  const scrollResetThrottleMs = Math.min(250, Math.floor(hideDelayMs / 4));
  let hoveredEdge: HTMLElement | null = null;
  let draggedEl: HTMLElement | null = null;
  let pendingMove: { target: EventTarget | null; clientX: number; clientY: number; buttons: number } | null = null;
  let moveRaf: number | null = null;

  const scheduleHide = (el: HTMLElement, force = false) => {
    const existing = timers.get(el);
    if (el === hoveredEdge || el === draggedEl) {
      if (existing !== undefined) clearTimeout(existing);
      timers.delete(el);
      timerResetAt.delete(el);
      return;
    }
    const now = Date.now();
    if (!force && existing !== undefined && scrollResetThrottleMs > 0) {
      const lastReset = timerResetAt.get(el) ?? 0;
      if (now - lastReset < scrollResetThrottleMs) return;
    }
    if (existing !== undefined) clearTimeout(existing);
    timerResetAt.set(el, now);
    timers.set(el, setTimeout(() => {
      timers.delete(el);
      timerResetAt.delete(el);
      if (el === hoveredEdge || el === draggedEl) return;
      delete el.dataset.scrolling;
    }, hideDelayMs));
  };

  const reveal = (el: HTMLElement, force = false) => {
    if (el.dataset.scrolling !== "true") {
      el.dataset.scrolling = "true";
      force = true;
    }
    scheduleHide(el, force);
  };

  const onScroll = (event: Event) => {
    const target = event.target === doc || event.target === doc.body
      ? root
      : isHtmlElement(event.target)
        ? event.target
        : null;
    if (target) {
      scrollabilityCache.delete(target);
      reveal(target);
    }
  };

  const processPointerMove = () => {
    moveRaf = null;
    const move = pendingMove;
    pendingMove = null;
    if (!move || cleaned) return;
    if (draggedEl && move.buttons === 0) endDrag();
    const next = findScrollbarEdgeTarget(doc, move as PointerEvent, scrollabilityCache);
    if (next === hoveredEdge) {
      if (next && next.dataset.scrolling !== "true") reveal(next, true);
      return;
    }
    const prev = hoveredEdge;
    hoveredEdge = next;
    if (prev) scheduleHide(prev, true);
    if (next) reveal(next, true);
  };

  const onPointerMove = (event: PointerEvent) => {
    pendingMove = {
      target: event.target,
      clientX: event.clientX,
      clientY: event.clientY,
      buttons: event.buttons,
    };
    if (win && typeof win.requestAnimationFrame === "function") {
      if (moveRaf === null) {
        moveRaf = win.requestAnimationFrame(processPointerMove);
      }
    } else {
      processPointerMove();
    }
  };

  const onPointerDown = (event: PointerEvent) => {
    const target = findScrollbarEdgeTarget(doc, event, scrollabilityCache);
    if (!target) return;
    draggedEl = target;
    reveal(target, true);
  };

  const endDrag = () => {
    if (!draggedEl) return;
    const prev = draggedEl;
    draggedEl = null;
    scheduleHide(prev, true);
  };

  const onPointerLeave = () => {
    if (moveRaf !== null && win && typeof win.cancelAnimationFrame === "function") {
      win.cancelAnimationFrame(moveRaf);
      moveRaf = null;
    }
    pendingMove = null;
    if (!hoveredEdge) return;
    const prev = hoveredEdge;
    hoveredEdge = null;
    scheduleHide(prev, true);
  };

  let cleaned = false;
  const cleanup = () => {
    if (cleaned) return;
    cleaned = true;
    if (moveRaf !== null && win && typeof win.cancelAnimationFrame === "function") {
      win.cancelAnimationFrame(moveRaf);
      moveRaf = null;
    }
    pendingMove = null;
    doc.removeEventListener("scroll", onScroll, true);
    doc.removeEventListener("pointermove", onPointerMove, true);
    doc.removeEventListener("pointerdown", onPointerDown, true);
    root.removeEventListener("pointerleave", onPointerLeave);
    win?.removeEventListener("pointerup", endDrag, true);
    win?.removeEventListener("pointercancel", endDrag, true);
    win?.removeEventListener("mouseup", endDrag, true);
    win?.removeEventListener("blur", endDrag);
    win?.removeEventListener("pagehide", cleanup);
    if (win && win !== window) {
      window.removeEventListener("pointerup", endDrag, true);
      window.removeEventListener("pointercancel", endDrag, true);
      window.removeEventListener("mouseup", endDrag, true);
    }
    for (const [el, timer] of timers.entries()) {
      clearTimeout(timer);
      delete el.dataset.scrolling;
    }
    timers.clear();
    timerResetAt.clear();
    if (hoveredEdge) delete hoveredEdge.dataset.scrolling;
    if (draggedEl) delete draggedEl.dataset.scrolling;
    hoveredEdge = null;
    draggedEl = null;
    delete root.dataset.autoHideScrollbars;
    installed.delete(doc);
  };

  doc.addEventListener("scroll", onScroll, { capture: true, passive: true });
  doc.addEventListener("pointermove", onPointerMove, { capture: true, passive: true });
  doc.addEventListener("pointerdown", onPointerDown, { capture: true, passive: true });
  root.addEventListener("pointerleave", onPointerLeave, { passive: true });
  win?.addEventListener("pointerup", endDrag, { capture: true, passive: true });
  win?.addEventListener("pointercancel", endDrag, { capture: true, passive: true });
  win?.addEventListener("mouseup", endDrag, { capture: true, passive: true });
  win?.addEventListener("blur", endDrag);
  win?.addEventListener("pagehide", cleanup, { once: true });
  if (win && win !== window) {
    window.addEventListener("pointerup", endDrag, { capture: true, passive: true });
    window.addEventListener("pointercancel", endDrag, { capture: true, passive: true });
    window.addEventListener("mouseup", endDrag, { capture: true, passive: true });
  }

  return cleanup;
}
