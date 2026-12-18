import { t } from "./i18n";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Channel } from "@tauri-apps/api/core";
import { CommandError, command, onCoreEvent } from "./ipc";
import { useEmailAiStore } from "./email-ai-store";
import { EmailAiRequestContext, emailAiRoutes, sameEmailAiRoute, type EmailAiTicket } from "./email-ai-context";
import type { EmailAiAction, EmailAiResult, EmailTranslationUpdate, StoredEmailDigest } from "./types";

export type EmailAiViewResult = { ticket: EmailAiTicket } & (
  | { status: "loading"; translation?: EmailTranslationUpdate }
  | { status: "success"; output: EmailAiResult }
  | { status: "error"; error: string; retryable: boolean }
);
type Results = Partial<Record<EmailAiAction, EmailAiViewResult>>;

export function useEmailAiReader(messageId: string | null) {
  const settings = useEmailAiStore((state) => state.settings);
  const context = useRef(new EmailAiRequestContext());
  const activeId = useRef(messageId);
  const [results, setResults] = useState<Results>({});
  const [stored, setStored] = useState<{ id: string; digest: StoredEmailDigest | null } | null>(null);
  const refreshDigest = useRef<(() => Promise<void>) | null>(null);
  const routes = useMemo(() => emailAiRoutes(settings), [settings]);
  const synchronize = (id: string | null, current = emailAiRoutes(useEmailAiStore.getState().settings)) => {
    const changed = context.current.synchronize(id, current);
    if (changed.length) setResults((previous) => {
      const next = { ...previous };
      for (const action of changed) delete next[action];
      return next;
    });
  };
  useLayoutEffect(() => {
    activeId.current = messageId;
    synchronize(messageId, routes);
  }, [messageId, routes]);
  useLayoutEffect(() => () => {
    activeId.current = null;
    context.current.synchronize(null, { translate: null, summarize: null });
  }, []);
  const summarizeEnabled = Boolean(routes.summarize);
  useEffect(() => {
    if (!summarizeEnabled) return;
    let live = true;
    let release: (() => void) | undefined;
    void onCoreEvent((event) => {
      const currentId = activeId.current;
      if (!currentId) return;
      if (event.type === "email_ai_digest_cache_cleared") {
        setStored({ id: currentId, digest: null });
        void refreshDigest.current?.();
      } else if (event.type === "todos_changed" || (event.type === "email_ai_digest_changed" && event.message_id === currentId)) {
        void refreshDigest.current?.();
      }
    }).then((stop) => {
      if (live) release = stop;
      else stop();
    }).catch(() => {});
    return () => {
      live = false;
      release?.();
    };
  }, [summarizeEnabled]);
  useEffect(() => {
    if (!messageId || !summarizeEnabled) {
      setStored(null);
      refreshDigest.current = null;
      return;
    }
    let live = true;
    let generation = 0;
    const load = () => {
      const ticket = ++generation;
      return command("get_email_ai_digest", { messageId }).then((digest) => {
        if (live && ticket === generation) setStored({ id: messageId, digest: digest ?? null });
      }).catch(() => {
        if (live && ticket === generation) setStored({ id: messageId, digest: null });
      });
    };
    refreshDigest.current = load;
    void load();
    return () => {
      live = false;
      if (refreshDigest.current === load) refreshDigest.current = null;
    };
  }, [messageId, summarizeEnabled]);

  const run = async (action: EmailAiAction) => {
    const expected = routes[action];
    if (messageId !== activeId.current || !expected) return;

    // Settings can change between drawing the button and submitting its request.
    synchronize(messageId);
    const ticket = context.current.begin(action, expected);
    if (!ticket) return;
    setResults((previous) => ({ ...previous, [action]: { ticket, status: "loading" } }));

    let result: EmailAiViewResult;
    try {
      const onBatch = action === "translate" ? new Channel<EmailTranslationUpdate>((batch) => {
        if (activeId.current !== ticket.messageId) return;
        synchronize(ticket.messageId);
        if (!context.current.isPending(ticket)) return;
        setResults((previous) => {
          const current = previous.translate;
          if (current?.ticket !== ticket || current.status !== "loading") return previous;
          const edits = new Map(current.translation?.body_edits.map((edit) => [edit.index, edit]));
          for (const edit of batch.body_edits) edits.set(edit.index, edit);
          const translation = {
            translated_subject: batch.translated_subject ?? current.translation?.translated_subject ?? null,
            body_edits: Array.from(edits.values()),
          };
          return { ...previous, translate: { ...current, translation } };
        });
      }) : undefined;
      const output = await command("run_email_ai", { messageId: ticket.messageId, action, configurationVersion: ticket.version, onBatch });
      if (action === "summarize" && activeId.current === ticket.messageId && context.current.isPending(ticket)) {
        await refreshDigest.current?.();
      }
      result = { ticket, status: "success", output };
    } catch (error) {
      result = { ticket, status: "error", error: (error as Error).message, retryable: error instanceof CommandError && error.retryable };
    }
    if (activeId.current !== ticket.messageId) return;
    // A settings update can also arrive before React commits the new reader view.
    synchronize(ticket.messageId);
    if (!context.current.finish(ticket)) return;
    if (result.status === "success" && (!result.output || !context.current.matches(ticket, result.output))) {
      result = { ticket, status: "error", error: t("summary.resultMismatch"), retryable: true };
    }
    setResults((previous) => ({ ...previous, [action]: result }));
  };
  const view = (action: EmailAiAction) => {
    const route = routes[action];
    if (!messageId || !route) return null;
    const result = results[action];
    const current = result?.ticket.messageId === messageId && sameEmailAiRoute(result.ticket, route);
    return { result: current ? result : undefined };
  };
  const dismiss = (action: EmailAiAction) => {
    context.current.dismiss(action);
    setResults((previous) => { const next = { ...previous }; delete next[action]; return next; });
  };
  return {
    translate: view("translate"),
    summarize: view("summarize"),
    digest: stored?.id === messageId ? stored.digest : null,
    digestReady: stored?.id === messageId,
    run,
    dismiss,
  };
}
