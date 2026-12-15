import type { Draft, Preferences } from "./types";

export const draftAutosaveIntervals = [30, 60, 120, 300] as const;
export const undoSendDelays = [0, 5, 10, 15] as const;

export function draftAutosaveDelay(preferences: Pick<Preferences, "draft_autosave_enabled" | "draft_autosave_interval_seconds">) {
  const seconds = preferences.draft_autosave_interval_seconds;
  return preferences.draft_autosave_enabled && seconds !== null && draftAutosaveIntervals.some((value) => value === seconds)
    ? seconds * 1000 : null;
}

export function sameDraftContent(saved: Draft, current: Draft) {
  if (saved === current) return true;
  const snapshot = (draft: Draft) => [draft.id, draft.account_id, draft.subject,
    ...[draft.to, draft.cc, draft.bcc].map((values) => values.map(({ name, address }) => [name, address])),
    draft.html, draft.asset_ids, draft.in_reply_to, draft.references, draft.signature_id, draft.signature_html, draft.kind,
    draft.sender ? [draft.sender.alias_id, draft.sender.email, draft.sender.display_name] : null,
    draft.signature_automatic ?? null, draft.send_separately ?? false,
    ...["to", "cc", "bcc"].map((field) => draft.recipient_input?.[field as "to" | "cc" | "bcc"] ?? "")];
  return JSON.stringify(snapshot(saved)) === JSON.stringify(snapshot(current));
}
