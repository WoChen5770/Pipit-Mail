import { useEffect, useState } from "react";
import { ArrowDown, ArrowUp, GripVertical, Play, Plus, Trash2 } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { command, native } from "../lib/ipc";
import type { Rule, RuleAction, RuleCondition, RuleField, RuleResult } from "../lib/types";
import { useWorkspace } from "../store";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";
import { Select } from "./ui/select";

const conditionFields: [RuleField, string][] = [
  ["account", "邮箱账户"], ["sender", "发件人"], ["recipient", "收件人"],
  ["subject", "主题"], ["body", "正文"], ["has_attachment", "是否有附件"],
];
const actionFields: [RuleAction["type"], string][] = [
  ["mark_read", "标为已读"], ["star", "添加星标"], ["move", "移动到文件夹"], ["mute_notification", "静音通知"], ["delete", "删除邮件"],
];
const newCondition: RuleCondition = { field: "subject", operator: "contains", value: "" };
const emptyRule: Rule = { id: "", name: "", enabled: true, priority: 0, match_mode: "all", conditions: [newCondition], actions: [{ type: "mark_read" }] };
const deletesMail = (rule: Rule) => rule.enabled && rule.actions.some((action) => action.type === "delete");

export function Rules() {
  const { accounts, setError } = useAppStore();
  const folders = useWorkspace((state) => state.folders.folders);
  const [rules, setRules] = useState<Rule[]>([]);
  const [edit, setEdit] = useState<Rule | null>(null);
  const [confirm, setConfirm] = useState(false);
  const [deleteConfirmation, setDeleteConfirmation] = useState<{
    title: string; description: string; label: string; apply: () => void;
  } | null>(null);
  const [dragging, setDragging] = useState("");
  const [folder, setFolder] = useState("");
  const [running, setRunning] = useState(false);
  const [result, setResult] = useState<RuleResult | null>(null);
  const selectable = folders.filter((entry) => entry.selectable);
  const currentFolder = selectable.find((entry) => entry.id === folder)?.id ?? selectable[0]?.id;
  const folderLabel = (account: string, name: string) => (accounts.find(({ id }) => account === id)?.display_name ?? "") + " / " + name;
  const report = (error: Error) => setError(error.message);
  const load = async () => { setRules(await command("list_rules")); };
  const saveRule = (rule: Rule, afterSave: () => void = () => {}) => {
    const apply = () => { void command("save_rule", { rule }).then(async () => { afterSave(); await load(); }).catch(report); };
    if (deletesMail(rule)) {
      setDeleteConfirmation({
        title: "确认启用删除邮件规则",
        description: `规则「${rule.name}」会自动删除符合条件的邮件。无法移入废纸篓的邮件可能被永久删除。`,
        label: "确认启用",
        apply,
      });
    } else apply();
  };
  useEffect(() => {
    if (!native) return;
    let live = true;
    void command("list_rules").then((rules) => { if (live) setRules(rules); }).catch((error: Error) => { if (live) setError(error.message); });
    return () => { live = false; };
  }, [setError]);

  if (!native) return null;
  const update = (patch: Partial<Rule>) => setEdit((current) => current && { ...current, ...patch });
  const setCondition = (index: number, patch: Partial<RuleCondition>) => {
    if (edit) update({ conditions: edit.conditions.map((condition, at) => at === index ? { ...condition, ...patch } : condition) });
  };
  const setAction = (index: number, action: RuleAction) => {
    if (edit) update({ actions: edit.actions.map((entry, at) => at === index ? action : entry) });
  };
  const order = async (from: string, to: number) => {
    const item = rules.find((rule) => rule.id === from);
    if (!item || to < 0 || to >= rules.length) return;
    const updated = rules.filter((rule) => rule.id !== from);
    updated.splice(to, 0, item);
    setRules(updated);
    try { await command("reorder_rules", { ids: updated.map((rule) => rule.id) }); }
    catch (error) { setRules(rules); report(error as Error); }
  };
  const run = async (folderId: string) => {
    setResult(null);
    setRunning(true);
    try { setResult(await command("run_rules", { folderId })); }
    catch (error) { report(error as Error); }
    finally { setRunning(false); }
  };
  const runInFolder = () => {
    if (!currentFolder || running) return;
    const apply = () => { void run(currentFolder); };
    if (!rules.some(deletesMail)) { apply(); return; }
    setDeleteConfirmation({
      title: "确认运行包含删除操作的规则",
      description: "所选文件夹中符合删除规则的邮件会被删除。已在废纸篓或无法移入废纸篓的邮件可能被永久删除。",
      label: "确认运行",
      apply,
    });
  };
  return <section className="settings-section">
    <div className="settings-section-heading"><div><h2>收信规则</h2><p>按条件自动整理收到的邮件。</p></div></div>
    <div className="flex justify-end"><Button variant="outline" size="sm" onClick={() => { setEdit(emptyRule); setConfirm(false); }}><Plus />添加规则</Button></div>
    {!rules.length && !edit && <p className="text-xs text-muted-foreground">暂无规则</p>}
    {rules.map((rule, index) => <div key={rule.id} className={"rule-row" + (dragging === rule.id ? " opacity-50" : "")}
      onDragOver={(event) => { if (dragging) event.preventDefault(); }}
      onDrop={(event) => { event.preventDefault(); if (dragging) void order(dragging, index); setDragging(""); }}>
      <span title="拖动调整优先级" draggable onDragStart={(event) => { event.dataTransfer.setData("text/plain", rule.id); event.dataTransfer.effectAllowed = "move"; setDragging(rule.id); }} onDragEnd={() => setDragging("")} className="cursor-grab p-1 text-muted-foreground"><GripVertical size={16} /></span>
      <input type="checkbox" aria-label={"启用 " + rule.name} checked={rule.enabled} onChange={(event) => saveRule({ ...rule, enabled: event.target.checked })} />
      <button className="min-w-0 flex-1 truncate text-left text-sm" onClick={() => { setEdit(rule); setConfirm(false); }}>{rule.name}</button>
      <Button variant="ghost" size="icon" aria-label="上移规则" disabled={index === 0} onClick={() => void order(rule.id, index - 1)}><ArrowUp /></Button>
      <Button variant="ghost" size="icon" aria-label="下移规则" disabled={index === rules.length - 1} onClick={() => void order(rule.id, index + 1)}><ArrowDown /></Button>
    </div>)}
    {edit && <form className="space-y-3 rounded-lg border border-border p-3" onSubmit={(event) => {
      event.preventDefault();
      saveRule(edit, () => setEdit(null));
    }}>
      <div className="grid grid-cols-[1fr_9rem] gap-2">
        <label className="field-label">名称<input className="field-input" value={edit.name} maxLength={100} required onChange={(event) => update({ name: event.target.value })} /></label>
        <div className="field-label"><span>匹配方式</span><Select ariaLabel="匹配方式" value={edit.match_mode} onValueChange={(match_mode) => update({ match_mode: match_mode as Rule["match_mode"] })} options={[{ value: "all", label: "满足所有条件" }, { value: "any", label: "满足任一条件" }]} /></div>
      </div>
      {edit.conditions.map((condition, index) => <div key={index} className="grid grid-cols-[7.25rem_5.5rem_1fr_2rem] items-center gap-1.5">
        <Select ariaLabel="条件字段" value={condition.field} onValueChange={(value) => {
          const field = value as RuleField;
          setCondition(index, { field, operator: field === "account" || field === "has_attachment" ? "equals" : "contains", value: field === "has_attachment" ? "true" : "" });
        }} options={conditionFields.map(([id, label]) => ({ value: id, label }))} />
        <Select ariaLabel="比较方式" disabled={condition.field === "account" || condition.field === "has_attachment"} value={condition.operator} onValueChange={(operator) => setCondition(index, { operator: operator as RuleCondition["operator"] })} options={[{ value: "contains", label: "包含" }, { value: "equals", label: "等于" }]} />
        {condition.field === "account" ? <Select ariaLabel="匹配账户" placeholder="选择账户" required value={condition.value} onValueChange={(value) => setCondition(index, { value })} options={accounts.map((account) => ({ value: account.id, label: account.display_name }))} /> : condition.field === "has_attachment" ? <Select ariaLabel="是否有附件" value={condition.value} onValueChange={(value) => setCondition(index, { value })} options={[{ value: "true", label: "有" }, { value: "false", label: "无" }]} />
          : <input className="field-input" aria-label="匹配文本" required value={condition.value} onChange={(event) => setCondition(index, { value: event.target.value })} />}
        <Button type="button" variant="ghost" size="icon" aria-label="移除条件" disabled={edit.conditions.length === 1} onClick={() => update({ conditions: edit.conditions.filter((_, at) => at !== index) })}><Trash2 /></Button>
      </div>)}
      <Button type="button" size="sm" variant="ghost" onClick={() => update({ conditions: [...edit.conditions, newCondition] })}><Plus />条件</Button>
      <div className="space-y-1 border-t border-border pt-3">
        {edit.actions.map((action, index) => <div className="flex items-center gap-1.5" key={index}>
          <Select className="w-40 shrink-0" ariaLabel="规则操作" value={action.type} onValueChange={(value) => {
            const type = value as RuleAction["type"];
            setAction(index, type === "move" ? { type, folder_id: "" } : { type });
          }} options={actionFields.map(([id, label]) => ({ value: id, label }))} />
          {action.type === "move" && <Select className="min-w-0 flex-1" ariaLabel="移动目标" placeholder="选择文件夹" required value={action.folder_id} onValueChange={(folder_id) => setAction(index, { type: "move", folder_id })} options={selectable.map((entry) => ({ value: entry.id, label: folderLabel(entry.account_id, entry.name) }))} />}
          <Button type="button" variant="ghost" className="ml-auto" size="icon" aria-label="移除操作" disabled={edit.actions.length === 1} onClick={() => update({ actions: edit.actions.filter((_, at) => at !== index) })}><Trash2 /></Button>
        </div>)}
        <Button type="button" size="sm" variant="ghost" onClick={() => update({ actions: [...edit.actions, { type: "star" }] })}><Plus />操作</Button>
      </div>
      <div className="flex justify-end gap-2">
        {edit.id && <Button type="button" className="mr-auto" size="sm" variant={confirm ? "destructive" : "ghost"} onClick={() => {
          if (!confirm) { setConfirm(true); return; }
          void command("delete_rule", { id: edit.id }).then(async () => { setEdit(null); await load(); }).catch(report);
        }}>{confirm ? "确认删除" : "删除规则"}</Button>}
        <Button type="button" size="sm" variant="outline" onClick={() => setEdit(null)}>取消</Button><Button type="submit" size="sm">保存</Button>
      </div>
    </form>}
    {rules.some((rule) => rule.enabled) && selectable.length > 0 && <div className="space-y-2 border-t border-border pt-3">
      <div className="flex gap-2">
        <Select className="min-w-0 flex-1" ariaLabel="规则运行文件夹" value={currentFolder ?? ""} disabled={running} onValueChange={(value) => { setResult(null); setFolder(value); }} options={selectable.map((entry) => ({ value: entry.id, label: folderLabel(entry.account_id, entry.name) }))} />
        <Button variant="outline" disabled={running} onClick={runInFolder}><Play />{running ? "正在运行…" : "立即运行"}</Button>
      </div>
      {result && <p className="text-xs text-muted-foreground" role="status">匹配 {result.matched} 封邮件{result.skipped ? "，" + result.skipped + " 封等待正文同步" : ""}。</p>}
    </div>}
    {deleteConfirmation && <Dialog open title={deleteConfirmation.title} description={deleteConfirmation.description}
      onOpenChange={(open) => { if (!open) setDeleteConfirmation(null); }}>
      <div className="flex justify-end gap-2">
        <Button type="button" variant="outline" onClick={() => setDeleteConfirmation(null)}>取消</Button>
        <Button type="button" variant="destructive" onClick={() => {
          setDeleteConfirmation(null);
          deleteConfirmation.apply();
        }}>{deleteConfirmation.label}</Button>
      </div>
    </Dialog>}
  </section>;
}
