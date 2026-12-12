import { create } from "zustand";
import { useEmailAiStore } from "./email-ai-store";
import { command } from "./ipc";
import type { EmailAiPrivacyRule } from "./types";

export function formatRules(rules: EmailAiPrivacyRule[]) {
  return rules.map(({ kind, pattern }) => {
    if (kind === "regex") return `/${pattern}/`;
    // Escape literal /…/ terms so reopening the editor never changes their meaning.
    return /^\\*\/.*\/$/.test(pattern) ? `\\${pattern}` : pattern;
  }).join("\n");
}

function parseRules(text: string, previous: EmailAiPrivacyRule[]): EmailAiPrivacyRule[] {
  return text.split(/\r?\n/).map((line) => line.trim()).filter(Boolean).map((line) => {
    const regex = line.length >= 2 && line.startsWith("/") && line.endsWith("/");
    const kind = regex ? "regex" : "literal";
    const pattern = regex ? line.slice(1, -1) : /^\\+\/.*\/$/.test(line) ? line.slice(1) : line;
    return previous.find((rule) => rule.kind === kind && rule.pattern === pattern) ?? { kind, pattern, category: "CUSTOM" };
  });
}

interface Editor {
  text: string | null;
  status: "idle" | "saving" | "saved" | "error";
  error: string | null;
}

// Keep drafts across tab switches. Only one write may be in flight; a late
// response must not overwrite newer text or move the caret after a newline.
export const useRuleEditor = create<Editor>(() => ({ text: null, status: "idle", error: null }));
let timer: ReturnType<typeof setTimeout> | undefined;
let saving = false;
let revision = 0;
let queued = false;

export function editRules(text: string, composing = false) {
  ++revision;
  clearTimeout(timer);
  queued = false;
  useRuleEditor.setState({ text, status: "saving", error: null });
  if (!composing) timer = setTimeout(saveRules, 450);
}

export async function saveRules() {
  const { text, status } = useRuleEditor.getState();
  if (text === null || status === "saved") return;
  clearTimeout(timer);
  if (saving) { queued = true; return; }
  saving = true;
  const version = revision;
  const { settings, accept } = useEmailAiStore.getState();
  useRuleEditor.setState({ status: "saving", error: null });
  try {
    const custom_rules = parseRules(text, settings.custom_rules);
    if (JSON.stringify(custom_rules) !== JSON.stringify(settings.custom_rules)) {
      accept(await command("save_email_ai_privacy_rules", { selection: { custom_rules } }));
    }
    if (version === revision) useRuleEditor.setState({ status: "saved" });
  } catch (error) {
    if (version === revision) useRuleEditor.setState({ status: "error", error: (error as Error).message });
  } finally {
    saving = false;
    if (queued) { queued = false; void saveRules(); }
  }
}
