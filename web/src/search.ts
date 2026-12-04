// Global search (P2/T26) for the shell's top bar: one box over enquiries, orders,
// customers and products (GET /api/search). ARIA combobox: results drop down grouped by
// kind; arrow keys move, Enter opens, Escape closes. "/" or Ctrl/Cmd+K focuses it.

import { api } from "./ui";

type Hit = { kind: "enquiry" | "order" | "customer" | "product"; id: number; title: string; subtitle: string };
type Results = { query: string; enquiries: Hit[]; orders: Hit[]; customers: Hit[]; products: Hit[] };

const GROUPS: [keyof Omit<Results, "query">, string][] = [
  ["enquiries", "Enquiries"],
  ["orders", "Orders"],
  ["customers", "Customers"],
  ["products", "Products"],
];

/// Where a hit opens.
export function hrefFor(h: Hit): string {
  switch (h.kind) {
    case "enquiry":
      return `/enquiries.html?id=${h.id}`;
    case "order":
      return `/orders.html?id=${h.id}`;
    case "customer":
      return `/customers.html?id=${h.id}`;
    case "product":
      return `/catalog.html?q=${encodeURIComponent(h.title)}`;
  }
}

function node<K extends keyof HTMLElementTagNameMap>(tag: K, cls?: string, text?: string) {
  const n = document.createElement(tag);
  if (cls) n.className = cls;
  if (text !== undefined) n.textContent = text;
  return n;
}

export function attachSearch(input: HTMLInputElement) {
  const box = input.closest<HTMLElement>(".search") ?? input.parentElement!;
  const list = node("div", "search-results");
  list.id = "global-search-results";
  list.setAttribute("role", "listbox");
  list.setAttribute("aria-label", "Search results");
  list.hidden = true;
  box.append(list);
  input.setAttribute("role", "combobox");
  input.setAttribute("aria-autocomplete", "list");
  input.setAttribute("aria-controls", list.id);
  input.setAttribute("aria-expanded", "false");
  input.autocomplete = "off";

  let options: HTMLAnchorElement[] = [];
  let active = -1;
  let timer: number | undefined;
  /// Only the newest request may draw; an older, slower answer is dropped.
  let seq = 0;

  const close = () => {
    list.hidden = true;
    input.setAttribute("aria-expanded", "false");
    input.removeAttribute("aria-activedescendant");
    active = -1;
  };
  const open = () => {
    list.hidden = false;
    input.setAttribute("aria-expanded", "true");
  };
  const highlight = (i: number) => {
    options.forEach((o, j) => o.setAttribute("aria-selected", String(j === i)));
    active = i;
    if (i >= 0) {
      input.setAttribute("aria-activedescendant", options[i].id);
      options[i].scrollIntoView({ block: "nearest" });
    } else input.removeAttribute("aria-activedescendant");
  };

  const draw = (r: Results) => {
    options = [];
    const parts: HTMLElement[] = [];
    for (const [key, label] of GROUPS) {
      const hits = r[key];
      if (!hits.length) continue;
      const group = node("div", "search-group");
      group.setAttribute("role", "group");
      const head = node("div", "search-group-label", label);
      head.id = `gs-${key}`;
      group.setAttribute("aria-labelledby", head.id);
      group.append(head);
      for (const h of hits) {
        const a = node("a", "search-hit");
        a.href = hrefFor(h);
        a.id = `gs-${h.kind}-${h.id}`;
        a.setAttribute("role", "option");
        a.setAttribute("aria-selected", "false");
        a.tabIndex = -1;
        a.append(node("span", "search-hit-title", h.title), node("span", "search-hit-sub", h.subtitle));
        // Keep focus in the input on mouse down so the click lands before blur closes.
        a.addEventListener("mousedown", (e) => e.preventDefault());
        group.append(a);
        options.push(a);
      }
      parts.push(group);
    }
    if (!parts.length) parts.push(node("p", "search-empty", `Nothing matches “${r.query}”.`));
    list.replaceChildren(...parts);
    highlight(-1);
    open();
  };

  const run = async () => {
    const q = input.value.trim();
    const mine = ++seq;
    if (!q) {
      close();
      return;
    }
    try {
      const r = await api<Results>(`/api/search?${new URLSearchParams({ q, limit: "5" })}`);
      if (mine === seq) draw(r);
    } catch (e) {
      if (mine !== seq) return;
      list.replaceChildren(node("p", "search-empty", `Search failed: ${(e as Error).message}`));
      open();
    }
  };

  input.addEventListener("input", () => {
    window.clearTimeout(timer);
    timer = window.setTimeout(run, 180);
  });
  input.addEventListener("focus", () => {
    if (input.value.trim() && list.childElementCount) open();
  });
  input.addEventListener("blur", () => window.setTimeout(close, 120));
  input.addEventListener("keydown", (e) => {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      if (list.hidden) {
        if (input.value.trim()) open();
        return;
      }
      e.preventDefault();
      if (!options.length) return;
      const step = e.key === "ArrowDown" ? 1 : -1;
      highlight((active + step + options.length) % options.length);
    } else if (e.key === "Enter") {
      const target = options[active] ?? (options.length ? options[0] : null);
      if (target && !list.hidden) {
        e.preventDefault();
        location.href = target.href;
      }
    } else if (e.key === "Escape") {
      if (!list.hidden) {
        e.preventDefault();
        close();
      } else input.value = "";
    }
  });

  document.addEventListener("keydown", (e) => {
    const t = e.target as HTMLElement | null;
    const typing = t && (t.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(t.tagName));
    if ((e.key === "k" && (e.ctrlKey || e.metaKey)) || (e.key === "/" && !typing)) {
      e.preventDefault();
      input.focus();
      input.select();
    }
  });
}
