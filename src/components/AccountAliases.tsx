import { useI18n } from "../lib/i18n";
import { useState } from "react";
import { Plus } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { command } from "../lib/ipc";
import type { Account, AccountAlias } from "../lib/types";
import { Button } from "./ui/button";

export function AccountAliases({ account, disabled }: { account: Account; disabled: boolean }) {
  const { t } = useI18n();
  const aliases = useAppStore((state) => state.aliases).filter((item) => item.account_id === account.id);
  const [edit, setEdit] = useState<AccountAlias | null>(null);
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState<"accounts.aliasRemoved" | "accounts.aliasSaved" | null>(null);
  const locked = disabled || busy;

  function open(item: AccountAlias | null) {
    setEdit(item);
    setConfirm(false);
    setError("");
    setNotice(null);
  }

  async function save(item: AccountAlias, remove = false) {
    if (locked) return;
    setBusy(true);
    setError("");
    try {
      if (remove) {
        await command("delete_account_alias", { accountId: account.id, id: item.id });
        useAppStore.setState(({ aliases }) => ({ aliases: aliases.filter(({ id }) => id !== item.id) }));
      } else {
        const saved = await command("save_account_alias", { alias: item });
        useAppStore.setState(({ aliases }) => ({ aliases: [...aliases.filter(({ id }) => id !== saved.id), saved]
          .sort((left, right) => left.email.localeCompare(right.email)) }));
      }
      open(null);
      setNotice(remove ? "accounts.aliasRemoved" : "accounts.aliasSaved");
    } catch (failure) {
      setError((failure as Error).message);
    } finally {
      setBusy(false);
    }
  }

  return <section aria-label={t("accounts.aliases")} className="settings-card settings-card-padded">
    <div className="flex items-start justify-between gap-3">
      <div className="min-w-0">
        <h3 className="text-sm font-semibold">{t("accounts.aliases")}</h3>
        <p className="settings-help mt-1">{t("accounts.aliasHint")}</p>
      </div>
      <Button type="button" variant="outline" size="sm" disabled={locked} onClick={() => open({
        id: "", account_id: account.id, email: "", display_name: "", send_enabled: false,
      })}><Plus />{t("accounts.addAlias")}</Button>
    </div>
    {aliases.length > 0 && <ul className="divide-y divide-border">
      {aliases.map((alias) => <li key={alias.id}>
        <button type="button" className="nav-item h-auto min-h-8 w-full py-1.5 text-left" disabled={locked}
          aria-expanded={edit?.id === alias.id} onClick={() => open(alias)}>
          <span className="min-w-0 flex-1">
            <span className="block break-all text-xs font-medium">{alias.email}</span>
            {alias.display_name && <span className="block truncate text-xs text-muted-foreground">{alias.display_name}</span>}
          </span>
          <span className="shrink-0 text-xs text-muted-foreground">{alias.send_enabled ? t("accounts.sendReceive") : t("accounts.receiveOnly")}</span>
          <span className="shrink-0 text-xs text-primary">{t("compose.edit")}</span>
        </button>
      </li>)}
    </ul>}
    {notice && <p role="status" className="text-xs text-primary">{t(notice)}</p>}
    {edit && <form key={edit.id} className="space-y-3 border-t border-border pt-3" aria-label={edit.id ? t("accounts.editAlias") : t("accounts.addEmailAlias")}
      onSubmit={(event) => { event.preventDefault(); void save(edit); }}>
      <fieldset className="space-y-2" disabled={locked}>
        <div className="account-detail-grid">
          <label className="field-label">{t("accounts.aliasAddress")}
            <input autoFocus className="field-input" autoCapitalize="none" spellCheck={false}
              inputMode="email" required value={edit.email} onChange={(event) => setEdit({ ...edit, email: event.target.value })} />
          </label>
          <label className="field-label">{t("accounts.aliasDisplayName")}
            <input className="field-input" value={edit.display_name} placeholder={account.display_name} maxLength={100}
              onChange={(event) => setEdit({ ...edit, display_name: event.target.value })} />
          </label>
        </div>
        <label className="flex items-center gap-2 text-xs"><input type="checkbox" checked={edit.send_enabled}
          onChange={(event) => setEdit({ ...edit, send_enabled: event.target.checked })} />{t("accounts.aliasSending")}</label>
      </fieldset>
      {error && <p role="alert" className="text-xs text-destructive">{error}</p>}
      <div className="flex flex-wrap justify-end gap-2">
        {edit.id && <Button type="button" variant={confirm ? "destructive" : "ghost"} size="sm" className="mr-auto" disabled={locked}
          onClick={() => { if (confirm) void save(edit, true); else setConfirm(true); }}>{confirm ? t("accounts.confirmRemove") : t("accounts.removeAlias")}</Button>}
        <Button type="button" variant="outline" size="sm" disabled={locked} onClick={() => open(null)}>{t("common.cancel")}</Button>
        <Button type="submit" size="sm" disabled={locked}>{busy ? t("common.saving") : t("accounts.saveAlias")}</Button>
      </div>
    </form>}
  </section>;
}
