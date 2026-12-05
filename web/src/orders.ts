// Orders (docs/ui.md): All / Unpaid / Paid, with mark paid (optional UPI
// reference), send reminder now, copy the UPI payment link, the QR and the quote PDF.

import "./theme.css";
import "./theme";
import "./shell";
import { cachedApi, markStale } from "./offline";
import { ago, api, el, rupees, say } from "./ui";

type Order = {
  id: number;
  quote_id: number;
  enquiry_id: number;
  customer_name: string;
  total_paise: number;
  status: string;
  payment_status: string;
  paid_at: string | null;
  payment_method: "upi" | "cash" | "card" | null;
  created_at: string;
  reminders_sent: number;
};

const METHOD: Record<string, string> = { upi: "UPI", cash: "Cash", card: "Card" };

const flash = document.querySelector<HTMLParagraphElement>("#flash")!;
const listEl = document.querySelector<HTMLDivElement>("#list")!;
const summaryEl = document.querySelector<HTMLParagraphElement>("#summary")!;
const tabs = [...document.querySelectorAll<HTMLButtonElement>('[role="tab"][data-payment]')];
let payment = new URLSearchParams(location.search).get("payment") ?? "";
/// `?id=` (from the global search): scroll to that order once and mark it.
let focusId = Number(new URLSearchParams(location.search).get("id")) || null;
/// While the owner types a UPI reference, refreshing must not wipe it.
let busy = false;

const ok = (t: string) => say(flash, t, "ok");
const fail = (t: string) => say(flash, t, "error");

function link(href: string, text: string) {
  const a = el("a", undefined, text);
  a.href = href;
  a.target = "_blank";
  a.rel = "noopener";
  return a;
}

function card(o: Order): HTMLElement {
  const box = el("article", "order");
  box.id = `order-${o.id}`;
  box.setAttribute("aria-label", `Order ${o.id}, ${o.customer_name}`);
  const top = el("div", "top");
  const left = el("div");
  const meta = [`Order #${o.id}`, `Enquiry #${o.enquiry_id}`, `opened ${ago(o.created_at)}`];
  if (o.reminders_sent) meta.push(`${o.reminders_sent} reminder${o.reminders_sent === 1 ? "" : "s"} sent`);
  left.append(el("div", "who", o.customer_name), el("div", "meta", meta.join(" · ")));
  const right = el("div", "amount");
  const paid = o.payment_status === "paid";
  const state = o.status === "cancelled" ? el("span", "badge", "Cancelled") : paid ? el("span", "badge", "Paid") : el("span", "badge strong", "Unpaid");
  right.append(el("div", undefined, rupees(o.total_paise)), state);
  if (paid && o.paid_at) {
    const how = o.payment_method ? `${METHOD[o.payment_method]} · ` : "";
    right.append(el("div", "meta", `${how}${ago(o.paid_at)}`));
  }
  top.append(left, right);
  box.append(top);

  const actions = el("div", "actions");
  actions.append(link(`/api/quotes/${o.quote_id}/pdf`, `Quote #${o.quote_id} PDF`));
  if (paid) actions.append(link(`/api/orders/${o.id}/invoice.pdf`, "Tax invoice PDF"));
  if (!paid && o.status !== "cancelled") {
    actions.append(link(`/api/orders/${o.id}/payment-qr.svg`, "UPI QR"));
    const copy = el("button", undefined, "Copy UPI link");
    copy.type = "button";
    copy.addEventListener("click", async () => {
      try {
        const l = await api<{ upi_url: string }>(`/api/orders/${o.id}/payment-link`);
        await navigator.clipboard.writeText(l.upi_url);
        ok(`UPI link for order #${o.id} copied.`);
      } catch (e) {
        fail(`No payment link: ${(e as Error).message}`);
      }
    });
    const remind = el("button", undefined, "Send reminder");
    remind.type = "button";
    remind.addEventListener("click", async () => {
      remind.disabled = true;
      try {
        await api(`/api/orders/${o.id}/remind`, { method: "POST" });
        ok(`Reminder sent to ${o.customer_name}.`);
      } catch (e) {
        fail(`Reminder not sent: ${(e as Error).message}`);
      }
      await load();
    });
    const markPaid = el("button", "primary", "Mark paid");
    markPaid.type = "button";
    markPaid.addEventListener("click", () => {
      busy = true;
      const form = el("div", "pay");
      // How it was paid: UPI (reference = UTR), cash, or card on the shop's machine.
      const method = el("div", "tabs pay-method");
      method.setAttribute("role", "radiogroup");
      method.setAttribute("aria-label", `How order ${o.id} was paid`);
      let chosen: "upi" | "cash" | "card" = "upi";
      const ref = el("input");
      const confirm = el("button", "primary", "Confirm paid");
      confirm.type = "button";
      const cancel = el("button", undefined, "Cancel");
      cancel.type = "button";
      const pick = (m: typeof chosen) => {
        chosen = m;
        for (const b of method.children) b.setAttribute("aria-checked", String((b as HTMLElement).dataset.m === m));
        ref.hidden = m === "cash";
        ref.placeholder = m === "card" ? "Card approval code (optional)" : "UPI reference (optional)";
        ref.setAttribute("aria-label", `${m === "card" ? "Card approval code" : "UPI reference"} for order ${o.id}`);
      };
      for (const m of ["upi", "cash", "card"] as const) {
        const b = el("button", undefined, METHOD[m]);
        b.type = "button";
        b.setAttribute("role", "radio");
        b.dataset.m = m;
        b.addEventListener("click", () => pick(m));
        method.append(b);
      }
      pick("upi");
      form.append(method, ref, confirm, cancel);
      actions.replaceWith(form);
      ref.focus();
      cancel.addEventListener("click", () => {
        busy = false;
        load();
      });
      confirm.addEventListener("click", async () => {
        confirm.disabled = true;
        try {
          const reference = chosen === "cash" ? "" : ref.value.trim();
          const body = reference ? { method: chosen, reference } : { method: chosen };
          await api(`/api/orders/${o.id}/paid`, { method: "POST", body: JSON.stringify(body) });
          ok(`Order #${o.id} marked paid (${METHOD[chosen]}). Reminders stopped; the tax invoice went to ${o.customer_name}.`);
        } catch (e) {
          fail(`Order #${o.id}: ${(e as Error).message}`);
        }
        busy = false;
        await load();
      });
    });
    actions.append(copy, remind, markPaid);
  }
  box.append(actions);
  return box;
}

