const installed = new WeakSet<Document>();
const DEFAULT_HIDE_DELAY_MS = 3000;
const EDGE_HIT_PX = 14;

function isHtmlElement(value: unknown): value is HTMLElement {
  return value !== null && typeof value === "object" && (value as Node).nodeType === 1 && "dataset" in value;
}

function canScrollAxis(overflow: string) {
  return overflow === "auto" || overflow === "scroll" || overflow === "overlay";
}

function findScrollbarEdgeTarget(doc: Document, event: PointerEvent): HTMLElement | null {
  const win = doc.defaultView;
  const root = doc.documentElement;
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
      const canY = current.scrollHeight > current.clientHeight + 1;
      const canX = current.scrollWidth > current.clientWidth + 1;
      if (canY || canX) {
        const rect = current.getBoundingClientRect();
        const nearRight = canY && event.clientX >= rect.right - EDGE_HIT_PX && event.clientX <= rect.right + 2
          && event.clientY >= rect.top && event.clientY <= rect.bottom;
        const nearBottom = canX && event.clientY >= rect.bottom - EDGE_HIT_PX && event.clientY <= rect.bottom + 2
          && event.clientX >= rect.left && event.clientX <= rect.right;
        if (nearRight || nearBottom) {
          const style = win?.getComputedStyle(current);
          if (!style
              || (nearRight && canScrollAxis(style.overflowY))
              || (nearBottom && canScrollAxis(style.overflowX))) {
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

  const timers = new Map<HTMLElement, ReturnType<typeof setTimeout>>();
  let hoveredEdge: HTMLElement | null = null;
  let draggedEl: HTMLElement | null = null;

  const scheduleHide = (el: HTMLElement) => {
    const existing = timers.get(el);
    if (existing !== undefined) clearTimeout(existing);
    if (el === hoveredEdge || el === draggedEl) {
      timers.delete(el);
      return;
    }
    timers.set(el, setTimeout(() => {
      timers.delete(el);
      if (el === hoveredEdge || el === draggedEl) return;
      delete el.dataset.scrolling;
    }, hideDelayMs));
  };

  const reveal = (el: HTMLElement) => {
    if (el.dataset.scrolling !== "true") {
      el.dataset.scrolling = "true";
    }
    scheduleHide(el);
  };

  const onScroll = (event: Event) => {
    const target = event.target === doc || event.target === doc.body
      ? root
      : isHtmlElement(event.target)
        ? event.target
        : null;
    if (target) reveal(target);
  };

  const onPointerMove = (event: PointerEvent) => {
    if (draggedEl && event.buttons === 0) endDrag();
    const next = findScrollbarEdgeTarget(doc, event);
    if (next === hoveredEdge) {
      if (next && next.dataset.scrolling !== "true") reveal(next);
      return;
    }
    const prev = hoveredEdge;
    hoveredEdge = next;
    if (prev) scheduleHide(prev);
    if (next) reveal(next);
  };

  const onPointerDown = (event: PointerEvent) => {
    const target = findScrollbarEdgeTarget(doc, event);
    if (!target) return;
    draggedEl = target;
    reveal(target);
  };

  const endDrag = () => {
    if (!draggedEl) return;
    const prev = draggedEl;
    draggedEl = null;
    scheduleHide(prev);
  };

  const onPointerLeave = () => {
    if (!hoveredEdge) return;
    const prev = hoveredEdge;
    hoveredEdge = null;
    scheduleHide(prev);
  };

  let cleaned = false;
  const cleanup = () => {
    if (cleaned) return;
    cleaned = true;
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
