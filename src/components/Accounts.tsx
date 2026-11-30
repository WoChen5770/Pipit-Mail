import { Plus } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { native } from "../lib/ipc";
import { AccountDetails } from "./AccountDetails";
import { AccountSetup } from "./AccountSetup";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";

export function AccountSettingsList() {
  const accounts = useAppStore((state) => state.accounts);
  const open = useAppStore((state) => state.setAccountForm);
  return <section className="settings-section">
    <div className="settings-section-heading"><div><h2>邮箱账户</h2><p>管理邮箱连接、同步状态和账户标识。</p></div>
      <Button size="sm" variant="outline" onClick={() => open("new")}><Plus />添加邮箱</Button>
    </div>
    {accounts.length === 0 && <p className="text-xs text-muted-foreground">尚未添加邮箱账户。</p>}
    <div className="space-y-2.5">
      {accounts.map((account) => <button key={account.id} className="account-settings-card" onClick={() => open(account)}>
        <span className="account-settings-dot" style={{ background: account.color }} aria-hidden="true" />
        <span className="min-w-0 flex-1"><span className="block truncate font-medium">{account.display_name}</span><span className="block truncate text-xs text-muted-foreground">{account.email}</span></span>
        {account.auth_state === "reauth_required" && <span className="text-xs text-destructive">需要重新授权</span>}
        {!account.enabled && <span className="text-xs text-muted-foreground">已暂停</span>}
        <span className="text-xs text-muted-foreground">编辑</span>
      </button>)}
    </div>
  </section>;
}

export function AccountDialog() {
  const form = useAppStore((state) => state.accountForm);
  const close = useAppStore((state) => state.setAccountForm);
  return <Dialog open={form !== null} onOpenChange={(open) => { if (!open) close(null); }} title={form === "new" ? "添加邮箱" : "编辑邮箱账户"}>
    {form && (native
      ? form === "new" ? <AccountSetup /> : <AccountDetails key={form.id} original={form} />
      : <p className="py-4 text-sm text-muted-foreground">请在桌面应用中添加邮箱。</p>)}
  </Dialog>;
}
