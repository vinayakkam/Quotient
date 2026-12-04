// Where offline.ts keeps its copies of owner data in localStorage. A module of its own,
// with no imports, so auth.ts can clear the copies without an import cycle.

export const OFFLINE_PREFIX = "quotient-offline:v1:";
/// A copy older than this is never shown, and is deleted on the next save.
export const OFFLINE_MAX_AGE_MS = 7 * 24 * 60 * 60 * 1000;

/// Removes every saved copy, for example when the server refuses the owner token.
export function clearOffline() {
  for (const k of Object.keys(localStorage)) if (k.startsWith(OFFLINE_PREFIX)) localStorage.removeItem(k);
}

/// Removes copies too old to show, so customer data does not linger on the device.
export function purgeStale(now = Date.now()) {
  for (const k of Object.keys(localStorage)) {
    if (!k.startsWith(OFFLINE_PREFIX)) continue;
    try {
      const { at } = JSON.parse(localStorage.getItem(k) ?? "{}") as { at?: number };
      if (typeof at !== "number" || now - at > OFFLINE_MAX_AGE_MS) localStorage.removeItem(k);
    } catch {
      localStorage.removeItem(k);
    }
  }
}
