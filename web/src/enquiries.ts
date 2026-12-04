// Enquiries (P2/T20): every customer request, filtered by status, with a detail view
// (message, parsed items, quotes with PDF, history) and Retry for failed ones.
// `?id=` opens one enquiry directly (search links here).

import "./theme.css";
import "./theme";
import "./shell";
import { newEnquiryButton } from "./new-enquiry";
import { ago, api, el, rupees, say } from "./ui";

type Row = {
  id: number;
  customer: string;
  raw_text: string;
  status: string;
  created_at: string;
  quotes: number;
  latest_quote_total_paise: number | null;
  latest_quote_status: string | null;
};
type Item = { description?: string; quantity?: number; unit?: string };
type Quote = { id: number; status: string; total_paise: number; lines: { name: string; qty: number }[] };
type Detail = { id: number; customer_id: number; raw_text: string; status: string; parsed: { items?: Item[]; clarification?: string } | null; quotes: Quote[] };
type Entry = { actor: string; action: string; created_at: string };

/// Status words; "Needs you" is the one that asks the owner to act (filled badge).
const STATUS: Record<string, string> = {
  new: "New",
  parsed: "Understood",
  clarifying: "Asking customer",
  quoted: "Quoted",
  closed: "Closed",
  failed: "Needs you",
};

const flash = document.querySelector<HTMLParagraphElement>("#flash")!;
// The owner types in a phone call or walk-in from here (P2/T27).
document.querySelector("h1")?.after(newEnquiryButton(() => loadList()));
const listEl = document.querySelector<HTMLDivElement>("#list")!;
const countEl = document.querySelector<HTMLParagraphElement>("#count")!;
const detailEl = document.querySelector<HTMLElement>("#detail")!;
const split = document.querySelector<HTMLDivElement>("#split")!;
const tabs = [...document.querySelectorAll<HTMLButtonElement>('[role="tab"][data-status]')];
const params = new URLSearchParams(location.search);
let status = params.get("status") ?? "";
let openId: number | null = params.get("id") ? Number(params.get("id")) : null;

function badge(s: string) {
  return el("span", s === "failed" ? "badge strong" : "badge", STATUS[s] ?? s);
}

function setUrl() {
  const p = new URLSearchParams();
  if (status) p.set("status", status);
  if (openId) p.set("id", String(openId));
  history.replaceState(null, "", p.toString() ? `?${p}` : location.pathname);
}

function row(r: Row) {
  const b = el("button", "row-card");
  b.type = "button";
  b.setAttribute("aria-current", String(r.id === openId));
  const top = el("div", "top");
  top.append(el("span", "who", `${r.customer} · Enquiry #${r.id}`), badge(r.status));
  const meta = [ago(r.created_at), r.quotes ? `${r.quotes} quote${r.quotes === 1 ? "" : "s"}` : ""];
  if (r.latest_quote_total_paise !== null) meta.push(rupees(r.latest_quote_total_paise));
  b.append(top, el("div", "text", r.raw_text), el("div", "meta", meta.filter(Boolean).join(" · ")));
  b.addEventListener("click", () => open(r.id));
  return b;
}

async function loadList() {
  const p = new URLSearchParams({ limit: "200" });
  if (status) p.set("status", status);
  try {
    const rows = await api<Row[]>(`/api/enquiries?${p}`);
    listEl.replaceChildren(...(rows.length ? rows.map(row) : [el("p", "empty", "No enquiries here.")]));
    countEl.textContent = `${rows.length} enquir${rows.length === 1 ? "y" : "ies"}`;
  } catch (e) {
    say(flash, `Cannot load enquiries: ${(e as Error).message}`, "error");
  }
}

function words(action: string) {
  return action.replace(/[._]/g, " ");
}

async function open(id: number) {
  openId = id;
  setUrl();
  split.classList.add("has-detail");
  for (const b of listEl.querySelectorAll<HTMLButtonElement>(".row-card")) b.setAttribute("aria-current", "false");
  detailEl.replaceChildren(el("p", "loading", "Loading…"));
  try {
    const [d, log] = await Promise.all([api<Detail>(`/api/enquiries/${id}`), api<Entry[]>(`/api/enquiries/${id}/history`)]);
    const close = el("button", "ghost", "← All enquiries");
    close.type = "button";
    close.addEventListener("click", () => {
      openId = null;
      setUrl();
      split.classList.remove("has-detail");
      loadList();
    });
    const h = el("h2", undefined, `Enquiry #${d.id} `);
    h.id = "detail-h";
    h.append(badge(d.status));
    const parts: HTMLElement[] = [close, h, el("div", "message", d.raw_text)];

    if (d.status === "failed") {
      const retry = el("button", "primary", "Retry with the assistant");
      retry.type = "button";
      retry.addEventListener("click", async () => {
        retry.disabled = true;
        try {
          await api(`/api/enquiries/${id}/retry`, { method: "POST" });
          say(flash, `Enquiry #${id} retried.`, "ok");
        } catch (e) {
          say(flash, `Retry failed: ${(e as Error).message}`, "error");
        }
        await Promise.all([open(id), loadList()]);
      });
      parts.push(el("p", "meta", "The assistant could not finish this one. Retry, or answer the customer yourself."), retry);
    }

    const items = d.parsed?.items ?? [];
    parts.push(el("h3", undefined, "What they asked for"));
    if (d.parsed?.clarification) parts.push(el("p", undefined, `Question to customer: ${d.parsed.clarification}`));
    if (items.length) {
      const ul = el("ul");
      for (const i of items) ul.append(el("li", undefined, `${i.quantity ?? "?"} ${i.unit ?? ""} ${i.description ?? ""}`.replace(/\s+/g, " ").trim()));
      parts.push(ul);
    } else if (!d.parsed?.clarification) {
      parts.push(el("p", "empty", "Not understood yet."));
    }

    parts.push(el("h3", undefined, "Quotes"));
    if (d.quotes.length) {
      for (const q of [...d.quotes].reverse()) {
        const line = el("div", "row-card");
        const top = el("div", "top");
        top.append(el("span", "who", `Quote #${q.id} · ${rupees(q.total_paise)}`), el("span", "badge", q.status.replace("_", " ")));
        const pdf = el("a", undefined, "PDF");
        pdf.href = `/api/quotes/${q.id}/pdf`;
        pdf.target = "_blank";
        pdf.rel = "noopener";
        const summary = el("div", "meta", `${q.lines.map((l) => `${l.qty} × ${l.name}`).join(", ")} · `);
        summary.append(pdf);
        line.append(top, summary);
        parts.push(line);
      }
    } else {
      parts.push(el("p", "empty", "No quote yet."));
    }

    parts.push(el("h3", undefined, "History"));
    const ol = el("ol", "timeline");
    for (const e of log) {
      const li = el("li");
      li.append(el("span", undefined, `${e.actor}: ${words(e.action)}`), el("span", "meta", ago(e.created_at)));
      ol.append(li);
    }
    parts.push(log.length ? ol : el("p", "empty", "Nothing recorded."));
    detailEl.replaceChildren(...parts);
    await loadList();
  } catch (e) {
    detailEl.replaceChildren(el("p", "error", `Cannot open enquiry #${id}: ${(e as Error).message}`));
  }
}

function select(next: string) {
  status = next;
  for (const t of tabs) t.setAttribute("aria-selected", String(t.dataset.status === next));
  setUrl();
  loadList();
}

for (const t of tabs) t.addEventListener("click", () => select(t.dataset.status ?? ""));
select(status);
if (openId) open(openId);
