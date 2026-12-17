import { t, useI18n } from "../lib/i18n";
import { lazy, Suspense, useEffect, useState } from "react";
import { ChevronDown } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { hasSignatureContent } from "../lib/compose-signature";
import { command, native } from "../lib/ipc";
import { crossfadeSurface } from "../lib/surface-motion";
import type { Account, AccountSignature } from "../lib/types";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";

const Editor = lazy(() => import("./Editor").then(({ Editor }) => ({ default: Editor })));

function signaturePreview(html: string) {
  const preview = document.createElement("template");
  preview.innerHTML = html.replace(/<br\s*\/?>|<\/(?:p|div|li)>/gi, "\n");
  return preview.content.textContent?.trim() || t("signatures.imageOrRule");
}

function SignatureBody({ html, onChange, label }: { html: string; onChange: (html: string) => void; label: string }) {
  const { t } = useI18n();
  return <div className="compact-editor">
    <Suspense fallback={<p role="status" className="settings-help">{t("signatures.loadingEditor")}</p>}>
      <Editor value={html} onChange={onChange} placeholder={label} />
    </Suspense>
  </div>;
}

function EditorActions({ busy, onCancel }: { busy: boolean; onCancel: () => void }) {
  const { t } = useI18n();
  return <div className="flex justify-end gap-2">
    <Button type="button" variant="outline" size="sm" disabled={busy} onClick={onCancel}>{t("common.cancel")}</Button>
    <Button type="submit" size="sm" disabled={busy}>{busy ? t("common.saving") : t("common.save")}</Button>
  </div>;
}

export function Signatures() {
  const { t } = useI18n();
  const accounts = useAppStore((state) => state.accounts);
  const [global, setGlobal] = useState("");
  const [dedicated, setDedicated] = useState<AccountSignature[] | null>(null);
  const [activeAccount, setActiveAccount] = useState<string | null>(null);
  const [globalDraft, setGlobalDraft] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => {
    if (!native) return;
    let live = true;
    void Promise.all([command("get_global_signature"), command("list_account_signatures")]).then(([html, items]) => {
      if (live) { setGlobal(html); setDedicated(items); }
    }).catch((failure: Error) => { if (live) setError(failure.message); });
    return () => { live = false; };
  }, []);

  async function saveGlobal() {
    if (globalDraft === null || busy) return;
    setBusy(true);
    setError("");
    try {
      setGlobal(await command("save_global_signature", { html: globalDraft }));
      setGlobalDraft(null);
    } catch (failure) {
      setError((failure as Error).message);
    } finally {
      setBusy(false);
    }
  }

  return <section className="settings-section">
    <div className="settings-section-heading"><h2>{t("settings.signatures")}</h2></div>
    <section className="space-y-2">
      <h3 className="text-sm font-semibold">{t("signatures.global")}</h3>
      <section className="settings-card settings-card-padded">
        <div className="flex items-start justify-between gap-3">
          <p className="settings-help min-w-0">{t("signatures.globalHint")}</p>
          <Button type="button" variant="outline" size="sm" disabled={!dedicated || globalDraft !== null}
            onClick={() => setGlobalDraft(global)}>{global ? t("compose.edit") : t("signatures.setup")}</Button>
        </div>
        {error && <p role="alert" className="text-xs text-destructive">{error}</p>}
        {globalDraft === null ? (global && <p className="line-clamp-2 whitespace-pre-line break-words text-xs text-muted-foreground">
          {signaturePreview(global)}
        </p>) : <form className="space-y-3" aria-label={t("signatures.editGlobal")} onSubmit={(event) => { event.preventDefault(); void saveGlobal(); }}>
          <SignatureBody html={globalDraft} onChange={setGlobalDraft} label={t("signatures.globalBody")} />
          <div className="flex flex-wrap items-center justify-between gap-2">
            <Button type="button" variant="ghost" size="sm" disabled={busy || !globalDraft} onClick={() => setGlobalDraft("")}>{t("signatures.clearBody")}</Button>
            <EditorActions busy={busy} onCancel={() => setGlobalDraft(null)} />
          </div>
        </form>}
      </section>
    </section>
    <section className="space-y-2">
      <h3 className="text-sm font-semibold">{t("signatures.account")}</h3>
      {accounts.length === 0 && <p className="settings-help">{t("signatures.accountHint")}</p>}
      {dedicated && accounts.map((account) => <AccountSignatureRow key={account.id} account={account}
        signature={dedicated.find((item) => item.account_id === account.id)} expanded={activeAccount === account.id}
        onToggle={() => setActiveAccount(activeAccount === account.id ? null : account.id)}
        onSave={(signature) => {
          setDedicated((current) => [...(current ?? []).filter((item) => item.account_id !== account.id), ...(signature ? [signature] : [])]);
          setActiveAccount((current) => current === account.id ? null : current);
        }} />)}
    </section>
  </section>;
}

