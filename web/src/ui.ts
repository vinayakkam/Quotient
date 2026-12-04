// Small helpers shared by the inventory and database pages. All text goes in through
// textContent, never innerHTML.

import { authFetch } from "./auth";

export async function api<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await authFetch(path, {
    ...init,
    headers: { "content-type": "application/json", ...(init?.headers ?? {}) },
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(data.error ?? `HTTP ${res.status}`);
  return data as T;
}

export function el<K extends keyof HTMLElementTagNameMap>(tag: K, cls?: string, text?: string) {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  if (text !== undefined) node.textContent = text;
  return node;
}

/// An <input> with an accessible name.
export function input(label: string, value = "", type = "text"): HTMLInputElement {
  const i = el("input");
  i.type = type;
  i.value = value;
  i.setAttribute("aria-label", label);
  i.placeholder = label;
  return i;
}

const INR = new Intl.NumberFormat("en-IN", { minimumFractionDigits: 2, maximumFractionDigits: 2 });

/// 453120 paise -> "Rs 4,531.20" (docs/ui.md: Rs, Indian grouping, two decimals).
export function rupees(paise: number): string {
  return `Rs ${INR.format(paise / 100)}`;
}

/// "18" or "0.25" (percent) -> basis points; NaN if not a number.
export function percentToBps(text: string): number {
  return Math.round(Number(text.trim()) * 100);
}

/// "180.50" (rupees) -> paise; NaN if not a number.
export function rupeesToPaise(text: string): number {
  return Math.round(Number(text.trim()) * 100);
}

export function say(target: HTMLElement, text: string, kind: "ok" | "error") {
  target.textContent = text;
  target.className = kind;
}
