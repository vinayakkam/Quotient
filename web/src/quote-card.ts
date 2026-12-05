// Quote card for the chat (docs/ui.md): items, totals, payment state, PDF, UPI pay
// button and QR. Built from the quote JSON, never from the message text.

import { thumb } from "./product-art";

export type QuoteCard = {
  id: number;
  status: string;
  lines: { name: string; unit: string; qty: number; unit_price_paise: number; gst_rate_bps: number; amount_paise: number }[];
  subtotal_paise: number;
  tax_paise: number;
  total_paise: number;
  order: { id: number; status: string; payment_status: string; paid_at: string | null } | null;
};

type Attachments = { pdf_url: string | null; upi_url: string | null; qr_url: string | null };

const INR = new Intl.NumberFormat("en-IN", { style: "currency", currency: "INR" });
export const rupees = (paise: number) => INR.format(paise / 100);

function el<K extends keyof HTMLElementTagNameMap>(tag: K, cls?: string, text?: string) {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  if (text !== undefined) node.textContent = text;
  return node;
}

/// Quote id from a PDF link such as `/api/quotes/16/pdf` or `/api/c/<token>/quotes/16/pdf`.
export function quoteIdFrom(pdfUrl: string | null): number | null {
  const m = pdfUrl?.match(/\/quotes\/(\d+)\/pdf$/);
  return m ? Number(m[1]) : null;
}

/// Lines of the quote message the card does not already show (owner notes, GSTIN, ...).
export function extraText(text: string): string {
  return text
    .split("\n")
    .filter(
      (l) =>
        !/^Quotation #\d+/.test(l) &&
        !/^- /.test(l) &&
        !/^Subtotal /.test(l) &&
        !/^Pay by UPI with the link or QR code below\.?$/.test(l) &&
        !/^Reply YES to confirm the order\.?$/.test(l) &&
        l.trim() !== "",
    )
    .join("\n");
}

function payState(q: QuoteCard): { label: string; strong: boolean } {
  if (q.status === "superseded") return { label: "Replaced", strong: false };
  if (!q.order) return { label: "Quotation", strong: false };
  if (q.order.status === "cancelled") return { label: "Cancelled", strong: false };
  if (q.order.payment_status === "paid") return { label: "Paid", strong: false };
  return { label: "Awaiting payment", strong: true };
}

/// Fill `card` with the quote. `files` are the message's own links (customer-safe URLs).
/// `onAdd`, on customer pages, offers Add items while the quote is unpaid.
function renderQuoteCard(card: HTMLElement, q: QuoteCard, files: Attachments, onAdd?: (id: number) => void) {
  const head = el("div", "qc-head");
  const state = payState(q);
  head.append(el("strong", "", `Quotation #${q.id}`), el("span", `badge${state.strong ? " strong" : ""}`, state.label));

  const list = el("ul", "qc-lines");
  for (const l of q.lines) {
    const li = el("li");
    const item = el("span", "qc-item");
    // Generic picture from the item name (customer views never load the owner's photos).
    item.append(thumb({ id: 0, name: l.name, category: "" }, null, 30), el("span", "", `${l.qty} ${l.unit} × ${l.name}`));
    li.append(item, el("span", "num", rupees(l.amount_paise)));
    list.append(li);
  }

  const totals = el("dl", "qc-totals");
  for (const [k, v] of [
    ["Subtotal", q.subtotal_paise],
    ["GST", q.tax_paise],
  ] as const) {
    totals.append(el("dt", "", k), el("dd", "num", rupees(v)));
  }
  const total = el("div", "qc-total");
  total.append(el("span", "", "Total"), el("span", "num", rupees(q.total_paise)));

  const actions = el("div", "qc-actions");
  const unpaid = q.order?.payment_status === "unpaid" && q.order.status !== "cancelled" && q.status !== "superseded";
  if (files.upi_url && unpaid) {
    const pay = el("a", "button primary", `Pay ${rupees(q.total_paise)} with UPI`);
    pay.href = files.upi_url;
    actions.append(pay);
  }
  if (unpaid) actions.append(el("p", "meta qc-note", "Or pay in cash or by card at the shop."));
  if (files.pdf_url) {
    const pdf = el("a", "button", "Download PDF");
    pdf.href = files.pdf_url;
    pdf.target = "_blank";
    pdf.rel = "noopener";
    actions.append(pdf);
  }
  if (onAdd && unpaid) {
    const add = el("button", "", "Add items");
    add.type = "button";
    add.addEventListener("click", () => onAdd(q.id));
    actions.append(add);
  }
  let qr: HTMLDetailsElement | null = null;
  if (files.qr_url && unpaid) {
    qr = el("details", "qc-qr");
    const img = el("img");
    img.src = files.qr_url;
    img.alt = `UPI QR code for ${rupees(q.total_paise)}`;
    img.loading = "lazy";
    qr.append(el("summary", "", "Show QR code to scan from another phone"), img);
  }
  const paid = q.order?.payment_status === "paid" ? [el("p", "qc-paid", "Payment received. Thank you!")] : [];
  card.replaceChildren(head, list, totals, total, ...paid, actions, ...(qr ? [qr] : []));
}

/// The card element, loading its data with `fetchQuote`. Unpaid cards refresh their
/// payment state on `refreshEvery` ms until paid.
export function quoteCard(
  id: number,
  files: Attachments,
  fetchQuote: (id: number) => Promise<QuoteCard>,
  onAdd?: (id: number) => void,
  refreshEvery = 15000,
): HTMLElement {
  const card = el("div", "quote-card");
  card.setAttribute("aria-label", `Quotation ${id}`);
  card.append(el("p", "meta", `Loading quotation #${id}...`));
  let timer = 0;
  const load = () =>
    fetchQuote(id)
      .then((q) => {
        renderQuoteCard(card, q, files, onAdd);
        const done =
          !q.order || q.order.payment_status === "paid" || q.order.status === "cancelled" || q.status === "superseded";
        if (done) window.clearInterval(timer);
      })
      .catch(() => {
        // Card data unavailable (old quote, offline): plain links still work.
        const fallback = el("div", "files");
        if (files.pdf_url) {
          const a = el("a", "", "Quotation PDF");
          a.href = files.pdf_url;
          fallback.append(a);
        }
        card.replaceChildren(fallback);
        window.clearInterval(timer);
      });
  load();
  timer = window.setInterval(() => (card.isConnected ? load() : window.clearInterval(timer)), refreshEvery);
  return card;
}
