import type { MessageKey } from "../lib/i18n/types";
import { useI18n } from "../lib/i18n";
import { useEffect, useRef, useState } from "react";
import { ArrowDown, ArrowUp, GripVertical, Play, Plus, Trash2 } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { command, native } from "../lib/ipc";
import type { Rule, RuleAction, RuleCondition, RuleField, RuleResult } from "../lib/types";
import { folderLabel, useWorkspace } from "../store";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";
import { Select } from "./ui/select";

const conditionFields: [RuleField, MessageKey][] = [
  ["account", "settings.accounts"], ["sender", "compose.from"], ["recipient", "compose.to"],
  ["subject", "compose.subject"], ["body", "rules.body"], ["has_attachment", "rules.hasAttachment"],
];
const actionFields: [RuleAction["type"], MessageKey][] = [
  ["mark_read", "mail.markRead"], ["star", "mail.star"], ["move", "rules.moveToFolder"], ["mute_notification", "rules.mute"], ["delete", "mail.delete"],
];
const newCondition: RuleCondition = { field: "subject", operator: "contains", value: "" };
const emptyRule: Rule = { id: "", name: "", enabled: true, priority: 0, match_mode: "all", conditions: [newCondition], actions: [{ type: "mark_read" }] };
const deletesMail = (rule: Rule) => rule.enabled && rule.actions.some((action) => action.type === "delete");

