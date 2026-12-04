// Customers (P2/T22): list with totals; detail with history, GSTIN and the customer chat
// link (create, copy, revoke). `?id=` opens one directly.

import "./theme.css";
import "./theme";
import "./shell";
import { ago, api, el, rupees, say } from "./ui";

type Stats = {
  id: number;
  name: string;
  phone: string | null;
  gstin: string | null;
  has_link: boolean;
  enquiries: number;
  orders: number;
  paid_paise: number;
  unpaid_paise: number;
  last_seen: string | null;
};
type Line = {
  enquiry_id: number;
  raw_text: string;
  enquiry_status: string;
  created_at: string;
  quote_id: number | null;
  total_paise: number | null;
  order_id: number | null;
  payment_status: string | null;
};

const flash = document.querySelector<HTMLParagraphElement>("#flash")!;
const listEl = document.querySelector<HTMLDivElement>("#list")!;
const countEl = document.querySelector<HTMLParagraphElement>("#count")!;
const detailEl = document.querySelector<HTMLElement>("#detail")!;
const split = document.querySelector<HTMLDivElement>("#split")!;
const filter = document.querySelector<HTMLInputElement>("#filter")!;
let all: Stats[] = [];
let openId: number | null = Number(new URLSearchParams(location.search).get("id")) || null;
/// A link made in this visit, shown until the page is left (the server never lists tokens).
const madeLinks = new Map<number, string>();

const ok = (t: string) => say(flash, t, "ok");
const fail = (t: string) => say(flash, t, "error");

function matches(c: Stats, q: string) {
  const digits = q.replace(/\D/g, "");
  return (
    c.name.toLowerCase().includes(q) ||
    (c.gstin ?? "").toLowerCase().includes(q) ||
    (digits.length >= 3 && (c.phone ?? "").replace(/\D/g, "").includes(digits))
  );
}

function renderList() {
  const q = filter.value.trim().toLowerCase();
  const shown = q ? all.filter((c) => matches(c, q)) : all;
  listEl.replaceChildren(
    ...(shown.length
      ? shown.map((c) => {
          const b = el("button", "row-card");
          b.type = "button";
          b.setAttribute("aria-current", String(c.id === openId));
          const top = el("div", "top");
          top.append(el("span", "who", c.name), c.unpaid_paise ? el("span", "badge strong", `${rupees(c.unpaid_paise)} due`) : el("span"));
          const meta = [c.phone ?? "No phone", `${c.enquiries} enquir${c.enquiries === 1 ? "y" : "ies"}`, `${c.orders} order${c.orders === 1 ? "" : "s"}`];
          if (c.last_seen) meta.push(`last ${ago(c.last_seen)}`);
          b.append(top, el("div", "meta", meta.join(" · ")));
          b.addEventListener("click", () => open(c.id));
          return b;
        })
      : [el("p", "empty", "No customers match.")]),
  );
  countEl.textContent = `${shown.length} of ${all.length} customers`;
}

async function loadList() {
  try {
    all = await api<Stats[]>("/api/customers/summary");
    renderList();
  } catch (e) {
    fail(`Cannot load customers: ${(e as Error).message}`);
  }
}

function fact(label: string, value: string) {
  const f = el("div", "fact");
  f.append(el("div", "meta", label), el("div", "v", value));
  return f;
}

function linkSection(c: Stats) {
  const wrap = el("div");
  wrap.append(el("h3", undefined, "Customer chat link"));
  wrap.append(
    el(
      "p",
      "meta",
      c.has_link
        ? "Active. Making a new link turns the old one off."
        : "None yet. The link lets this customer chat with you from their phone, and nothing else.",
    ),
  );
  const shown = el("div", "linkbox");
  const made = madeLinks.get(c.id);
  shown.textContent = made ?? "";
  shown.hidden = !made;
  const row = el("div", "inline");
  const make = el("button", "primary", c.has_link ? "Make a new link" : "Create link");
  make.type = "button";
  make.addEventListener("click", async () => {
    try {
      const r = await api<{ path: string; url: string | null }>(`/api/customers/${c.id}/link`, { method: "POST" });
      const url = r.url ?? `${location.origin}${r.path}`;
      madeLinks.set(c.id, url);
      await navigator.clipboard?.writeText(url).catch(() => undefined);
      ok(`New link for ${c.name}, copied. Send it to them.`);
      await loadList();
      await open(c.id);
    } catch (e) {
      fail(`No link: ${(e as Error).message}`);
    }
  });
  row.append(make);
  if (c.has_link) {
    const revoke = el("button", undefined, "Turn link off");
    revoke.type = "button";
    revoke.addEventListener("click", async () => {
      if (!window.confirm(`Turn off ${c.name}'s chat link? Their saved link stops working.`)) return;
      try {
        // 204 has no body; api() reads that as success.
        await api(`/api/customers/${c.id}/link`, { method: "DELETE" });
        madeLinks.delete(c.id);
        ok(`${c.name}'s link is off.`);
        await loadList();
        await open(c.id);
      } catch (e) {
        fail(`Not turned off: ${(e as Error).message}`);
      }
    });
    row.append(revoke);
  }
  wrap.append(row, shown);
  return wrap;
}

