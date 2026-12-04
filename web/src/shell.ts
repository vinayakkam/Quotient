// App shell (docs/ui.md §1): sidebar on desktop, bottom tab bar on phones, top bar with
// search, notifications and theme toggle. Importing this module replaces the page's old
// <nav aria-label="Pages"> and moves the page content into <main>.
//
// #global-search is wired by search.ts (P2/T26); #notify-count by notify.ts (P1/T31).

import "./shell.css";
import { logout, requireLogin } from "./auth";
import { askPermissionOnce, startNotifications } from "./notify";
import { installButton } from "./pwa";
import { attachSearch } from "./search";
import { cycleTheme, savedTheme, type Theme } from "./theme";

type Link = { label: string; href: string; icon: keyof typeof ICONS };

// Line icons, 24x24 grid, drawn with currentColor.
const ICONS = {
  home: "M3 11l9-7 9 7v9a1 1 0 0 1-1 1h-5v-6H9v6H4a1 1 0 0 1-1-1z",
  approvals: "M9 11l3 3 8-8M20 12v7a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h9",
  chat: "M21 12a8 8 0 0 1-11.6 7.1L4 21l1.9-5.4A8 8 0 1 1 21 12z",
  inbox: "M22 12h-6l-2 3h-4l-2-3H2M5.5 5h13L22 12v6a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-6z",
  people: "M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2M9 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8zM22 21v-2a4 4 0 0 0-3-3.9M16 3.1a4 4 0 0 1 0 7.8",
  orders: "M6 2h12l2 4v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6zM4 6h16M9 10a3 3 0 0 0 6 0",
  inventory: "M21 8l-9-5-9 5v8l9 5 9-5zM3 8l9 5 9-5M12 13v8",
  metrics: "M4 20V10M10 20V4M16 20v-7M22 20H2",
  audit: "M12 8v4l3 2M3 12a9 9 0 1 0 3-6.7L3 8M3 3v5h5",
  database: "M4 6c0-1.7 3.6-3 8-3s8 1.3 8 3-3.6 3-8 3-8-1.3-8-3zM4 6v12c0 1.7 3.6 3 8 3s8-1.3 8-3V6M4 12c0 1.7 3.6 3 8 3s8-1.3 8-3",
  settings: "M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-2.9 1.2V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-2.9-1.2l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1A1.7 1.7 0 0 0 3 15.1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.2-2.9l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1A1.7 1.7 0 0 0 9 4.6V4.5a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 2.9 1.2l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0 1.2 2.9h.1a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z",
  bell: "M18 8a6 6 0 0 0-12 0c0 7-3 9-3 9h18s-3-2-3-9M13.7 21a2 2 0 0 1-3.4 0",
  search: "M11 19a8 8 0 1 0 0-16 8 8 0 0 0 0 16zM21 21l-4.3-4.3",
  more: "M5 12h.01M12 12h.01M19 12h.01",
  sun: "M12 17a5 5 0 1 0 0-10 5 5 0 0 0 0 10zM12 1v2M12 21v2M4.2 4.2l1.4 1.4M18.4 18.4l1.4 1.4M1 12h2M21 12h2M4.2 19.8l1.4-1.4M18.4 5.6l1.4-1.4",
  moon: "M21 12.8A9 9 0 1 1 11.2 3 7 7 0 0 0 21 12.8z",
  system: "M3 4h18v12H3zM8 20h8M12 16v4",
  send: "M22 2L11 13M22 2l-7 20-4-9-9-4z",
  mic: "M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3zM19 10v2a7 7 0 0 1-14 0v-2M12 19v3M8 22h8",
  stop: "M6 6h12v12H6z",
  upload: "M12 16V4M7 9l5-5 5 5M4 16v4h16v-4",
  store: "M3 9l1.5-5h15L21 9M3 9h18v11H3zM3 9a3 3 0 0 0 6 0 3 3 0 0 0 6 0 3 3 0 0 0 6 0M9 20v-6h6v6",
  sparkle: "M12 3l2 5 5 2-5 2-2 5-2-5-5-2 5-2zM19 15l.8 2 2 .8-2 .8-.8 2-.8-2-2-.8 2-.8z",
  rupee: "M6 4h12M6 8h12M6 4h4a4 4 0 0 1 0 8H6l8 8",
  globe: "M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18zM3 12h18M12 3a14 14 0 0 1 0 18M12 3a14 14 0 0 0 0 18",
  back: "M19 12H5M12 19l-7-7 7-7",
  key: "M15 7a4 4 0 1 1-3.9 5H3v3h3v3h3v-3h2.1A4 4 0 0 1 15 7zM16 10h.01",
} as const;

