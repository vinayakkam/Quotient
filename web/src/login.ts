// Sign in, or create a shop and its owner account. The server sets an HttpOnly
// session cookie; this page never sees the token.

import "./theme.css";
import "./theme";
import { themeButton } from "./theme-button";
import { toLogo } from "./image";
import { clearOffline } from "./offline-store";

const msg = document.querySelector<HTMLParagraphElement>("#msg")!;
const tabs = [...document.querySelectorAll<HTMLButtonElement>('[role="tab"]')];

function say(text: string, error = true) {
  msg.textContent = text;
  msg.className = error ? "error" : "ok";
}

function select(tab: HTMLButtonElement) {
  for (const t of tabs) {
    const on = t === tab;
    t.setAttribute("aria-selected", String(on));
    t.tabIndex = on ? 0 : -1;
    document.getElementById(t.getAttribute("aria-controls")!)!.hidden = !on;
  }
  say("", false);
}
tabs.forEach((t) => t.addEventListener("click", () => select(t)));
/// #signup and #customer open those tabs, also when the hash changes on an open page
/// (a link to /login.html#customer from the sign-in page itself).
function fromHash() {
  const i = { "#signup": 1, "#customer": 2 }[location.hash] ?? 0;
  select(tabs[i]);
}
fromHash();
window.addEventListener("hashchange", fromHash);

/// Only same-site paths, so a crafted ?next= cannot send the owner to another site.
/// Browsers read "/\\evil.com" like "//evil.com", so the path is resolved and its origin
/// checked instead of trusting its first characters.
function safeNext(n: string, origin = location.origin): string {
  const fallback = "/dashboard.html";
  if (!n.startsWith("/") || n.includes("\\")) return fallback;
  try {
    const u = new URL(n, origin);
    return u.origin === origin ? `${u.pathname}${u.search}${u.hash}` : fallback;
  } catch {
    return fallback;
  }
}

function next(): string {
  return safeNext(new URLSearchParams(location.search).get("next") ?? "");
}

const logoInput = document.querySelector<HTMLInputElement>("#logo")!;
const logoPreview = document.querySelector<HTMLSpanElement>("#logo-preview")!;
let logo: Blob | null = null;
logoInput.addEventListener("change", async () => {
  const file = logoInput.files?.[0];
  logo = null;
  if (!file) {
    logoPreview.replaceChildren("No logo");
    return;
  }
  try {
    logo = await toLogo(file);
    const img = document.createElement("img");
    img.src = URL.createObjectURL(logo);
    img.alt = "Your logo";
    logoPreview.replaceChildren(img);
    say("", false);
  } catch (err) {
    logoPreview.replaceChildren("No logo");
    say(`Logo: ${(err as Error).message}`);
  }
});

/// After the shop exists (the session cookie is set), store its logo.
async function uploadLogo() {
  if (!logo) return;
  const res = await fetch("/api/shop/logo", { method: "PUT", headers: { "content-type": logo.type }, body: logo });
  if (!res.ok) throw new Error("the shop was created, but the logo was not saved; add it in Settings");
}

async function post(
  path: string,
  body: unknown,
  button: HTMLButtonElement,
  after?: () => Promise<void>,
  to: () => string = next,
) {
  button.disabled = true;
  say("Please wait...", false);
  try {
    const res = await fetch(path, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.error ?? `HTTP ${res.status}`);
    if (after) {
      try {
        await after();
      } catch (err) {
        say((err as Error).message);
        setTimeout(() => (location.href = to()), 2500);
        return;
      }
    }
    // A new sign-in may be a different shop: drop the last one's offline copies.
    clearOffline();
    location.href = to();
  } catch (err) {
    say((err as Error).message);
    button.disabled = false;
  }
}

document.querySelector<HTMLFormElement>("#form-login")!.addEventListener("submit", (e) => {
  e.preventDefault();
  const v = (id: string) => document.querySelector<HTMLInputElement>(id)!.value;
  post("/api/auth/login", { email: v("#login-email"), password: v("#login-password") }, (e.target as HTMLFormElement).querySelector("button")!);
});

document.querySelector<HTMLFormElement>("#form-signup")!.addEventListener("submit", (e) => {
  e.preventDefault();
  const v = (id: string) => document.querySelector<HTMLInputElement>(id)!.value;
  post(
    "/api/auth/signup",
    {
      shop_name: v("#shop-name"),
      shop_type: document.querySelector<HTMLSelectElement>("#shop-type")!.value,
      address: v("#shop-address"),
      gstin: v("#shop-gstin"),
      email: v("#signup-email"),
      password: v("#signup-password"),
      demo: document.querySelector<HTMLInputElement>("#demo")!.checked,
    },
    (e.target as HTMLFormElement).querySelector("button[type=submit]")!,
    uploadLogo,
  );
});

// Customers: phone and password, then the portal of all shops.
let creating = false;
const customerSwitch = document.querySelector<HTMLButtonElement>("#customer-switch")!;
customerSwitch.addEventListener("click", () => {
  creating = !creating;
  document.querySelector<HTMLElement>("#customer-name-row")!.hidden = !creating;
  document.querySelector<HTMLInputElement>("#customer-name")!.required = creating;
  document.querySelector<HTMLInputElement>("#customer-password")!.autocomplete = creating ? "new-password" : "current-password";
  document.querySelector<HTMLButtonElement>("#customer-submit")!.textContent = creating ? "Create account" : "Sign in";
  customerSwitch.textContent = creating ? "Already have an account? Sign in" : "New customer? Create an account";
  document.querySelector<HTMLElement>("#customer-intro")!.textContent = creating
    ? "One account works with every shop on Quotient. Password: 8 or more characters."
    : "Sign in with your phone to order from any shop on Quotient.";
  say("", false);
});

document.querySelector<HTMLFormElement>("#form-customer")!.addEventListener("submit", (e) => {
  e.preventDefault();
  const v = (id: string) => document.querySelector<HTMLInputElement>(id)!.value;
  const phone = v("#customer-phone");
  const password = v("#customer-password");
  const body = creating ? { name: v("#customer-name"), phone, password } : { phone, password };
  post(
    creating ? "/api/shopper/signup" : "/api/shopper/login",
    body,
    document.querySelector<HTMLButtonElement>("#customer-submit")!,
    undefined,
    () => "/portal.html",
  );
});

// Already signed in: owners go straight on, customers to their shops. The installed
// app always opens the dashboard, so a signed-in customer arrives here and must not
// look signed out.
fetch("/api/auth/me")
  .then(async (r) => {
    if (r.ok) location.href = next();
    else if ((await fetch("/api/shopper/me")).ok) location.replace("/portal.html");
  })
  .catch(() => {});

// Theme toggle at the end of the brand row.
const toggle = themeButton();
toggle.style.marginLeft = "auto";
document.querySelector(".brand")!.append(toggle);
