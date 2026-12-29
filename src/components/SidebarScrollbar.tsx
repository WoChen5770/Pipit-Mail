import { useCallback, useLayoutEffect, useRef, useState, type PointerEvent as ReactPointerEvent, type RefObject } from "react";

const MIN_THUMB_HEIGHT = 28;

type ScrollbarMetrics = {
  trackHeight: number;
  thumbHeight: number;
  thumbTop: number;
};

type DragState = {
  pointerId: number;
  startY: number;
  startScrollTop: number;
  thumbHeight: number;
  trackHeight: number;
  maxScroll: number;
};

function thumbHeightFor(trackHeight: number, scrollHeight: number) {
  return Math.min(trackHeight, Math.max(MIN_THUMB_HEIGHT, (trackHeight * trackHeight) / scrollHeight));
}

export function SidebarScrollbar({ scrollRef }: { scrollRef: RefObject<HTMLDivElement | null> }) {
  const [visible, setVisible] = useState(false);
  const trackRef = useRef<HTMLDivElement>(null);
  const thumbRef = useRef<HTMLDivElement>(null);
  const metricsRef = useRef<ScrollbarMetrics | null>(null);
  const dragRef = useRef<DragState | null>(null);

  const applyMetrics = useCallback((metrics: ScrollbarMetrics | null) => {
    const track = trackRef.current;
    const thumb = thumbRef.current;
    if (!metrics || !track || !thumb) return;
    track.style.height = `${metrics.trackHeight}px`;
    thumb.style.height = `${metrics.thumbHeight}px`;
    thumb.style.transform = `translateY(${metrics.thumbTop}px)`;
  }, []);

  const measure = useCallback(() => {
    const el = scrollRef.current;
    if (!el) return;
    const trackHeight = el.clientHeight;
    const maxScroll = el.scrollHeight - trackHeight;
    if (trackHeight <= 0 || maxScroll <= 1) {
      metricsRef.current = null;
      setVisible((previous) => (previous ? false : previous));
      return;
    }
    const thumbHeight = thumbHeightFor(trackHeight, el.scrollHeight);
    const range = trackHeight - thumbHeight;
    const progress = Math.min(1, Math.max(0, el.scrollTop / maxScroll));
    const thumbTop = range > 0 ? progress * range : 0;
    const previous = metricsRef.current;
    if (
      previous
      && previous.trackHeight === trackHeight
      && Math.abs(previous.thumbHeight - thumbHeight) < 0.25
      && Math.abs(previous.thumbTop - thumbTop) < 0.25
    ) {
      return;
    }
    const next = { trackHeight, thumbHeight, thumbTop };
    metricsRef.current = next;
    applyMetrics(next);
    setVisible((shown) => (shown ? shown : true));
  }, [applyMetrics, scrollRef]);

  useLayoutEffect(() => {
    if (visible) applyMetrics(metricsRef.current);
  }, [visible, applyMetrics]);

  useLayoutEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    let frame = 0;
    const scheduleMeasure = () => {
      if (frame) return;
      frame = requestAnimationFrame(() => {
        frame = 0;
        measure();
      });
    };
    measure();
    const resizeObserver = new ResizeObserver(scheduleMeasure);
    resizeObserver.observe(el);
    const content = el.querySelector<HTMLElement>(".sidebar-scroll-content");
    if (content) resizeObserver.observe(content);
    el.addEventListener("scroll", scheduleMeasure, { passive: true });
    return () => {
      resizeObserver.disconnect();
      el.removeEventListener("scroll", scheduleMeasure);
      if (frame) cancelAnimationFrame(frame);
    };
  }, [measure, scrollRef]);

  const handleThumbPointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) return;
    const el = scrollRef.current;
    if (!el) return;
    const trackHeight = el.clientHeight;
    const maxScroll = el.scrollHeight - trackHeight;
    if (trackHeight <= 0 || maxScroll <= 1) return;
    event.preventDefault();
    event.stopPropagation();
    dragRef.current = {
      pointerId: event.pointerId,
      startY: event.clientY,
      startScrollTop: el.scrollTop,
      thumbHeight: thumbHeightFor(trackHeight, el.scrollHeight),
      trackHeight,
      maxScroll,
    };
    event.currentTarget.setPointerCapture(event.pointerId);
  };

  const handleThumbPointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    const el = scrollRef.current;
    if (!drag || !el || drag.pointerId !== event.pointerId) return;
    const range = drag.trackHeight - drag.thumbHeight;
    if (range <= 0) return;
    el.scrollTop = drag.startScrollTop + ((event.clientY - drag.startY) / range) * drag.maxScroll;
  };

  const handleThumbPointerEnd = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (dragRef.current?.pointerId !== event.pointerId) return;
    dragRef.current = null;
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
  };

  const handleTrackPointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.button !== 0 || event.target !== event.currentTarget) return;
    const el = scrollRef.current;
    if (!el) return;
    const trackHeight = el.clientHeight;
    const maxScroll = el.scrollHeight - trackHeight;
    const rect = event.currentTarget.getBoundingClientRect();
    if (trackHeight <= 0 || maxScroll <= 1 || rect.height <= 0) return;
    const thumbHeight = thumbHeightFor(trackHeight, el.scrollHeight);
    const range = trackHeight - thumbHeight;
    const offsetY = event.clientY - rect.top - thumbHeight / 2;
    const thumbTop = Math.min(range, Math.max(0, offsetY));
    el.scrollTop = range > 0 ? (thumbTop / range) * maxScroll : 0;
    event.preventDefault();
  };

  if (!visible) return null;

  return (
    <div className="sidebar-overlay-scrollbar" aria-hidden="true">
      <div
        ref={trackRef}
        className="sidebar-overlay-scrollbar-track"
        onPointerDown={handleTrackPointerDown}
      >
        <div
          ref={thumbRef}
          className="sidebar-overlay-scrollbar-thumb"
          onPointerDown={handleThumbPointerDown}
          onPointerMove={handleThumbPointerMove}
          onPointerUp={handleThumbPointerEnd}
          onPointerCancel={handleThumbPointerEnd}
          onLostPointerCapture={handleThumbPointerEnd}
        />
      </div>
    </div>
  );
}
