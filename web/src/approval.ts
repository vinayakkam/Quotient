// Approval detail (docs/ui.md, mockup "Approval Detail"): one pending action with the
// customer, warnings, the quote, the agent's notes and the enquiry history, and the
// owner's Reject / Edit / Approve. Opened as /approval.html?id=<approval id>.

import "./theme.css";
import "./theme";
import "./shell";
import { renderMarkdown } from "./md";
import { thumb } from "./product-art";
import { api, el, rupees, say } from "./ui";

type Line = { name: string; sku?: string; qty: number; unit: string; unit_price_paise: number; catalog_price_paise?: number; gst_rate_bps: number; amount_paise: number };
type Quote = { id: number; lines: Line[]; subtotal_paise: number; tax_paise: number; total_paise: number };
type Approval = {
  id: number;
  action_type: string;
  payload: {
    enquiry_id?: number;
    quote?: Quote;
    customer_message?: string;
    summary?: string;
    warnings?: string[];
    amount_paise?: number;
    customer_id?: number;
    replanned_from?: number;
  };
  status: string;
  owner_note: string | null;
  created_at: string;
  decided_at: string | null;
};
type Enquiry = { id: number; customer_id: number; raw_text: string; status: string };
type Customer = { id: number; name: string; phone: string | null; gstin?: string | null };
type Entry = { id: number; actor: string; action: string; details: Record<string, unknown>; created_at: string };

const LABELS: Record<string, string> = {
  send_quote: "Send quote",
  reminder: "Payment reminder",
  discount: "Discount",
  payment_link: "Payment link",
};

const id = Number(new URLSearchParams(location.search).get("id"));
const flash = document.querySelector<HTMLParagraphElement>("#flash")!;
const titleEl = document.querySelector<HTMLHeadingElement>("#title")!;
const stateBadge = document.querySelector<HTMLSpanElement>("#state-badge")!;
const who = document.querySelector<HTMLDivElement>("#who")!;
const warnings = document.querySelector<HTMLElement>("#warnings")!;
const warningList = document.querySelector<HTMLUListElement>("#warning-list")!;
const quotePanel = document.querySelector<HTMLElement>("#panel-quote")!;
const summaryPanel = document.querySelector<HTMLElement>("#panel-summary")!;
const historyPanel = document.querySelector<HTMLElement>("#panel-history")!;
const actions = document.querySelector<HTMLDivElement>("#actions")!;

/// "2026-12-04 10:22:31" (UTC) in local time.
function local(ts: string): string {
  const d = new Date(`${ts.replace(" ", "T")}Z`);
  return Number.isNaN(d.getTime()) ? ts : d.toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
}

// ---- Tabs (arrow keys move between them, as for any tablist) ----

const tabs = [...document.querySelectorAll<HTMLButtonElement>('[role="tab"]')];
function select(tab: HTMLButtonElement) {
  for (const t of tabs) {
    const on = t === tab;
    t.setAttribute("aria-selected", String(on));
    t.tabIndex = on ? 0 : -1;
    document.getElementById(t.getAttribute("aria-controls")!)!.hidden = !on;
  }
}
tabs.forEach((t, i) => {
  t.addEventListener("click", () => select(t));
  t.addEventListener("keydown", (e) => {
    const step = e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1 : 0;
    if (!step) return;
    const next = tabs[(i + step + tabs.length) % tabs.length];
    select(next);
    next.focus();
  });
});

// ---- Panels ----

