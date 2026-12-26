import type { MessageKey } from "../lib/i18n/types";
import { useI18n } from "../lib/i18n";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { Download, ExternalLink, File, FileImage, FileText, FolderOpen, Paperclip, RotateCcw, Search, X } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { command, native, onCoreEvent } from "../lib/ipc";
import type { AttachmentCategory, AttachmentEntry, AttachmentPreview, AttachmentSort } from "../lib/types";
import { useWorkspace } from "../store";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";
import { Select } from "./ui/select";

const categories: [AttachmentCategory, MessageKey][] = [["all", "attachments.allTypes"], ["documents", "attachments.documents"], ["images", "attachments.images"], ["archives", "attachments.archives"], ["other", "attachments.other"]];
const sorts: [AttachmentSort, MessageKey][] = [["newest", "attachments.newest"], ["oldest", "attachments.oldest"], ["name", "attachments.filename"], ["size", "attachments.size"]];
const images = new Set(["image/jpeg", "image/png", "image/gif", "image/webp", "image/bmp", "image/avif"]);

function AttachmentDialog({ entry, close, jump }: { entry: AttachmentEntry; close: () => void; jump?: () => void }) {
  const { t, formatBytes } = useI18n();
  const [preview, setPreview] = useState<AttachmentPreview | null>(null);
  const [progress, setProgress] = useState(0);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState("");
  const [saved, setSaved] = useState(false);
  const supported = images.has(entry.mime_type) || entry.mime_type === "application/pdf";
  const mounted = useRef(true);
  const activeId = useRef(entry.id);
  useEffect(() => {
    let live = true;
    mounted.current = true;
    activeId.current = entry.id;
    let cleanup: (() => void) | undefined;
    void onCoreEvent((event) => {
      if (live && event.type === "attachment_progress" && event.attachment_id === entry.id) {
        setProgress(event.total > 0 ? Math.round(event.downloaded / event.total * 100) : 0);
      }
    }).then((stop) => { if (live) cleanup = stop; else stop(); }).catch(() => {});
    return () => { live = false; mounted.current = false; cleanup?.(); };
  }, [entry.id]);
  const run = async (action: "preview" | "open" | "save") => {
    if (busy) return;
    const targetId = entry.id;
    setBusy(action);
    setError("");
    setProgress(0);
    setSaved(false);
    try {
      if (action === "preview") {
        const next = await command("preview_attachment", { id: targetId });
        if (mounted.current && activeId.current === targetId) setPreview(next);
      }
      if (action === "save") {
        const next = await command("save_attachment", { id: targetId });
        if (mounted.current && activeId.current === targetId) setSaved(next);
      }
      if (action === "open") await command("open_attachment", { id: targetId });
    } catch (error) {
      if (mounted.current && activeId.current === targetId) setError((error as Error).message);
    } finally {
      if (mounted.current && activeId.current === targetId) setBusy("");
    }
  };
  return <Dialog open onOpenChange={(open) => { if (!open) close(); }} title={entry.filename} wide>
    <div className="mt-3 space-y-3">
      <p className="text-xs text-muted-foreground">{formatBytes(entry.size)} · {entry.sender_name || entry.sender_address} · {entry.subject || t("common.noSubject")}</p>
      <div className="flex flex-wrap gap-2">
        {supported && <Button variant="outline" size="sm" disabled={!!busy} onClick={() => void run("preview")}><FileImage />{t("attachments.preview")}</Button>}
        <Button variant="outline" size="sm" disabled={!!busy} onClick={() => void run("save")}><Download />{t("attachments.saveAs")}</Button>
        <Button variant="outline" size="sm" disabled={!!busy} onClick={() => void run("open")}><FolderOpen />{t("attachments.openExternal")}</Button>
        {jump && <Button variant="ghost" size="sm" className="ml-auto" onClick={jump}><ExternalLink />{t("attachments.openMail")}</Button>}
      </div>
      {busy && <div className="text-xs text-muted-foreground" role="status">{t("attachments.working")} {progress > 0 ? progress + "%" : ""}{progress > 0 && <progress className="mt-1 block w-full" max={100} value={progress} />}</div>}
      {saved && <p role="status" className="text-xs text-primary">{t("attachments.saved")}</p>}
      {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
      {preview && (preview.mime_type === "application/pdf"
        ? <iframe className="h-[55vh] w-full rounded-lg border border-border" title={entry.filename} sandbox="" src={preview.url} />
        : <div className="attachment-image"><img src={preview.url} alt={entry.filename} /></div>)}
    </div>
  </Dialog>;
}

export function AttachmentCenter() {
  const { t, formatBytes, formatDate, formatNumber, plural } = useI18n();
  const accounts = useAppStore((state) => state.accounts);
  const accountById = useMemo(() => new Map(accounts.map((item) => [item.id, item])), [accounts]);
  const revision = useWorkspace((state) => state.revision);
  const openMessage = useWorkspace((state) => state.openMessage);
  const [query, setQuery] = useState("");
  const [account, setAccount] = useState("");
  const [category, setCategory] = useState<AttachmentCategory>("all");
  const [sort, setSort] = useState<AttachmentSort>("newest");
  const [rows, setRows] = useState<AttachmentEntry[]>([]);
  const [page, setPage] = useState(0);
  const [more, setMore] = useState(false);
  const [error, setError] = useState("");
  const [active, setActive] = useState<AttachmentEntry | null>(null);
  const [loading, setLoading] = useState(false);
  const searchInput = useRef<HTMLInputElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const itemKey = useCallback((index: number) => rows[index].id, [rows]);
  const virtual = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scroller.current,
    estimateSize: () => 68,
    overscan: 8,
    getItemKey: itemKey,
  });
  const filtered = !!query.trim() || !!account || category !== "all" || sort !== "newest";
  const reset = () => { setPage(0); setQuery(""); setAccount(""); setCategory("all"); setSort("newest"); };
  useEffect(() => {
    if (!native) return;
    let live = true;
    setLoading(true);
    const timer = window.setTimeout(() => {
      void command("list_attachments", { request: { query, account_id: account || undefined, category, sort, offset: page * 100, limit: 100 } })
        .then((data) => {
          if (!live) return;
          setRows((previous) => {
            if (!page) return data;
            const head = previous.slice(0, page * 100);
            const seen = new Set(head.map((entry) => entry.id));
            return [...head, ...data.filter((entry) => !seen.has(entry.id))];
          });
          setMore(data.length === 100);
          setError("");
        }).catch((error: Error) => { if (live) setError(error.message); })
        .finally(() => { if (live) setLoading(false); });
    }, 130);
    return () => { live = false; window.clearTimeout(timer); };
  }, [query, account, category, sort, page, revision]);
  return <main className="utility-pane attachment-center">
    <header className="pane-header attachment-header" data-tauri-drag-region>
      <h1>{t("navigation.attachments")}</h1>
      <div className="attachment-header-actions">
        <span className="list-subtitle" role="status">{loading ? t("drafts.loadingMore") : plural(rows.length, "attachments.showingOne", "attachments.showing", { count: formatNumber(rows.length) })}</span>
        {filtered && <Button variant="ghost" size="sm" onClick={reset}><RotateCcw />{t("attachments.reset")}</Button>}
      </div>
    </header>
    <div className="attachment-toolbar">
      <label className="search-input attachment-search">
        <Search size={14.5} />
        <input ref={searchInput} value={query} aria-label={t("attachments.search")} placeholder={t("attachments.searchHint")} onChange={(event) => { setPage(0); setQuery(event.target.value); }} />
        {query && <button type="button" aria-label={t("attachments.clearSearch")} onClick={() => { setPage(0); setQuery(""); searchInput.current?.focus(); }}><X size={14} /></button>}
      </label>
      <div className="attachment-filters" role="group" aria-label={t("attachments.filters")}>
        <Select ariaLabel={t("attachments.filterAccount")} value={account} onValueChange={(value) => { setPage(0); setAccount(value); }} options={[{ value: "", label: t("attachments.allAccounts") }, ...accounts.map((item) => ({ value: item.id, label: item.display_name }))]} />
        <Select ariaLabel={t("attachments.filterType")} value={category} onValueChange={(value) => { setPage(0); setCategory(value as AttachmentCategory); }} options={categories.map(([id, label]) => ({ value: id, label: t(label) }))} />
        <Select className="attachment-sort" ariaLabel={t("attachments.sort")} align="end" value={sort} onValueChange={(value) => { setPage(0); setSort(value as AttachmentSort); }} options={sorts.map(([id, label]) => ({ value: id, label: t(label) }))} />
      </div>
    </div>
    {!rows.length && <div className="empty-state"><Paperclip size={28} strokeWidth={1.4} /><p role={error ? "alert" : "status"}>{error || (loading ? t("attachments.loading") : t("attachments.none"))}</p></div>}
    {rows.length > 0 && <div ref={scroller} className="utility-scroll">
      {error && <p className="mb-2 text-sm text-destructive" role="alert">{error}</p>}
      <div className="relative w-full" style={{ height: virtual.getTotalSize() }}>
        {virtual.getVirtualItems().map((item) => {
          const entry = rows[item.index];
          const Icon = images.has(entry.mime_type) ? FileImage : entry.mime_type === "application/pdf" ? FileText : File;
          const account = accountById.get(entry.account_id);
          return <div key={entry.id} data-index={item.index} ref={virtual.measureElement} className="virtual-row pb-2" style={{ transform: "translateY(" + item.start + "px)" }}>
            <article className="utility-card">
              <button className="flex min-w-0 flex-1 items-center gap-3 text-left" onClick={() => setActive(entry)}>
                <Icon size={22} className="shrink-0 text-primary" />
                <span className="min-w-0 flex-1"><span className="block truncate text-sm font-medium">{entry.filename}</span>
                  <span className="block truncate text-xs text-muted-foreground">{entry.sender_name || entry.sender_address} · {entry.subject || t("common.noSubject")}</span></span>
                <span className="hidden text-xs text-muted-foreground lg:inline">{account?.display_name}</span>
                <time className="text-xs text-muted-foreground">{formatDate(entry.date * 1000)}</time>
                <span className="min-w-14 text-right text-xs tabular-nums text-muted-foreground">{formatBytes(entry.size)}</span>
              </button>
              <Button variant="ghost" size="icon" aria-label={t("attachments.openMail")} title={t("attachments.openMail")} onClick={() => openMessage(entry.message_id, true)}><ExternalLink /></Button>
            </article>
          </div>;
        })}
      </div>
      {more && <Button className="mx-auto mt-2 block" variant="outline" size="sm" disabled={loading} onClick={() => setPage(page + 1)}>{loading ? t("drafts.loadingMore") : t("attachments.more")}</Button>}
    </div>}
    {active && <AttachmentDialog key={active.id} entry={active} close={() => setActive(null)} jump={() => openMessage(active.message_id, true)} />}
  </main>;
}

