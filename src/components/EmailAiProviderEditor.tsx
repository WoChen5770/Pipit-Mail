import { useI18n } from "../lib/i18n";
import type { MessageKey, MessageValues } from "../lib/i18n/types";
import { useEffect, useId, useRef, useState } from "react";
import * as Dropdown from "@radix-ui/react-dropdown-menu";
import { Check, ChevronDown, Trash2 } from "lucide-react";
import { command } from "../lib/ipc";
import type { EmailAiModel, EmailAiProvider, EmailAiProviderDraft, EmailAiSettings, ModelCredentialUpdate } from "../lib/types";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";

type ModelRow = EmailAiModel & { rowId: number };
type EditorDraft = Omit<EmailAiProviderDraft, "models"> & { models: ModelRow[] };
type ModelCatalog =
  | { status: "loading" }
  | { status: "ready"; models: string[] }
  | { status: "error"; message: string };

const SAVED_KEY_MASK = "••••••••";

export function providerDraft(provider: EmailAiProvider | null): EmailAiProviderDraft {
  return {
    id: provider?.id ?? null, name: provider?.name ?? "", endpoint: provider?.endpoint ?? "",
    models: provider?.models ?? [],
    credential: { mode: provider?.has_api_key ? "keep" : "remove" },
  };
}

export async function testProviderModel(draft: EmailAiProviderDraft, model: string) {
  const result = await command("test_email_ai_connection", { draft, model });
  return { key: "emailAi.connectionSucceeded", values: { host: result.endpoint_host, model: result.model } } as const;
}

