import { useI18n } from "../../lib/i18n";
import * as Primitive from "@radix-ui/react-dialog";
import { X } from "lucide-react";
import { useLayoutEffect, type ReactNode } from "react";
import { cancelSurfaceCrossfade } from "../../lib/surface-motion";

export function Dialog(props: { open: boolean; onOpenChange: (open: boolean) => void; onEscapeKeyDown?: (event: KeyboardEvent) => void; onCloseAutoFocus?: (event: Event) => void; title: string; description?: string; children: ReactNode; wide?: boolean; variant?: "default" | "settings" | "compose" }) {
  const { t } = useI18n();
  const { open, onOpenChange, onEscapeKeyDown, onCloseAutoFocus, title, description, children, wide = false, variant = "default" } = props;
  useLayoutEffect(() => { if (open) cancelSurfaceCrossfade(); }, [open]);
  const panel = variant === "compose" ? "compose-dialog" : wide ? "dialog-panel-wide" : "dialog-panel-standard";
  const titleClass = variant === "settings" ? "sr-only" : variant === "compose" ? "compose-dialog-title" : "mb-1 text-lg font-semibold";
  const closeClass = variant === "settings" ? "settings-close-btn" : variant === "compose" ? "compose-dialog-close" : "absolute right-4 top-4 rounded-md p-1.5 text-muted-foreground hover:bg-accent";
  return <Primitive.Root open={open} onOpenChange={onOpenChange}>
    <Primitive.Portal>
      <Primitive.Overlay className="dialog-overlay" />
      <div className="dialog-viewport">
        <Primitive.Content
          onEscapeKeyDown={onEscapeKeyDown}
          onCloseAutoFocus={onCloseAutoFocus}
          onInteractOutside={(event) => {
            if (event.target instanceof Element && event.target.closest(".window-titlebar, .mac-window-controls")) event.preventDefault();
          }}
          onOpenAutoFocus={variant === "settings" ? (event) => event.preventDefault() : undefined}
          className={variant === "settings" ? "settings-dialog dialog-surface" : `dialog-panel dialog-surface ${panel}`}
        >
          <Primitive.Title className={titleClass}>{title}</Primitive.Title>
          {description ? <Primitive.Description className="mb-5 text-sm text-muted-foreground">{description}</Primitive.Description> : <Primitive.Description className="sr-only">{title}</Primitive.Description>}
          {children}
          <Primitive.Close aria-label={t("common.close")} className={closeClass}><X size={variant === "default" ? 17 : 15} /></Primitive.Close>
        </Primitive.Content>
      </div>
    </Primitive.Portal>
  </Primitive.Root>;
}