function AccountSignatureRow({ account, signature, expanded, onToggle, onSave }: {
  account: Account; signature?: AccountSignature; expanded: boolean;
  onToggle: () => void; onSave: (signature: AccountSignature | null) => void;
}) {
  const { t } = useI18n();
  const toggle = () => crossfadeSurface("settings", onToggle);
  return <div className="settings-card">
    <button type="button" className="signature-account-row" aria-expanded={expanded} onClick={toggle}>
      <span className="account-settings-dot" style={{ background: account.color }} aria-hidden="true" />
      <span className="min-w-0 flex-1">
        <span className="block truncate text-sm font-medium">{account.display_name}</span>
        <span className="block truncate text-xs text-muted-foreground">{account.email}</span>
      </span>
      <span className="shrink-0 text-xs text-muted-foreground">{signature ? t("signatures.custom") : t("signatures.useGlobal")}</span>
      <ChevronDown className="signature-account-chevron size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
    </button>
    {expanded && <AccountSignatureEditor accountId={account.id} signature={signature} onCancel={toggle} onSave={onSave} />}
  </div>;
}

function AccountSignatureEditor({ accountId, signature, onCancel, onSave }: {
  accountId: string; signature?: AccountSignature; onCancel: () => void; onSave: (signature: AccountSignature | null) => void;
}) {
  const { t } = useI18n();
  const [html, setHtml] = useState(signature?.html ?? "");
  const [confirmRemove, setConfirmRemove] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  async function save(content: string) {
    if (busy) return;
    setBusy(true);
    setError("");
    try {
      onSave(await command("save_account_signature", { accountId, html: content }));
    } catch (failure) {
      setError((failure as Error).message);
    } finally {
      setBusy(false);
    }
  }

  return <form aria-label={t("signatures.editCustom")} className="space-y-3 border-t border-border px-3.5 py-3"
    onSubmit={(event) => {
      event.preventDefault();
      if (signature && !hasSignatureContent(html)) setConfirmRemove(true);
      else void save(html);
    }}>
    <SignatureBody html={html} onChange={setHtml} label={t("signatures.customBody")} />
    {error && <p role="alert" className="text-xs text-destructive">{error}</p>}
    <div className="flex flex-wrap items-center justify-end gap-2">
      {signature && <Button type="button" variant="ghost" size="sm" className="mr-auto" disabled={busy}
        onClick={() => setConfirmRemove(true)}>{t("signatures.useGlobal")}</Button>}
      <EditorActions busy={busy} onCancel={onCancel} />
    </div>
    {confirmRemove && <Dialog open title={t("signatures.removeCustom")} description={t("signatures.removeHint")}
      onOpenChange={(open) => { if (!open) setConfirmRemove(false); }}>
      <div className="flex justify-end gap-2">
        <Button type="button" variant="outline" onClick={() => setConfirmRemove(false)}>{t("common.cancel")}</Button>
        <Button type="button" variant="destructive" onClick={() => { setConfirmRemove(false); void save(""); }}>{t("accounts.confirmRemove")}</Button>
      </div>
    </Dialog>}
  </form>;
}
