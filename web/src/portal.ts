// Customer portal: a signed-in customer sees every shop on this Quotient and
// opens a chat with one. All text goes in through textContent.

import "./theme.css";
import "./theme";
import { themeButton } from "./theme-button";

type Shop = { id: number; name: string; type: string | null; address: string | null; has_logo: boolean };
type Me = { id: number; phone: string; name: string };

const grid = document.querySelector<HTMLElement>("#shops")!;
const find = document.querySelector<HTMLInputElement>("#find")!;
const msg = document.querySelector<HTMLParagraphElement>("#msg")!;
let shops: Shop[] = [];

function el<K extends keyof HTMLElementTagNameMap>(tag: K, cls?: string, text?: string) {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  if (text !== undefined) node.textContent = text;
  return node;
}

function toLogin() {
  location.href = "/login.html#customer";
}

/// A shop-front line drawing for shops without a logo.
function storeIcon(): SVGSVGElement {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("width", "44");
  svg.setAttribute("height", "44");
  svg.setAttribute("fill", "none");
  svg.setAttribute("stroke", "currentColor");
  svg.setAttribute("stroke-width", "1.6");
  svg.setAttribute("stroke-linecap", "round");
  svg.setAttribute("stroke-linejoin", "round");
  svg.setAttribute("aria-hidden", "true");
  const path = document.createElementNS(ns, "path");
  path.setAttribute("d", "M3 9l1.5-5h15L21 9M3 9h18v11H3zM3 9a3 3 0 0 0 6 0 3 3 0 0 0 6 0 3 3 0 0 0 6 0M9 20v-6h6v6");
  svg.append(path);
  return svg;
}

async function open(shop: Shop, button: HTMLButtonElement) {
  button.disabled = true;
  msg.textContent = `Opening ${shop.name}...`;
  msg.className = "ok";
  try {
    const res = await fetch(`/api/portal/shops/${shop.id}/chat`, { method: "POST", credentials: "same-origin" });
    if (res.status === 401) return toLogin();
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.error ?? `HTTP ${res.status}`);
    location.href = data.path;
  } catch (err) {
    msg.textContent = `Cannot open ${shop.name}: ${(err as Error).message}`;
    msg.className = "error";
    button.disabled = false;
  }
}

function card(shop: Shop): HTMLElement {
  const b = el("button", "shop");
  b.type = "button";
  b.setAttribute("aria-label", `Open ${shop.name}`);
  const logo = el("span", "logo");
  if (shop.has_logo) {
    const img = el("img");
    img.src = `/api/portal/shops/${shop.id}/logo`;
    img.alt = "";
    img.loading = "lazy";
    img.addEventListener("error", () => logo.replaceChildren(storeIcon()));
    logo.append(img);
  } else {
    logo.append(storeIcon());
  }
  b.append(logo, el("span", "name", shop.name));
  if (shop.type) b.append(el("span", "badge", shop.type));
  if (shop.address) b.append(el("span", "meta", shop.address));
  b.append(el("span", "open", "Chat and order"));
  b.addEventListener("click", () => open(shop, b));
  return b;
}

function render() {
  const q = find.value.trim().toLowerCase();
  const shown = shops.filter((s) => !q || [s.name, s.type ?? "", s.address ?? ""].some((t) => t.toLowerCase().includes(q)));
  grid.replaceChildren(...(shown.length ? shown.map(card) : [el("p", "empty", q ? "No shop matches your search." : "No shops yet.")]));
}

find.addEventListener("input", render);

document.querySelector("#logout")!.addEventListener("click", async () => {
  await fetch("/api/shopper/logout", { method: "POST", credentials: "same-origin" }).catch(() => {});
  toLogin();
});

async function start() {
  const me = await fetch("/api/shopper/me", { credentials: "same-origin" });
  if (!me.ok) return toLogin();
  const who = (await me.json()) as Me;
  document.querySelector("#hello")!.textContent = `Hello ${who.name}`;
  const res = await fetch("/api/portal/shops", { credentials: "same-origin" });
  if (res.status === 401) return toLogin();
  shops = (await res.json()) as Shop[];
  render();
}

start().catch((err) => {
  grid.replaceChildren(el("p", "error", `Cannot load shops: ${(err as Error).message}`));
});

document.querySelector(".top-actions")!.prepend(themeButton());