function gstinSection(c: Stats) {
  const wrap = el("div");
  wrap.append(el("h3", undefined, "GSTIN"), el("p", "meta", "For business customers. Printed on their quotes."));
  const row = el("div", "inline");
  const input = el("input");
  input.value = c.gstin ?? "";
  input.placeholder = "15-character GSTIN, e.g. 27AAPFU0939F1ZV";
  input.setAttribute("aria-label", `GSTIN for ${c.name}`);
  input.maxLength = 15;
  const save = el("button", undefined, "Save GSTIN");
  save.type = "button";
  save.addEventListener("click", async () => {
    try {
      await api(`/api/customers/${c.id}/gstin`, { method: "PUT", body: JSON.stringify({ gstin: input.value.trim().toUpperCase() }) });
      input.removeAttribute("aria-invalid");
      ok(input.value.trim() ? `GSTIN saved for ${c.name}.` : `GSTIN removed for ${c.name}.`);
      await loadList();
    } catch (e) {
      input.setAttribute("aria-invalid", "true");
      fail(`GSTIN not saved: ${(e as Error).message}`);
    }
  });
  row.append(input, save);
  wrap.append(row);
  return wrap;
}

async function open(id: number) {
  openId = id;
  history.replaceState(null, "", `?id=${id}`);
  split.classList.add("has-detail");
  renderList();
  const c = all.find((x) => x.id === id);
  if (!c) {
    detailEl.replaceChildren(el("p", "error", `Customer ${id} not found.`));
    return;
  }
  detailEl.replaceChildren(el("p", "loading", "Loading…"));
  try {
    const lines = await api<Line[]>(`/api/customers/${id}/history`);
    const back = el("button", "ghost", "← All customers");
    back.type = "button";
    back.addEventListener("click", () => {
      openId = null;
      history.replaceState(null, "", location.pathname);
      split.classList.remove("has-detail");
      renderList();
    });
    const h = el("h2", undefined, c.name);
    h.id = "detail-h";
    const facts = el("div", "facts");
    facts.append(fact("Paid", rupees(c.paid_paise)), fact("Unpaid", rupees(c.unpaid_paise)), fact("Orders", String(c.orders)));
    const hist = el("ol", "history");
    for (const l of lines) {
      const li = el("li");
      const a = el("a", undefined, `Enquiry #${l.enquiry_id}`);
      a.href = `/enquiries.html?id=${l.enquiry_id}`;
      const bits = [l.enquiry_status, ago(l.created_at)];
      if (l.total_paise !== null) bits.push(`Quote #${l.quote_id} ${rupees(l.total_paise)}`);
      if (l.order_id) bits.push(`Order #${l.order_id} ${l.payment_status}`);
      li.append(a, el("div", "meta", bits.join(" · ")), el("div", undefined, l.raw_text));
      hist.append(li);
    }
    detailEl.replaceChildren(
      back,
      h,
      el("p", "meta", [c.phone ?? "No phone", c.gstin ? `GSTIN ${c.gstin}` : ""].filter(Boolean).join(" · ")),
      facts,
      linkSection(c),
      gstinSection(c),
      el("h3", undefined, "History"),
      lines.length ? hist : el("p", "empty", "No enquiries yet."),
    );
  } catch (e) {
    detailEl.replaceChildren(el("p", "error", `Cannot open ${c.name}: ${(e as Error).message}`));
  }
}

filter.addEventListener("input", renderList);
loadList().then(() => {
  if (openId) open(openId);
});