async function load() {
  if (busy) return;
  try {
    // One list, filtered here, so every tab still works from the offline copy.
    const { data: all, savedAt } = await cachedApi<Order[]>("/api/orders?limit=500");
    markStale(savedAt, load);
    // Unpaid means still to collect: a cancelled order is only under All.
    const shown = payment ? all.filter((o) => o.payment_status === payment && o.status !== "cancelled") : all;
    listEl.replaceChildren(...(shown.length ? shown.map(card) : [el("p", "empty", "No orders here.")]));
    if (focusId) {
      const target = document.getElementById(`order-${focusId}`);
      if (target) {
        target.classList.add("focused");
        target.setAttribute("aria-current", "true");
        target.scrollIntoView({ block: "center" });
      } else if (payment) {
        // Filtered out by the tab: show every order so the one asked for is there.
        select("");
        return;
      } else fail(`Order #${focusId} not found.`);
      focusId = null;
    }
    const unpaid = all.filter((o) => o.payment_status === "unpaid" && o.status !== "cancelled");
    const due = unpaid.reduce((sum, o) => sum + o.total_paise, 0);
    summaryEl.textContent = `${unpaid.length} unpaid · ${rupees(due)} to collect · ${all.length - unpaid.length} paid or closed`;
    const unpaidTab = tabs.find((t) => t.dataset.payment === "unpaid");
    if (unpaidTab) unpaidTab.textContent = `Unpaid (${unpaid.length})`;
  } catch (e) {
    fail(`Cannot load orders: ${(e as Error).message}`);
  }
}

function select(next: string) {
  payment = next;
  for (const t of tabs) t.setAttribute("aria-selected", String(t.dataset.payment === next));
  const p = new URLSearchParams();
  if (next) p.set("payment", next);
  if (focusId) p.set("id", String(focusId));
  history.replaceState(null, "", p.size ? `?${p}` : location.pathname);
  load();
}

for (const t of tabs) t.addEventListener("click", () => select(t.dataset.payment ?? ""));
select(payment);
setInterval(() => {
  if (!document.hidden) load();
}, 15_000);
