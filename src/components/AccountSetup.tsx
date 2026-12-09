import { useI18n } from "../lib/i18n";
import { useId, useLayoutEffect, useRef, useState, type FormEvent } from "react";
import { command } from "../lib/ipc";
import type { SetupMatch } from "../lib/types";
import { AccountDetails, type SetupDetails } from "./AccountDetails";
import { Button } from "./ui/button";

type Lookup = { stage: "matching" } | { stage: "discovering"; match: SetupMatch };

export function AccountSetup() {
  const { t } = useI18n();
  const [email, setEmail] = useState("");
  const [details, setDetails] = useState<SetupDetails | null>(null);
  const [lookup, setLookup] = useState<Lookup | null>(null);
  const [error, setError] = useState("");
  const attempt = useRef<symbol | null>(null);
  const address = useRef<HTMLInputElement>(null);
  const errorId = useId();
  const addressStep = details === null;

  useLayoutEffect(() => {
    if (addressStep) address.current?.focus();
    return () => { attempt.current = null; };
  }, [addressStep]);

  function showDetails(next: SetupDetails) {
    attempt.current = null;
    setLookup(null);
    setEmail(next.match.email);
    setDetails(next);
  }

  async function continueSetup(autoDiscover: boolean, event?: FormEvent<HTMLFormElement>) {
    event?.preventDefault();
    if (attempt.current) return;
    const current = Symbol();
    attempt.current = current;
    setError("");
    setLookup({ stage: "matching" });
    let match: SetupMatch;
    try {
      match = await command("match_account_setup", { email });
    } catch (failure) {
      if (attempt.current !== current) return;
      attempt.current = null;
      setLookup(null);
      setError((failure as Error).message);
      address.current?.focus();
      return;
    }
    if (attempt.current !== current) return;
    if (!autoDiscover || match.profile) {
      showDetails({ match, profile: autoDiscover ? match.profile : null });
      return;
    }
    setLookup({ stage: "discovering", match });
    try {
      const discovery = await command("discover_account_servers", { domain: match.domain });
      if (attempt.current === current) showDetails({ match, profile: null, discovery });
    } catch (failure) {
      if (attempt.current === current) {
        showDetails({ match, profile: null, discoveryError: (failure as Error).message });
      }
    }
  }

  if (details) {
    return <AccountDetails setup={details} onBack={() => setDetails(null)} />;
  }

  const discovering = lookup?.stage === "discovering";
  return <form className="mt-4 space-y-4" noValidate onSubmit={(event) => void continueSetup(true, event)}>
    <label className="field-label">{t("contacts.email")}
      <input ref={address} className="field-input" inputMode="email" autoComplete="email" autoCapitalize="none"
        spellCheck={false} required value={email} aria-invalid={Boolean(error)} aria-describedby={error ? errorId : undefined}
        onChange={(event) => {
          attempt.current = null;
          setEmail(event.target.value);
          setError("");
          setLookup(null);
        }} />
    </label>
    {error && <p id={errorId} role="alert" className="text-sm text-destructive">{error}</p>}
    {lookup && <p role="status" className="text-sm text-muted-foreground">
      {discovering ? t("accounts.findingServers") : t("accounts.findingProvider")}
    </p>}
    <div className="flex flex-wrap justify-end gap-2 border-t border-border pt-4">
      <Button type="button" variant="outline" disabled={lookup?.stage === "matching"} onClick={() => {
        if (discovering) showDetails({ match: lookup.match, profile: null });
        else void continueSetup(false);
      }}>{discovering ? t("accounts.skipToManual") : t("accounts.manual")}</Button>
      <Button type="submit" disabled={Boolean(lookup)}>{t("accounts.continue")}</Button>
    </div>
  </form>;
}
