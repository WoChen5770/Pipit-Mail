import * as Primitive from "@radix-ui/react-dialog";
import { X } from "lucide-react";
import type { ReactNode } from "react";

export function Dialog(props: { open: boolean; onOpenChange: (open: boolean) => void; title: string; description?: string; children: ReactNode; wide?: boolean; variant?: "default" | "settings" }) {
  const { open, onOpenChange, title, description, children, wide = false, variant = "default" } = props;
  return <Primitive.Root open={open} onOpenChange={onOpenChange}>
    <Primitive.Portal>
      <Primitive.Overlay className="dialog-overlay" />
      <div className="dialog-viewport">
        <Primitive.Content
          onInteractOutside={(event) => {
            if (event.target instanceof Element && event.target.closest(".window-titlebar")) event.preventDefault();
          }}
          onOpenAutoFocus={variant === "settings" ? (event) => event.preventDefault() : undefined}
          className={variant === "settings" ? "settings-dialog dialog-surface" : `dialog-panel dialog-surface ${wide ? "dialog-panel-wide" : "dialog-panel-standard"}`}
        >
          <Primitive.Title className={variant === "settings" ? "sr-only" : "mb-1 text-lg font-semibold"}>{title}</Primitive.Title>
          {description ? <Primitive.Description className="mb-5 text-sm text-muted-foreground">{description}</Primitive.Description> : <Primitive.Description className="sr-only">{title}</Primitive.Description>}
          {children}
          <Primitive.Close aria-label="关闭" className={variant === "settings" ? "settings-close-btn" : "absolute right-4 top-4 rounded-md p-1.5 text-muted-foreground hover:bg-accent"}><X size={variant === "settings" ? 15 : 17} /></Primitive.Close>
        </Primitive.Content>
      </div>
    </Primitive.Portal>
  </Primitive.Root>;
}
