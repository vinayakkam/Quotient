// Pending approvals (P1/T31): keeps the count on the bell, the phone tab bar and the
// installed app's icon, and shows a browser notification when a new approval arrives.
// Runs on owner pages only (the shell imports it; the customer chat has no shell).

type Pending = { id: number; action_type: string; payload: { quote?: { total_paise?: number }; amount_paise?: number } };

const POLL_MS = 10_000;
const SEEN_KEY = "quotient_seen_approval";
const TOKEN_KEY = "quotient_owner_token";

const LABELS: Record<string, string> = {
  send_quote: "Quote to approve",
  reminder: "Payment reminder to approve",
  discount: "Discount to approve",
  payment_link: "Payment link to approve",
};

function read(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function write(key: string, value: string) {
  try {
    localStorage.setItem(key, value);
  } catch {
    // Private mode: notifications may repeat after a reload, nothing else breaks.
  }
}

/// Plain fetch with the saved owner token: a background poll must never pop up the
/// token prompt (the page's own requests do that).
async function pending(): Promise<Pending[] | null> {
  const headers: Record<string, string> = {};
  const token = read(TOKEN_KEY);
  if (token) headers.authorization = `Bearer ${token}`;
  try {
    const res = await fetch("/api/approvals?status=pending", { headers });
    return res.ok ? ((await res.json()) as Pending[]) : null;
  } catch {
    return null;
  }
}

function show(n: number) {
  const label = `Pending approvals: ${n}`;
  for (const c of document.querySelectorAll<HTMLElement>("[data-notify-count]")) {
    c.hidden = n <= 0;
    c.textContent = n > 99 ? "99+" : String(n);
    c.parentElement?.setAttribute("aria-label", n > 0 ? label : "Approvals");
  }
  const nav = navigator as Navigator & { setAppBadge?: (n: number) => Promise<void>; clearAppBadge?: () => Promise<void> };
  if (n > 0) nav.setAppBadge?.(n).catch(() => {});
  else nav.clearAppBadge?.().catch(() => {});
}

const INR = new Intl.NumberFormat("en-IN", { style: "currency", currency: "INR" });

function alert(newest: Pending[]) {
  if (!("Notification" in window) || Notification.permission !== "granted") return;
  const a = newest[newest.length - 1];
  const total = a.payload.quote?.total_paise ?? a.payload.amount_paise;
  const body = newest.length > 1 ? `${newest.length} new approvals are waiting.` : `${LABELS[a.action_type] ?? a.action_type}${total !== undefined ? ` · ${INR.format(total / 100)}` : ""}`;
  const n = new Notification("Quotient: approval needed", { body, icon: "/icons/icon-192.png", tag: "quotient-approvals" });
  n.onclick = () => {
    window.focus();
    location.href = newest.length > 1 ? "/owner.html#approvals-h" : `/approval.html?id=${a.id}`;
  };
}

async function poll() {
  const list = await pending();
  if (!list) return;
  show(list.length);
  const seen = Number(read(SEEN_KEY) ?? "0");
  const maxId = list.reduce((m, a) => Math.max(m, a.id), 0);
  // First run on this device: remember what is already there, notify only for new ones.
  if (read(SEEN_KEY) !== null) {
    const fresh = list.filter((a) => a.id > seen).sort((x, y) => x.id - y.id);
    if (fresh.length) alert(fresh);
  }
  if (maxId > seen || read(SEEN_KEY) === null) write(SEEN_KEY, String(Math.max(maxId, seen)));
}

/// Ask once, from a click (browsers ignore permission requests without one).
export function askPermissionOnce() {
  if ("Notification" in window && Notification.permission === "default") {
    Notification.requestPermission().catch(() => {});
  }
}

export function startNotifications() {
  poll();
  window.setInterval(() => {
    if (!document.hidden) poll();
  }, POLL_MS);
  // Coming back to the tab: refresh at once.
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) poll();
  });
}