const GROUPS: { title: string; links: Link[] }[] = [
  {
    title: "Main",
    links: [
      { label: "Dashboard", href: "/dashboard.html", icon: "home" },
      { label: "Approvals", href: "/approvals.html", icon: "approvals" },
      { label: "Enquiries", href: "/enquiries.html", icon: "inbox" },
      { label: "Orders", href: "/orders.html", icon: "orders" },
      { label: "Customers", href: "/customers.html", icon: "people" },
      { label: "Chat", href: "/chat.html", icon: "chat" },
      { label: "Catalog", href: "/catalog.html", icon: "inventory" },
    ],
  },
  {
    title: "Insights",
    links: [
      { label: "Metrics", href: "/metrics.html", icon: "metrics" },
      { label: "Audit log", href: "/audit.html", icon: "audit" },
    ],
  },
  {
    title: "System",
    links: [
      { label: "Database", href: "/database.html", icon: "database" },
      { label: "Import data", href: "/data.html", icon: "upload" },
      { label: "Settings", href: "/", icon: "settings" },
    ],
  },
];

// Phone tab bar: four main pages, the rest under More.
const TABS = ["Dashboard", "Approvals", "Chat", "Orders"];

const SVG_NS = "http://www.w3.org/2000/svg";

export function icon(name: keyof typeof ICONS): SVGSVGElement {
  const svg = document.createElementNS(SVG_NS, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("width", "20");
  svg.setAttribute("height", "20");
  svg.setAttribute("fill", "none");
  svg.setAttribute("stroke", "currentColor");
  svg.setAttribute("stroke-width", "1.8");
  svg.setAttribute("stroke-linecap", "round");
  svg.setAttribute("stroke-linejoin", "round");
  svg.setAttribute("aria-hidden", "true");
  const path = document.createElementNS(SVG_NS, "path");
  path.setAttribute("d", ICONS[name]);
  svg.append(path);
  return svg;
}

function make<K extends keyof HTMLElementTagNameMap>(tag: K, cls?: string, text?: string) {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  if (text !== undefined) node.textContent = text;
  return node;
}

function normalPath(p: string) {
  return p === "/index.html" ? "/" : p;
}

/// Only page links (no #section) count as the current page.
function isCurrent(link: Link) {
  return !link.href.includes("#") && normalPath(location.pathname) === link.href;
}

function navLink(link: Link, cls: string) {
  const a = make("a", cls);
  a.href = link.href;
  // The chat is a customer window without owner navigation: open it beside the app.
  if (link.href === "/chat.html") {
    a.target = "quotient-customer";
    a.title = "Opens the customer chat in its own window";
  }
  a.append(icon(link.icon), make("span", "", link.label));
  if (isCurrent(link)) a.setAttribute("aria-current", "page");
  return a;
}

const THEME_LABEL: Record<Theme, string> = {
  system: "Theme: system",
  light: "Theme: light",
  dark: "Theme: dark",
};
const THEME_ICON: Record<Theme, keyof typeof ICONS> = { system: "system", light: "sun", dark: "moon" };

function themeButton() {
  const b = make("button", "icon-button");
  b.type = "button";
  const show = (t: Theme) => {
    b.replaceChildren(icon(THEME_ICON[t]));
    b.setAttribute("aria-label", `${THEME_LABEL[t]}. Change theme`);
    b.title = THEME_LABEL[t];
  };
  show(savedTheme());
  b.addEventListener("click", () => show(cycleTheme()));
  return b;
}

function topBar() {
  const bar = make("header", "topbar");
  const brand = make("a", "brand");
  brand.href = "/dashboard.html";
  brand.append(make("span", "brand-mark", "Q"), make("span", "brand-name", "Quotient"));

  const search = make("label", "search");
  const input = make("input");
  input.id = "global-search";
  input.type = "search";
  input.placeholder = "Search enquiries, orders, customers or products";
  input.setAttribute("aria-label", "Search");
  search.append(icon("search"), input);
  attachSearch(input);

  const bell = make("a", "icon-button bell");
  bell.href = "/approvals.html";
  bell.setAttribute("aria-label", "Pending approvals");
  const count = make("span", "count");
  count.id = "notify-count";
  count.dataset.notifyCount = "";
  count.hidden = true;
  bell.append(icon("bell"), count);
  bell.title = "Pending approvals. Click once to allow alerts for new ones.";
  bell.addEventListener("click", askPermissionOnce);

  bar.append(brand, search, bell, installButton("Install"), themeButton());
  return bar;
}

function sidebar() {
  const side = make("nav", "sidebar");
  side.setAttribute("aria-label", "Main");
  for (const g of GROUPS) {
    side.append(make("p", "group", g.title));
    for (const l of g.links) side.append(navLink(l, "side-link"));
  }
  return side;
}

function tabBar() {
  const all = GROUPS.flatMap((g) => g.links);
  const bar = make("nav", "tabbar");
  bar.setAttribute("aria-label", "Main");
  for (const name of TABS) {
    const tab = navLink(all.find((l) => l.label === name)!, "tab");
    if (name === "Approvals") {
      const count = make("span", "count");
      count.dataset.notifyCount = "";
      count.hidden = true;
      tab.append(count);
    }
    bar.append(tab);
  }

  const more = make("details", "more");
  const summary = make("summary", "tab");
  summary.append(icon("more"), make("span", "", "More"));
  const sheet = make("div", "sheet");
  for (const l of all.filter((l) => !TABS.includes(l.label))) sheet.append(navLink(l, "side-link"));
  more.append(summary, sheet);
  if (all.some((l) => !TABS.includes(l.label) && isCurrent(l))) summary.setAttribute("aria-current", "page");
  bar.append(more);
  return bar;
}

/// The chat page is a customer window (a customer's link, or the owner's simulator
/// playing a customer): it never shows owner navigation, on phones or desktops.
function isCustomerView() {
  return normalPath(location.pathname) === "/chat.html";
}

function mount() {
  const body = document.body;
  if (isCustomerView()) {
    body.querySelector('nav[aria-label="Pages"]')?.remove();
    body.classList.add("shell-ready");
    return;
  }
  body.querySelector('nav[aria-label="Pages"]')?.remove();
  const main = make("main", "content");
  main.id = "content";
  for (const node of [...body.childNodes]) {
    if (node instanceof HTMLScriptElement) continue;
    main.append(node);
  }
  const skip = make("a", "skip", "Skip to content");
  skip.href = "#content";
  const frame = make("div", "frame");
  frame.append(sidebar(), main);
  body.prepend(skip, topBar(), frame, tabBar());
  body.classList.add("has-shell", "shell-ready");
  // Owner pages need a signed-in shop owner (P1/T38); show whose shop this is.
  requireLogin().then((me) => {
    if (!me) return;
    const side = document.querySelector(".sidebar");
    const who = make("div", "account");
    const shop = make("strong", "", me.shop_name);
    const email = make("span", "meta", me.email);
    const out = make("button", "ghost", "Sign out");
    out.type = "button";
    out.addEventListener("click", () => logout());
    who.append(shop, email, out);
    side?.append(who);
    const sheet = document.querySelector(".tabbar .sheet");
    if (sheet) {
      const out2 = make("button", "ghost side-link", "Sign out");
      out2.type = "button";
      out2.addEventListener("click", () => logout());
      sheet.append(out2);
    }
    startNotifications();
  });
}

/// Shows a pending-approval count now (notify.ts keeps it current by polling).
export function setNotifyCount(n: number) {
  for (const c of document.querySelectorAll<HTMLElement>("[data-notify-count]")) {
    c.hidden = n <= 0;
    c.textContent = n > 99 ? "99+" : String(n);
  }
}

if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", mount);
else mount();
