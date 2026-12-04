// Dashboard (P2/T18, docs/ui.md §1): four KPI cards for today against yesterday, pending
// approvals with customer and age, the latest customer conversation, and shop activity.
// Refreshes every 15 s. All text goes in through textContent, never innerHTML.

import "./theme.css";
import "./theme";
import "./shell";
import { api, el, rupees, say } from "./ui";

type Kpi = { today: number; yesterday: number; change_pct: number | null };
type Dashboard = {
  date: string;
  enquiries: Kpi;
  quotes_sent: Kpi;
  orders_paid: Kpi & { amount_paise_today: number };
  time_saved: {
    baseline_minutes: number;
    per_enquiry_seconds_today: number | null;
    total_minutes_today: number;
    change_pct: number | null;
  };
  pending_approvals: number;
};
type Pending = {
  id: number;
  action_type: string;
  created_at: string;
  customer: string | null;
  payload: { quote?: { total_paise?: number }; amount_paise?: number; enquiry_id?: number; order_id?: number };
};
type Thread = { customer_id: number; customer: string; messages: number; last_at: string };
type Message = { direction: "in" | "out"; text: string; created_at: string };
type Activity = { title: string; detail: string; customer: string | null; at: string; link: string | null };

const REFRESH_MS = 15_000;
const flash = document.querySelector<HTMLParagraphElement>("#flash")!;
const kpisEl = document.querySelector<HTMLElement>("#kpis")!;
const pendingEl = document.querySelector<HTMLDivElement>("#pending")!;
const chatEl = document.querySelector<HTMLDivElement>("#chat")!;
const activityEl = document.querySelector<HTMLDivElement>("#activity")!;
const updated = document.querySelector<HTMLSpanElement>("#updated")!;

/// "2026-12-04 10:24:00" (UTC, from the server) -> "2 min ago".
export function ago(utc: string, now = Date.now()): string {
  const t = Date.parse(`${utc.replace(" ", "T")}Z`);
  if (Number.isNaN(t)) return utc;
  const s = Math.max(0, Math.round((now - t) / 1000));
  if (s < 60) return "just now";
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86_400) return `${Math.floor(s / 3600)} h ago`;
  return `${Math.floor(s / 86_400)} d ago`;
}

/// 702 -> "11m 42s".
function duration(seconds: number): string {
  const m = Math.floor(seconds / 60);
  const s = seconds % 60;
  return m ? `${m}m ${String(s).padStart(2, "0")}s` : `${s}s`;
}

/// "+24% vs yesterday", "No change vs yesterday", or yesterday's figure when there is no percentage.
function change(k: { change_pct: number | null }, yesterday: string): string {
  if (k.change_pct === null) return `Yesterday: ${yesterday}`;
  if (k.change_pct === 0) return "No change vs yesterday";
  return `${k.change_pct > 0 ? "+" : ""}${k.change_pct}% vs yesterday`;
}

function card(label: string, value: string, sub: string) {
  const c = el("div", "kpi");
  c.append(el("div", "label", label), el("div", "value", value), el("div", "change meta", sub));
  return c;
}

function renderKpis(d: Dashboard) {
  const t = d.time_saved;
  kpisEl.replaceChildren(
    card("Enquiries", String(d.enquiries.today), change(d.enquiries, String(d.enquiries.yesterday))),
    card("Quotes sent", String(d.quotes_sent.today), change(d.quotes_sent, String(d.quotes_sent.yesterday))),
    card(
      "Orders paid",
      String(d.orders_paid.today),
      `${rupees(d.orders_paid.amount_paise_today)} · ${change(d.orders_paid, String(d.orders_paid.yesterday))}`,
    ),
    card(
      "Time saved",
      t.per_enquiry_seconds_today === null ? "—" : duration(t.per_enquiry_seconds_today),
      `vs ${t.baseline_minutes}m manual / enquiry`,
    ),
  );
}

const LABEL: Record<string, string> = { send_quote: "Quote", reminder: "Reminder", discount: "Discount", payment_link: "Payment link" };

function renderPending(list: Pending[]) {
  if (!list.length) {
    pendingEl.replaceChildren(el("p", "empty", "Nothing waiting. New quotes appear here."));
    return;
  }
  pendingEl.replaceChildren(
    ...list.slice(0, 5).map((a) => {
      const item = el("div", "item");
      const left = el("div");
      // A reminder is about an order; a quote about an enquiry.
      const ref =
        a.payload.order_id && a.action_type === "reminder"
          ? `Order #${a.payload.order_id}`
          : a.payload.enquiry_id
            ? `Enquiry #${a.payload.enquiry_id}`
            : a.payload.order_id
              ? `Order #${a.payload.order_id}`
              : `#${a.id}`;
      left.append(el("div", "who", a.customer ?? "Unknown customer"), el("div", "meta", `${LABEL[a.action_type] ?? a.action_type} · ${ref} · ${ago(a.created_at)}`));
      const right = el("div", "side");
      const total = a.payload.quote?.total_paise ?? a.payload.amount_paise;
      if (total !== undefined) right.append(el("div", "num", rupees(total)));
      const review = el("a", "button primary", a.action_type === "reminder" ? "Review reminder" : "Review");
      review.href = `/approval.html?id=${a.id}`;
      right.append(review);
      item.append(left, right);
      return item;
    }),
  );
}

async function renderChat(threads: Thread[]) {
  const latest = threads[0];
  if (!latest) {
    chatEl.replaceChildren(el("p", "empty", "No conversations yet."));
    return;
  }
  const messages = await api<Message[]>(`/api/chat/${latest.customer_id}`);
  const head = el("div", "item");
  head.append(el("div", "who", latest.customer), el("div", "meta side", `${latest.messages} messages · ${ago(latest.last_at)}`));
  chatEl.replaceChildren(
    head,
    ...messages.slice(-4).map((m) => el("div", `bubble ${m.direction}`, m.text)),
  );
  if (threads.length > 1) {
    chatEl.append(el("p", "meta", `Also: ${threads.slice(1, 4).map((t) => t.customer).join(", ")}`));
  }
}

function renderActivity(list: Activity[]) {
  if (!list.length) {
    activityEl.replaceChildren(el("p", "empty", "No activity yet."));
    return;
  }
  activityEl.replaceChildren(
    ...list.map((e) => {
      const item = el("div", "item");
      const left = el("div");
      const title = e.link ? el("a", "who", e.title) : el("div", "who", e.title);
      if (e.link && title instanceof HTMLAnchorElement) title.href = e.link;
      left.append(title, el("div", "meta", [e.customer, e.detail].filter(Boolean).join(" · ")));
      item.append(left, el("div", "meta side", ago(e.at)));
      return item;
    }),
  );
}

async function load() {
  try {
    const [d, pending, threads, activity] = await Promise.all([
      api<Dashboard>("/api/dashboard"),
      api<Pending[]>("/api/approvals"),
      api<Thread[]>("/api/chats?limit=4"),
      api<Activity[]>("/api/activity?limit=6"),
    ]);
    renderKpis(d);
    renderPending(pending);
    renderActivity(activity);
    await renderChat(threads);
    document.querySelector("#pending-h")!.textContent = `Pending approvals (${pending.length})`;
    updated.textContent = `Updated ${new Date().toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}.`;
    flash.textContent = "";
  } catch (e) {
    say(flash, `Cannot load the dashboard: ${(e as Error).message}`, "error");
  }
}

load();
setInterval(() => {
  if (!document.hidden) load();
}, REFRESH_MS);
