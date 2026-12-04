// Owner pages (P2/T14): metrics, approval queue, orders and audit log. Polls so new drafts appear without a reload.
// All text is set with textContent, never innerHTML.

import "./theme.css";
import "./theme";
import "./shell";
import { authFetch } from "./auth";

type Approval = {
  id: number;
  action_type: string;
  payload: Record<string, unknown>;
  status: string;
  owner_note: string | null;
  created_at: string;
};

const flash = document.querySelector<HTMLParagraphElement>("#flash")!;
const approvalsEl = document.querySelector<HTMLDivElement>("#approvals")!;
const POLL_MS = 5000;

const LABELS: Record<string, string> = {
  send_quote: "Send quote",
  reminder: "Payment reminder",
  discount: "Discount",
  payment_link: "Payment link",
};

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

export function say(text: string, kind: "ok" | "error") {
  flash.textContent = text;
  flash.className = kind;
}

const INR = new Intl.NumberFormat("en-IN", { style: "currency", currency: "INR" });

/// 453120 paise -> "₹4,531.20" (Indian digit grouping: ₹1,23,456.00).
export function rupees(paise: unknown): string {
  return INR.format((typeof paise === "number" ? paise : 0) / 100);
}

function badge(text: string, kind: "ok" | "warn" | "info" | "" = "") {
  return el("span", `badge ${kind}`.trim(), text);
}

/// Refresh hooks for the other sections, so a decision updates everything at once.
export const refreshers: Array<() => Promise<void>> = [];

async function refreshAll() {
  await Promise.all(refreshers.map((r) => r().catch((e) => say((e as Error).message, "error"))));
}

/// While the owner is typing an edit or a reason, polling must not redraw the queue.
let busy = false;

async function decide(id: number, decision: Record<string, unknown>, done: string) {
  try {
    await api(`/api/approvals/${id}/decision`, { method: "POST", body: JSON.stringify(decision) });
    say(done, "ok");
  } catch (err) {
    say(`Approval ${id}: ${(err as Error).message}`, "error");
  }
  busy = false;
  await refreshAll();
}

function card(a: Approval): HTMLElement {
  const box = el("article", "card");
  const total = (a.payload.quote as Record<string, unknown> | undefined)?.total_paise ?? a.payload.amount_paise;
  const title = el("h3", undefined, `${LABELS[a.action_type] ?? a.action_type} #${a.id}${total !== undefined ? ` · ${rupees(total)}` : ""} `);
  if (a.payload.replanned_from !== undefined) title.append(badge("re-planned", "info"));
  const open = el("a", undefined, "Open details");
  open.href = `/approval.html?id=${a.id}`;
  title.append(" ", open);
  box.append(title);
  box.append(el("div", "meta", `Requested ${a.created_at} UTC`));
  const text = a.payload.customer_message ?? a.payload.summary;
  box.append(el("div", "text", typeof text === "string" ? text : JSON.stringify(a.payload, null, 2)));

  const row = el("div", "row");
  const approve = el("button", undefined, "Approve");
  const edit = el("button", undefined, "Edit");
  const reject = el("button", undefined, "Reject");
  row.append(approve, edit, reject);
  box.append(row);

  approve.addEventListener("click", () => decide(a.id, { decision: "approve" }, `Approved #${a.id}.`));

  edit.addEventListener("click", () => {
    busy = true;
    row.replaceChildren();
    const label = el("label", "meta", "Edit the details (JSON). For a quote, change lines[].qty or unit_price_paise; for a reminder, customer_message.");
    const area = el("textarea");
    area.id = `edit-${a.id}`;
    label.htmlFor = area.id;
    area.value = JSON.stringify(a.payload, null, 2);
    const note = el("input");
    note.placeholder = "Note (optional)";
    note.setAttribute("aria-label", "Note");
    const save = el("button", undefined, "Save edit");
    const cancel = el("button", undefined, "Cancel");
    box.append(label, area);
    row.append(note, save, cancel);
    area.focus();
    save.addEventListener("click", () => {
      let payload: unknown;
      try {
        payload = JSON.parse(area.value);
      } catch {
        say("The edit is not valid JSON.", "error");
        return;
      }
      decide(a.id, { decision: "edit", payload, note: note.value || undefined }, `Edited #${a.id}.`);
    });
    cancel.addEventListener("click", () => {
      busy = false;
      refreshAll();
    });
  });

  reject.addEventListener("click", () => {
    busy = true;
    row.replaceChildren();
    const reason = el("input");
    reason.placeholder = "Reason (required)";
    reason.setAttribute("aria-label", "Reason for rejecting");
    const confirm = el("button", undefined, "Confirm reject");
    const cancel = el("button", undefined, "Cancel");
    row.append(reason, confirm, cancel);
    reason.focus();
    confirm.addEventListener("click", () => {
      if (!reason.value.trim()) {
        say("Give a reason to reject.", "error");
        return;
      }
      decide(a.id, { decision: "reject", reason: reason.value }, `Rejected #${a.id}.`);
    });
    cancel.addEventListener("click", () => {
      busy = false;
      refreshAll();
    });
  });
  return box;
}

