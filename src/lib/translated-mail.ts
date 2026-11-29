import type { EmailBodyTextEdit } from "./types";

export class MailBodyText {
  private nodes: { node: Text; source: string }[] | undefined;
  private edited = new Set<number>();

  constructor(private readonly body: Element) {}

  // Keep the frame and its scroll position by editing only the existing text nodes.
  apply(edits: EmailBodyTextEdit[]): boolean {
    if (!this.nodes) {
      if (!edits.length) return true;
      const walker = this.body.ownerDocument.createTreeWalker(this.body, NodeFilter.SHOW_TEXT);
      this.nodes = [];
      for (let node = walker.nextNode() as Text | null; node; node = walker.nextNode() as Text | null) {
        this.nodes.push({ node, source: node.data });
      }
    }
    const nodes = this.nodes;
    const next = new Set<number>();
    for (const { index, source } of edits) {
      if (nodes[index]?.source !== source || next.has(index)) {
        for (const previous of this.edited) nodes[previous].node.data = nodes[previous].source;
        this.edited.clear();
        return false;
      }
      next.add(index);
    }
    for (const index of this.edited) {
      if (!next.has(index)) nodes[index].node.data = nodes[index].source;
    }
    for (const { index, text } of edits) {
      const { node } = nodes[index];
      if (node.data !== text) node.data = text;
    }
    this.edited = next;
    return true;
  }
}