function quoteTable(q: Quote) {
  const wrap = el("div", "table-wrap");
  const table = el("table");
  const head = el("tr");
  for (const h of ["Product", "Qty", "Unit price", "GST", "Amount"]) head.append(el("th", h === "Product" ? "" : "num", h));
  table.append(head);
  for (const l of q.lines) {
    const tr = el("tr");
    const name = el("td");
    const product = el("div", "product");
    const text = el("div", "product-name");
    text.append(el("div", "", l.name));
    if (l.sku) text.append(el("div", "meta sku", `SKU ${l.sku}`));
    // Phones hide the price and GST columns; the same facts go under the name.
    text.append(el("div", "meta phone-only", `${rupees(l.unit_price_paise)} each · GST ${l.gst_rate_bps / 100}%`));
    product.append(thumb({ id: 0, name: l.name, category: "" }, null, 36), text);
    name.append(product);
    if (l.catalog_price_paise !== undefined && l.catalog_price_paise !== l.unit_price_paise) {
      text.append(el("div", "meta", `Catalog price ${rupees(l.catalog_price_paise)}`));
    }
    tr.append(
      name,
      el("td", "num", `${l.qty} ${l.unit}`),
      el("td", "num", rupees(l.unit_price_paise)),
      el("td", "num", `${l.gst_rate_bps / 100}%`),
      el("td", "num", rupees(l.amount_paise)),
    );
    table.append(tr);
  }
  wrap.append(table);
  const totals = el("dl", "totals");
  totals.append(
    el("dt", "", "Subtotal"),
    el("dd", "num", rupees(q.subtotal_paise)),
    el("dt", "", "GST"),
    el("dd", "num", rupees(q.tax_paise)),
    el("dt", "grand", "Total"),
    el("dd", "num grand", rupees(q.total_paise)),
  );
  return [wrap, totals];
}

function renderQuote(a: Approval, enquiry: Enquiry | null) {
  const parts: HTMLElement[] = [];
  if (enquiry) {
    parts.push(el("h2", "", "Customer asked"), el("p", "enquiry", enquiry.raw_text));
  }
  if (a.payload.quote) {
    parts.push(el("h2", "", `Quote #${a.payload.quote.id}`), ...quoteTable(a.payload.quote));
  } else if (a.payload.amount_paise !== undefined) {
    parts.push(el("p", "", `Amount ${rupees(a.payload.amount_paise)}`));
  }
  if (a.payload.customer_message) {
    parts.push(el("h2", "", "Message the customer will get"), el("p", "message", a.payload.customer_message));
  }
  quotePanel.replaceChildren(...parts);
  quotePanel.removeAttribute("aria-busy");
}

function renderSummary(a: Approval) {
  if (a.payload.summary) {
    summaryPanel.replaceChildren(renderMarkdown(a.payload.summary));
  } else {
    summaryPanel.replaceChildren(el("p", "meta", "No notes from the assistant for this action."));
  }
}

/// Audit entries in plain words.
function describe(e: Entry): string {
  const d = e.details;
  const tool = e.action.startsWith("tool.") ? e.action.slice(5).replaceAll("_", " ") : null;
  if (tool) return d.error ? `Tried ${tool}: ${d.error}` : `Ran ${tool}`;
  switch (e.action) {
    case "chat.received":
      return "Customer message received";
    case "chat.sent":
      return "Reply sent to the customer";
    case "enquiry.parsed":
      return "Enquiry read and itemised";
    case "enquiry.timing": {
      const ms = Number(d.total_ms ?? 0);
      return `Assistant finished in ${(ms / 1000).toFixed(1)} s (${d.outcome ?? "done"})`;
    }
    case "approval.requested":
      return `Owner approval requested (${LABELS[String(d.action_type)] ?? d.action_type})`;
    case "approval.approved":
      return "Owner approved";
    case "approval.edited":
      return "Owner edited";
    case "approval.rejected":
      return `Owner rejected${d.reason ? `: ${d.reason}` : ""}`;
    case "whatsapp.sent":
      return "Sent on WhatsApp";
    case "whatsapp.failed":
      return `WhatsApp failed: ${d.error ?? ""}`;
    default:
      return e.action.replaceAll(".", " ").replaceAll("_", " ");
  }
}

function renderHistory(entries: Entry[]) {
  if (!entries.length) {
    historyPanel.replaceChildren(el("p", "meta", "No history yet."));
    return;
  }
  const list = el("ol", "history");
  for (const e of entries) {
    const li = el("li");
    const left = el("div");
    left.append(el("div", "who-did", e.actor), el("div", "meta", local(e.created_at).split(", ").pop() ?? ""));
    li.append(left, el("div", "", describe(e)));
    list.append(li);
  }
  historyPanel.replaceChildren(list);
}

// ---- Actions ----

async function decide(body: Record<string, unknown>, done: string) {
  for (const b of actions.querySelectorAll("button")) b.disabled = true;
  try {
    await api(`/api/approvals/${id}/decision`, { method: "POST", body: JSON.stringify(body) });
    say(flash, done, "ok");
    await load();
  } catch (err) {
    say(flash, `Not done: ${(err as Error).message}`, "error");
    for (const b of actions.querySelectorAll("button")) b.disabled = false;
  }
}

