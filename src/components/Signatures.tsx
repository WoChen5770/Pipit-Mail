import { lazy, Suspense, useEffect, useState } from "react";
import { PenLine, Plus } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { command, native } from "../lib/ipc";
import type { Signature } from "../lib/types";
import { Button } from "./ui/button";
import { Select } from "./ui/select";

const Editor = lazy(() => import("./Editor").then(({ Editor }) => ({ default: Editor })));

export function Signatures() {
  const { accounts, setError } = useAppStore();
  const [accountId, setAccountId] = useState("");
  const [items, setItems] = useState<Signature[]>([]);
  const [edit, setEdit] = useState<Signature | null>(null);
  const [confirm, setConfirm] = useState(false);
  const selected = accounts.find(({ id }) => id === accountId)?.id ?? accounts[0]?.id;
  const load = async () => { if (selected) setItems(await command("list_signatures", { accountId: selected })); };
  useEffect(() => {
    if (!selected || !native) return;
    let live = true;
    setEdit(null);
    setConfirm(false);
    void command("list_signatures", { accountId: selected }).then((rows) => { if (live) setItems(rows); }).catch((error: Error) => { if (live) setError(error.message); });
    return () => { live = false; };
  }, [selected, setError]);
  if (!selected || !native) return null;
  const update = (patch: Partial<Signature>) => { if (edit) setEdit({ ...edit, ...patch }); };
  return <section className="settings-section">
    <div className="settings-section-heading"><div><h2>邮件签名</h2><p>为不同账户准备新邮件与回复签名。</p></div></div>
    <div className="flex items-center gap-2">
      <Select ariaLabel="签名账户" className="min-w-0 flex-1" value={selected} onValueChange={setAccountId} options={accounts.map((account) => ({ value: account.id, label: account.display_name }))} />
      <Button variant="outline" size="sm" onClick={() => { setConfirm(false); setEdit({ id: "", account_id: selected, name: "", html: "", is_default_new: false, is_default_reply: false }); }}><Plus />添加签名</Button>
    </div>
    {items.map((signature) => <button key={signature.id} className="nav-item" onClick={() => { setConfirm(false); setEdit(signature); }}>
      <PenLine size={14} /><span className="flex-1 truncate">{signature.name}</span>
      <span className="text-xs text-muted-foreground">{[signature.is_default_new && "新邮件", signature.is_default_reply && "回复和转发"].filter(Boolean).join(" · ")}</span>
    </button>)}
    {edit && <form className="compact-editor space-y-3" onSubmit={(event) => {
      event.preventDefault();
      void command("save_signature", { signature: edit }).then(async () => { setEdit(null); await load(); }).catch((error: Error) => setError(error.message));
    }}>
      <label className="field-label">名称<input className="field-input" required maxLength={100} value={edit.name} onChange={(event) => update({ name: event.target.value })} /></label>
      <Suspense fallback={null}><Editor key={edit.id} value={edit.html} onChange={(html) => update({ html })} placeholder="签名正文" /></Suspense>
      <div className="flex flex-wrap gap-4 text-xs">
        <label className="flex items-center gap-1.5"><input type="checkbox" checked={edit.is_default_new} onChange={(event) => update({ is_default_new: event.target.checked })} />新邮件默认</label>
        <label className="flex items-center gap-1.5"><input type="checkbox" checked={edit.is_default_reply} onChange={(event) => update({ is_default_reply: event.target.checked })} />回复和转发默认</label>
      </div>
      <div className="flex justify-end gap-2">
        {edit.id && <Button type="button" className="mr-auto" size="sm" variant={confirm ? "destructive" : "ghost"} onClick={() => {
          if (!confirm) { setConfirm(true); return; }
          void command("delete_signature", { id: edit.id }).then(async () => { setEdit(null); await load(); }).catch((error: Error) => setError(error.message));
        }}>{confirm ? "确认删除" : "删除"}</Button>}
        <Button type="button" variant="outline" size="sm" onClick={() => setEdit(null)}>取消</Button>
        <Button type="submit" size="sm">保存</Button>
      </div>
    </form>}
  </section>;
}
