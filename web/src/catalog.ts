// Catalog page (docs/ui.md): products with stock filter tabs, search and category
// filter; edit name, price, GST, HSN, unit and category; restock; stock count; add a
// product; GST for a whole category. Stock status is shown in words, never colour alone.

import "./theme.css";
import "./theme";
import "./shell";
import { authFetch } from "./auth";
import { shrink, thumb } from "./product-art";
import { api, el, input, percentToBps, rupees, rupeesToPaise, say } from "./ui";

type Product = {
  id: number;
  name: string;
  sku: string;
  unit: string;
  price_paise: number;
  gst_rate_bps: number;
  stock_qty: number;
  category: string;
  hsn: string | null;
};

type StockFilter = "all" | "low" | "out";

const LOW_STOCK = 10;
const flash = document.querySelector<HTMLParagraphElement>("#flash")!;
const tbody = document.querySelector<HTMLTableSectionElement>("#products")!;
const search = document.querySelector<HTMLInputElement>("#search")!;
const category = document.querySelector<HTMLSelectElement>("#category")!;
const countEl = document.querySelector<HTMLSpanElement>("#count")!;
const addForm = document.querySelector<HTMLFormElement>("#add")!;
const gstForm = document.querySelector<HTMLFormElement>("#gst")!;
const tabs = [...document.querySelectorAll<HTMLButtonElement>('[role="tab"][data-stock]')];
let stockFilter: StockFilter = "all";
/// product id -> photo version (updated_at); products without a photo are absent.
let photos = new Map<number, string>();

const ok = (t: string) => say(flash, t, "ok");
/// Errors also scroll into view: the message sits at the top, forms can be far below.
const fail = (t: string) => {
  say(flash, t, "error");
  flash.scrollIntoView({ block: "center", behavior: "smooth" });
};

/// A readable SKU from category and name: letters and digits only, words joined by "-",
/// at most 40 characters (the server's limit).
function makeSku(category: string, name: string): string {
  const words = (t: string) => t.toUpperCase().replace(/[^A-Z0-9]+/g, " ").trim().split(" ").filter(Boolean);
  const prefix = words(category)[0]?.slice(0, 3) ?? "ITM";
  return [prefix, ...words(name)].join("-").slice(0, 40).replace(/-+$/, "");
}

function gstInput(label: string, value = ""): HTMLInputElement {
  const i = input(label, value);
  i.setAttribute("list", "gst-slabs");
  i.inputMode = "decimal";
  return i;
}

function stockLevel(p: Product): StockFilter {
  if (p.stock_qty === 0) return "out";
  return p.stock_qty < LOW_STOCK ? "low" : "all";
}

/// Number plus a word: "Out of stock" filled (needs action), "Low" outlined.
function stockCell(p: Product) {
  const wrap = el("span", "stock");
  const level = stockLevel(p);
  wrap.append(el("span", "num", String(p.stock_qty)));
  if (level === "out") wrap.append(el("span", "badge strong", "Out of stock"));
  if (level === "low") wrap.append(el("span", "badge ok", "Low"));
  return wrap;
}

async function run(label: string, action: () => Promise<unknown>) {
  try {
    await action();
    ok(label);
    await load();
  } catch (e) {
    fail((e as Error).message);
  }
}

/// Replace the row's action cell with a small form; Cancel puts the row back.
function openForm(cell: HTMLTableCellElement, fields: HTMLElement[], submit: string, onSubmit: () => void) {
  const form = el("div", "row-form");
  const go = el("button", "primary", submit);
  const cancel = el("button", undefined, "Cancel");
  form.append(...fields, go, cancel);
  cell.replaceChildren(form);
  (fields[0] as HTMLInputElement | undefined)?.focus();
  go.addEventListener("click", onSubmit);
  cancel.addEventListener("click", () => load());
}

