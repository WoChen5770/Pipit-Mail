import { createElement, type ReactNode } from "react";

export function summaryTextNodes(text: string): ReactNode[] {
  const nodes: ReactNode[] = [];
  let start = 0;
  for (const match of text.matchAll(/\*\*(.*?)\*\*/gs)) {
    if (start < match.index) nodes.push(text.slice(start, match.index));
    nodes.push(match[1] ? createElement("strong", { key: match.index }, match[1]) : match[0]);
    start = match.index + match[0].length;
  }
  if (start < text.length) nodes.push(text.slice(start));
  return nodes;
}
