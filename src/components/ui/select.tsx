import { useState } from "react";
import * as Dropdown from "@radix-ui/react-dropdown-menu";
import { Check, ChevronDown } from "lucide-react";
import { cn } from "../../lib/utils";

export interface SelectOption {
  value: string;
  label: string;
  disabled?: boolean;
}

export function Select({
  id,
  value,
  onValueChange,
  options,
  placeholder,
  disabled = false,
  required = false,
  ariaLabel,
  className,
  align = "start",
}: {
  id?: string;
  value: string;
  onValueChange: (value: string) => void;
  options: SelectOption[];
  placeholder?: string;
  disabled?: boolean;
  required?: boolean;
  ariaLabel?: string;
  className?: string;
  align?: "start" | "center" | "end";
}) {
  const [open, setOpen] = useState(false);
  const selected = options.find((option) => option.value === value);
  const text = selected?.label ?? placeholder ?? "";
  const isPlaceholder = !selected && Boolean(placeholder);

  return (
    <div className={cn("select-field w-full", className)}>
      <Dropdown.Root open={disabled ? false : open} onOpenChange={(next) => { if (!next || !disabled) setOpen(next); }}>
        <Dropdown.Trigger asChild>
          <button
            id={id}
            type="button"
            disabled={disabled}
            aria-label={ariaLabel}
            aria-haspopup="listbox"
            className="field-input select-trigger"
            data-placeholder={isPlaceholder ? "true" : undefined}
          >
            <span className="select-trigger-label">{text}</span>
            <ChevronDown size={14} className="select-trigger-chevron" aria-hidden="true" />
          </button>
        </Dropdown.Trigger>
        <Dropdown.Portal>
          <Dropdown.Content className="mail-menu select-menu" align={align} sideOffset={5}>
            <Dropdown.RadioGroup value={value} onValueChange={(next) => { setOpen(false); onValueChange(next); }}>
              {options.map((option) => (
                <Dropdown.RadioItem
                  key={option.value}
                  value={option.value}
                  disabled={option.disabled}
                  className="mail-menu-item select-menu-item"
                >
                  <span className="select-menu-label">{option.label}</span>
                  <Dropdown.ItemIndicator className="select-menu-check">
                    <Check size={13} strokeWidth={2.5} aria-hidden="true" />
                  </Dropdown.ItemIndicator>
                </Dropdown.RadioItem>
              ))}
            </Dropdown.RadioGroup>
          </Dropdown.Content>
        </Dropdown.Portal>
      </Dropdown.Root>
      {required && (
        <input
          tabIndex={-1}
          aria-hidden="true"
          className="select-required-proxy"
          required
          disabled={disabled}
          value={selected ? selected.value : ""}
          onChange={() => {}}
        />
      )}
    </div>
  );
}
