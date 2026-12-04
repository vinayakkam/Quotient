// Sign in, or create a shop and its owner account (P1/T38). The server sets an HttpOnly
// session cookie; this page never sees the token.

import "./theme.css";
import "./theme";
import { toJpeg } from "./image";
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
if (location.hash === "#signup") select(tabs[1]);

/// Only same-site paths, so a crafted ?next= cannot send the owner to another site.
/// Browsers read "/\\evil.com" like "//evil.com", so the path is resolved and its origin
/// checked instead of trusting its first characters.
export function safeNext(n: string, origin = location.origin): string {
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
    logo = await toJpeg(file);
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
  const res = await fetch("/api/shop/logo", { method: "PUT", headers: { "content-type": "image/jpeg" }, body: logo });
  if (!res.ok) throw new Error("the shop was created, but the logo was not saved; add it in Settings");
}

async function post(path: string, body: unknown, button: HTMLButtonElement, after?: () => Promise<void>) {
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
        setTimeout(() => (location.href = next()), 2500);
        return;
      }
    }
    // A new sign-in may be a different shop: drop the last one's offline copies.
    clearOffline();
    location.href = next();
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

// Already signed in: go straight on.
fetch("/api/auth/me").then((r) => {
  if (r.ok) location.href = next();
});
