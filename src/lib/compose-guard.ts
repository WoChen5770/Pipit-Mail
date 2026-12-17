export type PreSendIssueKind = "missing_attachment" | "missing_subject";

export interface PreSendIssue {
  kind: PreSendIssueKind;
}

export interface PreSendCheckInput {
  subject: string;
  html: string;
  nonInlineAttachmentCount: number;
  enabled: boolean;
}

const QUOTE_DIVIDER_PATTERNS: RegExp[] = [
  /^\s*-{2,}\s*(?:原始邮件|转发邮件|original message|forwarded message)\s*-{2,}\s*$/i,
  /^\s*在\s+.+?\s+写道[：:]\s*$/,
  /^\s*on\s+.+?\s+wrote:\s*$/i,
  /^\s*(?:发件人|from)[：:]\s*.+$/i,
];

const ZH_NEGATION = /(?:无|没有|不含|无需|不用|不带|未附|不需要|不必)\s*(?:任何)?(?:附件|附档|附表|附图|附文件)/;
const EN_NEGATION = /\b(?:no|without|not)\s+(?:any\s+)?(?:attached|attachment|attachments)\b/i;

const ZH_MENTION = /(?:附件|详见附|请查收附|随信附|附上|附带|见附|附表|附图|附档|附文件|已附)/;
const EN_MENTION = /\b(?:attached|attachments?|enclosed|please\s+find\s+attached|see\s+attached|i(?:'ve|\s+have)\s+attached)\b/i;

function decodeEntities(text: string): string {
  return text
    .replace(/&nbsp;/gi, " ")
    .replace(/&amp;/gi, "&")
    .replace(/&lt;/gi, "<")
    .replace(/&gt;/gi, ">")
    .replace(/&quot;/gi, "\"")
    .replace(/&#39;/gi, "'");
}

function stripBlockquotes(html: string): string {
  let current = html;
  let previous = "";
  // Iteratively strip innermost <blockquote>...</blockquote> blocks to handle nesting safely.
  while (current !== previous) {
    previous = current;
    current = current.replace(/<blockquote\b[^>]*>(?:(?!<blockquote\b)[\s\S])*?<\/blockquote>/gi, "\n");
  }
  return current;
}

function stripSignatureBlocks(html: string): string {
  const openRe = /<div\b[^>]*data-pipit-signature[^>]*>/gi;
  let result = "";
  let cursor = 0;
  while (true) {
    openRe.lastIndex = cursor;
    const match = openRe.exec(html);
    if (!match) {
      result += html.slice(cursor);
      break;
    }
    result += html.slice(cursor, match.index) + " ";
    const tagRe = /<\/?div\b[^>]*>/gi;
    tagRe.lastIndex = match.index + match[0].length;
    let depth = 1;
    let end = html.length;
    while (depth > 0) {
      const tag = tagRe.exec(html);
      if (!tag) break;
      if (tag[0].startsWith("</")) depth -= 1;
      else if (!tag[0].endsWith("/>")) depth += 1;
      if (depth === 0) end = tag.index + tag[0].length;
    }
    cursor = end;
  }
  return result;
}

export function stripQuotedContent(html: string): string {
  if (!html) return "";
  let cleaned = html
    .replace(/<style\b[^>]*>[\s\S]*?<\/style>/gi, " ")
    .replace(/<script\b[^>]*>[\s\S]*?<\/script>/gi, " ");
  cleaned = stripSignatureBlocks(cleaned);
  cleaned = stripBlockquotes(cleaned);
  cleaned = cleaned
    .replace(/<br\s*\/?>/gi, "\n")
    .replace(/<\/(?:p|div|li|tr|h[1-6])>/gi, "\n")
    .replace(/<[^>]+>/g, " ");
  const text = decodeEntities(cleaned);
  const lines = text.split(/\r?\n/);
  const kept: string[] = [];
  for (const line of lines) {
    if (QUOTE_DIVIDER_PATTERNS.some((pattern) => pattern.test(line))) {
      break;
    }
    if (/^\s*>/.test(line)) {
      continue;
    }
    kept.push(line);
  }
  return kept.join("\n").replace(/[ \t]+/g, " ").trim();
}

export function hasAttachmentMention(text: string): boolean {
  const normalized = text.trim();
  if (!normalized) return false;
  const withoutNegations = normalized
    .replace(new RegExp(ZH_NEGATION.source, "g"), " ")
    .replace(new RegExp(EN_NEGATION.source, "gi"), " ");
  return ZH_MENTION.test(withoutNegations) || EN_MENTION.test(withoutNegations);
}

export function checkPreSend(input: PreSendCheckInput): PreSendIssue[] {
  if (!input.enabled) return [];
  const issues: PreSendIssue[] = [];
  if (input.nonInlineAttachmentCount === 0) {
    const bodyText = stripQuotedContent(input.html);
    if (hasAttachmentMention(input.subject) || hasAttachmentMention(bodyText)) {
      issues.push({ kind: "missing_attachment" });
    }
  }
  if (!input.subject.trim()) {
    issues.push({ kind: "missing_subject" });
  }
  return issues;
}