// Compare the full request destination, including the provider's path prefix.
function normalizedEndpoint(input: string): string | null {
  const value = input.trim();
  const authority = /^https?:\/\/([^/?#]+)/i.exec(value)?.[1];
  if (!authority || authority.includes("@") || /[\s\\?#\p{Cc}]/u.test(value) || new TextEncoder().encode(value).length > 2048) return null;
  try {
    const url = new URL(value);
    const loopback = url.hostname === "localhost" || url.hostname === "[::1]" || /^127\.\d+\.\d+\.\d+$/.test(url.hostname);
    if (url.protocol === "http:" && !loopback) return null;
    const path = url.pathname.replace(/\/+$/, "");
    url.pathname = path.endsWith("/chat/completions") ? path : `${path}/chat/completions`;
    return url.href;
  } catch {
    return null;
  }
}

export function EmailAiProviderEditor({ provider, currentModel, usesModelForTranslation, onSaved, onClose }: {
  provider: EmailAiProvider | null;
  currentModel: { provider: EmailAiProvider; model: string } | null;
  usesModelForTranslation: boolean;
  onSaved: (settings: EmailAiSettings) => void;
  onClose: () => void;
}) {
  const { t, formatNumber, plural } = useI18n();
  const initial = providerDraft(provider);
  const [draft, setDraft] = useState<EditorDraft>(() => ({
    ...initial, models: initial.models.map((entry, rowId) => ({ ...entry, rowId })),
  }));
  const [selectionEdited, setSelectionEdited] = useState(false);
  const [discarding, setDiscarding] = useState(false);
  const [pending, setPending] = useState<"save" | number | null>(null);
  const [notice, setNotice] = useState<({ area: string; text: string; error: true } | { area: string; key: MessageKey; values?: MessageValues }) | null>(null);
  const [catalog, setCatalog] = useState<ModelCatalog | null>(null);
  const operation = useRef(false);
  const catalogRequest = useRef(0);
  const nextRowId = useRef(draft.models.length);
  const id = useId();
  const busy = pending !== null;
  const catalogLoading = catalog?.status === "loading";
  const catalogModels = catalog?.status === "ready" ? catalog.models : [];
  const rowsByModel = new Map(draft.models.map((row) => [row.model, row]));
  const selectedCatalogCount = catalogModels.filter((model) => rowsByModel.has(model)).length;
  const modelPickerLabel = catalogLoading
    ? t("emailAi.fetchingModels")
    : catalogModels.length === 0
      ? (catalog?.status === "ready" ? t("emailAi.emptyModels") : t("emailAi.fetchModelsFirst"))
      : selectedCatalogCount > 0
        ? plural(selectedCatalogCount, "emailAi.selectedModelsCountOne", "emailAi.selectedModelsCount", { count: formatNumber(selectedCatalogCount) })
        : t("emailAi.selectModels");
  const destination = normalizedEndpoint(draft.endpoint);
  const savedDestination = provider && normalizedEndpoint(provider.endpoint);
  const keptKey = draft.credential.mode === "keep";
  const keyValue = keptKey ? SAVED_KEY_MASK : draft.credential.mode === "replace" ? draft.credential.key : "";
  const savedHere = currentModel !== null && currentModel.provider.id === provider?.id;
  // Follow the persisted choice until the user explicitly chooses in this draft.
  // A new provider's provisional first row also yields to a choice made elsewhere.
  const selectedRow = draft.models.find((row) => {
    if (selectionEdited) return row.enabled;
    if (!provider) return !currentModel && row.enabled;
    return savedHere && row.model === currentModel.model;
  });
  const dirty = draft.name !== initial.name || draft.endpoint !== initial.endpoint
    || draft.credential.mode !== initial.credential.mode || draft.models.length !== initial.models.length
    || (selectionEdited && selectedRow?.model !== (savedHere ? currentModel.model : undefined))
    || draft.models.some((row, i) => row.model !== initial.models[i]?.model || row.enabled !== initial.models[i]?.enabled);

  useEffect(() => () => { ++catalogRequest.current; }, []);

  const update = (patch: Partial<EditorDraft>) => {
    setDraft((current) => ({ ...current, ...patch }));
    setNotice(null);
  };
  const clearCatalog = () => {
    ++catalogRequest.current;
    setCatalog(null);
  };
  const changeEndpoint = (endpoint: string) => {
    const next = normalizedEndpoint(endpoint);
    if (next === destination) {
      update({ endpoint });
      return;
    }
    clearCatalog();
    const keep = provider?.has_api_key && next && next === savedDestination;
    update({ endpoint, credential: { mode: keep ? "keep" : "remove" } });
  };
  const changeKey = (value: string) => {
    // The mask represents a saved key in the editor only.
    const key = keptKey ? value.replaceAll("•", "") : value;
    const credential: ModelCredentialUpdate = key ? { mode: "replace", key } : { mode: "remove" };
    clearCatalog();
    update({ credential });
  };
  const selectRow = (rowId: number | null) => {
    setSelectionEdited(true);
    update({ models: draft.models.map((row) => ({ ...row, enabled: row.rowId === rowId })) });
  };
  const focusField = (field: string) => document.getElementById(`${id}-${field}`)?.focus();
  const addModel = (model: string) => {
    if (rowsByModel.has(model)) return;
    const rowId = nextRowId.current++;
    const enabled = !provider && rowId === 0 && !currentModel;
    if (enabled) setSelectionEdited(false);
    update({ models: [...draft.models, { rowId, model, enabled }] });
  };
  const removeModel = (rowId: number, restoreFocus = false) => {
    const index = draft.models.findIndex((row) => row.rowId === rowId);
    let models = draft.models.filter((row) => row.rowId !== rowId);
    if (rowId === selectedRow?.rowId) {
      setSelectionEdited(true);
      models = models.map((row) => ({ ...row, enabled: false }));
    }
    update({ models });
    if (restoreFocus) {
      const neighbor = models[index] ?? models[index - 1];
      requestAnimationFrame(() => focusField(neighbor ? `remove-${neighbor.rowId}` : catalogModels.length ? "model-picker" : "fetch-models"));
    }
  };
  const requestClose = () => {
    if (operation.current) return;
    if (discarding) setDiscarding(false);
    else if (dirty) setDiscarding(true);
    else onClose();
  };
  const invalid = (field: string, text: string) => {
    setNotice({ area: field, text, error: true });
    focusField(field);
  };
  const connectionDraft = () => {
    if (!destination) return invalid("endpoint", t("emailAi.invalidEndpoint"));
    const { credential } = draft;
    if (credential.mode === "replace" && !/^[!-~]{1,1024}$/.test(credential.key)) {
      return invalid("key", t("emailAi.invalidKey"));
    }
    return { id: draft.id, endpoint: draft.endpoint.trim(), credential };
  };
  const fetchModels = async () => {
    if (operation.current || catalogLoading) return;
    const connection = connectionDraft();
    if (!connection) return;
    const request = ++catalogRequest.current;
    setNotice(null);
    setCatalog({ status: "loading" });
    try {
      const models = await command("list_email_ai_models", connection);
      if (request === catalogRequest.current) setCatalog({ status: "ready", models });
    } catch (error) {
      if (request === catalogRequest.current) setCatalog({ status: "error", message: (error as Error).message });
    }
  };
  const submit = async (testRow?: ModelRow) => {
    if (operation.current) return;
    const name = draft.name.trim();
    if (!name || [...name].length > 80 || /\p{Cc}/u.test(name)) return invalid("name", t("emailAi.invalidName"));
    const connection = connectionDraft();
    if (!connection) return;
    const models = draft.models.map(({ model, rowId }) => ({ model, enabled: rowId === selectedRow?.rowId }));
    const config: EmailAiProviderDraft = { ...connection, name, models };
    operation.current = true;
    setPending(testRow?.rowId ?? "save");
    setNotice(null);
    const area = testRow ? `test-${testRow.rowId}` : "save";
    try {
      if (testRow) setNotice({ area, ...await testProviderModel(config, testRow.model) });
      else onSaved(await command("save_email_ai_provider", { draft: config }));
    } catch (error) {
      setNotice({ area, text: (error as Error).message, error: true });
    } finally {
      operation.current = false;
      setPending(null);
    }
  };
  const feedback = (area: string) => notice?.area === area && (
    <p id={`${id}-feedback`} className="email-ai-notice" role={"error" in notice ? "alert" : "status"}>{"text" in notice ? notice.text : t(notice.key, notice.values)}</p>
  );
  const fieldProps = (field: string, help?: string) => {
    const invalid = notice?.area === field && "error" in notice;
    return { id: `${id}-${field}`, "aria-invalid": invalid || undefined, "aria-describedby": invalid ? `${id}-feedback` : help };
  };

  return <Dialog open title={discarding ? t("emailAi.discardEdits") : provider ? t("emailAi.editProvider") : t("emailAi.addProvider")}
    onOpenChange={(open) => { if (!open) requestClose(); }}>
    <div className="email-ai-editor">
      {discarding ? <>
        <p className="settings-help">{t("emailAi.unsavedEdits")}</p>
        <div className="email-ai-actions email-ai-editor-footer">
          <Button type="button" size="sm" variant="outline" autoFocus onClick={() => setDiscarding(false)}>{t("compose.keepEditing")}</Button>
          <Button type="button" size="sm" variant="destructive" onClick={onClose}>{t("emailAi.discardChanges")}</Button>
        </div>
      </> : <form noValidate onSubmit={(event) => { event.preventDefault(); void submit(); }}>
        <fieldset className="email-ai-editor-fields" disabled={busy}>
          <label className="field-label">{t("emailAi.providerName")}
            <input {...fieldProps("name")} className="field-input" autoFocus required autoComplete="off" placeholder={t("emailAi.providerExample")}
              value={draft.name} onChange={(event) => update({ name: event.target.value })} />
          </label>
          {feedback("name")}
          <div className="email-ai-field-group">
            <label className="field-label">{t("emailAi.endpoint")}
              <input {...fieldProps("endpoint", `${id}-address-help`)} className="field-input" type="url" required maxLength={2048}
                placeholder="https://example.com/v1" autoComplete="off" autoCapitalize="none" spellCheck={false}
                value={draft.endpoint} onChange={(event) => changeEndpoint(event.target.value)} />
            </label>
            <p className="settings-help" id={`${id}-address-help`}>{t("emailAi.endpointHint")}</p>
            {feedback("endpoint")}
          </div>
          <div className="email-ai-field-group">
            <label className="field-label">{t("emailAi.apiKey")}
              <input {...fieldProps("key", keptKey ? `${id}-saved-key` : undefined)} className="field-input"
                type="password" maxLength={1024} placeholder={t("emailAi.noKeyHint")} autoComplete="new-password"
                autoCapitalize="none" spellCheck={false} value={keyValue}
                onFocus={(event) => { if (keptKey) event.currentTarget.select(); }}
                onChange={(event) => changeKey(event.target.value)} />
            </label>
            {keptKey && <p className="settings-help" id={`${id}-saved-key`}>{t("emailAi.keyRemovalHint")}</p>}
            {feedback("key")}
          </div>
          <div className="email-ai-draft-models">
            <div className="email-ai-section-bar">
              <h3>{t("emailAi.model")}</h3>
              <Button id={`${id}-fetch-models`} type="button" size="sm" variant="outline" disabled={catalogLoading} onClick={() => void fetchModels()}>
                {catalogLoading ? t("emailAi.fetchingModels") : t("emailAi.fetchModels")}
              </Button>
            </div>
            <Dropdown.Root>
              <Dropdown.Trigger id={`${id}-model-picker`} type="button" className="field-input select-trigger"
                disabled={busy || catalogModels.length === 0} data-placeholder={catalogModels.length === 0 || selectedCatalogCount === 0 ? "true" : undefined}>
                <span className="select-trigger-label">{modelPickerLabel}</span>
                <ChevronDown size={14} className="select-trigger-chevron" aria-hidden="true" />
              </Dropdown.Trigger>
              <Dropdown.Portal>
                <Dropdown.Content className="mail-menu select-menu" align="start" sideOffset={5}>
                  {catalogModels.map((model) => {
                    const row = rowsByModel.get(model);
                    return <Dropdown.CheckboxItem key={model} checked={Boolean(row)} className="mail-menu-item select-menu-item"
                      title={model} onSelect={(event) => event.preventDefault()} onCheckedChange={(checked) => {
                        if (checked) addModel(model);
                        else if (row) removeModel(row.rowId);
                      }}>
                      <span className="select-menu-label">{model}</span>
                      <Dropdown.ItemIndicator className="select-menu-check">
                        <Check size={13} strokeWidth={2.5} aria-hidden="true" />
                      </Dropdown.ItemIndicator>
                    </Dropdown.CheckboxItem>;
                  })}
                </Dropdown.Content>
              </Dropdown.Portal>
            </Dropdown.Root>
            {catalog?.status === "error" && <p className="email-ai-notice" role="alert">{catalog.message}</p>}
            {catalog?.status === "ready" && !catalogModels.length && <p className="settings-help" role="status">{t("emailAi.emptyModels")}</p>}
            {draft.models.length > 0 && <div className="email-ai-draft-choices" role="radiogroup" aria-label={t("emailAi.selectAfterSave")}>
              <label className="email-ai-model-choice">
                <input id={`${id}-selection`} name={`${id}-draft-choice`} type="radio" value="none" checked={!selectedRow}
                  onChange={() => selectRow(null)} />
                <span>{t("emailAi.skipModels")}</span>
              </label>
              {draft.models.map((row) => {
                const label = row.model;
                const isSelected = selectedRow?.rowId === row.rowId;
                return <div className={"email-ai-draft-row" + (isSelected ? " is-selected" : "")} key={row.rowId}>
                  <label className="email-ai-model-choice email-ai-draft-choice">
                    <input name={`${id}-draft-choice`} type="radio" value={row.rowId} aria-label={t("emailAi.chooseModel", { label })}
                      checked={isSelected} onChange={() => selectRow(row.rowId)} />
                    <code className="email-ai-model-pill email-ai-draft-model-name">{label}</code>
                    {isSelected && <span className="email-ai-selected-label" aria-hidden="true">{t("emailAi.selected")}</span>}
                  </label>
                  <div className="email-ai-actions">
                    <Button type="button" size="sm" variant="outline" aria-label={t("emailAi.testModel", { label })} onClick={() => void submit(row)}>
                      {pending === row.rowId ? t("emailAi.testing") : t("emailAi.test")}
                    </Button>
                    <Button id={`${id}-remove-${row.rowId}`} type="button" size="icon" variant="ghost"
                      aria-label={t("emailAi.removeModelNamed", { label })} title={t("emailAi.removeModel")} onClick={() => removeModel(row.rowId, true)}><Trash2 aria-hidden="true" /></Button>
                  </div>
                  {feedback(`test-${row.rowId}`)}
                </div>;
              })}
            </div>}
            {selectedRow && <p className="settings-help">{usesModelForTranslation
              ? t("emailAi.sharedModelHint") : t("emailAi.summaryModelHint")}</p>}
            {!selectedRow && currentModel && <p className="settings-help" role="status">{savedHere
              ? (usesModelForTranslation ? t("emailAi.clearModelBothHint") : t("emailAi.clearModelSummaryHint"))
              : t("emailAi.keepModelHint", { provider: currentModel.provider.name, model: currentModel.model })}</p>}
            {draft.models.length > 0 && <p className="settings-help">{t("emailAi.testOnlySample")}</p>}
          </div>
        </fieldset>
        {feedback("save")}
        <div className="email-ai-actions email-ai-editor-footer">
          <Button type="button" variant="outline" size="sm" disabled={busy} onClick={requestClose}>{t("common.cancel")}</Button>
          <Button type="submit" size="sm" disabled={busy}>{pending === "save" ? t("common.saving") : t("emailAi.saveProvider")}</Button>
        </div>
      </form>}
    </div>
  </Dialog>;
}
