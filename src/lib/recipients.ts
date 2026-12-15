import type { MailAddress } from "./types.ts";

const LOCAL_PART = /^[\p{L}\p{N}!#$%&'*+/=?^_`{|}~.-]+$/u;
const DOMAIN_LABEL = /^[\p{L}\p{M}\p{N}](?:[\p{L}\p{M}\p{N}-]*[\p{L}\p{M}\p{N}])?$/u;
const DOMAIN_TLD = /^(?:[\p{L}\p{M}]{2,}|xn--[A-Za-z0-9-]+)$/u;

export function addressKey(address: string) { return address.trim().toLowerCase(); }

export function isValidRecipientAddress(address: string) {
  if (!address || address.length > 254 || /[\s\x00-\x1f\x7f<>]/.test(address)) return false;
  const at = address.indexOf("@");
  if (at <= 0 || at !== address.lastIndexOf("@") || at === address.length - 1) return false;
  const local = address.slice(0, at);
  const domain = address.slice(at + 1);
  if (local.length > 64 || !LOCAL_PART.test(local) || local.startsWith(".") || local.endsWith(".") || local.includes("..")) return false;
  if (domain.length > 253) return false;
  const labels = domain.split(".");
  return labels.length >= 2 && labels.every((label) => label.length <= 63 && DOMAIN_LABEL.test(label))
    && DOMAIN_TLD.test(labels[labels.length - 1]);
}

export function dedupeAddresses(addresses: MailAddress[], seen = new Set<string>()): MailAddress[] {
  return addresses.filter(({ address }) => {
    const key = addressKey(address);
    if (!key || seen.has(key)) return false;
    seen.add(key);
    return true;
  }).map((entry) => ({ name: entry.name.trim(), address: entry.address.trim() }));
}

export function parseManualRecipients(text: string): MailAddress[] | null {
  const values = text.trim().split(/[;,，；]+/).map((value) => value.trim()).filter(Boolean);
  const parsed = values.map((value) => {
    const match = /^(.*?)\s*<([^<>]+)>$/.exec(value);
    return { name: match?.[1].trim() ?? "", address: match?.[2].trim() ?? value };
  });
  return parsed.some(({ name, address }) => /[\x00-\x1f\x7f]/.test(name + address) || !isValidRecipientAddress(address)) ? null : parsed;
}
