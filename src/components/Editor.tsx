import { useI18n } from "../lib/i18n";
import { EditorContent, Node, useEditor } from "@tiptap/react";
import type { EditorView } from "@tiptap/pm/view";
import StarterKit from "@tiptap/starter-kit";
import Image from "@tiptap/extension-image";
import { Bold, Italic, List, Link as LinkIcon } from "lucide-react";
import { Button } from "./ui/button";
import { useEffect, useImperativeHandle, useLayoutEffect, useRef, type ReactNode, type Ref } from "react";
import { signatureAttribute } from "../lib/compose-signature";

const ComposeDocument = Node.create({
  name: "doc",
  topNode: true,
  content: "block+ (composeSignature block*)?",
});

const ComposeSignature = Node.create({
  name: "composeSignature",
  content: "block+",
  defining: true,
  isolating: true,
  parseHTML: () => [{ tag: `div[${signatureAttribute}]` }],
  renderHTML: () => ["div", { [signatureAttribute]: "" }, 0],
});

export interface EditorHandle {
  insertImage: (src: string, alt: string) => void;
  flush: () => boolean;
}

export function Editor({ value, onChange, placeholder, handle, compose = false, disabled = false, toolbarActions }: {
  value: string; onChange: (html: string, signatureChanged: boolean, userEdit: boolean) => void;
  placeholder?: string; handle?: Ref<EditorHandle>; compose?: boolean; disabled?: boolean;
  toolbarActions?: ReactNode;
}) {
  const { t } = useI18n();
  const label = placeholder ?? t("reader.bodyFrame");
  const initialized = useRef(false);
  const lastEmittedHtml = useRef<string | null>(null);
  const onChangeRef = useRef(onChange);
  onChangeRef.current = onChange;
  const pendingUpdate = useRef<{ signatureChanged: boolean; userEdit: boolean } | null>(null);
  const updateTimer = useRef<number | null>(null);
  const editorRef = useRef<ReturnType<typeof useEditor>>(null);

  const flushPendingHtml = () => {
    if (updateTimer.current !== null) {
      window.clearTimeout(updateTimer.current);
      updateTimer.current = null;
    }
    const pending = pendingUpdate.current;
    const current = editorRef.current;
    if (!pending || !current || current.isDestroyed) return;
    pendingUpdate.current = null;
    const html = current.getHTML();
    lastEmittedHtml.current = html;
    onChangeRef.current(html, pending.signatureChanged, pending.userEdit);
  };

  const editor = useEditor({
    // Suspense can delay mounting long enough for TipTap to destroy a render-time editor.
    immediatelyRender: false,
    editable: !disabled,
    extensions: [
      StarterKit.configure({
        link: { openOnClick: false },
        ...(compose ? { document: false, trailingNode: { notAfter: [ComposeSignature.name] } } : {}),
      }),
      Image,
      ...(compose ? [ComposeDocument, ComposeSignature] : []),
    ],
    content: value,
    editorProps: { attributes: { class: "prose-editor", role: "textbox", "aria-multiline": "true", "aria-label": label } },
    onCreate: ({ editor: current }) => {
      initialized.current = true;
      const html = current.getHTML();
      lastEmittedHtml.current = html;
      onChangeRef.current(html, false, false);
    },
    onUpdate: ({ editor: current, transaction }) => {
      if (!transaction.docChanged || transaction.before.eq(current.state.doc)) return;
      const before = transaction.before.children.find((node) => node.type.name === ComposeSignature.name);
      const after = current.state.doc.children.find((node) => node.type.name === ComposeSignature.name);
      const signatureChanged = initialized.current && (before ? !after?.eq(before) : Boolean(after));
      const userEdit = initialized.current;
      const prev = pendingUpdate.current;
      pendingUpdate.current = {
        signatureChanged: Boolean(prev?.signatureChanged || signatureChanged),
        userEdit: Boolean(prev?.userEdit || userEdit),
      };
      if (updateTimer.current !== null) window.clearTimeout(updateTimer.current);
      updateTimer.current = window.setTimeout(flushPendingHtml, 120);
    },
    onBlur: () => {
      flushPendingHtml();
    },
  });
  editorRef.current = editor;
  useEffect(() => () => {
    if (updateTimer.current !== null) {
      window.clearTimeout(updateTimer.current);
      updateTimer.current = null;
    }
    pendingUpdate.current = null;
  }, []);
  useImperativeHandle(handle, () => ({
    insertImage: (src, alt) => { editor?.commands.setImage({ src, alt }); },
    flush: () => {
      if (!editor || editor.isDestroyed) return true;
      const view = editor.view as EditorView & { domObserver: { forceFlush(always: boolean): void } };
      if (view.composing) return false;
      // A DOM edit can still be waiting for ProseMirror's observer when save runs.
      view.domObserver.forceFlush(true);
      flushPendingHtml();
      return true;
    },
  }), [editor]);
  useLayoutEffect(() => {
    if (editor && !editor.isDestroyed) editor.setEditable(!disabled, false);
  }, [editor, disabled]);
  useLayoutEffect(() => {
    if (editor && !editor.isDestroyed) editor.view.dom.setAttribute("aria-label", label);
  }, [editor, label]);
  useEffect(() => {
    if (!editor || editor.isDestroyed || editor.view.composing) return;
    if (pendingUpdate.current) return;
    if (value === lastEmittedHtml.current) return;
    if (editor.getHTML() !== value) {
      editor.commands.setContent(value, { emitUpdate: false });
      const html = editor.getHTML();
      lastEmittedHtml.current = html;
      onChangeRef.current(html, false, false);
    } else {
      lastEmittedHtml.current = value;
    }
  }, [editor, value]);
  return <div className={compose ? "editor-shell compose-editor" : "editor-shell"}>
    <div className="editor-toolbar" role="group" aria-label={t("editor.toolbar")}>
      <Button type="button" variant="ghost" size="icon" title={t("editor.bold")} disabled={disabled} onClick={() => editor?.chain().focus().toggleBold().run()}><Bold /></Button>
      <Button type="button" variant="ghost" size="icon" title={t("editor.italic")} disabled={disabled} onClick={() => editor?.chain().focus().toggleItalic().run()}><Italic /></Button>
      <Button type="button" variant="ghost" size="icon" title={t("editor.list")} disabled={disabled} onClick={() => editor?.chain().focus().toggleBulletList().run()}><List /></Button>
      <Button type="button" variant="ghost" size="icon" title={t("editor.link")} disabled={disabled} onClick={() => { const href = window.prompt(t("editor.linkPrompt")); if (href && /^https?:\/\//i.test(href)) editor?.chain().focus().setLink({ href }).run(); }}><LinkIcon /></Button>
      {toolbarActions}
    </div>
    <EditorContent editor={editor} className={compose ? "compose-editor-content" : undefined} />
  </div>;
}
