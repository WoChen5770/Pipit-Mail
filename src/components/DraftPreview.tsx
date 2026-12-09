import { useI18n } from "../lib/i18n";
import { useEffect, useState } from "react";
import { FileText, Image, LoaderCircle, Paperclip, PenLine, Shield, Sun } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { draftSubject, draftItemTarget, type DraftItem, type DraftPreview } from "../lib/drafts";
import { command } from "../lib/ipc";
import type { MailAddress } from "../lib/types";
import { documentHtml } from "./Reader";
import { Button } from "./ui/button";


function DraftPreviewLoading() {
  const { t } = useI18n();
  return <div className="empty-state draft-preview-loading" role="status"><p>{t("drafts.loadingPreview")}</p></div>;
}

function DraftBodyFrame({ html }: { html: string }) {
  const { t } = useI18n();
  const [ready, setReady] = useState(false);
  return <>
    <iframe className="draft-preview-frame" title={t("drafts.bodyFrame")} sandbox="allow-popups allow-popups-to-escape-sandbox"
      referrerPolicy="no-referrer" srcDoc={html} data-ready={ready} onLoad={() => setReady(true)} />
    {!ready && <DraftPreviewLoading />}
  </>;
}

export function DraftPreviewPane({ item, opening, openDraft, metadataChanged }: {
  item: DraftItem | null; opening: boolean;
  openDraft: (item: DraftItem) => void; metadataChanged: () => void;
}) {
  const { t, language, formatDateTime, formatNumber, formatBytes } = useI18n();
  const addresses = (values: MailAddress[]) => values.map(({ name, address }) => name ? `${name} <${address}>` : address).join(language === "en" ? ", " : "、");
  const preferences = useAppStore((state) => state.preferences);
  const [result, setResult] = useState<{ key: string; data?: DraftPreview; error?: string } | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [loadImagesFor, setLoadImagesFor] = useState<string | null>(null);
  const [lightCanvas, setLightCanvas] = useState(false);
  const identity = item ? JSON.stringify([item.account_id, item.logical_id]) : null;
  const allowImages = preferences.load_remote_images || identity !== null && loadImagesFor === identity;
  const key = JSON.stringify([item?.id, item?.account_id, item?.folder_id, item?.remote, item?.preview_version, allowImages, attempt]);
  useEffect(() => {
    if (!item) return;
    let live = true;
    void command("get_draft_preview", { ...draftItemTarget(item), loadImages: allowImages }).then((data) => {
      if (!live) return;
      setResult({ key, data });
      if (data.item.preview_version !== item.preview_version) metadataChanged();
    }).catch((error: Error) => { if (live) setResult({ key, error: error.message }); });
    return () => { live = false; };
  }, [key]);
  const active = result?.key === key ? result : null;
  const data = active?.data;
  const account = useAppStore((state) => state.accounts.find((account) => account.id === item?.account_id));
  const html = data ? documentHtml(data.html, data.stylesheet, preferences.ui_style, lightCanvas, data.remote_images_allowed, t("drafts.emptyBody")) : "";
  if (!item) return <aside className="draft-preview-pane" aria-label={t("drafts.preview")}>
    <div className="draft-preview-scroll" data-crossfade-surface="draft">
      <div className="empty-state"><span className="empty-icon"><FileText size={26} strokeWidth={1.5} aria-hidden="true" /></span>
        <p>{t("drafts.selectDraft")}</p><span className="text-xs text-muted-foreground">{t("drafts.doubleClick")}</span></div>
    </div>
  </aside>;
  return <aside className="draft-preview-pane" aria-label={t("drafts.preview")}>
    <header className="pane-header draft-preview-toolbar" data-tauri-drag-region>
      <h1>{t("drafts.preview")}</h1><div className="flex items-center gap-1">
        {preferences.ui_style === "obsidian_precision" && <Button type="button" variant="ghost" size="icon" aria-label={t("drafts.canvasColor")}
          title={t("drafts.canvasTooltip")} onClick={() => setLightCanvas((value) => !value)}><Sun /></Button>}
        <Button type="button" size="sm" disabled={opening} onClick={() => openDraft(item)}>
          {opening ? <LoaderCircle className="motion-safe:animate-spin" /> : <PenLine />}{t("drafts.continueWriting")}</Button>
      </div>
    </header>
    <div className="draft-preview-scroll" data-crossfade-surface="draft">
      <div className="draft-preview-envelope">
        <h2>{draftSubject(item, language)}</h2>
        <p className="draft-preview-status">{account?.display_name || account?.email} · {item.remote ? data?.cached ? t("drafts.cachedServer") : t("drafts.server") : t("drafts.local")}
          <time dateTime={new Date(item.updated_at * 1000).toISOString()}>{formatDateTime(item.updated_at * 1000)}</time></p>
        {data ? <dl>
          <dt>{t("compose.from")}</dt><dd>{addresses([data.sender]) || t("drafts.missingValue")}</dd>
          <dt>{t("compose.to")}</dt><dd>{addresses(data.to) || t("drafts.missingValue")}</dd>
          {data.cc.length > 0 && <><dt>{t("compose.cc")}</dt><dd>{addresses(data.cc)}</dd></>}
          {data.bcc.length > 0 && <><dt>{t("compose.bcc")}</dt><dd>{addresses(data.bcc)}</dd></>}
          {Object.entries(data.recipient_input).filter(([, value]) => value.trim()).map(([field, value]) =>
            <div className="draft-pending-address" key={field}>{t("drafts.pendingAddress", { field: t(field === "to" ? "compose.to" : field === "cc" ? "compose.cc" : "compose.bcc"), value })}</div>)}
        </dl> : <p className="text-xs text-muted-foreground">{t("compose.to")} {item.recipient_summary || t("drafts.missingValue")}</p>}
        {item.sync_error && <p className="mt-2 text-xs text-destructive">{item.sync_error}</p>}
      </div>
      {data?.remote_images_blocked && <div className="remote-images"><Shield size={14} /><span className="flex-1">{t("drafts.remoteBlocked")}</span>
        <button type="button" className="privacy-link" onClick={() => setLoadImagesFor(identity)}>{t("reader.loadImages")}</button></div>}
      {active?.error ? <div className="empty-state" role="alert"><p>{active.error}</p>
        <Button type="button" variant="outline" size="sm" onClick={() => setAttempt((value) => value + 1)}>{t("drafts.retryPreview")}</Button></div>
        : <div className="draft-preview-body" data-canvas={preferences.ui_style === "obsidian_precision" && lightCanvas ? "light" : undefined}>
          {data ? <DraftBodyFrame key={JSON.stringify([key, preferences.ui_style, lightCanvas])} html={html} /> : <DraftPreviewLoading />}
        </div>}
      {data && data.assets.length > 0 && <section className="draft-preview-attachments" aria-label={t("drafts.attachments")}>
          <h3>{t("drafts.attachmentsCount", { count: formatNumber(data.assets.length) })}</h3>
          {data.assets.map((asset) => <div className={"draft-preview-asset" + (asset.missing ? " text-destructive" : "")} key={asset.id}>
            {asset.inline ? <Image size={16} /> : <Paperclip size={16} />}<span className="min-w-0 truncate" title={asset.filename}>{asset.filename}</span>
            <span className="text-xs text-muted-foreground">{asset.missing ? t("drafts.missingAsset") : `${asset.inline ? t("drafts.inlineImage") : ""}${formatBytes(asset.size)}`}</span>
          </div>)}
        </section>}
    </div>
  </aside>;
}
