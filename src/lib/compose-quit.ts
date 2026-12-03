import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { command, native } from "./ipc";

type FlushComposer = (signal: AbortSignal, beginOperation: () => Promise<void>) => Promise<boolean>;
let flushComposer: FlushComposer | undefined;

export function registerComposeQuitPreparation(flush: FlushComposer) {
  flushComposer = flush;
  return () => { if (flushComposer === flush) flushComposer = undefined; };
}

function message(error: unknown) {
  return error && typeof error === "object" && "message" in error ? String(error.message) : String(error);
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
  subscribe(listen<{ request_id: number }>("pipit:prepare-quit", async ({ payload }) => {
    const requestId = payload.request_id;
    if (disposed || requestId <= latestRequestId) return;
    latestRequestId = requestId;
    release();
    const controller = new AbortController();
    preparing = controller;
    let error: string | undefined;
    let cancelled = false;
    const beginOperation = () => command("begin_quit_operation", { requestId });
    try {
      if (flushComposer) cancelled = !await flushComposer(controller.signal, beginOperation);
      else await beginOperation();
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
