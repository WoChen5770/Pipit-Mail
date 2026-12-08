import { useCallback, useEffect, useRef, useState } from "react";
import { Channel } from "@tauri-apps/api/core";
import { command, onCoreEvent } from "./ipc";
import { useEmailAiStore } from "./email-ai-store";
import type { EmailSummary, SummaryFilter, SummaryItem, SummaryProgress } from "./types";

interface RunControl { id: string; started: boolean; cancelled: boolean }
const newRun = (): RunControl => ({ id: crypto.randomUUID(), started: false, cancelled: false });

function acknowledge(run: RunControl) {
  run.started = true;
  if (run.cancelled) void command("cancel_email_summary", { runId: run.id }).catch(() => {});
}

function cancel(run: RunControl | null) {
  if (!run || run.cancelled) return;
  run.cancelled = true;
  if (run.started) void command("cancel_email_summary", { runId: run.id }).catch(() => {});
}

function overviewInput(items: SummaryItem[] | null) {
  return JSON.stringify(items?.flatMap(({ message_id, digest }) => digest
    ? [[message_id, digest.category, digest.title, digest.deadline_date, digest.deadline_at]] : []));
}

export function useEmailSummary(filter: SummaryFilter) {
  const [items, setItems] = useState<SummaryItem[] | null>(null);
  const [loadError, setLoadError] = useState("");
  const [runError, setRunError] = useState("");
  const [overview, setOverview] = useState<{ input?: string; text?: string; error?: string; pending?: boolean }>({});
  const [progress, setProgress] = useState<{ completed: number; total: number; running: boolean; cancelled?: boolean } | null>(null);
  const [failures, setFailures] = useState<ReadonlyMap<string, string>>(new Map());
  const [regenerating, setRegenerating] = useState<ReadonlySet<string>>(new Set());
  const pendingItems = useRef(new Set<string>());
  const snapshot = useRef<SummaryItem[] | null>(null);
  const queryVersion = useRef(0);
  const mounted = useRef(false);
  const batchRun = useRef<RunControl | null>(null);
  const overviewRun = useRef<RunControl | null>(null);

  const refresh = useCallback(async () => {
    const ticket = ++queryVersion.current;
    try {
      const rows = await command("query_email_summary", { filter });
      if (!mounted.current || ticket !== queryVersion.current) return;
      snapshot.current = rows;
      setItems(rows);
      setLoadError("");
    } catch (error) {
      if (mounted.current && ticket === queryVersion.current) setLoadError((error as Error).message);
    }
  }, [filter]);

  useEffect(() => {
    mounted.current = true;
    let live = true;
    let timer: number | undefined;
    let release: (() => void) | undefined;
    void refresh();
    void onCoreEvent((event) => {
      if (!live) return;
      if (event.type === "email_ai_digest_cache_cleared") {
        ++queryVersion.current;
        snapshot.current = snapshot.current?.map((item) => ({ ...item, digest: null })) ?? null;
        setItems(snapshot.current);
      }
      if (["mail_changed", "accounts_changed", "todos_changed", "email_ai_digest_changed", "email_ai_digest_cache_cleared"].includes(event.type)) {
        window.clearTimeout(timer);
        timer = window.setTimeout(() => void refresh(), 40);
      }
    }).then((stop) => { if (live) { release = stop; void refresh(); } else stop(); }).catch(() => {});
    return () => {
      live = false;
      mounted.current = false;
      ++queryVersion.current;
      window.clearTimeout(timer);
      release?.();
      cancel(batchRun.current);
      cancel(overviewRun.current);
    };
  }, [refresh]);

  const changeItems = (change: (items: SummaryItem[]) => SummaryItem[]) => {
    ++queryVersion.current;
    if (!snapshot.current) return;
    snapshot.current = change(snapshot.current);
    setItems(snapshot.current);
  };
  const setFailure = (messageId: string, error?: string) => {
    setFailures((state) => {
      const next = new Map(state);
      if (error) next.set(messageId, error);
      else next.delete(messageId);
      return next;
    });
  };
  const applyDigest = (messageId: string, digest: EmailSummary) => {
    changeItems((rows) => rows.map((item) => item.message_id === messageId ? { ...item, digest } : item));
    setFailure(messageId);
  };

  const generateOverview = async () => {
    if (overviewRun.current || !mounted.current) return;
    const run = newRun();
    const input = overviewInput(snapshot.current);
    overviewRun.current = run;
    setOverview({ pending: true });
    try {
      const configurationVersion = useEmailAiStore.getState().settings.summarization_version;
      const onStarted = new Channel<null>(() => acknowledge(run));
      const text = await command("generate_email_summary_overview", {
        filter, configurationVersion, runId: run.id, onStarted,
      });
      if (mounted.current) setOverview(run.cancelled || !text ? {} : { text, input });
    } catch (error) {
      if (mounted.current) setOverview(run.cancelled ? {} : { error: (error as Error).message });
    } finally {
      if (overviewRun.current === run) overviewRun.current = null;
    }
  };

  const runBatch = async (regenerate: boolean) => {
    if (batchRun.current) return;
    const run = newRun();
    batchRun.current = run;
    setRunError("");
    let completed = 0;
    let total = 0;
    setProgress({ completed, total, running: true });
    try {
      const onProgress = new Channel<SummaryProgress>((event) => {
        if (event.type === "started") acknowledge(run);
        if (!mounted.current || batchRun.current !== run) return;
        total = event.total;
        if (event.type === "item") {
          completed = event.completed;
          if (event.digest) applyDigest(event.message_id, event.digest);
          if (event.error) setFailure(event.message_id, event.error.message);
        }
        setProgress({ completed, total, running: true, cancelled: run.cancelled });
      });
      const configurationVersion = useEmailAiStore.getState().settings.summarization_version;
      const result = await command("run_email_summary", { filter, runId: run.id, configurationVersion, regenerate, onProgress });
      if (!mounted.current) return;
      setProgress({ completed, total, running: false, cancelled: run.cancelled || result.cancelled });
      await refresh();
      if (!run.cancelled && !result.cancelled && snapshot.current?.some((item) => item.digest)) void generateOverview();
    } catch (error) {
      if (!mounted.current) return;
      setProgress({ completed, total, running: false, cancelled: run.cancelled });
      if (!run.cancelled) setRunError((error as Error).message);
    } finally {
      if (batchRun.current === run) batchRun.current = null;
    }
  };

  const cancelBatch = () => {
    cancel(batchRun.current);
    setProgress((state) => state ? { ...state, cancelled: true } : state);
  };

  const regenerateItem = async (messageId: string) => {
    if (pendingItems.current.has(messageId)) return;
    pendingItems.current.add(messageId);
    setRegenerating(new Set(pendingItems.current));
    setFailure(messageId);
    try {
      const configurationVersion = useEmailAiStore.getState().settings.summarization_version;
      const digest = await command("regenerate_email_summary_item", { messageId, configurationVersion });
      if (mounted.current) {
        applyDigest(messageId, digest);
        void refresh();
      }
    } catch (error) {
      if (mounted.current) setFailure(messageId, (error as Error).message);
    } finally {
      pendingItems.current.delete(messageId);
      if (mounted.current) setRegenerating(new Set(pendingItems.current));
    }
  };

  return {
    items, loadError, refresh, changeItems,
    overview: overview.text && overview.input !== overviewInput(items) ? {} : overview,
    generateOverview, cancelOverview: () => cancel(overviewRun.current),
    progress, runError, failures, regenerating, regenerateItem, runBatch, cancelBatch,
  };
}
