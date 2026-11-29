import type { UiStyle } from "./types";

const palettes: Record<UiStyle, [string, string][]> = {
  warm_editorial: [
    ["#f3e2d8", "#a44526"],
    ["#e5ece4", "#3d6b47"],
    ["#f2e6d0", "#8e6224"],
    ["#dfebe8", "#2d675c"],
    ["#ebe2f0", "#69517c"],
    ["#e0e8f2", "#3f5f87"],
    ["#f3e0e0", "#974848"],
    ["#eae4d8", "#6d5f4e"],
  ],
  quiet_paper: [
    ["#dff0e9", "#185749"],
    ["#e6ecd8", "#4f6239"],
    ["#e5e6f2", "#4e5986"],
    ["#f2e6d5", "#8a6134"],
    ["#e1ecf2", "#3d647c"],
    ["#efe2e8", "#7d5368"],
    ["#eae7df", "#615b4f"],
    ["#deeded", "#2e6568"],
  ],
  floating_island: [
    ["#dbeafe", "#1d4ed8"],
    ["#e7e2fb", "#5b42b8"],
    ["#dcf5ed", "#137a63"],
    ["#fde9d4", "#a8561d"],
    ["#dff0fc", "#1c679c"],
    ["#f4e0ee", "#923d73"],
    ["#e9f2d8", "#557a29"],
    ["#e5eaf3", "#465874"],
  ],
  obsidian_precision: [
    ["rgba(108, 156, 255, 0.18)", "#93b8ff"],
    ["rgba(167, 139, 250, 0.18)", "#c4b5fd"],
    ["rgba(52, 211, 153, 0.18)", "#6ee7b7"],
    ["rgba(251, 191, 36, 0.18)", "#fcd34d"],
    ["rgba(56, 189, 248, 0.18)", "#7dd3fc"],
    ["rgba(244, 114, 182, 0.18)", "#f9a8d4"],
    ["rgba(163, 230, 53, 0.16)", "#bef264"],
    ["rgba(148, 163, 184, 0.18)", "#cbd5e1"],
  ],
};

export function senderAvatar(address: string, name: string, style: UiStyle) {
  const identity = (address.trim() || name.trim()).toLocaleLowerCase();
  let hash = 0x811c9dc5;
  for (const byte of new TextEncoder().encode(identity)) {
    hash ^= byte;
    hash = Math.imul(hash, 0x01000193);
  }
  const [background, color] = palettes[style][(hash >>> 0) & 7];
  const source = name.trim() || address.split("@")[0]?.trim() || "?";
  return { initial: Array.from(source)[0]?.toLocaleUpperCase() ?? "?", background, color };
}
