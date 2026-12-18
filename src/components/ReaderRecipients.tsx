import { Fragment, useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type RefObject } from "react";
import { createPortal } from "react-dom";
import * as Tooltip from "@radix-ui/react-tooltip";
import { Mail } from "lucide-react";
import { useI18n } from "../lib/i18n";
import type { MailAddress } from "../lib/types";
import { Button } from "./ui/button";

function displayName(entry: MailAddress) {
  return entry.name.trim() || entry.address;
}

function RecipientButton({ entry, clipped, onSelect }: {
  entry: MailAddress;
  clipped: boolean;
  onSelect: (recipient: MailAddress, anchor: HTMLButtonElement) => void;
}) {
  const { t } = useI18n();
  const name = entry.name.trim();
  const label = name && name !== entry.address ? `${name} <${entry.address}>` : entry.address;
  const button = <button
    type="button"
    className={"reader-recipient" + (clipped ? " reader-recipient-clip" : "")}
    aria-label={t("reader.recipientAction", { name: label })}
    onClick={(event) => onSelect(entry, event.currentTarget)}
  >{displayName(entry)}</button>;
  if (!name || name === entry.address) return button;
  return <Tooltip.Root>
    <Tooltip.Trigger asChild>{button}</Tooltip.Trigger>
    <Tooltip.Portal>
      <Tooltip.Content className="reader-recipient-tooltip" side="top" sideOffset={5} collisionPadding={8}>{entry.address}</Tooltip.Content>
    </Tooltip.Portal>
  </Tooltip.Root>;
}

function RecipientRow({
  label, items, listId, controls, separator, expanded, showCollapse, moreLabel, collapseLabel,
  onExpand, onCollapse, onSelect, collapseRef,
}: {
  label: string;
  items: MailAddress[];
  listId: string;
  controls: string;
  separator: string;
  expanded: boolean;
  showCollapse: boolean;
  moreLabel: string;
  collapseLabel: string;
  onExpand: () => void;
  onCollapse: () => void;
  onSelect: (recipient: MailAddress, anchor: HTMLButtonElement) => void;
  collapseRef: RefObject<HTMLButtonElement | null>;
}) {
  const rowRef = useRef<HTMLDivElement>(null);
  const measureRef = useRef<HTMLDivElement>(null);
  const [visibleCount, setVisibleCount] = useState(items.length);
  const signature = items.map(({ name, address }) => `${name}\u0000${address}`).join("\u0001");

  // Collapsed rows keep complete recipient names visible; only a measured overflow turns into an expandable ellipsis.
  useLayoutEffect(() => {
    if (expanded) return;
    const row = rowRef.current;
    const measure = measureRef.current;
    if (!row || !measure) return;
    let live = true;
    let frame: number | null = null;
    const update = () => {
      if (!live) return;
      const maxWidth = row.clientWidth;
      if (maxWidth <= 0) return;
      const labelNode = measure.querySelector<HTMLElement>("[data-measure-label]");
      const listNode = measure.querySelector<HTMLElement>("[data-measure-list]");
      const moreNode = measure.querySelector<HTMLElement>("[data-measure-more]");
      const chips = measure.querySelectorAll<HTMLElement>("[data-measure-item]");
      if (!labelNode || !listNode || !moreNode || chips.length !== items.length || chips.length === 0) return;
      const labelWidth = labelNode.getBoundingClientRect().width;
      const listLeft = listNode.getBoundingClientRect().left;
      const lastRight = chips[chips.length - 1].getBoundingClientRect().right - listLeft;
      if (labelWidth + lastRight <= maxWidth + 0.5) {
        setVisibleCount(items.length);
        return;
      }
      const moreWidth = moreNode.getBoundingClientRect().width;
      const budget = maxWidth + 0.5 - labelWidth - moreWidth;
      let fit = 0;
      for (let index = 0; index < chips.length; index++) {
        if (chips[index].getBoundingClientRect().right - listLeft <= budget) fit = index + 1;
        else break;
      }
      setVisibleCount(fit);
    };
    const scheduleUpdate = () => {
      if (frame !== null) return;
      frame = window.requestAnimationFrame(() => {
        frame = null;
        update();
      });
    };
    update();
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(scheduleUpdate);
    observer?.observe(row);
    const fonts = typeof document === "undefined" ? undefined : document.fonts;
    void fonts?.ready.then(() => { if (live) scheduleUpdate(); });
    return () => {
      live = false;
      if (frame !== null) window.cancelAnimationFrame(frame);
      observer?.disconnect();
    };
  }, [expanded, label, separator, signature, items.length]);

  const overflowing = !expanded && visibleCount < items.length;
  const clipped = overflowing && visibleCount === 0;
  const shown = expanded ? items : clipped ? items.slice(0, 1) : items.slice(0, visibleCount);

  return <div className="reader-recipient-row" data-expanded={expanded} ref={rowRef}>
    <span className="reader-recipient-label">{label}</span>
    <span className="reader-recipient-list" id={listId}>
      {shown.map((entry, index) => <Fragment key={`${entry.address}\u0000${index}`}>
        {index > 0 && <span className="reader-recipient-sep" aria-hidden="true">{separator}</span>}
        <RecipientButton entry={entry} clipped={clipped && index === 0} onSelect={onSelect} />
      </Fragment>)}
      {showCollapse && <button ref={collapseRef} type="button" className="reader-recipient-collapse" onClick={onCollapse}>{collapseLabel}</button>}
    </span>
    {overflowing && <button type="button" className="reader-recipient-more" aria-label={moreLabel} aria-expanded={false} aria-controls={controls} onClick={onExpand}>…</button>}
    {!expanded && <div className="reader-recipient-measure" aria-hidden="true" ref={measureRef}>
      <span className="reader-recipient-label" data-measure-label>{label}</span>
      <span className="reader-recipient-list" data-measure-list>
        {items.map((entry, index) => <Fragment key={`${entry.address}\u0000${index}`}>
          {index > 0 && <span className="reader-recipient-sep">{separator}</span>}
          <span className="reader-recipient" data-measure-item>{displayName(entry)}</span>
        </Fragment>)}
      </span>
      <span className="reader-recipient-more" data-measure-more>…</span>
    </div>}
  </div>;
}

