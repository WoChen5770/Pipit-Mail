// Smooths discrete mouse-wheel scrolling in macOS WKWebView, where wheel notches jump
// without native interpolation. Trackpad, Magic Mouse, and smooth-scroll utilities keep
// native momentum and rubber-banding via AppKit's hasPreciseScrollingDeltas signal.

const SPRING_OMEGA = 26; // Critically damped natural frequency (rad/s); settles cleanly in ~240ms.
const SETTLE_DISTANCE_PX = 0.35;
const SETTLE_VELOCITY_PX_S = 8;
const DEFAULT_FRAME_DT_SECONDS = 1 / 60;
const MIN_DT_SECONDS = 1 / 240;
const MAX_DT_SECONDS = 1 / 20;
const EXTERNAL_SYNC_TOLERANCE_PX = 2;
const MACOS_WHEEL_LINE_STEP_PX = 40;
const MACOS_SLOW_NOTCH_LINE_FLOOR_PX = 36;
const MACOS_SLOW_NOTCH_PIXEL_FLOOR_PX = 32;
const SLOW_NOTCH_GAP_MS = 35;
const PRECISE_STREAM_GAP_MS = 22;
const PRECISE_STREAM_HOLD_MS = 140;
const WHEEL_SEQUENCE_HOLD_MS = 450;
const MIN_FALLBACK_DISCRETE_PX = 20;
const MIN_FALLBACK_ISOLATED_PX = 4;

const SCROLL_CANCEL_KEYS = new Set(["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End", " "]);

type NativeWheelMode = "discrete" | "precise";

interface PipitWheelWindow extends Window {
  __PIPIT_WHEEL_MODE__?: NativeWheelMode;
}

const installed = new WeakSet<Document>();

interface GlideState {
  currentTop: number;
  targetTop: number | null;
  velocity: number;
  appliedTop: number;
  lastFrameAt: number | null;
}

function clamp(value: number, min: number, max: number) {
  return Math.max(min, Math.min(max, value));
}

function maxScrollTop(el: HTMLElement) {
  return Math.max(0, el.scrollHeight - el.clientHeight);
}

function readNativeWheelMode(win: Window): NativeWheelMode | null {
  try {
    const topMode = (win.top as PipitWheelWindow | null)?.__PIPIT_WHEEL_MODE__;
    if (topMode === "discrete" || topMode === "precise") return topMode;
  } catch {
    // Ignore cross-origin top access if ever embedded in a sandboxed context.
  }
  const ownMode = (win as PipitWheelWindow).__PIPIT_WHEEL_MODE__;
  return ownMode === "discrete" || ownMode === "precise" ? ownMode : null;
}

function isVerticalScrollableOverflow(overflowY: string | undefined) {
  return overflowY === "auto" || overflowY === "scroll" || overflowY === "overlay";
}

function findScrollableAncestor(target: EventTarget | null, doc: Document, deltaY: number): HTMLElement | null {
  const win = doc.defaultView;
  let node: Node | null = target instanceof Node ? target : null;
  while (node && node !== doc) {
    if (node instanceof HTMLElement) {
      if (node === doc.documentElement) break;
      const style = win?.getComputedStyle(node);
      if (isVerticalScrollableOverflow(style?.overflowY)) {
        const max = maxScrollTop(node);
        if (max > 1) {
          const canMove = deltaY > 0 ? node.scrollTop < max - 0.5 : node.scrollTop > 0.5;
          if (canMove) return node;
          const overscrollY = style?.overscrollBehaviorY;
          if (overscrollY === "contain" || overscrollY === "none") return null;
        }
      }
    }
    node = node.parentNode ?? (node instanceof ShadowRoot ? node.host : null);
  }
  const root = doc.scrollingElement;
  if (root instanceof HTMLElement) {
    const max = maxScrollTop(root);
    if (max > 1 && (deltaY > 0 ? root.scrollTop < max - 0.5 : root.scrollTop > 0.5)) {
      return root;
    }
  }
  return null;
}

