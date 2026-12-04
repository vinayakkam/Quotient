// Offline view (P2/T29): the dashboard and orders keep their last loaded data on this
// device, so the owner can still read them without a network. The service worker never
// caches /api (prices, stock and approvals must be live), so the copy lives here, is
// shown only when the network fails, and is always marked stale with its time.
//
// Only a network failure falls back to the copy. A server answer, including "sign in
// first", never does: the copy must not stand in for access the server refused.

import { api, el } from "./ui";

const PREFIX = "quotient-offline:v1:";
/// A copy older than this is not shown at all.
const MAX_AGE_MS = 7 * 24 * 60 * 60 * 1000;

export type Loaded<T> = { data: T; savedAt: Date | null };

function isNetworkError(e: unknown): boolean {
  // fetch() rejects with a TypeError when there is no connection; api() turns a server
  // reply into a plain Error with the server's message.
  return e instanceof TypeError || !navigator.onLine;
}

/// GET `path`; on success keep a copy, on a network failure return the last copy.
/// `savedAt` is null for live data and the copy's time for a stale one.
export async function cachedApi<T>(path: string): Promise<Loaded<T>> {
  const key = PREFIX + path;
  try {
    const data = await api<T>(path);
    try {
      localStorage.setItem(key, JSON.stringify({ at: Date.now(), data }));
    } catch {
      // Storage full or disabled: the page still works, just not offline.
    }
    return { data, savedAt: null };
  } catch (e) {
    if (!isNetworkError(e)) throw e;
    const saved = localStorage.getItem(key);
    if (!saved) throw e;
    const { at, data } = JSON.parse(saved) as { at: number; data: T };
    if (Date.now() - at > MAX_AGE_MS) throw e;
    return { data, savedAt: new Date(at) };
  }
}

/// Removes every saved copy (for example when the owner signs out of this device).
export function clearOffline() {
  for (const k of Object.keys(localStorage)) if (k.startsWith(PREFIX)) localStorage.removeItem(k);
}

function when(d: Date): string {
  const time = d.toLocaleTimeString("en-IN", { hour: "2-digit", minute: "2-digit" });
  const today = new Date().toDateString() === d.toDateString();
  return today ? `${time} today` : `${time} on ${d.toLocaleDateString("en-IN", { day: "numeric", month: "short" })}`;
}

/// Shows or removes the "offline, stale" banner above the page and turns the page's
/// action buttons off while it shows. `reload` runs when the connection comes back.
export function markStale(savedAt: Date | null, reload: () => void) {
  let banner = document.querySelector<HTMLElement>("#stale-banner");
  document.body.classList.toggle("is-stale", savedAt !== null);
  if (!savedAt) {
    banner?.remove();
    return;
  }
  if (!banner) {
    banner = el("div", "stale-banner");
    banner.id = "stale-banner";
    banner.setAttribute("role", "status");
    document.querySelector("h1")?.before(banner);
  }
  banner.replaceChildren(
    el("strong", undefined, "Offline. "),
    el("span", undefined, `Showing what was loaded at ${when(savedAt)}. It may be out of date, and actions are off until you are back online.`),
  );
  if (!listening) {
    listening = true;
    window.addEventListener("online", () => reload());
  }
}
let listening = false;