function RecipientComposePrompt({ recipient, rect, onClose, onCompose }: {
  recipient: MailAddress;
  rect: DOMRect;
  onClose: (restoreFocus?: boolean) => void;
  onCompose?: (recipient: MailAddress) => void;
}) {
  const { t } = useI18n();
  const panelRef = useRef<HTMLDivElement>(null);
  const confirmRef = useRef<HTMLButtonElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const [position, setPosition] = useState<{ left: number; top: number } | null>(null);
  const name = recipient.name.trim();

  useLayoutEffect(() => {
    const panel = panelRef.current;
    if (!panel) return;
    const panelRect = panel.getBoundingClientRect();
    const margin = 8, gap = 8;
    const left = Math.min(Math.max(rect.left, margin), Math.max(margin, window.innerWidth - margin - panelRect.width));
    let top = rect.bottom + gap;
    if (top + panelRect.height > window.innerHeight - margin) {
      const above = rect.top - gap - panelRect.height;
      top = above >= margin ? above : Math.max(margin, window.innerHeight - margin - panelRect.height);
    }
    setPosition({ left, top });
  }, [rect]);

  useEffect(() => {
    (confirmRef.current ?? cancelRef.current)?.focus({ preventScroll: true });
    const onPointerDown = (event: PointerEvent) => {
      if (panelRef.current?.contains(event.target as Node)) return;
      onClose();
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      event.stopPropagation();
      onClose(true);
    };
    const onViewportChange = () => onClose();
    document.addEventListener("pointerdown", onPointerDown, true);
    document.addEventListener("keydown", onKeyDown, true);
    document.addEventListener("scroll", onViewportChange, true);
    window.addEventListener("resize", onViewportChange);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown, true);
      document.removeEventListener("keydown", onKeyDown, true);
      document.removeEventListener("scroll", onViewportChange, true);
      window.removeEventListener("resize", onViewportChange);
    };
  }, [onClose]);

  const compose = () => {
    onCompose?.({ name, address: recipient.address });
    onClose();
  };

  return createPortal(
    <div ref={panelRef} className="reader-recipient-prompt" role="dialog" aria-label={t("reader.composePromptTitle")} data-recipient-address={recipient.address}
      style={{ left: position?.left ?? rect.left, top: position?.top ?? rect.bottom + 8 }}>
      <p className="reader-recipient-prompt-title">{t("reader.composePromptTitle")}</p>
      <div className="reader-recipient-prompt-target">
        {name && name !== recipient.address && <span className="reader-recipient-prompt-name">{name}</span>}
        <span className="reader-recipient-prompt-address">{recipient.address}</span>
      </div>
      <div className="reader-recipient-prompt-actions">
        <Button ref={cancelRef} type="button" variant="ghost" size="sm" onClick={() => onClose(true)}>{t("common.cancel")}</Button>
        {onCompose && <Button ref={confirmRef} type="button" size="sm" onClick={compose}><Mail aria-hidden="true" />{t("reader.composePromptConfirm")}</Button>}
      </div>
    </div>,
    document.body,
  );
}

