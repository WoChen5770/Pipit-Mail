import { useI18n } from "../lib/i18n";
import { useEffect, useId, useMemo, useRef, useState, type ReactNode } from "react";
import { X } from "lucide-react";
import { command, native } from "../lib/ipc";
import { addressKey, dedupeAddresses, parseManualRecipients } from "../lib/recipients";
import type { Contact, ContactSuggestions, MailAddress } from "../lib/types";
import { useWorkspace } from "../store";

const noContacts: Contact[] = [];

export function RecipientAddresses({ label, values, text, change, changeText, includeMail, toggleMail, disabled = false, autoFocus = false, actions }: {
  label: string;
  values: MailAddress[];
  text: string;
  change: (values: MailAddress[]) => void;
  changeText: (value: string) => void;
  includeMail: boolean;
  toggleMail: () => void;
  disabled?: boolean;
  autoFocus?: boolean;
  actions?: ReactNode;
}) {
  const { t } = useI18n();
  const id = useId();
  const listId = id + "-contacts";
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const composing = useRef(false);
  const [preedit, setPreedit] = useState<string | null>(null);
  const composition = preedit !== null;
  const [focused, setFocused] = useState(false);
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(-1);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<"compose.invalidRecipient" | "">("");
  const [queryError, setQueryError] = useState(false);
  const contactRevision = useWorkspace((state) => state.contactRevision);
  const mailRevision = useWorkspace((state) => state.revision);
  const exclude = useMemo(() => JSON.stringify(values.map(({ address }) => addressKey(address))), [values]);
  const term = text.trim();
  const [result, setResult] = useState<{ key: string; contacts: ContactSuggestions } | null>(null);
  const queryKey = JSON.stringify([term, exclude, includeMail, contactRevision, mailRevision]);

  useEffect(() => {
    setActive(-1);
    setLoading(false);
    setQueryError(false);
    if (!native || !focused || !open || !term || composition || disabled) return;
    let live = true;
    setLoading(true);
    const timer = window.setTimeout(() => {
      void command("suggest_contacts", { request: { query: term, include_mail: includeMail, exclude: JSON.parse(exclude) as string[] } }).then((contacts) => {
        if (live) setResult({ key: queryKey, contacts });
      }).catch(() => { if (live) { setResult(null); setQueryError(true); } })
        .finally(() => { if (live) setLoading(false); });
    }, 120);
    return () => { live = false; window.clearTimeout(timer); };
  }, [term, focused, open, composition, queryKey, exclude, includeMail, disabled]);

  const showPopup = focused && open && !composition && !disabled;
  const matching = showPopup && result?.key === queryKey ? result.contacts : null;
  const saved = matching?.saved ?? noContacts;
  const mail = (includeMail && matching?.mail) || noContacts;
  const suggestions = [...saved, ...mail];
  const notice = (error || (queryError && focused)) && <p id={id + "-notice"} className="recipient-notice"
    role={error ? "alert" : "status"}>{t(error || "compose.contactsUnavailable")}</p>;
  useEffect(() => {
    if (active >= 0) list.current?.querySelector<HTMLElement>('[aria-selected="true"]')?.scrollIntoView({ block: "nearest" });
  }, [active, result]);
  const clear = () => { changeText(""); setActive(-1); setResult(null); setError(""); };
  const addManual = () => {
    const pending = input.current?.value ?? text;
    if (composing.current || !pending.trim() || disabled) return;
    const parsed = parseManualRecipients(pending);
    if (!parsed) { setError("compose.invalidRecipient"); return; }
    change([...values, ...dedupeAddresses(parsed, new Set(values.map(({ address }) => addressKey(address))))]);
    clear();
  };
  const choose = (contact: Contact) => {
    if (disabled || composing.current) return;
    change([...values, ...dedupeAddresses([{ name: contact.display_name, address: contact.email }], new Set(values.map(({ address }) => addressKey(address))))]);
    clear();
    input.current?.focus();
  };
  const option = (contact: Contact, index: number) =>
    <button key={contact.id} id={listId + "-" + index} type="button" role="option" tabIndex={-1}
      aria-selected={active === index} onPointerDown={(event) => event.preventDefault()} onPointerMove={() => setActive(index)} onClick={() => choose(contact)}>
      <strong>{contact.display_name || contact.email}</strong>{contact.display_name && <span>{contact.email}</span>}
    </button>;
  return <div className="compose-address-row">
    <label className="compose-label" htmlFor={id}>{label}</label>
    <div className="compose-address-control" onBlur={(event) => {
      if (event.currentTarget.contains(event.relatedTarget)) return;
      setFocused(false);
      setOpen(false);
      addManual();
    }}>
      <div className="compose-address-box">
        {values.map((entry, index) => <span className="address-chip" key={addressKey(entry.address)} title={entry.address}>
          <span className="min-w-0 truncate">{entry.name || entry.address}</span>
          <button type="button" aria-label={t("compose.removeNamed", { name: entry.address })} disabled={disabled} onClick={() => {
            change(values.filter((_, at) => at !== index));
            input.current?.focus();
          }}><X size={12} /></button>
        </span>)}
        <input ref={input} id={id} className="compose-address-input" value={preedit ?? text} disabled={disabled} autoFocus={autoFocus}
          placeholder={values.length ? undefined : t("compose.recipientPlaceholder")}
          role="combobox" aria-autocomplete="list" aria-controls={showPopup ? listId : undefined} aria-expanded={showPopup}
          aria-activedescendant={active >= 0 && suggestions[active] ? listId + "-" + active : undefined}
          aria-describedby={error || (queryError && focused) ? id + "-notice" : undefined} aria-invalid={error ? true : undefined}
          onChange={(event) => {
            const value = event.currentTarget.value;
            if (composing.current || (event.nativeEvent as InputEvent).isComposing) setPreedit(value);
            else changeText(value);
            setActive(-1);
            setOpen(true);
            setError("");
          }}
          onFocus={() => { setFocused(true); setOpen(true); }}
          onCompositionStart={(event) => { composing.current = true; setPreedit(event.currentTarget.value); setActive(-1); }}
          onCompositionEnd={(event) => { composing.current = false; setPreedit(null); changeText(event.currentTarget.value); }}
          onKeyDown={(event) => {
            if (disabled || composing.current || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
            if (event.key === "ArrowDown" && !open) { event.preventDefault(); setOpen(true); }
            else if (event.key === "ArrowDown" && suggestions.length) { event.preventDefault(); setActive((value) => (value + 1) % suggestions.length); }
            else if (event.key === "ArrowUp" && suggestions.length) { event.preventDefault(); setActive((value) => value <= 0 ? suggestions.length - 1 : value - 1); }
            else if (event.key === "Escape") { event.preventDefault(); setOpen(false); setActive(-1); }
            else if (event.key === "Enter") { event.preventDefault(); if (active >= 0 && suggestions[active]) choose(suggestions[active]); else addManual(); }
            else if (event.key === "," || event.key === ";") { event.preventDefault(); addManual(); }
            else if (event.key === "Tab" && active >= 0 && suggestions[active]) { event.preventDefault(); choose(suggestions[active]); }
            else if (event.key === "Backspace" && !event.currentTarget.value && values.length) change(values.slice(0, -1));
          }} autoComplete="off" spellCheck={false} />
      </div>
      {showPopup && <div className="recipient-suggestions">
        <div className="recipient-suggestions-toolbar">
          <button type="button" className="recipient-suggestions-toggle" aria-pressed={includeMail}
            onClick={() => { toggleMail(); input.current?.focus(); }}
            onKeyDown={(event) => {
              if (event.key !== "Escape") return;
              event.preventDefault();
              input.current?.focus();
              setOpen(false);
              setActive(-1);
            }}>{t("compose.includeRecognized")}</button>
        </div>
        <div ref={list} className="recipient-suggestions-list" id={listId} role="listbox" aria-label={label + t("compose.suggestions")} hidden={!suggestions.length}>
          {saved.map(option)}
          {mail.length > 0 && <div role="group" aria-labelledby={listId + "-mail"}>
            <div className="recipient-suggestions-label" id={listId + "-mail"}>{t("compose.recognized")}</div>
            {mail.map((contact, index) => option(contact, saved.length + index))}
          </div>}
        </div>
        {notice}
      </div>}
      {!showPopup && notice}
      {loading && focused && !composition && <span className="sr-only" role="status">{t("compose.searchingContacts")}</span>}
    </div>
    {actions}
  </div>;
}
