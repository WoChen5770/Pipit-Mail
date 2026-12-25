import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { command, native } from "./ipc";
import { t } from "./i18n";

type FlushComposer = (signal: AbortSignal, beginOperation: () => Promise<void>, allowPrompt?: boolean) => Promise<boolean>;
let flushComposer: FlushComposer | undefined;
let flushHeldSends: FlushComposer | undefined;
let quitSafetyCheck: (() => boolean) | undefined;

export function registerComposeQuitPreparation(flush: FlushComposer) {
  flushComposer = flush;
  return () => { if (flushComposer === flush) flushComposer = undefined; };
}

export function registerHeldSendQuitPreparation(flush: FlushComposer) {
  flushHeldSends = flush;
  return () => { if (flushHeldSends === flush) flushHeldSends = undefined; };
}

export function registerQuitSafetyCheck(check: () => boolean) {
  quitSafetyCheck = check;
  return () => { if (quitSafetyCheck === check) quitSafetyCheck = undefined; };
}

function message(error: unknown) {
  const detail = error && typeof error === "object" && "message" in error ? error.message : error;
  return typeof detail === "string" && detail.trim() ? detail : t("compose.quitFailed");
}

export function listenForComposeQuit(onError: (error: string) => void) {
  if (!native) return () => {};
  let disposed = false;
  let latestRequestId = -1;
  let preparing: AbortController | undefined;
  const listeners: UnlistenFn[] = [];
  const release = () => {
    preparing?.abort();
    preparing = undefined;
  };
  const subscribe = (listener: Promise<UnlistenFn>) => {
    void listener.then((unlisten) => {
      if (disposed) unlisten();
      else listeners.push(unlisten);
    }).catch((error) => { if (!disposed) onError(message(error)); });
  };
  subscribe(listen<string>("pipit:quit-failed", ({ payload }) => {
    if (disposed) return;
    release();
    onError(payload);
  }));
  subscribe(listen<{ request_id: number; allow_prompt?: boolean }>("pipit:prepare-quit", async ({ payload }) => {
    const requestId = payload.request_id;
    const allowPrompt = payload.allow_prompt !== false;
    if (disposed || requestId <= latestRequestId) return;
    latestRequestId = requestId;
    release();
    const controller = new AbortController();
    preparing = controller;
    let error: string | undefined;
    let cancelled = false;
    let started = false;
    const beginOperation = async () => {
      if (started) return;
      started = true;
      await command("begin_quit_operation", { requestId });
    };
    try {
      if (!allowPrompt && quitSafetyCheck && !quitSafetyCheck()) cancelled = true;
      if (!cancelled && flushComposer) cancelled = !await flushComposer(controller.signal, beginOperation, allowPrompt);
      if (!cancelled && !controller.signal.aborted && flushHeldSends) {
        cancelled = !await flushHeldSends(controller.signal, beginOperation, allowPrompt);
      }
      if (!cancelled && !controller.signal.aborted) {
        await beginOperation();
      }
    }
    catch (failure) { error = message(failure); }
    if (controller.signal.aborted) return;
    try {
      await command("complete_quit_preparation", { requestId, cancelled, ...(error === undefined ? {} : { error }) });
      if (cancelled || error !== undefined) release();
    }
    catch (failure) { if (!controller.signal.aborted) onError(message(failure)); }
  }));
  return () => {
    disposed = true;
    release();
    for (const unlisten of listeners) unlisten();
  };
}
