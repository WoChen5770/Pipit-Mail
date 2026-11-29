import { EditorContent, useEditor } from "@tiptap/react";
import StarterKit from "@tiptap/starter-kit";
import Image from "@tiptap/extension-image";
import { Bold, Italic, List, Link as LinkIcon } from "lucide-react";
import { Button } from "./ui/button";
import { useEffect, useImperativeHandle, type Ref } from "react";

export interface EditorHandle { insertImage: (src: string, alt: string) => void }
export function Editor({ value, onChange, placeholder = "邮件正文", handle }: { value: string; onChange: (html: string) => void; placeholder?: string; handle?: Ref<EditorHandle> }) {
  const editor = useEditor({
    // Suspense can delay mounting long enough for TipTap to destroy a render-time editor.
    immediatelyRender: false,
    extensions: [StarterKit.configure({ link: { openOnClick: false } }), Image],
    content: value,
    editorProps: { attributes: { class: "prose-editor", "aria-label": placeholder } },
    onUpdate: ({ editor: current }) => onChange(current.getHTML()),
  });
  useImperativeHandle(handle, () => ({ insertImage: (src, alt) => { editor?.chain().focus().setImage({ src, alt }).run(); } }), [editor]);
  useEffect(() => {
    if (editor && !editor.isDestroyed && editor.getHTML() !== value) {
      editor.commands.setContent(value, { emitUpdate: false });
    }
  }, [editor, value]);
  return <div className="editor-shell">
    <div className="flex items-center gap-1 border-b border-border px-2 py-1">
      <Button type="button" variant="ghost" size="icon" title="加粗" onClick={() => editor?.chain().focus().toggleBold().run()}><Bold /></Button>
      <Button type="button" variant="ghost" size="icon" title="斜体" onClick={() => editor?.chain().focus().toggleItalic().run()}><Italic /></Button>
      <Button type="button" variant="ghost" size="icon" title="列表" onClick={() => editor?.chain().focus().toggleBulletList().run()}><List /></Button>
      <Button type="button" variant="ghost" size="icon" title="插入链接" onClick={() => { const href = window.prompt("链接地址（https://…）"); if (href && /^https?:\/\//i.test(href)) editor?.chain().focus().setLink({ href }).run(); }}><LinkIcon /></Button>
    </div>
    <EditorContent editor={editor} />
  </div>;
}