function renderActions(a: Approval) {
  if (a.status !== "pending") {
    const back = el("a", "button", "Back to approvals");
    back.href = "/approvals.html";
    actions.replaceChildren(back);
    return;
  }
  const reject = el("button", "", "Reject");
  const approve = el("button", "primary", a.action_type === "send_quote" ? "Approve and send" : "Approve");
  reject.type = approve.type = "button";
  const buttons: HTMLElement[] = [reject];
  // Editing a quote: its own screen.
  if (a.action_type === "send_quote") {
    const edit = el("a", "button", "Edit quote");
    edit.href = `/edit-quote.html?id=${a.id}`;
    buttons.push(edit);
  }
  buttons.push(approve);
  actions.replaceChildren(...buttons);

  approve.addEventListener("click", () =>
    decide({ decision: "approve" }, a.action_type === "send_quote" ? "Approved. The quote was sent to the customer." : "Approved."),
  );
  reject.addEventListener("click", () => {
    const form = el("form", "reject-form");
    const reason = el("input");
    reason.required = true;
    reason.placeholder = "Reason (the customer is not told)";
    reason.setAttribute("aria-label", "Reason for rejecting");
    const confirm = el("button", "", "Confirm reject");
    const cancel = el("button", "ghost", "Cancel");
    cancel.type = "button";
    form.append(reason, confirm, cancel);
    actions.replaceChildren(form);
    reason.focus();
    form.addEventListener("submit", (e) => {
      e.preventDefault();
      decide({ decision: "reject", reason: reason.value.trim() }, "Rejected. Nothing was sent.");
    });
    cancel.addEventListener("click", () => renderActions(a));
  });
}

// ---- Load ----

async function load() {
  if (!id) {
    say(flash, "No approval id in the address.", "error");
    return;
  }
  const a = await api<Approval>(`/api/approvals/${id}`);
  titleEl.textContent = `${LABELS[a.action_type] ?? a.action_type} #${a.id}`;
  document.title = `${titleEl.textContent} · Quotient`;
  stateBadge.hidden = false;
  stateBadge.textContent = a.status === "pending" ? "Action required" : a.status;
  stateBadge.className = a.status === "pending" ? "badge strong" : "badge";

  const eid = a.payload.enquiry_id;
  const [enquiry, customers, history] = await Promise.all([
    eid ? api<Enquiry>(`/api/enquiries/${eid}`).catch(() => null) : Promise.resolve(null),
    api<Customer[]>("/api/customers").catch(() => [] as Customer[]),
    eid ? api<Entry[]>(`/api/enquiries/${eid}/history`).catch(() => [] as Entry[]) : Promise.resolve([] as Entry[]),
  ]);
  const customerId = enquiry?.customer_id ?? a.payload.customer_id;
  const c = customers.find((x) => x.id === customerId);

  const left = el("div", "person");
  const name = c?.name ?? "Customer";
  const initials = name
    .split(/\s+/)
    .filter(Boolean)
    .slice(0, 2)
    .map((w) => w[0]!.toUpperCase())
    .join("");
  const avatar = el("span", "avatar", initials || "?");
  avatar.setAttribute("aria-hidden", "true");
  const text = el("div");
  text.append(el("strong", "", name), el("span", "meta", [c?.phone, c?.gstin ? `GSTIN ${c.gstin}` : null].filter(Boolean).join(" · ")));
  left.append(avatar, text);
  const right = el("div", "right");
  right.append(el("strong", "", eid ? `Enquiry #${eid}` : ""), el("span", "meta", `Received ${local(a.created_at)}`));
  who.replaceChildren(left, right);

  const w = a.payload.warnings ?? [];
  warnings.hidden = w.length === 0;
  warningList.replaceChildren(...w.map((t) => el("li", "", t)));
  if (a.payload.replanned_from !== undefined) {
    warnings.hidden = false;
    warningList.append(el("li", "", `Rebuilt after an owner edit of approval #${a.payload.replanned_from}.`));
  }

  renderQuote(a, enquiry);
  renderSummary(a);
  renderHistory(history);
  renderActions(a);
}

load().catch((err) => {
  say(flash, `Cannot load approval: ${(err as Error).message}`, "error");
  quotePanel.removeAttribute("aria-busy");
  quotePanel.replaceChildren(el("p", "meta", "Nothing to show. Go back to the approvals list and try again."));
});