export function Rules() {
  const { t, language, plural, formatNumber } = useI18n();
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
  const [busy, setBusy] = useState(false);
  const [running, setRunning] = useState(false);
  const [result, setResult] = useState<RuleResult | null>(null);
  const mounted = useRef(true);
  const selectable = folders.filter((entry) => entry.selectable);
  const currentFolder = selectable.find((entry) => entry.id === folder)?.id ?? selectable[0]?.id;
  const destinationLabel = (account: string, name: string) => (accounts.find(({ id }) => account === id)?.display_name ?? "") + " / " + name;
  const report = (error: Error) => { if (mounted.current) setError(error.message); };
  const load = async () => {
    const next = await command("list_rules");
    if (mounted.current) setRules(next);
  };
  const saveRule = (rule: Rule, afterSave: () => void = () => {}) => {
    if (busy) return;
    const apply = async () => {
      setBusy(true);
      try {
        await command("save_rule", { rule });
        if (mounted.current) afterSave();
        await load();
      } catch (error) {
        report(error as Error);
      } finally {
        if (mounted.current) setBusy(false);
      }
    };
    if (deletesMail(rule)) {
      setDeleteConfirmation({
        title: t("rules.enableDelete"),
        description: t("rules.enableDeleteHint", { name: rule.name }),
        label: t("rules.confirmEnable"),
        apply: () => { void apply(); },
      });
    } else void apply();
  };
  useEffect(() => {
    mounted.current = true;
    if (!native) return () => { mounted.current = false; };
    let live = true;
    void command("list_rules").then((rules) => { if (live) setRules(rules); }).catch((error: Error) => { if (live) setError(error.message); });
    return () => { live = false; mounted.current = false; };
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
    if (busy) return;
    const item = rules.find((rule) => rule.id === from);
    if (!item || to < 0 || to >= rules.length) return;
    const updated = rules.filter((rule) => rule.id !== from);
    updated.splice(to, 0, item);
    setBusy(true);
    setRules(updated);
    try { await command("reorder_rules", { ids: updated.map((rule) => rule.id) }); }
    catch (error) { report(error as Error); await load().catch(report); }
    finally { if (mounted.current) setBusy(false); }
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
      title: t("rules.runDelete"),
      description: t("rules.runDeleteHint"),
      label: t("rules.confirmRun"),
      apply,
    });
  };
  return <section className="settings-section">
    <div className="settings-section-heading"><div><h2>{t("settings.rules")}</h2><p>{t("rules.description")}</p></div></div>
    <div className="flex justify-end"><Button variant="outline" size="sm" disabled={busy} onClick={() => { setEdit(emptyRule); setConfirm(false); }}><Plus />{t("rules.add")}</Button></div>
    {!rules.length && !edit && <p className="text-xs text-muted-foreground">{t("rules.empty")}</p>}
    {rules.map((rule, index) => <div key={rule.id} className={"rule-row" + (dragging === rule.id ? " opacity-50" : "")}
      onDragOver={(event) => { if (dragging && !busy) event.preventDefault(); }}
      onDrop={(event) => { event.preventDefault(); if (dragging && !busy) void order(dragging, index); setDragging(""); }}>
      <span title={t("rules.drag")} draggable={!busy} onDragStart={(event) => { if (busy) return; event.dataTransfer.setData("text/plain", rule.id); event.dataTransfer.effectAllowed = "move"; setDragging(rule.id); }} onDragEnd={() => setDragging("")} className="cursor-grab p-1 text-muted-foreground"><GripVertical size={16} /></span>
      <input type="checkbox" aria-label={t("rules.enableNamed", { name: rule.name })} checked={rule.enabled} disabled={busy} onChange={(event) => saveRule({ ...rule, enabled: event.target.checked })} />
      <button className="min-w-0 flex-1 truncate text-left text-sm" disabled={busy} onClick={() => { setEdit(rule); setConfirm(false); }}>{rule.name}</button>
      <Button variant="ghost" size="icon" aria-label={t("rules.moveUp")} disabled={busy || index === 0} onClick={() => void order(rule.id, index - 1)}><ArrowUp /></Button>
      <Button variant="ghost" size="icon" aria-label={t("rules.moveDown")} disabled={busy || index === rules.length - 1} onClick={() => void order(rule.id, index + 1)}><ArrowDown /></Button>
    </div>)}
    {edit && <section className="space-y-2.5">
      <h3 className="text-sm font-semibold">{edit.id ? t("rules.edit") : t("rules.add")}</h3>
      <form className="space-y-3 rounded-lg border border-border p-3" onSubmit={(event) => {
        event.preventDefault();
        saveRule(edit, () => setEdit(null));
      }}>
        <div className="grid grid-cols-[1fr_9rem] gap-2">
          <label className="field-label">{t("rules.name")}<input className="field-input" value={edit.name} maxLength={100} required onChange={(event) => update({ name: event.target.value })} /></label>
          <div className="field-label"><span>{t("rules.match")}</span><Select ariaLabel={t("rules.match")} value={edit.match_mode} onValueChange={(match_mode) => update({ match_mode: match_mode as Rule["match_mode"] })} options={[{ value: "all", label: t("rules.matchAll") }, { value: "any", label: t("rules.matchAny") }]} /></div>
        </div>
        {edit.conditions.map((condition, index) => <div key={index} className="grid grid-cols-[7.25rem_5.5rem_1fr_2rem] items-center gap-1.5">
          <Select ariaLabel={t("rules.conditionField")} value={condition.field} onValueChange={(value) => {
            const field = value as RuleField;
            setCondition(index, { field, operator: field === "account" || field === "has_attachment" ? "equals" : "contains", value: field === "has_attachment" ? "true" : "" });
          }} options={conditionFields.map(([id, label]) => ({ value: id, label: t(label) }))} />
          <Select ariaLabel={t("rules.compare")} disabled={condition.field === "account" || condition.field === "has_attachment"} value={condition.operator} onValueChange={(operator) => setCondition(index, { operator: operator as RuleCondition["operator"] })} options={[{ value: "contains", label: t("rules.contains") }, { value: "equals", label: t("rules.equals") }]} />
          {condition.field === "account" ? <Select ariaLabel={t("rules.matchAccount")} placeholder={t("rules.chooseAccount")} required value={condition.value} onValueChange={(value) => setCondition(index, { value })} options={accounts.map((account) => ({ value: account.id, label: account.display_name }))} /> : condition.field === "has_attachment" ? <Select ariaLabel={t("rules.hasAttachment")} value={condition.value} onValueChange={(value) => setCondition(index, { value })} options={[{ value: "true", label: t("rules.yes") }, { value: "false", label: t("rules.no") }]} />
            : <input className="field-input" aria-label={t("rules.matchText")} required value={condition.value} onChange={(event) => setCondition(index, { value: event.target.value })} />}
          <Button type="button" variant="ghost" size="icon" aria-label={t("rules.removeCondition")} disabled={edit.conditions.length === 1} onClick={() => update({ conditions: edit.conditions.filter((_, at) => at !== index) })}><Trash2 /></Button>
        </div>)}
        <Button type="button" size="sm" variant="ghost" onClick={() => update({ conditions: [...edit.conditions, newCondition] })}><Plus />{t("rules.conditions")}</Button>
        <div className="space-y-1 border-t border-border pt-3">
          {edit.actions.map((action, index) => <div className="flex items-center gap-1.5" key={index}>
            <Select className="w-40 shrink-0" ariaLabel={t("rules.actions")} value={action.type} onValueChange={(value) => {
              const type = value as RuleAction["type"];
              setAction(index, type === "move" ? { type, folder_id: "" } : { type });
            }} options={actionFields.map(([id, label]) => ({ value: id, label: t(label) }))} />
            {action.type === "move" && <Select className="min-w-0 flex-1" ariaLabel={t("rules.target")} placeholder={t("rules.chooseFolder")} required value={action.folder_id} onValueChange={(folder_id) => setAction(index, { type: "move", folder_id })} options={selectable.map((entry) => ({ value: entry.id, label: destinationLabel(entry.account_id, folderLabel(entry, language)) }))} />}
            <Button type="button" variant="ghost" className="ml-auto" size="icon" aria-label={t("rules.removeAction")} disabled={edit.actions.length === 1} onClick={() => update({ actions: edit.actions.filter((_, at) => at !== index) })}><Trash2 /></Button>
          </div>)}
          <Button type="button" size="sm" variant="ghost" onClick={() => update({ actions: [...edit.actions, { type: "star" }] })}><Plus />{t("rules.action")}</Button>
        </div>
        <div className="flex justify-end gap-2">
          {edit.id && <Button type="button" className="mr-auto" size="sm" variant={confirm ? "destructive" : "ghost"} disabled={busy} onClick={async () => {
            if (!confirm) { setConfirm(true); return; }
            if (busy) return;
            setBusy(true);
            try {
              await command("delete_rule", { id: edit.id });
              if (mounted.current) setEdit(null);
              await load();
            } catch (error) { report(error as Error); }
            finally { if (mounted.current) setBusy(false); }
          }}>{confirm ? t("mail.confirmDelete") : t("rules.delete")}</Button>}
          <Button type="button" size="sm" variant="outline" disabled={busy} onClick={() => setEdit(null)}>{t("common.cancel")}</Button><Button type="submit" size="sm" disabled={busy}>{busy ? t("common.saving") : t("common.save")}</Button>
        </div>
      </form>
    </section>}
    {rules.some((rule) => rule.enabled) && selectable.length > 0 && <section className="space-y-2.5 border-t border-border pt-3">
      <h3 className="text-sm font-semibold">{t("rules.runSection")}</h3>
      <div className="space-y-2">
        <div className="flex gap-2">
          <Select className="min-w-0 flex-1" ariaLabel={t("rules.runFolder")} value={currentFolder ?? ""} disabled={running} onValueChange={(value) => { setResult(null); setFolder(value); }} options={selectable.map((entry) => ({ value: entry.id, label: destinationLabel(entry.account_id, folderLabel(entry, language)) }))} />
          <Button variant="outline" disabled={running} onClick={runInFolder}><Play />{running ? t("rules.running") : t("rules.runNow")}</Button>
        </div>
        {result && <p className="text-xs text-muted-foreground" role="status">{result.skipped
          ? plural(result.matched, "rules.matchedWaitingOne", "rules.matchedWaiting", { count: formatNumber(result.matched), waiting: formatNumber(result.skipped) })
          : plural(result.matched, "rules.matchedOne", "rules.matched", { count: formatNumber(result.matched) })}</p>}
      </div>
    </section>}
    {deleteConfirmation && <Dialog open title={deleteConfirmation.title} description={deleteConfirmation.description}
      onOpenChange={(open) => { if (!open) setDeleteConfirmation(null); }}>
      <div className="flex justify-end gap-2">
        <Button type="button" variant="outline" onClick={() => setDeleteConfirmation(null)}>{t("common.cancel")}</Button>
        <Button type="button" variant="destructive" onClick={() => {
          setDeleteConfirmation(null);
          deleteConfirmation.apply();
        }}>{deleteConfirmation.label}</Button>
      </div>
    </Dialog>}
  </section>;
}
