// App shell (docs/ui.md §1): sidebar on desktop, bottom tab bar on phones, top bar with
// search, notifications and theme toggle. Importing this module moves the page content
// into <main>.
//
// #global-search is wired by search.ts; #notify-count by notify.ts.

import "./shell.css";
import { brandMark } from "./brand";
import { logout, requireLogin } from "./auth";
import { askPermissionOnce, startNotifications } from "./notify";
import { installButton } from "./pwa";
import { attachSearch } from "./search";
import { icon, type IconName } from "./icons";
import { themeButton } from "./theme-button";

type Link = { label: string; href: string; icon: IconName };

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

function topBar() {
  const bar = make("header", "topbar");
  const brand = make("a", "brand");
  brand.href = "/dashboard.html";
  const mark = make("span", "brand-mark");
  mark.append(brandMark());
  brand.append(mark, make("span", "brand-name", "Quotient"));

  const search = make("label", "search");
  const input = make("input");
  input.id = "global-search";
  input.type = "search";
  // Phones have room for one word next to the bell and theme buttons.
  const narrow = matchMedia("(max-width: 640px)");
  const fit = () => (input.placeholder = narrow.matches ? "Search" : "Search enquiries, orders, customers or products");
  fit();
  narrow.addEventListener("change", fit);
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
    body.classList.add("shell-ready");
    return;
  }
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
  // Owner pages need a signed-in shop owner; show whose shop this is.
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

if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", mount);
else mount();