function row(p: Product): HTMLTableRowElement {
  const tr = el("tr");
  const nameCell = el("td");
  const nameText = el("div", "product-name");
  nameText.append(el("div", undefined, p.name), el("div", "meta", `${p.sku} · per ${p.unit}`));
  const named = el("div", "product");
  named.append(thumb(p, photos.get(p.id) ?? null), nameText);
  nameCell.append(named);
  const stock = el("td");
  stock.append(stockCell(p));
  const actions = el("td", "actions");
  const edit = el("button", undefined, "Edit");
  const restock = el("button", undefined, "Restock");
  const count = el("button", undefined, "Count");
  const photo = el("button", undefined, photos.has(p.id) ? "Photo" : "Add photo");
  photo.title = "Upload a PNG, JPEG or WebP photo; it is shrunk to 800 px first";
  actions.append(edit, " ", restock, " ", count, " ", photo);
  if (photos.has(p.id)) {
    const removePhoto = el("button", "ghost", "Remove photo");
    actions.append(" ", removePhoto);
    removePhoto.addEventListener("click", () =>
      run(`Removed the photo of ${p.sku}; it shows the generic picture again.`, async () => {
        const res = await authFetch(`/api/products/${p.id}/image`, { method: "DELETE" });
        if (!res.ok) throw new Error((await res.json().catch(() => ({}))).error ?? `HTTP ${res.status}`);
      }),
    );
  }
  photo.addEventListener("click", () => {
    const picker = el("input");
    picker.type = "file";
    picker.accept = "image/png,image/jpeg,image/webp";
    // On phones this offers the camera as well as the gallery.
    picker.addEventListener("change", () => {
      const file = picker.files?.[0];
      if (!file) return;
      run(`Photo saved for ${p.sku}.`, async () => {
        const body = await shrink(file);
        const res = await authFetch(`/api/products/${p.id}/image`, {
          method: "PUT",
          headers: { "content-type": body.type },
          body,
        });
        if (!res.ok) throw new Error((await res.json().catch(() => ({}))).error ?? `HTTP ${res.status}`);
      });
    });
    picker.click();
  });
  tr.append(
    nameCell,
    el("td", p.hsn ? undefined : "meta", p.hsn ?? "—"),
    el("td", undefined, p.category),
    el("td", "num", rupees(p.price_paise)),
    el("td", "num", `${p.gst_rate_bps / 100}%`),
    stock,
    actions,
  );
  // Labels for the phone card layout (CSS shows them only on narrow screens).
  const labels = ["Product", "HSN", "Category", "Price", "GST", "Stock", "Actions"];
  [...tr.children].forEach((td, i) => td.setAttribute("data-label", labels[i]));

  edit.addEventListener("click", () => {
    tr.classList.add("editing");
    const name = input("Name", p.name);
    name.classList.add("wide");
    const price = input("Price (₹)", (p.price_paise / 100).toFixed(2));
    price.inputMode = "decimal";
    const gst = gstInput("GST %", String(p.gst_rate_bps / 100));
    const hsn = input("HSN (4, 6 or 8 digits)", p.hsn ?? "");
    hsn.inputMode = "numeric";
    const unit = input("Unit", p.unit);
    const cat = input("Category", p.category);
    openForm(actions, [name, price, gst, hsn, unit, cat], "Save", () => {
      const body: Record<string, unknown> = {};
      if (name.value.trim() !== p.name) body.name = name.value;
      const paise = rupeesToPaise(price.value);
      if (Number.isNaN(paise)) return fail("Price must be a number in rupees.");
      if (paise !== p.price_paise) body.price_paise = paise;
      const bps = percentToBps(gst.value);
      if (Number.isNaN(bps)) return fail("GST must be a percentage, e.g. 18.");
      if (bps !== p.gst_rate_bps) body.gst_rate_bps = bps;
      if (unit.value.trim() !== p.unit) body.unit = unit.value;
      if (cat.value.trim().toLowerCase() !== p.category) body.category = cat.value;
      // "" removes the code.
      if (hsn.value.replace(/\s/g, "") !== (p.hsn ?? "")) body.hsn = hsn.value;
      if (!Object.keys(body).length) return load();
      run(`Saved ${p.sku}.`, () => api(`/api/products/${p.id}`, { method: "PATCH", body: JSON.stringify(body) }));
    });
  });

  restock.addEventListener("click", () => {
    tr.classList.add("editing");
    const qty = input("Quantity received", "", "number");
    qty.min = "1";
    const note = input("Note (optional)");
    note.classList.add("wide");
    openForm(actions, [qty, note], "Add stock", () => {
      const n = Number(qty.value);
      if (!Number.isInteger(n) || n < 1) return fail("Quantity must be a whole number, at least 1.");
      const body = { qty: n, note: note.value.trim() || undefined };
      run(`Added ${n} to ${p.sku}.`, () => api(`/api/products/${p.id}/restock`, { method: "POST", body: JSON.stringify(body) }));
    });
  });

  count.addEventListener("click", () => {
    tr.classList.add("editing");
    const qty = input("Counted stock", String(p.stock_qty), "number");
    qty.min = "0";
    const reason = input("Reason (required)");
    reason.classList.add("wide");
    openForm(actions, [qty, reason], "Set stock", () => {
      const n = Number(qty.value);
      if (!Number.isInteger(n) || n < 0) return fail("Stock must be a whole number, 0 or more.");
      if (!reason.value.trim()) return fail("Give a reason, e.g. physical count or damaged.");
      const body = { stock_qty: n, reason: reason.value };
      run(`Set ${p.sku} stock to ${n}.`, () => api(`/api/products/${p.id}/stock`, { method: "PUT", body: JSON.stringify(body) }));
    });
  });
  return tr;
}

