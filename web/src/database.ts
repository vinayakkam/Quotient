// Read-only database browser: pick a table, search every column, page through rows.
// Long JSON cells fold into a <details>. Nothing here can change data.

import "./theme.css";
import "./theme";
import "./shell";
import { api, el, rupees, say } from "./ui";

type TableInfo = { name: string; rows: number; columns: string[] };
type Page = { table: string; columns: string[]; rows: unknown[][]; total: number; limit: number; offset: number };

const PAGE = 50;
const flash = document.querySelector<HTMLParagraphElement>("#flash")!;
const tablesEl = document.querySelector<HTMLUListElement>("#tables")!;
const title = document.querySelector<HTMLHeadingElement>("#title")!;
const search = document.querySelector<HTMLInputElement>("#search")!;
const prev = document.querySelector<HTMLButtonElement>("#prev")!;
const next = document.querySelector<HTMLButtonElement>("#next")!;
const range = document.querySelector<HTMLSpanElement>("#range")!;
const head = document.querySelector<HTMLTableRowElement>("#head")!;
const rowsEl = document.querySelector<HTMLTableSectionElement>("#rows")!;

let table = new URLSearchParams(location.search).get("table") ?? "";
let offset = 0;

/// A cell: null in grey, paise also shown in rupees, JSON text folded when long.
function cell(column: string, value: unknown): HTMLTableCellElement {
  if (value === null || value === undefined) return el("td", "null", "null");
  if (typeof value === "number" && column.endsWith("_paise")) {
    return el("td", undefined, `${value} (${rupees(value)})`);
  }
  const text = String(value);
  if (column.endsWith("_json") && text.length > 60) {
    const td = el("td");
    const d = el("details");
    d.append(el("summary", "meta", `${text.slice(0, 60)}…`));
    let pretty = text;
    try {
      pretty = JSON.stringify(JSON.parse(text), null, 2);
    } catch {
      // Not JSON after all: show it as stored.
    }
    d.append(el("pre", undefined, pretty));
    td.append(d);
    return td;
  }
  return el("td", undefined, text);
}

async function loadRows() {
  if (!table) return;
  const params = new URLSearchParams({ limit: String(PAGE), offset: String(offset) });
  if (search.value.trim()) params.set("q", search.value.trim());
  try {
    const page = await api<Page>(`/api/db/${encodeURIComponent(table)}?${params}`);
    title.textContent = page.table;
    head.replaceChildren(...page.columns.map((c) => {
      const th = el("th", undefined, c);
      th.scope = "col";
      return th;
    }));
    rowsEl.replaceChildren(...page.rows.map((r) => {
      const tr = el("tr");
      tr.append(...r.map((v, i) => cell(page.columns[i], v)));
      return tr;
    }));
    const end = Math.min(page.offset + page.rows.length, page.total);
    range.textContent = page.total ? `${page.offset + 1}–${end} of ${page.total}` : "No rows";
    prev.disabled = page.offset === 0;
    next.disabled = end >= page.total;
  } catch (e) {
    say(flash, (e as Error).message, "error");
  }
}

function choose(name: string) {
  table = name;
  offset = 0;
  history.replaceState(null, "", `?table=${encodeURIComponent(name)}`);
  for (const b of tablesEl.querySelectorAll("button")) b.setAttribute("aria-current", String(b.dataset.table === name));
  loadRows();
}

async function loadTables() {
  try {
    const list = await api<TableInfo[]>("/api/db");
    tablesEl.replaceChildren(...list.map((t) => {
      const li = el("li");
      const b = el("button");
      b.type = "button";
      b.dataset.table = t.name;
      b.append(el("span", undefined, t.name), el("span", "meta", String(t.rows)));
      b.addEventListener("click", () => choose(t.name));
      li.append(b);
      return li;
    }));
    choose(list.some((t) => t.name === table) ? table : list[0]?.name ?? "");
  } catch (e) {
    say(flash, `Cannot load tables: ${(e as Error).message}`, "error");
  }
}

let timer: number | undefined;
search.addEventListener("input", () => {
  clearTimeout(timer);
  timer = window.setTimeout(() => {
    offset = 0;
    loadRows();
  }, 250);
});
prev.addEventListener("click", () => {
  offset = Math.max(0, offset - PAGE);
  loadRows();
});
next.addEventListener("click", () => {
  offset += PAGE;
  loadRows();
});

loadTables();