async function loadApprovals() {
  if (busy) return;
  const list = await api<Approval[]>("/api/approvals");
  approvalsEl.replaceChildren(...(list.length ? list.map(card) : [el("p", "meta", "Nothing waiting.")]));
}

type Order = {
  id: number;
  quote_id: number;
  customer_name: string;
  total_paise: number;
  status: string;
  payment_status: string;
  paid_at: string | null;
};

const ordersEl = document.querySelector<HTMLTableSectionElement>("#orders")!;

function td(text: string, cls?: string) {
  return el("td", cls, text);
}

function link(href: string, text: string) {
  const a = el("a", undefined, text);
  a.href = href;
  a.target = "_blank";
  a.rel = "noopener";
  return a;
}

function orderRow(o: Order): HTMLTableRowElement {
  const tr = el("tr");
  const quote = el("td");
  quote.append(link(`/api/quotes/${o.quote_id}/pdf`, `PDF #${o.quote_id}`));
  const pay = el("td");
  if (o.payment_status === "paid") {
    pay.append(badge("Paid", "ok"), el("span", "meta", ` ${o.paid_at ?? ""}`));
  } else if (o.status === "cancelled") {
    pay.append(badge("Cancelled"));
  } else {
    pay.append(link(`/api/orders/${o.id}/payment-qr.svg`, "UPI QR"), " ");
    const ref = el("input");
    ref.placeholder = "UPI ref (optional)";
    ref.size = 14;
    ref.setAttribute("aria-label", `UPI reference for order ${o.id}`);
    const mark = el("button", undefined, "Mark paid");
    mark.addEventListener("click", async () => {
      busy = true;
      try {
        const body = ref.value.trim() ? { reference: ref.value.trim() } : {};
        await api(`/api/orders/${o.id}/paid`, { method: "POST", body: JSON.stringify(body) });
        say(`Order ${o.id} marked paid.`, "ok");
      } catch (err) {
        say(`Order ${o.id}: ${(err as Error).message}`, "error");
      }
      busy = false;
      await refreshAll();
    });
    // Typing a reference must not be wiped by the next poll.
    ref.addEventListener("focus", () => (busy = true));
    ref.addEventListener("blur", () => (busy = false));
    pay.append(ref, " ", mark);
  }
  const status = el("td");
  status.append(badge(o.status, o.status === "confirmed" ? "ok" : o.status === "open" ? "warn" : ""));
  tr.append(td(`#${o.id}`), td(o.customer_name), td(rupees(o.total_paise), "num"), status, quote, pay);
  return tr;
}

async function loadOrders() {
  if (busy) return;
  const list = await api<Order[]>("/api/orders?limit=50");
  if (!list.length) {
    const empty = el("td", "meta", "No orders yet.");
    empty.colSpan = 6;
    ordersEl.replaceChildren(el("tr"));
    ordersEl.firstElementChild!.append(empty);
    return;
  }
  ordersEl.replaceChildren(...list.map(orderRow));
}

type AuditEntry = { id: number; actor: string; action: string; details: unknown; created_at: string };
const auditEl = document.querySelector<HTMLTableSectionElement>("#audit")!;

type D = Record<string, unknown>;

const VERBS: Record<string, string> = { approved: "Approved", edited: "Edited", rejected: "Rejected" };

