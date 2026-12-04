// Import data page (P1/T41): make an import file with the assistant or open one, check
// it, import it, and export the shop's data. All text goes in through textContent.

import "./theme.css";
import "./theme";
import "./shell";
import { authFetch } from "./auth";
import { el, say } from "./ui";

type Product = { name: string; sku?: string | null; unit?: string; price: number; gst?: number; stock?: number | null; category?: string; hsn?: string | null };
type Customer = { name: string; phone?: string | null; gstin?: string | null };
type ImportFile = { products: Product[]; customers: Customer[] };
type Row = { row: number; name: string; action: "created" | "updated" | "unchanged" | "failed"; sku?: string; error?: string };
type Result = { summary: Record<string, number>; report: { products: Row[]; customers: Row[] } };

const flash = document.querySelector<HTMLParagraphElement>("#flash")!;
const source = document.querySelector<HTMLTextAreaElement>("#source")!;
const convertBtn = document.querySelector<HTMLButtonElement>("#convert")!;
const check = document.querySelector<HTMLElement>("#check")!;
const preview = document.querySelector<HTMLDivElement>("#preview")!;
const importStep = document.querySelector<HTMLElement>("#import-step")!;
const importBtn = document.querySelector<HTMLButtonElement>("#import")!;
const report = document.querySelector<HTMLDivElement>("#report")!;

let current: ImportFile | null = null;

const INR = new Intl.NumberFormat("en-IN", { style: "currency", currency: "INR" });

async function json<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await authFetch(path, { headers: { "content-type": "application/json" }, ...init });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(data.error ?? `HTTP ${res.status}`);
  return data as T;
}

function table(headers: string[], rows: (string | number)[][]): HTMLElement {
  const wrap = el("div", "table-wrap");
  const t = el("table");
  const head = el("tr");
  for (const h of headers) head.append(el("th", "", h));
  t.append(head);
  for (const r of rows) {
    const tr = el("tr");
    for (const c of r) tr.append(el("td", typeof c === "number" ? "num" : "", String(c)));
    t.append(tr);
  }
  wrap.append(t);
  return wrap;
}

/// Accept only the import shape; anything else is reported, not shown.
function asImportFile(v: unknown): ImportFile {
  const o = (v ?? {}) as Record<string, unknown>;
  const products = Array.isArray(o.products) ? (o.products as Product[]) : [];
  const customers = Array.isArray(o.customers) ? (o.customers as Customer[]) : [];
  if (!products.length && !customers.length) throw new Error("no products or customers found in this file");
  for (const [i, p] of products.entries()) {
    if (typeof p?.name !== "string" || typeof p?.price !== "number") throw new Error(`product ${i + 1} needs a name and a price`);
  }
  return { products, customers };
}

function show(file: ImportFile) {
  current = file;
  const parts: HTMLElement[] = [];
  if (file.products.length) {
    parts.push(el("h3", "", `Products (${file.products.length})`));
    parts.push(
      table(
        ["Name", "SKU", "Unit", "Price", "GST", "Stock", "Category"],
        file.products.map((p) => [p.name, p.sku || "automatic", p.unit || "pcs", INR.format(p.price), `${p.gst ?? 18}%`, p.stock ?? "", p.category || "general"]),
      ),
    );
  }
  if (file.customers.length) {
    parts.push(el("h3", "", `Customers (${file.customers.length})`));
    parts.push(table(["Name", "Phone", "GSTIN"], file.customers.map((c) => [c.name, c.phone || "", c.gstin || ""])));
  }
  preview.replaceChildren(...parts);
  check.hidden = false;
  importStep.hidden = false;
  report.replaceChildren();
  check.scrollIntoView({ behavior: "smooth", block: "start" });
}

convertBtn.addEventListener("click", async () => {
  if (!source.value.trim()) {
    say(flash, "Paste some data first.", "error");
    return;
  }
  convertBtn.disabled = true;
  say(flash, "The assistant is reading your data...", "ok");
  try {
    const { file } = await json<{ file: ImportFile }>("/api/data/convert", { method: "POST", body: JSON.stringify({ text: source.value }) });
    say(flash, `Found ${file.products.length} products and ${file.customers.length} customers. Check them below.`, "ok");
    show(asImportFile(file));
  } catch (err) {
    say(flash, (err as Error).message, "error");
  } finally {
    convertBtn.disabled = false;
  }
});

const sourceFile = document.querySelector<HTMLInputElement>("#source-file")!;
const pick = document.querySelector<HTMLElement>("#source-pick")!;
pick.addEventListener("click", () => sourceFile.click());
pick.addEventListener("keydown", (e) => {
  if (e.key === "Enter" || e.key === " ") {
    e.preventDefault();
    sourceFile.click();
  }
});
sourceFile.addEventListener("change", async () => {
  const f = sourceFile.files?.[0];
  if (f) source.value = await f.text();
  sourceFile.value = "";
});

document.querySelector<HTMLInputElement>("#json-file")!.addEventListener("change", async (e) => {
  const input = e.target as HTMLInputElement;
  const f = input.files?.[0];
  input.value = "";
  if (!f) return;
  try {
    show(asImportFile(JSON.parse(await f.text())));
    say(flash, `Opened ${f.name}.`, "ok");
  } catch (err) {
    say(flash, `Cannot read ${f.name}: ${(err as Error).message}`, "error");
  }
});

function download(name: string, text: string) {
  const a = el("a");
  a.href = URL.createObjectURL(new Blob([text], { type: "application/json" }));
  a.download = name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 1000);
}

document.querySelector("#download")!.addEventListener("click", () => {
  if (current) download("quotient-import.json", JSON.stringify(current, null, 2));
});

importBtn.addEventListener("click", async () => {
  if (!current) return;
  importBtn.disabled = true;
  say(flash, "Importing...", "ok");
  try {
    const r = await json<Result>("/api/data/import", { method: "POST", body: JSON.stringify(current) });
    const s = r.summary;
    say(flash, `Done: ${s.created} added, ${s.updated} updated, ${s.unchanged} unchanged, ${s.failed} failed.`, s.failed ? "error" : "ok");
    const badges = el("div", "summary");
    for (const [k, v] of Object.entries(s)) badges.append(el("span", k === "failed" && v ? "badge strong" : "badge", `${v} ${k}`));
    const rows = [...r.report.products.map((x) => ({ ...x, kind: "Product" })), ...r.report.customers.map((x) => ({ ...x, kind: "Customer" }))];
    const t = table(
      ["Type", "Row", "Name", "Result"],
      rows.map((x) => [x.kind, x.row, x.name, x.action === "failed" ? `Failed: ${x.error ?? ""}` : x.action + (x.sku ? ` (${x.sku})` : "")]),
    );
    t.querySelectorAll("tr").forEach((tr, i) => {
      if (i > 0 && rows[i - 1].action === "failed") tr.classList.add("failed");
    });
    report.replaceChildren(badges, t);
  } catch (err) {
    say(flash, (err as Error).message, "error");
  } finally {
    importBtn.disabled = false;
  }
});

document.querySelector("#export")!.addEventListener("click", async () => {
  const res = await authFetch("/api/data/export");
  if (!res.ok) {
    say(flash, `Export failed: HTTP ${res.status}`, "error");
    return;
  }
  download("quotient-data.json", await res.text());
});
