import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import { X } from "lucide-react";
import { command, native } from "../lib/ipc";
import { addressKey, dedupeAddresses, parseManualRecipients } from "../lib/recipients";
import type { Contact, MailAddress } from "../lib/types";
import { useWorkspace } from "../store";

export function RecipientAddresses({ label, values, change, register, disabled = false, autoFocus = false, actions }: {
  label: string;
  values: MailAddress[];
  change: (values: MailAddress[]) => void;
  register: (value: string) => void;
  disabled?: boolean;
  autoFocus?: boolean;
  actions?: ReactNode;
}) {
  const id = useId();
  const listId = id + "-contacts";
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const buffer = useRef("");
  const composing = useRef(false);
  const [composition, setComposition] = useState(false);
  const [text, setText] = useState("");
  const [focused, setFocused] = useState(false);
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(-1);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [queryError, setQueryError] = useState(false);
  const revision = useWorkspace((state) => state.contactRevision);
  const exclude = JSON.stringify(values.map(({ address }) => addressKey(address)));
  const term = text.trim();
  const [result, setResult] = useState<{ term: string; revision: number; exclude: string; contacts: Contact[] } | null>(null);

  useEffect(() => {
    setActive(-1);
    setLoading(false);
    setQueryError(false);
    if (!native || !focused || !open || !term || composition || disabled) return;
    let live = true;
    setLoading(true);
    const timer = window.setTimeout(() => {
      void command("list_contacts", { request: { query: term, limit: 8, exclude: JSON.parse(exclude) as string[] } }).then((page) => {
        if (live) setResult({ term, revision, exclude, contacts: page.contacts });
      }).catch(() => { if (live) { setResult(null); setQueryError(true); } })
        .finally(() => { if (live) setLoading(false); });
    }, 120);
    return () => { live = false; window.clearTimeout(timer); };
  }, [term, focused, open, composition, revision, exclude, disabled]);

  const suggestions = focused && open && !composition && !disabled && result?.term === term && result.revision === revision && result.exclude === exclude
    ? result.contacts : [];
  useEffect(() => {
    if (active >= 0) list.current?.querySelector<HTMLElement>('[aria-selected="true"]')?.scrollIntoView({ block: "nearest" });
  }, [active, result]);
  const write = (value: string) => { buffer.current = value; setText(value); register(value); };
  const clear = () => { write(""); setActive(-1); setResult(null); setError(""); };
  const addManual = () => {
    if (composing.current || !buffer.current.trim() || disabled) return;
    const parsed = parseManualRecipients(buffer.current);
    if (!parsed) { setError("请输入有效的邮箱地址，再按回车确认。"); return; }
    change([...values, ...dedupeAddresses(parsed, new Set(values.map(({ address }) => addressKey(address))))]);
    clear();
  };
  const choose = (contact: Contact) => {
    if (disabled || composing.current) return;
    change([...values, ...dedupeAddresses([{ name: contact.display_name, address: contact.email }], new Set(values.map(({ address }) => addressKey(address))))]);
    clear();
    input.current?.focus();
  };
  return <div className="compose-address-row">
    <label className="compose-label" htmlFor={id}>{label}</label>
    <div className="compose-address-control">
      <div className="compose-address-box">
        {values.map((entry, index) => <span className="address-chip" key={addressKey(entry.address)} title={entry.address}>
          <span className="min-w-0 truncate">{entry.name || entry.address}</span>
          <button type="button" aria-label={"移除 " + entry.address} disabled={disabled} onClick={() => change(values.filter((_, at) => at !== index))}><X size={12} /></button>
        </span>)}
        <input ref={input} id={id} className="compose-address-input" value={text} disabled={disabled} autoFocus={autoFocus}
          placeholder={values.length ? undefined : "输入邮箱或联系人"}
          role="combobox" aria-autocomplete="list" aria-controls={listId} aria-expanded={suggestions.length > 0}
          aria-activedescendant={active >= 0 && suggestions[active] ? listId + "-" + active : undefined}
          aria-describedby={error || (queryError && focused) ? id + "-notice" : undefined} aria-invalid={error ? true : undefined}
          onChange={(event) => { write(event.target.value); setActive(-1); setOpen(true); setError(""); }}
          onFocus={() => { setFocused(true); setOpen(true); }}
          onBlur={() => { setFocused(false); setOpen(false); addManual(); }}
          onCompositionStart={() => { composing.current = true; setComposition(true); setActive(-1); }}
          onCompositionEnd={(event) => { composing.current = false; setComposition(false); write(event.currentTarget.value); }}
          onKeyDown={(event) => {
            if (composing.current || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
            if (event.key === "ArrowDown" && suggestions.length) { event.preventDefault(); setActive((value) => (value + 1) % suggestions.length); }
            else if (event.key === "ArrowUp" && suggestions.length) { event.preventDefault(); setActive((value) => value <= 0 ? suggestions.length - 1 : value - 1); }
            else if (event.key === "Escape") { event.preventDefault(); setOpen(false); setActive(-1); }
            else if (event.key === "Enter") { event.preventDefault(); if (active >= 0 && suggestions[active]) choose(suggestions[active]); else addManual(); }
            else if (event.key === "," || event.key === ";") { event.preventDefault(); addManual(); }
            else if (event.key === "Tab" && active >= 0 && suggestions[active]) choose(suggestions[active]);
            else if (event.key === "Backspace" && !buffer.current && values.length) change(values.slice(0, -1));
          }} autoComplete="off" spellCheck={false} />
      </div>
      {suggestions.length > 0 && <div ref={list} className="recipient-suggestions" id={listId} role="listbox" aria-label={label + "联系人建议"}>
        {suggestions.map((contact, index) => <button key={contact.id} id={listId + "-" + index} type="button" role="option" tabIndex={-1}
          aria-selected={active === index} onPointerDown={(event) => event.preventDefault()} onPointerMove={() => setActive(index)} onClick={() => choose(contact)}>
          <strong>{contact.display_name || contact.email}</strong><span>{contact.email}</span>
        </button>)}
      </div>}
      {(error || (queryError && focused)) && <p id={id + "-notice"} className="recipient-notice" role={error ? "alert" : "status"}>{error || "联系人暂时无法载入，仍可输入邮箱地址。"}</p>}
      {loading && focused && !composition && <span className="sr-only" role="status">正在查找联系人…</span>}
    </div>
    {actions}
  </div>;
}
