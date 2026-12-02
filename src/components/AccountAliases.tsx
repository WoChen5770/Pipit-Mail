import { useState } from "react";
import { Plus } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { command } from "../lib/ipc";
import type { Account, AccountAlias } from "../lib/types";
import { Button } from "./ui/button";

export function AccountAliases({ account, disabled }: { account: Account; disabled: boolean }) {
  const aliases = useAppStore((state) => state.aliases).filter((item) => item.account_id === account.id);
  const [edit, setEdit] = useState<AccountAlias | null>(null);
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const locked = disabled || busy;

  function open(item: AccountAlias | null) {
    setEdit(item);
    setConfirm(false);
    setError("");
    setNotice("");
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
      setNotice(remove ? "别名已移除" : "别名已保存");
    } catch (failure) {
      setError((failure as Error).message);
    } finally {
      setBusy(false);
    }
  }

  return <section aria-label="邮箱别名" className="settings-card settings-card-padded">
    <div className="flex items-start justify-between gap-3">
      <div className="min-w-0">
        <h3 className="text-sm font-semibold">邮箱别名</h3>
        <p className="settings-help mt-1">请先在邮箱服务商处配置别名的收件转送或发信权限。</p>
      </div>
      <Button type="button" variant="outline" size="sm" disabled={locked} onClick={() => open({
        id: "", account_id: account.id, email: "", display_name: "", send_enabled: false,
      })}><Plus />添加别名</Button>
    </div>
    {aliases.length > 0 && <ul className="divide-y divide-border">
      {aliases.map((alias) => <li key={alias.id}>
        <button type="button" className="nav-item h-auto min-h-8 w-full py-1.5 text-left" disabled={locked}
          aria-expanded={edit?.id === alias.id} onClick={() => open(alias)}>
          <span className="min-w-0 flex-1">
            <span className="block break-all text-xs font-medium">{alias.email}</span>
            {alias.display_name && <span className="block truncate text-xs text-muted-foreground">{alias.display_name}</span>}
          </span>
          <span className="shrink-0 text-xs text-muted-foreground">{alias.send_enabled ? "收信与发信" : "仅收信"}</span>
          <span className="shrink-0 text-xs text-primary">编辑</span>
        </button>
      </li>)}
    </ul>}
    {notice && <p role="status" className="text-xs text-primary">{notice}</p>}
    {edit && <form key={edit.id} className="space-y-3 border-t border-border pt-3" aria-label={edit.id ? "编辑邮箱别名" : "添加邮箱别名"}
      onSubmit={(event) => { event.preventDefault(); void save(edit); }}>
      <fieldset className="space-y-2" disabled={locked}>
        <div className="account-detail-grid">
          <label className="field-label">别名地址
            <input autoFocus className="field-input" autoCapitalize="none" spellCheck={false}
              inputMode="email" required value={edit.email} onChange={(event) => setEdit({ ...edit, email: event.target.value })} />
          </label>
          <label className="field-label">发件人显示名（选填）
            <input className="field-input" value={edit.display_name} placeholder={account.display_name} maxLength={100}
              onChange={(event) => setEdit({ ...edit, display_name: event.target.value })} />
          </label>
        </div>
        <label className="flex items-center gap-2 text-xs"><input type="checkbox" checked={edit.send_enabled}
          onChange={(event) => setEdit({ ...edit, send_enabled: event.target.checked })} />用于发信</label>
      </fieldset>
      {error && <p role="alert" className="text-xs text-destructive">{error}</p>}
      <div className="flex flex-wrap justify-end gap-2">
        {edit.id && <Button type="button" variant={confirm ? "destructive" : "ghost"} size="sm" className="mr-auto" disabled={locked}
          onClick={() => { if (confirm) void save(edit, true); else setConfirm(true); }}>{confirm ? "确认移除" : "移除别名"}</Button>}
        <Button type="button" variant="outline" size="sm" disabled={locked} onClick={() => open(null)}>取消</Button>
        <Button type="submit" size="sm" disabled={locked}>{busy ? "正在保存…" : "保存别名"}</Button>
      </div>
    </form>}
  </section>;
}
