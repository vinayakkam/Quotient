// Edit quote (docs/ui.md, mockup "Edit Quote"): change quantities and unit prices,
// remove lines, see totals update, add a private note. Submitting sends an `edit`
// decision; the server rebuilds the quote and files it as a new approval, which this
// page then opens. /edit-quote.html?id=<approval id>

import "./theme.css";
import "./theme";
import "./shell";
import { api, el, rupees, say } from "./ui";

type Line = {
  product_id: number;
  name: string;
  sku?: string;
  unit: string;
  qty: number;
  unit_price_paise: number;
  catalog_price_paise?: number;
  gst_rate_bps: number;
};
type Approval = {
  id: number;
  action_type: string;
  status: string;
  payload: { enquiry_id?: number; replanned_from?: number; quote?: { id: number; lines: Line[]; total_paise: number } };
};

type Row = { line: Line; qty: HTMLInputElement; price: HTMLInputElement; amount: HTMLElement; li: HTMLLIElement; removed: boolean };

const id = Number(new URLSearchParams(location.search).get("id"));
const form = document.querySelector<HTMLFormElement>("#form")!;
const list = document.querySelector<HTMLUListElement>("#lines")!;
const totals = document.querySelector<HTMLDListElement>("#totals")!;
const was = document.querySelector<HTMLParagraphElement>("#was")!;
const note = document.querySelector<HTMLTextAreaElement>("#note")!;
const flash = document.querySelector<HTMLParagraphElement>("#flash")!;
const submit = document.querySelector<HTMLButtonElement>("#submit")!;
const rows: Row[] = [];

/// Same rounding as the server: half up, per line.
const taxOf = (amount: number, bps: number) => Math.floor((amount * bps + 5000) / 10000);

/// "165" or "165.50" -> paise; NaN when not a positive amount with at most 2 decimals.
function paise(text: string): number {
  const t = text.trim();
  if (!/^\d+(\.\d{1,2})?$/.test(t)) return NaN;
  const p = Math.round(Number(t) * 100);
  return p > 0 ? p : NaN;
}

function qtyOf(r: Row): number {
  const n = Number(r.qty.value);
  return Number.isInteger(n) && n > 0 ? n : NaN;
}

function recalc() {
  let subtotal = 0;
  let tax = 0;
  let valid = true;
  for (const r of rows) {
    if (r.removed) {
      r.amount.textContent = "Removed";
      continue;
    }
    const q = qtyOf(r);
    const p = paise(r.price.value);
    r.qty.setAttribute("aria-invalid", String(Number.isNaN(q)));
    r.price.setAttribute("aria-invalid", String(Number.isNaN(p)));
    if (Number.isNaN(q) || Number.isNaN(p)) {
      r.amount.textContent = "—";
      valid = false;
      continue;
    }
    const amount = q * p;
    subtotal += amount;
    tax += taxOf(amount, r.line.gst_rate_bps);
    r.amount.textContent = rupees(amount);
    const edited = r.line.catalog_price_paise !== undefined && p !== r.line.catalog_price_paise;
    r.li.querySelector(".edited")?.toggleAttribute("hidden", !edited);
  }
  const kept = rows.filter((r) => !r.removed).length;
  totals.replaceChildren(
    el("dt", "", "Subtotal"),
    el("dd", "num", rupees(subtotal)),
    el("dt", "", "GST"),
    el("dd", "num", rupees(tax)),
    el("dt", "grand", "Total"),
    el("dd", "num grand", rupees(subtotal + tax)),
  );
  submit.disabled = !valid || kept === 0;
  if (kept === 0) say(flash, "Keep at least one item, or reject the quote instead.", "error");
  else if (!valid) say(flash, "Quantities must be whole numbers above 0 and prices above 0 (up to 2 decimals).", "error");
  else flash.textContent = "";
}

