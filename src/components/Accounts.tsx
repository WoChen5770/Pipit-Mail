import { useI18n } from "../lib/i18n";
import { Plus } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { native } from "../lib/ipc";
import { AccountDetails } from "./AccountDetails";
import { AccountSetup } from "./AccountSetup";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";

export function AccountSettingsList() {
  const { t } = useI18n();
  const accounts = useAppStore((state) => state.accounts);
  const open = useAppStore((state) => state.setAccountForm);
  return <section className="settings-section">
    <div className="settings-section-heading"><div><h2>{t("settings.accounts")}</h2><p>{t("accounts.description")}</p></div>
      <Button size="sm" variant="outline" onClick={() => open("new")}><Plus />{t("sidebar.addAccount")}</Button>
    </div>
    {accounts.length === 0 && <p className="text-xs text-muted-foreground">{t("accounts.empty")}</p>}
    <div className="space-y-2.5">
      {accounts.map((account) => <button key={account.id} className="account-settings-card" onClick={() => open(account)}>
        <span className="account-settings-dot" style={{ background: account.color }} aria-hidden="true" />
        <span className="min-w-0 flex-1"><span className="block truncate font-medium">{account.display_name}</span><span className="block truncate text-xs text-muted-foreground">{account.email}</span></span>
        {account.auth_state === "reauth_required" && <span className="text-xs text-destructive">{t("sidebar.reauthRequired")}</span>}
        {!account.enabled && <span className="text-xs text-muted-foreground">{t("sidebar.paused")}</span>}
        <span className="text-xs text-muted-foreground">{t("compose.edit")}</span>
      </button>)}
    </div>
  </section>;
}

export function AccountDialog() {
  const { t } = useI18n();
  const form = useAppStore((state) => state.accountForm);
  const close = useAppStore((state) => state.setAccountForm);
  return <Dialog open={form !== null} onOpenChange={(open) => { if (!open) close(null); }} title={form === "new" ? t("sidebar.addAccount") : t("accounts.editAccount")}>
    {form && (native
      ? form === "new" ? <AccountSetup /> : <AccountDetails key={form.id} original={form} />
      : <p className="py-4 text-sm text-muted-foreground">{t("accounts.desktopOnly")}</p>)}
  </Dialog>;
}
