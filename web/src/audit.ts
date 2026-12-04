// Audit log (P2/T25): every entry newest first as a timeline grouped by day, filtered by
// who acted and by action or action group. `?actor=` and `?action=` open a filtered view.
// The log is append-only; this page only reads it.

import "./theme.css";
import "./theme";
import "./shell";
import { api, el, rupees, say } from "./ui";

type Entry = { id: number; actor: string; action: string; details: Record<string, unknown> | null; created_at: string };
type ActionCount = { action: string; count: number };

const PAGE = 100;
const ACTOR: Record<string, string> = { agent: "Agent", owner: "You", customer: "Customer", system: "System" };
/// Plain words for each action; anything new falls back to its code name.
const LABEL: Record<string, string> = {
  "enquiry.received": "Enquiry received",
  "enquiry.entered": "Enquiry typed in by you",
  "enquiry.parsed": "Enquiry read",
  "enquiry.timing": "Enquiry handled",
  "enquiry.failed": "Enquiry failed",
  "chat.received": "Message received",
  "chat.sent": "Message sent",
  "tool.search_products": "Searched the catalogue",
  "tool.check_stock": "Checked stock",
  "tool.find_substitute": "Looked for a substitute",
  "tool.create_quote": "Drafted a quote",
  "approval.requested": "Asked for your approval",
  "approval.approved": "Approved",
  "approval.edited": "Edited and approved",
  "approval.rejected": "Rejected",
  "quote.replanned": "Quote redrafted after your edit",
  "order.paid": "Order marked paid",
  "invoice.sent": "Tax invoice sent to the customer",
  "followup.drafted": "Payment reminder drafted",
  "followup.sent": "Payment reminder sent",
  "followup.cancelled": "Payment reminder cancelled",
  "customer.created": "New customer added",
  "product.created": "Product added",
  "product.updated": "Product changed",
  "product.restocked": "Restocked",
  "product.stock_set": "Stock count set",
  "product.gst_set": "GST rate set",
  "product.image_set": "Product photo added",
  "product.image_removed": "Product photo removed",
  "recovery.duplicate_enquiry": "Repeat message linked to its enquiry",
  "recovery.handoff": "Handed to you after a failure",
  "recovery.nudged": "Agent nudged to finish",
};
const GROUP: Record<string, string> = {
  enquiry: "Enquiries",
  chat: "Messages",
  tool: "Agent tools",
  approval: "Approvals",
  quote: "Quotes",
  order: "Orders",
  followup: "Reminders",
  invoice: "Invoices",
  customer: "Customers",
  product: "Catalogue",
  recovery: "Problems handled",
};

const flash = document.querySelector<HTMLParagraphElement>("#flash")!;
const timeline = document.querySelector<HTMLDivElement>("#timeline")!;
const countEl = document.querySelector<HTMLParagraphElement>("#count")!;
const more = document.querySelector<HTMLButtonElement>("#more")!;
const actionSel = document.querySelector<HTMLSelectElement>("#action")!;
const tabs = [...document.querySelectorAll<HTMLButtonElement>('[role="tab"][data-actor]')];
const params = new URLSearchParams(location.search);
let actor = params.get("actor") ?? "";
let action = params.get("action") ?? "";
let shown: Entry[] = [];

const fail = (t: string) => say(flash, t, "error");

function local(utc: string): Date {
  return new Date(`${utc.replace(" ", "T")}Z`);
}

function dayLabel(d: Date): string {
  const today = new Date();
  const yesterday = new Date(today.getFullYear(), today.getMonth(), today.getDate() - 1);
  if (d.toDateString() === today.toDateString()) return "Today";
  if (d.toDateString() === yesterday.toDateString()) return "Yesterday";
  return d.toLocaleDateString("en-IN", { weekday: "short", day: "numeric", month: "short", year: "numeric" });
}

function link(href: string, text: string) {
  const a = el("a", undefined, text);
  a.href = href;
  return a;
}

/// Links to what the entry is about, plus a short summary of its most useful detail.
function about(e: Entry): HTMLElement {
  const d = e.details ?? {};
  const num = (k: string) => (typeof d[k] === "number" ? (d[k] as number) : null);
  const box = el("div", "meta");
  const enquiry = num("enquiry_id");
  const customer = num("customer_id");
  const order = num("order_id");
  const quote = num("quote_id") ?? num("new_quote_id");
  const product = num("product_id");
  const approval = num("new_approval_id") ?? num("approval_id");
  if (approval) box.append(link(`/approval.html?id=${approval}`, `Approval #${approval}`));
  if (enquiry) box.append(link(`/enquiries.html?id=${enquiry}`, `Enquiry #${enquiry}`));
  if (customer) box.append(link(`/customers.html?id=${customer}`, `Customer #${customer}`));
  if (quote) box.append(link(`/api/quotes/${quote}/pdf`, `Quote #${quote} PDF`));
  if (order) box.append(link("/orders.html", `Order #${order}`));
  if (product) box.append(link("/catalog.html", `Product #${product}`));
  const bits: string[] = [];
  if (typeof d.text === "string") bits.push(`“${d.text.length > 120 ? `${d.text.slice(0, 120)}…` : d.text}”`);
  if (typeof d.note === "string" && d.note) bits.push(`Note: ${d.note}`);
  if (typeof d.amount_paise === "number") bits.push(rupees(d.amount_paise));
  if (typeof d.reference === "string" && d.reference) bits.push(`UPI ref ${d.reference}`);
  if (typeof d.total_ms === "number") bits.push(`${d.total_ms < 1000 ? `${d.total_ms} ms` : `${(d.total_ms / 1000).toFixed(1)} s`}, ${d.outcome ?? "done"}`);
  if (typeof d.error === "string" && d.error) bits.push(`Error: ${d.error}`);
  if (typeof d.reason === "string" && d.reason) bits.push(d.reason);
  if (bits.length) box.append(el("span", undefined, bits.join(" · ")));
  return box;
}

