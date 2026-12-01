import type { MailAddress } from "./types.ts";

export function addressKey(address: string) { return address.trim().toLowerCase(); }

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
  return parsed.some(({ name, address }) => /[\x00-\x1f\x7f]/.test(name + address) || !/^[^@\s<>]+@[^@\s<>]+$/.test(address)) ? null : parsed;
}
