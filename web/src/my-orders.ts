// "My orders" for a customer's chat: the shop's details, then every quotation sent to
// this customer, newest first, with its payment state, PDFs, Pay and Order again.

import { rupees, type QuoteCard } from "./quote-card";

export type ShopInfo = { name: string; address: string | null; gstin: string | null };

type Options = {
  shop: ShopInfo;
  quoteIds: number[];
  /// Customer-safe API prefix (`/api/c/<token>`).
  base: string;
  fetchQuote: (id: number) => Promise<QuoteCard>;
  /// UPI link of a quote, from the chat message that carried it.
  upiFor: (quoteId: number) => string | null;
  /// Put a message in the box for the customer to check and send.
  reorder: (text: string) => void;
};

function el<K extends keyof HTMLElementTagNameMap>(tag: K, cls?: string, text?: string) {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  if (text !== undefined) node.textContent = text;
  return node;
}

function linkButton(href: string, label: string, cls = "button") {
  const a = el("a", cls, label);
  a.href = href;
  if (!href.startsWith("upi:")) {
    a.target = "_blank";
    a.rel = "noopener";
  }
  return a;
}

function state(q: QuoteCard): string {
  if (q.status === "superseded") return "Replaced";
  if (!q.order) return "Quotation";
  if (q.order.status === "cancelled") return "Cancelled";
  return q.order.payment_status === "paid" ? "Paid" : "Awaiting payment";
}

/// "Order again: 10 bag OPC Cement, 20 kg Binding Wire".
export function reorderText(q: QuoteCard): string {
  return `Order again: ${q.lines.map((l) => `${l.qty} ${l.unit} ${l.name}`).join(", ")}`;
}

function row(q: QuoteCard, o: Options): HTMLElement {
  const li = el("li", "mo-row");
  const head = el("div", "mo-head");
  const s = state(q);
  head.append(el("strong", "", `Quotation #${q.id}`), el("span", `badge${s === "Awaiting payment" ? " strong" : ""}`, s));
  const items = el("p", "meta mo-items", q.lines.map((l) => `${l.qty} ${l.unit} ${l.name}`).join(" · "));
  const total = el("p", "mo-total", rupees(q.total_paise));
  const actions = el("div", "mo-actions");
  const unpaid = q.order?.payment_status === "unpaid" && q.order.status !== "cancelled" && q.status !== "superseded";
  const upi = unpaid ? o.upiFor(q.id) : null;
  if (upi) actions.append(linkButton(upi, `Pay ${rupees(q.total_paise)}`, "button primary"));
  actions.append(linkButton(`${o.base}/quotes/${q.id}/pdf`, "Quotation PDF"));
  if (q.order?.payment_status === "paid") actions.append(linkButton(`${o.base}/orders/${q.order.id}/invoice.pdf`, "Tax invoice"));
  const again = el("button", "", "Order again");
  again.type = "button";
  again.addEventListener("click", () => o.reorder(reorderText(q)));
  actions.append(again);
  li.append(head, items, total, actions);
  return li;
}

export function openMyOrders(o: Options) {
  const d = el("dialog", "dialog-panel my-orders");
  d.setAttribute("aria-labelledby", "mo-title");
  const top = el("div", "mo-top");
  const h = el("h2", "", "My orders");
  h.id = "mo-title";
  const close = el("button", "", "Close");
  close.type = "button";
  close.addEventListener("click", () => d.close());
  top.append(h, close);

  const shop = el("section", "mo-shop");
  shop.append(el("strong", "", o.shop.name));
  if (o.shop.address) shop.append(el("p", "meta", o.shop.address));
  if (o.shop.gstin) shop.append(el("p", "meta", `GSTIN ${o.shop.gstin}`));

  const list = el("ul", "mo-list");
  const status = el("p", "meta", o.quoteIds.length ? "Loading..." : "No quotations yet. Send what you need and the shop will quote here.");
  d.append(top, shop, status, list);
  d.addEventListener("close", () => d.remove());
  document.body.append(d);
  d.showModal();

  Promise.all(o.quoteIds.map((id) => o.fetchQuote(id).catch(() => null))).then((cards) => {
    const shown = cards.filter((c): c is QuoteCard => c !== null);
    list.replaceChildren(...shown.map((q) => row(q, { ...o, reorder: (t) => (d.close(), o.reorder(t)) })));
    status.textContent = shown.length ? `${shown.length} quotation${shown.length === 1 ? "" : "s"}` : status.textContent;
    if (o.quoteIds.length && !shown.length) status.textContent = "Your quotations could not be loaded. Try again.";
  });
}
