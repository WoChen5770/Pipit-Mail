import { useEffect, useState } from "react";
import { FileText, Image, LoaderCircle, Paperclip, PenLine, Shield, Sun } from "lucide-react";
import { useAppStore } from "../lib/app-state";
import { draftItemTarget, type DraftItem, type DraftPreview } from "../lib/drafts";
import { command } from "../lib/ipc";
import type { MailAddress } from "../lib/types";
import { documentHtml } from "./Reader";
import { Button } from "./ui/button";

const addresses = (values: MailAddress[]) => values.map(({ name, address }) => name ? `${name} <${address}>` : address).join("、");
const bytes = (size: number) => size < 1024 ? `${size} B` : size < 1024 * 1024 ? `${(size / 1024).toFixed(1)} KiB` : `${(size / (1024 * 1024)).toFixed(1)} MiB`;

function DraftPreviewLoading() {
  return <div className="empty-state draft-preview-loading" role="status"><p>正在载入草稿预览…</p></div>;
}

function DraftBodyFrame({ html }: { html: string }) {
  const [ready, setReady] = useState(false);
  return <>
    <iframe className="draft-preview-frame" title="草稿正文" sandbox="allow-popups allow-popups-to-escape-sandbox"
      referrerPolicy="no-referrer" srcDoc={html} data-ready={ready} onLoad={() => setReady(true)} />
    {!ready && <DraftPreviewLoading />}
  </>;
}

export function DraftPreviewPane({ item, opening, openDraft, metadataChanged }: {
  item: DraftItem | null; opening: boolean;
  openDraft: (item: DraftItem) => void; metadataChanged: () => void;
}) {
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
  const html = data ? documentHtml(data.html, data.stylesheet, preferences.ui_style, lightCanvas, data.remote_images_allowed) : "";
  if (!item) return <aside className="draft-preview-pane" aria-label="草稿预览">
    <div className="draft-preview-scroll" data-crossfade-surface="draft">
      <div className="empty-state"><span className="empty-icon"><FileText size={26} strokeWidth={1.5} aria-hidden="true" /></span>
        <p>选择一封草稿查看预览</p><span className="text-xs text-muted-foreground">双击草稿可继续撰写</span></div>
    </div>
  </aside>;
  return <aside className="draft-preview-pane" aria-label="草稿预览">
    <header className="pane-header draft-preview-toolbar" data-tauri-drag-region>
      <h1>草稿预览</h1><div className="flex items-center gap-1">
        {preferences.ui_style === "obsidian_precision" && <Button type="button" variant="ghost" size="icon" aria-label="切换草稿画布颜色"
          title="切换画布颜色" onClick={() => setLightCanvas((value) => !value)}><Sun /></Button>}
        <Button type="button" size="sm" disabled={opening} onClick={() => openDraft(item)}>
          {opening ? <LoaderCircle className="motion-safe:animate-spin" /> : <PenLine />}继续撰写</Button>
      </div>
    </header>
    <div className="draft-preview-scroll" data-crossfade-surface="draft">
      <div className="draft-preview-envelope">
        <h2>{item.subject.trim() || "无主题"}</h2>
        <p className="draft-preview-status">{account?.display_name || account?.email} · {item.remote ? data?.cached ? "已缓存服务器草稿" : "服务器草稿" : "本机草稿"}
          <time dateTime={new Date(item.updated_at * 1000).toISOString()}>{new Date(item.updated_at * 1000).toLocaleString("zh-CN")}</time></p>
        {data ? <dl>
          <dt>发件人</dt><dd>{addresses([data.sender]) || "未填写"}</dd>
          <dt>收件人</dt><dd>{addresses(data.to) || "未填写"}</dd>
          {data.cc.length > 0 && <><dt>抄送</dt><dd>{addresses(data.cc)}</dd></>}
          {data.bcc.length > 0 && <><dt>密送</dt><dd>{addresses(data.bcc)}</dd></>}
          {Object.entries(data.recipient_input).filter(([, value]) => value.trim()).map(([field, value]) =>
            <div className="draft-pending-address" key={field}>待确认{field === "to" ? "收件人" : field === "cc" ? "抄送" : "密送"}：{value}</div>)}
        </dl> : <p className="text-xs text-muted-foreground">收件人 {item.recipient_summary || "未填写"}</p>}
        {item.sync_error && <p className="mt-2 text-xs text-destructive">{item.sync_error}</p>}
      </div>
      {data?.remote_images_blocked && <div className="remote-images"><Shield size={14} /><span className="flex-1">已拦截远程图片</span>
        <button type="button" className="privacy-link" onClick={() => setLoadImagesFor(identity)}>加载图片</button></div>}
      {active?.error ? <div className="empty-state" role="alert"><p>{active.error}</p>
        <Button type="button" variant="outline" size="sm" onClick={() => setAttempt((value) => value + 1)}>重试预览</Button></div>
        : <div className="draft-preview-body" data-canvas={preferences.ui_style === "obsidian_precision" && lightCanvas ? "light" : undefined}>
          {data ? <DraftBodyFrame key={JSON.stringify([key, preferences.ui_style, lightCanvas])} html={html} /> : <DraftPreviewLoading />}
        </div>}
      {data && data.assets.length > 0 && <section className="draft-preview-attachments" aria-label="草稿附件">
          <h3>附件 · {data.assets.length}</h3>
          {data.assets.map((asset) => <div className={"draft-preview-asset" + (asset.missing ? " text-destructive" : "")} key={asset.id}>
            {asset.inline ? <Image size={16} /> : <Paperclip size={16} />}<span className="min-w-0 truncate" title={asset.filename}>{asset.filename}</span>
            <span className="text-xs text-muted-foreground">{asset.missing ? "资源缺失" : `${asset.inline ? "正文图片 · " : ""}${bytes(asset.size)}`}</span>
          </div>)}
        </section>}
    </div>
  </aside>;
}