/// One plain sentence for an audit entry; unknown actions fall back to the action name.
function summary(action: string, d: D): string {
  const enq = d.enquiry_id !== undefined ? ` (enquiry ${d.enquiry_id})` : "";
  if (action.startsWith("tool.")) {
    const name = action.slice(5).replace(/_/g, " ");
    return d.error ? `Agent tried ${name}${enq}: ${d.error}` : `Agent ran ${name}${enq}`;
  }
  if (action.startsWith("approval.")) {
    const what = LABELS[String(d.action_type)] ?? String(d.action_type ?? "approval");
    const verb = VERBS[action.slice(9)];
    if (verb) return `${verb} ${what.toLowerCase()} #${d.approval_id}${d.note ? `: "${d.note}"` : ""}`;
    return `Asked the owner: ${what.toLowerCase()} #${d.approval_id}`;
  }
  switch (action) {
    case "chat.received":
      return `Customer ${d.customer_id} wrote: "${d.text}"`;
    case "chat.sent":
      return `Sent to customer ${d.customer_id}${d.quote_id ? `: quote #${d.quote_id}` : ""}${d.upi_url ? " with UPI link" : ""}`;
    case "enquiry.received":
      return `New enquiry ${d.enquiry_id} from customer ${d.customer_id}`;
    case "enquiry.parsed":
      return `Understood enquiry ${d.enquiry_id}: ${Array.isArray((d.parsed as D)?.items) ? ((d.parsed as D).items as unknown[]).length : 0} item(s)`;
    case "enquiry.timing":
      return `Enquiry ${d.enquiry_id} handled in ${((Number(d.total_ms) || 0) / 1000).toFixed(1)} s (${d.outcome})`;
    case "enquiry.failed":
      return `Enquiry ${d.enquiry_id} failed at ${d.stage}: ${d.error}`;
    case "order.paid":
      return `Order #${d.order_id} paid, ${rupees(d.amount_paise)}${d.reference ? `, UPI ref ${d.reference}` : ""}`;
    case "followup.drafted":
      return `Reminder drafted for order #${d.order_id}`;
    case "followup.sent":
      return `Reminder sent for order #${d.order_id}`;
    case "followup.cancelled":
      return `Reminders stopped for order #${d.order_id}`;
    case "quote.replanned":
      return `Re-planned the quote after the owner's edit${enq}`;
    case "customer.created":
      return `New customer ${d.name ?? ""} ${d.phone ?? ""}`.trim();
    case "recovery.duplicate_enquiry":
      return `Same message again: linked to open enquiry ${d.enquiry_id}`;
    case "recovery.handoff":
      return `Assistant failed${enq}: handed to the owner`;
    case "recovery.nudged":
      return `Agent stopped without a quote${enq}: nudged once`;
    default:
      return action;
  }
}

async function loadAudit() {
  const list = await api<AuditEntry[]>("/api/audit?limit=50");
  auditEl.replaceChildren(
    ...list.map((e) => {
      const tr = el("tr");
      const what = el("td");
      what.append(el("div", undefined, summary(e.action, (e.details ?? {}) as D)));
      const raw = el("details");
      raw.append(el("summary", "meta", e.action), el("pre", "details", JSON.stringify(e.details, null, 2)));
      what.append(raw);
      tr.append(td(e.created_at), td(e.actor), what);
      return tr;
    }),
  );
}

type Metrics = {
  time: { enquiries: number; quoted: number; median_ms: number; baseline_minutes: number; saved_minutes: number };
  actions: { automatic: number; needed_approval: number; approved: number; edited: number; rejected: number; pending: number };
  recovered: { total: number; substitutes_offered: number; clarifications: number; replanned: number };
  orders: { total: number; paid: number; paid_paise: number; unpaid_paise: number };
};
const metricsEl = document.querySelector<HTMLDivElement>("#metrics")!;

function count(n: number, noun: string) {
  return `${n} ${noun}${n === 1 ? "" : "s"}`;
}

function tile(value: string, label: string) {
  const t = el("div", "tile");
  t.append(el("div", "value", value), el("div", "label", label));
  return t;
}

async function loadMetrics() {
  const m = await api<Metrics>("/api/metrics");
  metricsEl.replaceChildren(
    tile(`${(m.time.median_ms / 1000).toFixed(1)} s`, `median per enquiry (manual: ${m.time.baseline_minutes} min)`),
    tile(`${m.time.saved_minutes} min`, `saved on ${m.time.quoted} quoted enquiries`),
    tile(`${m.actions.automatic}`, "actions done automatically"),
    tile(
      `${m.actions.needed_approval}`,
      `needed you: ${m.actions.approved} approved, ${m.actions.edited} edited, ${m.actions.rejected} rejected, ${m.actions.pending} waiting`,
    ),
    tile(
      `${m.recovered.total}`,
      `errors recovered (${count(m.recovered.substitutes_offered, "substitute")}, ${count(m.recovered.clarifications, "question")}, ${count(m.recovered.replanned, "re-plan")})`,
    ),
    tile(rupees(m.orders.paid_paise), `paid on ${m.orders.paid} of ${m.orders.total} orders; ${rupees(m.orders.unpaid_paise)} unpaid`),
  );
}

refreshers.push(loadMetrics, loadApprovals, loadOrders, loadAudit);
refreshAll();
setInterval(() => {
  if (!busy) refreshAll();
}, POLL_MS);