export function installSmoothWheelScroll(doc: Document): () => void {
  const win = doc.defaultView;
  if (!win || installed.has(doc) || !/Mac/.test(win.navigator.platform)) return () => {};
  installed.add(doc);

  const states = new WeakMap<HTMLElement, GlideState>();
  const active = new Set<HTMLElement>();
  const motionQuery = win.matchMedia("(prefers-reduced-motion: reduce)");
  let rafId: number | null = null;
  let cleaned = false;
  let lastWheelAt: number | null = null;
  let preciseUntil = 0;
  let wheelUntil = 0;
  let estimatedFrameDt = DEFAULT_FRAME_DT_SECONDS;
  let lastRafAt: number | null = null;

  const reducedMotion = () => motionQuery.matches;

  const stateFor = (el: HTMLElement) => {
    let state = states.get(el);
    if (!state) {
      const top = el.scrollTop;
      state = {
        currentTop: top,
        targetTop: null,
        velocity: 0,
        appliedTop: top,
        lastFrameAt: null,
      };
      states.set(el, state);
    }
    return state;
  };

  const cancelGlide = (el: HTMLElement) => {
    const state = states.get(el);
    if (!state || state.targetTop === null) return;
    state.targetTop = null;
    state.velocity = 0;
    state.lastFrameAt = null;
    active.delete(el);
  };

  const cancelAllGlides = () => {
    if (rafId !== null) {
      win.cancelAnimationFrame(rafId);
      rafId = null;
    }
    for (const el of active) cancelGlide(el);
    active.clear();
    lastRafAt = null;
  };

  const cancelGlideUnder = (target: EventTarget | null) => {
    let node: Node | null = target instanceof Node ? target : null;
    while (node && node !== doc) {
      if (node instanceof HTMLElement) cancelGlide(node);
      node = node.parentNode ?? (node instanceof ShadowRoot ? node.host : null);
    }
    const root = doc.scrollingElement;
    if (root instanceof HTMLElement) cancelGlide(root);
  };

  const isDiscreteWheel = (event: WheelEvent, now: number, gap: number, nativeMode: NativeWheelMode | null) => {
    if (nativeMode === "precise") {
      wheelUntil = 0;
      return false;
    }
    if (nativeMode === "discrete") {
      preciseUntil = 0;
      wheelUntil = now + WHEEL_SEQUENCE_HOLD_MS;
      return true;
    }
    // Fallback heuristic for non-Tauri browser previews or before native sync arrives.
    if (event.deltaMode === 1 || event.deltaMode === 2) {
      preciseUntil = 0;
      wheelUntil = now + WHEEL_SEQUENCE_HOLD_MS;
      return true;
    }
    if (event.deltaMode !== 0) return false;
    const absY = Math.abs(event.deltaY);
    const absX = Math.abs(event.deltaX);
    if (absX > 0.5 || absY < MIN_FALLBACK_ISOLATED_PX) {
      preciseUntil = now + PRECISE_STREAM_HOLD_MS;
      return false;
    }
    if (now < wheelUntil && absY >= 12) {
      wheelUntil = now + WHEEL_SEQUENCE_HOLD_MS;
      return true;
    }
    if (gap < PRECISE_STREAM_GAP_MS || now < preciseUntil) {
      preciseUntil = now + PRECISE_STREAM_HOLD_MS;
      return false;
    }
    if (absY >= MIN_FALLBACK_DISCRETE_PX || gap >= SLOW_NOTCH_GAP_MS) {
      wheelUntil = now + WHEEL_SEQUENCE_HOLD_MS;
      return true;
    }
    return false;
  };

  const wheelImpulsePx = (event: WheelEvent, el: HTMLElement, gap: number, nativeMode: NativeWheelMode | null) => {
    const sign = Math.sign(event.deltaY);
    const magnitude = Math.abs(event.deltaY);
    let px: number;
    if (event.deltaMode === 2) {
      px = magnitude * Math.max(200, el.clientHeight * 0.85);
    } else if (event.deltaMode === 1) {
      px = magnitude * MACOS_WHEEL_LINE_STEP_PX;
      if (gap >= SLOW_NOTCH_GAP_MS && magnitude < 1) {
        px = Math.max(px, MACOS_SLOW_NOTCH_LINE_FLOOR_PX);
      }
    } else {
      px = magnitude;
      // macOS scales isolated slow mouse-wheel clicks down to ~4-16px; lift gently
      // so single clicks feel responsive while keeping accelerated spins native.
      if ((nativeMode === "discrete" || gap >= SLOW_NOTCH_GAP_MS) && gap >= SLOW_NOTCH_GAP_MS && px < MACOS_SLOW_NOTCH_PIXEL_FLOOR_PX) {
        px = MACOS_SLOW_NOTCH_PIXEL_FLOOR_PX;
      }
    }
    const maxStep = Math.max(el.clientHeight * 2, 1200);
    return sign * Math.min(px, maxStep);
  };

  const tick = (now: number) => {
    rafId = null;
    if (cleaned) return;
    if (lastRafAt !== null) {
      const frameDt = (now - lastRafAt) / 1000;
      if (frameDt >= MIN_DT_SECONDS && frameDt <= 1 / 30) {
        estimatedFrameDt = estimatedFrameDt * 0.8 + frameDt * 0.2;
      }
    }
    lastRafAt = now;

    const reduced = reducedMotion();
    for (const el of Array.from(active)) {
      const state = states.get(el);
      if (!state || state.targetTop === null || !el.isConnected) {
        active.delete(el);
        if (state) {
          state.targetTop = null;
          state.velocity = 0;
          state.lastFrameAt = null;
        }
        continue;
      }

      const max = maxScrollTop(el);
      const actualTop = el.scrollTop;
      const expectedTop = clamp(state.appliedTop, 0, max);
      if (Math.abs(actualTop - expectedTop) > EXTERNAL_SYNC_TOLERANCE_PX) {
        cancelGlide(el);
        continue;
      }

      const target = clamp(state.targetTop, 0, max);
      state.targetTop = target;
      state.currentTop = clamp(state.currentTop, 0, max);

      if (reduced) {
        el.scrollTop = target;
        state.currentTop = target;
        state.appliedTop = target;
        state.targetTop = null;
        state.velocity = 0;
        state.lastFrameAt = null;
        active.delete(el);
        continue;
      }

      const dt = state.lastFrameAt === null
        ? clamp(estimatedFrameDt, MIN_DT_SECONDS, MAX_DT_SECONDS)
        : clamp((now - state.lastFrameAt) / 1000, MIN_DT_SECONDS, MAX_DT_SECONDS);
      state.lastFrameAt = now;

      const exp = Math.exp(-SPRING_OMEGA * dt);
      const delta = state.currentTop - target;
      const c2 = state.velocity + SPRING_OMEGA * delta;
      const nextDelta = (delta + c2 * dt) * exp;
      const nextVelocity = (state.velocity - SPRING_OMEGA * c2 * dt) * exp;
      const unclampedNextTop = target + nextDelta;
      const hitBoundary = (unclampedNextTop <= 0 && target <= 0.5) || (unclampedNextTop >= max && target >= max - 0.5);
      const nextTop = clamp(unclampedNextTop, 0, max);

      if (
        hitBoundary
        || (Math.abs(target - nextTop) <= SETTLE_DISTANCE_PX && Math.abs(nextVelocity) <= SETTLE_VELOCITY_PX_S)
      ) {
        el.scrollTop = target;
        state.currentTop = target;
        state.appliedTop = target;
        state.targetTop = null;
        state.velocity = 0;
        state.lastFrameAt = null;
        active.delete(el);
        continue;
      }

      state.currentTop = nextTop;
      state.velocity = nextVelocity;
      state.appliedTop = nextTop;
      el.scrollTop = nextTop;
    }

    if (active.size > 0) {
      rafId = win.requestAnimationFrame(tick);
    } else {
      lastRafAt = null;
    }
  };

  const onWheel = (event: WheelEvent) => {
    if (event.defaultPrevented || event.ctrlKey || event.shiftKey || event.metaKey || event.altKey) return;
    const absY = Math.abs(event.deltaY);
    const absX = Math.abs(event.deltaX);
    if (absY < 0.5 || absX > absY) return;
    const now = win.performance.now();
    const gap = lastWheelAt === null ? Infinity : now - lastWheelAt;
    lastWheelAt = now;
    const nativeMode = readNativeWheelMode(win);
    if (!isDiscreteWheel(event, now, gap, nativeMode)) {
      if (active.size > 0) cancelGlideUnder(event.target);
      return;
    }
    const el = findScrollableAncestor(event.target, doc, event.deltaY);
    if (!el || reducedMotion()) {
      if (active.size > 0) cancelGlideUnder(event.target);
      return;
    }
    const impulse = wheelImpulsePx(event, el, gap, nativeMode);
    if (Math.abs(impulse) < 0.5) return;

    const max = maxScrollTop(el);
    const state = stateFor(el);
    const actualTop = el.scrollTop;
    const isGliding = state.targetTop !== null;
    if (!isGliding || Math.abs(actualTop - clamp(state.appliedTop, 0, max)) > EXTERNAL_SYNC_TOLERANCE_PX) {
      state.currentTop = actualTop;
      state.appliedTop = actualTop;
      state.targetTop = null;
      state.velocity = 0;
      state.lastFrameAt = null;
    }

    event.preventDefault();

    let base = state.currentTop;
    if (state.targetTop !== null) {
      const remaining = state.targetTop - state.currentTop;
      if (Math.abs(remaining) > SETTLE_DISTANCE_PX && Math.sign(remaining) === Math.sign(impulse)) {
        base = state.targetTop;
      } else if (Math.sign(state.velocity) !== Math.sign(impulse)) {
        state.velocity = 0;
      }
    }

    state.targetTop = clamp(base + impulse, 0, max);
    active.add(el);
    if (rafId === null) rafId = win.requestAnimationFrame(tick);
  };

  const onPointerDown = (event: PointerEvent) => {
    if (active.size > 0) cancelGlideUnder(event.target);
  };

  const onKeyDown = (event: KeyboardEvent) => {
    if (active.size > 0 && SCROLL_CANCEL_KEYS.has(event.key)) {
      cancelAllGlides();
    }
  };

  const onVisibilityChange = () => {
    if (doc.visibilityState === "hidden") cancelAllGlides();
  };

  const cleanup = () => {
    if (cleaned) return;
    cleaned = true;
    cancelAllGlides();
    doc.removeEventListener("wheel", onWheel, { capture: true });
    doc.removeEventListener("pointerdown", onPointerDown, { capture: true });
    doc.removeEventListener("keydown", onKeyDown, { capture: true });
    doc.removeEventListener("visibilitychange", onVisibilityChange);
    win.removeEventListener("blur", cancelAllGlides);
    win.removeEventListener("pagehide", cleanup);
    installed.delete(doc);
  };

  doc.addEventListener("wheel", onWheel, { capture: true, passive: false });
  doc.addEventListener("pointerdown", onPointerDown, { capture: true, passive: true });
  doc.addEventListener("keydown", onKeyDown, { capture: true, passive: true });
  doc.addEventListener("visibilitychange", onVisibilityChange);
  win.addEventListener("blur", cancelAllGlides);
  win.addEventListener("pagehide", cleanup, { once: true });
  return cleanup;
}
