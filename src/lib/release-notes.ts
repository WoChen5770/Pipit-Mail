export type ReleaseNoteBlock =
  | { kind: "heading"; text: string }
  | { kind: "paragraph"; lines: string[] }
  | { kind: "unordered-list"; items: string[] }
  | { kind: "ordered-list"; items: string[] }
  | { kind: "code"; text: string };

export type InlineNote =
  | { kind: "text"; text: string }
  | { kind: "strong"; text: string }
  | { kind: "code"; text: string };

const HEADING = /^ {0,3}#{1,6}[ \t]+(.+?)(?:[ \t]+#+)?[ \t]*$/;
const UNORDERED_ITEM = /^\s{0,3}[-*+][ \t]+(.+)$/;
const ORDERED_ITEM = /^\s{0,3}\d+[.)][ \t]+(.+)$/;
const FENCE = /^\s{0,3}(`{3,}|~{3,}).*$/;
const HORIZONTAL_RULE = /^\s{0,3}(?:-{3,}|\*{3,}|_{3,})\s*$/;

export function parseReleaseNotes(raw: string): ReleaseNoteBlock[] {
  const blocks: ReleaseNoteBlock[] = [];
  const lines = raw.replace(/\r\n?/g, "\n").split("\n");
  let paragraph: string[] = [];
  let listKind: "unordered-list" | "ordered-list" | null = null;
  let listItems: string[] = [];
  let code: { fence: string; lines: string[] } | null = null;

  const flushParagraph = () => {
    if (!paragraph.length) return;
    blocks.push({ kind: "paragraph", lines: paragraph });
    paragraph = [];
  };
  const flushList = () => {
    if (!listKind) return;
    blocks.push({ kind: listKind, items: listItems });
    listKind = null;
    listItems = [];
  };

  for (const line of lines) {
    if (code) {
      const closing = line.trim();
      if (closing.startsWith(code.fence[0]) && closing.length >= code.fence.length && closing.replaceAll(code.fence[0], "") === "") {
        blocks.push({ kind: "code", text: code.lines.join("\n") });
        code = null;
      } else {
        code.lines.push(line);
      }
      continue;
    }

    const fenced = FENCE.exec(line);
    if (fenced) {
      flushParagraph();
      flushList();
      code = { fence: fenced[1], lines: [] };
      continue;
    }
    if (!line.trim()) {
      flushParagraph();
      flushList();
      continue;
    }
    if (HORIZONTAL_RULE.test(line)) {
      flushParagraph();
      flushList();
      continue;
    }

    const heading = HEADING.exec(line.trim());
    if (heading) {
      flushParagraph();
      flushList();
      blocks.push({ kind: "heading", text: heading[1].trim() });
      continue;
    }

    const unordered = UNORDERED_ITEM.exec(line);
    const ordered = ORDERED_ITEM.exec(line);
    const match = unordered ?? ordered;
    if (match?.[1]) {
      flushParagraph();
      const kind = unordered ? "unordered-list" : "ordered-list";
      const item = match[1].trim();
      if (listKind === kind) {
        listItems.push(item);
      } else {
        flushList();
        listKind = kind;
        listItems = [item];
      }
      continue;
    }

    if (listKind && /^\s+/.test(line)) {
      listItems[listItems.length - 1] += `\n${line.trim()}`;
      continue;
    }

    flushList();
    paragraph.push(line.trimEnd());
  }

  flushParagraph();
  flushList();
  if (code) blocks.push({ kind: "code", text: code.lines.join("\n") });
  return blocks;
}

function markdownLink(text: string, start: number): { label: string; end: number } | null {
  const closeLabel = text.indexOf("](", start + 1);
  if (closeLabel === -1) return null;
  const closeUrl = text.indexOf(")", closeLabel + 2);
  if (closeUrl <= closeLabel + 2) return null;
  const label = text.slice(start + 1, closeLabel);
  if (!label || /[\r\n]/.test(label)) return null;
  return { label, end: closeUrl + 1 };
}

export function parseInlineNotes(text: string): InlineNote[] {
  const nodes: InlineNote[] = [];
  let plain = "";
  let index = 0;
  const flush = () => {
    if (!plain) return;
    nodes.push({ kind: "text", text: plain });
    plain = "";
  };

  while (index < text.length) {
    const char = text[index];
    if (char === "`") {
      let run = 1;
      while (text[index + run] === "`") run++;
      const marker = "`".repeat(run);
      const closing = text.indexOf(marker, index + run);
      if (closing > index + run) {
        flush();
        nodes.push({ kind: "code", text: text.slice(index + run, closing) });
        index = closing + run;
        continue;
      }
      plain += marker;
      index += run;
      continue;
    }
    if ((char === "*" || char === "_") && text[index + 1] === char) {
      const marker = char.repeat(2);
      const before = index > 0 ? text[index - 1] : "";
      const wordBoundary = char !== "_" || !/[\p{L}\p{N}_]/u.test(before);
      const closing = wordBoundary ? text.indexOf(marker, index + 2) : -1;
      if (closing > index + 2) {
        const inner = text.slice(index + 2, closing);
        if (inner.trim()) {
          flush();
          nodes.push({ kind: "strong", text: inner });
          index = closing + 2;
          continue;
        }
      }
      plain += marker;
      index += 2;
      continue;
    }
    const linkStart = char === "!" ? index + 1 : index;
    if (text[linkStart] === "[") {
      const link = markdownLink(text, linkStart);
      if (link) {
        flush();
        nodes.push({ kind: "text", text: link.label });
        index = link.end;
        continue;
      }
    }
    plain += char;
    index++;
  }

  flush();
  return nodes;
}
