import { EditorContent, Node, useEditor } from "@tiptap/react";
import StarterKit from "@tiptap/starter-kit";
import Image from "@tiptap/extension-image";
import { Bold, Italic, List, Link as LinkIcon } from "lucide-react";
import { Button } from "./ui/button";
import { useEffect, useImperativeHandle, type ReactNode, type Ref } from "react";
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

export interface EditorHandle { insertImage: (src: string, alt: string) => void }
export function Editor({ value, onChange, placeholder = "邮件正文", handle, compose = false, toolbarActions }: {
  value: string; onChange: (html: string, signatureChanged: boolean) => void;
  placeholder?: string; handle?: Ref<EditorHandle>; compose?: boolean;
  toolbarActions?: ReactNode;
}) {
  const editor = useEditor({
    // Suspense can delay mounting long enough for TipTap to destroy a render-time editor.
    immediatelyRender: false,
    extensions: [
      StarterKit.configure({
        link: { openOnClick: false },
        ...(compose ? { document: false, trailingNode: { notAfter: [ComposeSignature.name] } } : {}),
      }),
      Image,
      ...(compose ? [ComposeDocument, ComposeSignature] : []),
    ],
    content: value,
    editorProps: { attributes: { class: "prose-editor", role: "textbox", "aria-multiline": "true", "aria-label": placeholder } },
    onUpdate: ({ editor: current, transaction }) => {
      const before = transaction.before.children.find((node) => node.type.name === ComposeSignature.name);
      const after = current.state.doc.children.find((node) => node.type.name === ComposeSignature.name);
      onChange(current.getHTML(), before ? !after?.eq(before) : Boolean(after));
    },
  });
  useImperativeHandle(handle, () => ({ insertImage: (src, alt) => { editor?.chain().focus().setImage({ src, alt }).run(); } }), [editor]);
  useEffect(() => {
    if (editor && !editor.isDestroyed && editor.getHTML() !== value) {
      editor.commands.setContent(value, { emitUpdate: false });
    }
  }, [editor, value]);
  return <div className={compose ? "editor-shell compose-editor" : "editor-shell"}>
    <div className="editor-toolbar" role="group" aria-label="正文工具栏">
      <Button type="button" variant="ghost" size="icon" title="加粗" onClick={() => editor?.chain().focus().toggleBold().run()}><Bold /></Button>
      <Button type="button" variant="ghost" size="icon" title="斜体" onClick={() => editor?.chain().focus().toggleItalic().run()}><Italic /></Button>
      <Button type="button" variant="ghost" size="icon" title="列表" onClick={() => editor?.chain().focus().toggleBulletList().run()}><List /></Button>
      <Button type="button" variant="ghost" size="icon" title="插入链接" onClick={() => { const href = window.prompt("链接地址（https://…）"); if (href && /^https?:\/\//i.test(href)) editor?.chain().focus().setLink({ href }).run(); }}><LinkIcon /></Button>
      {toolbarActions}
    </div>
    <EditorContent editor={editor} className={compose ? "compose-editor-content" : undefined} />
  </div>;
}
