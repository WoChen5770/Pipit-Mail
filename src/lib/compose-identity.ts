import type { Account, AccountAlias, AccountSignature, ComposeKind, Draft, DraftSender, MessageHeaders } from "./types";
import { addressKey, dedupeAddresses } from "./recipients.ts";

type SignatureChoice = Pick<Draft, "signature_id" | "signature_html" | "signature_automatic">;

export function automaticSignature(
  signatures: AccountSignature[], global: string, accountId: string,
): SignatureChoice {
  const dedicated = signatures.find((signature) => signature.account_id === accountId && signature.html);
  return { signature_id: dedicated?.id ?? null, signature_html: dedicated?.html ?? global, signature_automatic: true };
}

export function restoreSignature(draft: Draft, signatures: AccountSignature[]): SignatureChoice {
  const dedicated = signatures.find((signature) => signature.id === draft.signature_id && signature.account_id === draft.account_id);
  return {
    signature_id: dedicated?.id ?? null,
    signature_html: draft.signature_html,
    signature_automatic: draft.signature_automatic ?? Boolean(dedicated),
  };
}

export function signatureOnAccountChange(
  draft: Draft, accountId: string, signatures: AccountSignature[], global: string,
): SignatureChoice {
  if (draft.signature_automatic) return automaticSignature(signatures, global, accountId);
  return { signature_id: null, signature_html: draft.signature_html, signature_automatic: false };
}

export function senderIdentity(account: Account, alias?: AccountAlias): DraftSender {
  return {
    alias_id: alias?.id ?? null,
    email: alias?.email ?? account.email,
    display_name: alias?.display_name || account.display_name,
  };
}

export function replySender(account: Account, header: MessageHeaders, aliases: AccountAlias[]): DraftSender {
  const matches = header.matched_aliases ?? [];
  const match = !header.primary_recipient && matches.length === 1 ? matches[0] : undefined;
  const alias = match && aliases.find((item) =>
    item.id === match.id && item.email === match.email && item.account_id === account.id && item.send_enabled,
  );
  return senderIdentity(account, alias);
}

export function replyRecipients(kind: ComposeKind, header: MessageHeaders | undefined, accounts: Account[], aliases: AccountAlias[]) {
  if (!header || (kind !== "reply" && kind !== "reply_all")) return { to: [], cc: [] };
  const seen = new Set(accounts.map((account) => addressKey(account.email)));
  const recipients = header.reply_to.length ? header.reply_to : [{ name: header.sender_name, address: header.sender_address }];
  if (kind === "reply") return { to: dedupeAddresses(recipients, seen), cc: [] };
  for (const alias of aliases) seen.add(addressKey(alias.email));
  return { to: dedupeAddresses([...recipients, ...header.to], seen), cc: dedupeAddresses(header.cc, seen) };
}

export function senderAvailable(account: Account | undefined, sender: DraftSender | null | undefined, aliases: AccountAlias[]) {
  if (!account) return false;
  if (!sender?.alias_id) return !sender || sender.email === account.email;
  return aliases.some((alias) => alias.id === sender.alias_id && alias.account_id === account.id &&
    alias.email === sender.email && alias.send_enabled);
}