function entry(e: Entry): HTMLLIElement {
  const li = el("li", `entry ${e.actor}`);
  const top = el("div", "entry-top");
  const t = el("time", undefined, local(e.created_at).toLocaleTimeString("en-IN", { hour: "2-digit", minute: "2-digit" }));
  t.dateTime = `${e.created_at.replace(" ", "T")}Z`;
  top.append(t, el("span", e.actor === "owner" ? "badge strong" : "badge", ACTOR[e.actor] ?? e.actor), el("span", "what", LABEL[e.action] ?? e.action));
  li.append(top, about(e));
  if (e.details && Object.keys(e.details).length) {
    const raw = el("details");
    raw.append(el("summary", "meta", `Details · ${e.action} · #${e.id}`), el("pre", undefined, JSON.stringify(e.details, null, 2)));
    li.append(raw);
  }
  return li;
}

function render() {
  const days = new Map<string, Entry[]>();
  for (const e of shown) {
    const key = local(e.created_at).toDateString();
    days.set(key, [...(days.get(key) ?? []), e]);
  }
  timeline.replaceChildren(
    ...(shown.length
      ? [...days.values()].map((list) => {
          const section = el("section", "day");
          const h = el("h2", undefined, dayLabel(local(list[0].created_at)));
          const ol = el("ol", "timeline");
          ol.append(...list.map(entry));
          section.append(h, ol);
          return section;
        })
      : [el("p", "empty", "Nothing logged for this filter.")]),
  );
  countEl.textContent = `${shown.length} entr${shown.length === 1 ? "y" : "ies"} shown`;
}

function query(before?: number): string {
  const p = new URLSearchParams({ limit: String(PAGE) });
  if (actor) p.set("actor", actor);
  if (action) p.set("action", action);
  if (before) p.set("before", String(before));
  return `/api/audit?${p}`;
}

async function load() {
  try {
    shown = await api<Entry[]>(query());
    more.hidden = shown.length < PAGE;
    render();
  } catch (e) {
    fail(`Cannot load the audit log: ${(e as Error).message}`);
  }
}

async function loadActions() {
  try {
    const list = await api<ActionCount[]>("/api/audit/actions");
    const groups = new Map<string, ActionCount[]>();
    for (const a of list) {
      const g = a.action.split(".")[0];
      groups.set(g, [...(groups.get(g) ?? []), a]);
    }
    const opts: HTMLElement[] = [new Option("All actions", "")];
    for (const [g, items] of groups) {
      const og = el("optgroup");
      og.label = GROUP[g] ?? g;
      const total = items.reduce((s, a) => s + a.count, 0);
      og.append(new Option(`All ${(GROUP[g] ?? g).toLowerCase()} (${total})`, g));
      for (const a of items) og.append(new Option(`${LABEL[a.action] ?? a.action} (${a.count})`, a.action));
      opts.push(og);
    }
    actionSel.replaceChildren(...opts);
    actionSel.value = action;
  } catch (e) {
    fail(`Cannot load actions: ${(e as Error).message}`);
  }
}

function syncUrl() {
  const p = new URLSearchParams();
  if (actor) p.set("actor", actor);
  if (action) p.set("action", action);
  history.replaceState(null, "", p.size ? `?${p}` : location.pathname);
}

for (const t of tabs) {
  t.addEventListener("click", () => {
    actor = t.dataset.actor ?? "";
    for (const o of tabs) o.setAttribute("aria-selected", String(o === t));
    syncUrl();
    load();
  });
  t.setAttribute("aria-selected", String((t.dataset.actor ?? "") === actor));
}
actionSel.addEventListener("change", () => {
  action = actionSel.value;
  syncUrl();
  load();
});
more.addEventListener("click", async () => {
  more.disabled = true;
  try {
    const older = await api<Entry[]>(query(shown[shown.length - 1]?.id));
    shown = [...shown, ...older];
    more.hidden = older.length < PAGE;
    render();
  } catch (e) {
    fail(`Cannot load older entries: ${(e as Error).message}`);
  }
  more.disabled = false;
});

loadActions();
load();