export function ReaderRecipients({ to, cc, onCompose }: {
  to: MailAddress[];
  cc: MailAddress[];
  onCompose?: (recipient: MailAddress) => void;
}) {
  const { t, language, formatNumber } = useI18n();
  const [expanded, setExpanded] = useState(false);
  const [prompt, setPrompt] = useState<{ recipient: MailAddress; anchor: HTMLButtonElement; rect: DOMRect } | null>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const collapseRef = useRef<HTMLButtonElement>(null);
  const actionRef = useRef<"expand" | "collapse" | null>(null);
  const promptRef = useRef(prompt);
  const restoreRef = useRef<HTMLButtonElement | null>(null);
  promptRef.current = prompt;
  const baseId = useId();
  const toListId = baseId + "-to";
  const ccListId = baseId + "-cc";
  const total = to.length + cc.length;
  const separator = language === "en" ? ", " : "、";
  const controls = [to.length ? toListId : null, cc.length ? ccListId : null].filter(Boolean).join(" ");
  const moreLabel = t("reader.showAllRecipients", { count: formatNumber(total) });
  const collapseLabel = t("reader.collapseRecipients");

  const expand = useCallback(() => { actionRef.current = "expand"; setExpanded(true); }, []);
  const collapse = useCallback(() => { actionRef.current = "collapse"; setExpanded(false); }, []);
  const openPrompt = useCallback((recipient: MailAddress, anchor: HTMLButtonElement) => {
    setPrompt({ recipient, anchor, rect: anchor.getBoundingClientRect() });
  }, []);
  const closePrompt = useCallback((restoreFocus = false) => {
    restoreRef.current = restoreFocus ? promptRef.current?.anchor ?? null : null;
    setPrompt(null);
  }, []);

  useEffect(() => {
    if (!prompt && restoreRef.current) {
      const anchor = restoreRef.current;
      restoreRef.current = null;
      if (anchor.isConnected) anchor.focus();
    }
  }, [prompt]);

  useEffect(() => {
    if (actionRef.current === "expand" && expanded) {
      actionRef.current = null;
      collapseRef.current?.focus();
    } else if (actionRef.current === "collapse" && !expanded) {
      actionRef.current = null;
      rootRef.current?.querySelector<HTMLButtonElement>("button.reader-recipient-more, button.reader-recipient")?.focus();
    }
  }, [expanded]);

  if (!total) return null;

  return <>
    <Tooltip.Provider delayDuration={250} skipDelayDuration={120}>
      <div className="reader-recipients" ref={rootRef}>
        {to.length > 0 && <RecipientRow label={t("reader.to")} items={to} listId={toListId} controls={controls} separator={separator}
          expanded={expanded} showCollapse={expanded && cc.length === 0} moreLabel={moreLabel} collapseLabel={collapseLabel}
          onExpand={expand} onCollapse={collapse} onSelect={openPrompt} collapseRef={collapseRef} />}
        {cc.length > 0 && <RecipientRow label={t("reader.cc")} items={cc} listId={ccListId} controls={controls} separator={separator}
          expanded={expanded} showCollapse={expanded} moreLabel={moreLabel} collapseLabel={collapseLabel}
          onExpand={expand} onCollapse={collapse} onSelect={openPrompt} collapseRef={collapseRef} />}
      </div>
    </Tooltip.Provider>
    {prompt && <RecipientComposePrompt recipient={prompt.recipient} rect={prompt.rect} onClose={closePrompt} onCompose={onCompose} />}
  </>;
}