async function load() {
  const params = new URLSearchParams();
  if (search.value.trim()) params.set("q", search.value.trim());
  if (category.value) params.set("category", category.value);
  try {
    const [list, images] = await Promise.all([
      api<Product[]>(`/api/products?${params}`),
      api<{ product_id: number; updated_at: string }[]>("/api/product-images").catch(() => []),
    ]);
    photos = new Map(images.map((i) => [i.product_id, i.updated_at]));
    if (!params.size) fillCategories(list);
    const shown = list.filter((p) => {
      const level = stockLevel(p);
      return stockFilter === "all" || level === stockFilter || (stockFilter === "low" && level === "out");
    });
    tbody.replaceChildren(...shown.map(row));
    if (!shown.length) {
      const empty = el("td", "meta", "No products match.");
      empty.colSpan = 7;
      const tr = el("tr");
      tr.append(empty);
      tbody.replaceChildren(tr);
    }
    const out = list.filter((p) => stockLevel(p) === "out").length;
    const low = list.filter((p) => stockLevel(p) === "low").length;
    countEl.textContent = `${shown.length} of ${list.length} products · ${out} out of stock · ${low} low`;
  } catch (e) {
    fail(`Cannot load products: ${(e as Error).message}`);
  }
}

/// Category dropdown from all products (unfiltered).
async function loadCategories() {
  fillCategories(await api<Product[]>("/api/products"));
}

function fillCategories(all: Product[]) {
  const cats = [...new Set(all.map((p) => p.category))].sort();
  const keep = category.value;
  category.replaceChildren(el("option", undefined, "All categories"), ...cats.map((c) => el("option", undefined, c)));
  (category.firstChild as HTMLOptionElement).value = "";
  category.value = cats.includes(keep) ? keep : "";
}

function buildAddForm() {
  const name = input("Name");
  name.classList.add("wide");
  const sku = input("SKU (blank = automatic)");
  const unit = input("Unit, e.g. pcs");
  const price = input("Price (₹)");
  price.inputMode = "decimal";
  const gst = gstInput("GST %", "18");
  const stock = input("Opening stock", "0", "number");
  const cat = input("Category");
  const hsn = input("HSN (optional)");
  hsn.inputMode = "numeric";
  const add = el("button", "primary", "Add product");
  add.type = "submit";
  addForm.append(name, sku, unit, price, gst, hsn, stock, cat, add);
  addForm.addEventListener("submit", (e) => {
    e.preventDefault();
    // SKU left blank: make one from the category and name, e.g. PIP-PVC-PIPE-3-INCH-3-M.
    if (!sku.value.trim()) sku.value = makeSku(cat.value, name.value);
    const body = {
      name: name.value,
      sku: sku.value,
      unit: unit.value,
      price_paise: rupeesToPaise(price.value),
      gst_rate_bps: percentToBps(gst.value),
      stock_qty: Number(stock.value || 0),
      category: cat.value,
      hsn: hsn.value.trim() || undefined,
    };
    if (Number.isNaN(body.price_paise) || Number.isNaN(body.gst_rate_bps)) return fail("Price and GST must be numbers.");
    run(`Added ${sku.value.toUpperCase()}.`, async () => {
      await api("/api/products", { method: "POST", body: JSON.stringify(body) });
      addForm.reset();
      gst.value = "18";
      stock.value = "0";
      // Unfiltered, run()'s reload refreshes the categories itself.
      if (search.value.trim() || category.value) await loadCategories();
    });
  });
}

function buildGstForm() {
  const cat = input("Category");
  const gst = gstInput("GST %");
  const go = el("button", "primary", "Set GST");
  go.type = "submit";
  gstForm.append(cat, gst, go);
  gstForm.addEventListener("submit", (e) => {
    e.preventDefault();
    const bps = percentToBps(gst.value);
    if (!cat.value.trim() || Number.isNaN(bps)) return fail("Give a category and a GST percentage.");
    const path = `/api/categories/${encodeURIComponent(cat.value.trim())}/gst`;
    run(`GST for ${cat.value.trim().toLowerCase()} set to ${bps / 100}%.`, () =>
      api(path, { method: "PUT", body: JSON.stringify({ gst_rate_bps: bps }) }),
    );
  });
}

let timer: number | undefined;
search.addEventListener("input", () => {
  clearTimeout(timer);
  timer = window.setTimeout(load, 250);
});
category.addEventListener("change", load);
for (const tab of tabs) {
  tab.addEventListener("click", () => {
    stockFilter = tab.dataset.stock as StockFilter;
    for (const t of tabs) t.setAttribute("aria-selected", String(t === tab));
    load();
  });
}

buildAddForm();
buildGstForm();
// `?q=` from the global search opens the catalog already filtered to that product.
search.value = new URLSearchParams(location.search).get("q") ?? "";
load();
