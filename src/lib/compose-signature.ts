import type { Draft } from "./types";

export const signatureAttribute = "data-pipit-signature";
const signatureSlot = `<div ${signatureAttribute}=""></div>`;

function parseFragment(html: string) {
  const template = document.createElement("template");
  template.innerHTML = html;
  return template;
}

export function placeSignature(draft: Draft): Draft {
  if (!draft.signature_html || draft.html.includes(signatureSlot)) return draft;
  const body = parseFragment(draft.html);
  const slot = document.createElement("div");
  slot.setAttribute(signatureAttribute, "");
  const quote = draft.kind === "new" ? null : [...body.content.children].reverse().find((element) => element.tagName === "BLOCKQUOTE");
  body.content.insertBefore(slot, quote ?? null);
  if (!slot.previousElementSibling && !slot.previousSibling?.textContent?.trim()) {
    slot.before(document.createElement("p"));
  }
  return { ...draft, html: body.innerHTML };
}

export function composeEditorHtml({ html, signature_html }: Pick<Draft, "html" | "signature_html">) {
  return html.replace(signatureSlot, () => signature_html ? `<div ${signatureAttribute}="">${signature_html}</div>` : "");
}

export function splitComposeHtml(html: string): Pick<Draft, "html" | "signature_html"> {
  if (!html.includes(signatureAttribute)) return { html, signature_html: "" };
  const body = parseFragment(html);
  const signature = [...body.content.children].find((element) => element.hasAttribute(signatureAttribute));
  if (!signature) return { html, signature_html: "" };
  const signature_html = signature.innerHTML;
  signature.replaceChildren();
  return { html: body.innerHTML, signature_html };
}

export function hasSignatureContent(html: string) {
  if (!html) return false;
  const { content } = parseFragment(html);
  return Boolean(content.textContent?.trim() || content.querySelector("img, hr"));
}