function row(line: Line): Row {
  const li = el("li", "line");
  const name = el("div", "name");
  name.append(el("strong", "", line.name));
  if (line.sku) name.append(el("span", "meta", `SKU ${line.sku} · GST ${line.gst_rate_bps / 100}%`));
  const editedBadge = el("span", "badge strong edited", "Owner edited");
  editedBadge.hidden = true;
  name.append(" ", editedBadge);

  const qtyBox = el("div", "qty");
  const qty = el("input");
  qty.type = "number";
  qty.min = "1";
  qty.step = "1";
  qty.inputMode = "numeric";
  qty.value = String(line.qty);
  qty.id = `qty-${line.product_id}`;
  const qtyLabel = el("label", "visually-label", `Quantity (${line.unit})`);
  qtyLabel.htmlFor = qty.id;
  qtyBox.append(qtyLabel, qty);

  const priceBox = el("div", "price");
  const price = el("input");
  price.inputMode = "decimal";
  price.value = (line.unit_price_paise / 100).toFixed(2);
  price.id = `price-${line.product_id}`;
  const priceLabel = el("label", "visually-label", "Unit price (Rs)");
  priceLabel.htmlFor = price.id;
  priceBox.append(priceLabel, price);
  if (line.catalog_price_paise !== undefined) {
    priceBox.append(el("span", "meta", `Catalog ${rupees(line.catalog_price_paise)}`));
  }

  const amount = el("div", "amount");
  const remove = el("button", "remove");
  remove.type = "button";
  remove.textContent = "✕";
  remove.setAttribute("aria-label", `Remove ${line.name}`);

  li.append(name, qtyBox, priceBox, amount, remove);
  const r: Row = { line, qty, price, amount, li, removed: false };
  remove.addEventListener("click", () => {
    r.removed = !r.removed;
    li.classList.toggle("removed", r.removed);
    qty.disabled = price.disabled = r.removed;
    remove.textContent = r.removed ? "↺" : "✕";
    remove.setAttribute("aria-label", `${r.removed ? "Put back" : "Remove"} ${line.name}`);
    recalc();
  });
  qty.addEventListener("input", recalc);
  price.addEventListener("input", recalc);
  return r;
}

/// The approval the server filed for the rebuilt quote.
async function findReplanned(): Promise<number | null> {
  const pending = await api<Approval[]>("/api/approvals?status=pending");
  return pending.find((a) => a.payload.replanned_from === id)?.id ?? null;
}

form.addEventListener("submit", async (e) => {
  e.preventDefault();
  recalc();
  if (submit.disabled) return;
  const lines = rows
    .filter((r) => !r.removed)
    .map((r) => ({ product_id: r.line.product_id, qty: qtyOf(r), unit_price_paise: paise(r.price.value) }));
  submit.disabled = true;
  say(flash, "Rebuilding the quote...", "ok");
  try {
    await api(`/api/approvals/${id}/decision`, {
      method: "POST",
      body: JSON.stringify({ decision: "edit", payload: { lines }, note: note.value.trim() || undefined }),
    });
    const next = await findReplanned();
    // The rebuilt quote waits for a final approval on its detail page.
    location.href = next ? `/approval.html?id=${next}` : "/owner.html#approvals-h";
  } catch (err) {
    say(flash, `Not saved: ${(err as Error).message}`, "error");
    submit.disabled = false;
  }
});

async function load() {
  if (!id) throw new Error("no approval id in the address");
  const a = await api<Approval>(`/api/approvals/${id}`);
  const back = `/approval.html?id=${id}`;
  document.querySelector<HTMLAnchorElement>("#back")!.href = back;
  document.querySelector<HTMLAnchorElement>("#cancel")!.href = back;
  const q = a.payload.quote;
  if (a.action_type !== "send_quote" || !q) throw new Error("only quotes can be edited here");
  if (a.status !== "pending") throw new Error(`this approval is already ${a.status}`);
  document.querySelector("#title")!.textContent = `Edit quote #${q.id}`;
  document.querySelector("#sub")!.textContent = `Approval #${a.id}${a.payload.enquiry_id ? ` · Enquiry #${a.payload.enquiry_id}` : ""}`;
  was.textContent = `Before editing: ${rupees(q.total_paise)}`;
  for (const l of q.lines) rows.push(row(l));
  list.replaceChildren(...rows.map((r) => r.li));
  list.removeAttribute("aria-busy");
  recalc();
}

load().catch((err) => {
  say(flash, `Cannot edit: ${(err as Error).message}`, "error");
  form.hidden = true;
});