export function MessageAttachments({ messageId }: { messageId: string }) {
  const { t, formatBytes } = useI18n();
  const [rows, setRows] = useState<AttachmentEntry[]>([]);
  const [active, setActive] = useState<AttachmentEntry | null>(null);
  useEffect(() => {
    let live = true;
    setRows([]);
    setActive(null);
    void command("list_attachments", { request: { message_id: messageId, limit: 250 } }).then((values) => { if (live) setRows(values); })
      .catch((error: Error) => { if (live) useAppStore.getState().setError(error.message); });
    return () => { live = false; };
  }, [messageId]);
  if (!rows.length) return null;
  const badgeText = (filename: string) => {
    const ext = filename.split(".").pop()?.trim().toUpperCase() ?? "FILE";
    return ext.length > 4 ? ext.slice(0, 4) : ext;
  };
  return <div className="reader-attachments">
    {rows.map((entry) => {
      const ext = badgeText(entry.filename);
      const tone = ext === "PDF" ? "pdf" : ext === "FIG" || ext === "SKETCH" ? "fig" : images.has(entry.mime_type) ? "img" : "other";
      return <button key={entry.id} type="button" className="attach-chip" title={entry.filename} onClick={() => setActive(entry)}>
        <span className={"attach-badge " + tone}>{ext}</span>
        <span className="attach-info">
          <span className="attach-name">{entry.filename}</span>
          <span className="attach-size">{formatBytes(entry.size)} {t("attachments.clickToPreview")}</span>
        </span>
      </button>;
    })}
    {active && <AttachmentDialog key={active.id} entry={active} close={() => setActive(null)} />}
  </div>;
}
