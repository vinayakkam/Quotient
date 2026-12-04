import "./theme.css";
import "./theme";
import "./shell";
import { icon } from "./shell";
import { authFetch } from "./auth";

const statusEl = document.querySelector<HTMLSpanElement>("#status")!;
const form = document.querySelector<HTMLFormElement>("#settings")!;
const message = document.querySelector<HTMLParagraphElement>("#message")!;
const clearKey = document.querySelector<HTMLButtonElement>("#clear-key")!;

type Field = { value: string | null; source: "settings" | "env" | "default" | null };
type Settings = Record<string, Field>;

const KEY = "groq_api_key";
// Secrets are never sent back by the server; their fields stay empty unless replaced.
const SECRETS = [KEY, "twilio_auth_token", "meta_access_token", "meta_app_secret", "meta_verify_token"];
const PLAIN = ["groq_model", "shop_upi_id", "shop_name", "shop_address", "shop_gstin", "twilio_account_sid", "twilio_whatsapp_from", "public_base_url", "public_app_url", "meta_phone_number_id"];

fetch("/api/health")
  .then((r) => (r.ok ? r.text() : Promise.reject(r.status)))
  .then((text) => (statusEl.textContent = text))
  .catch((err) => (statusEl.textContent = `unreachable (${err})`));

function input(name: string): HTMLInputElement {
  return form.querySelector<HTMLInputElement>(`input[name="${name}"]`)!;
}

function show(text: string, kind: "ok" | "error") {
  message.textContent = text;
  message.className = kind;
}

// Section headers like the mockup: icon tile, title, Ready / Set up badge.
const SECTION_ICONS: Record<string, Parameters<typeof icon>[0]> = {
  shop: "store",
  ai: "sparkle",
  pay: "rupee",
  host: "globe",
  wa: "chat",
};
for (const [name, ic] of Object.entries(SECTION_ICONS)) {
  const status = document.querySelector<HTMLElement>(`[data-status="${name}"]`);
  const card = status?.closest("section");
  const h2 = card?.querySelector("h2");
  if (!card || !h2) continue;
  const head = document.createElement("div");
  head.className = "section-head";
  const tile = document.createElement("span");
  tile.className = "icon-tile";
  tile.append(icon(ic));
  const badge = document.createElement("span");
  badge.className = "badge";
  badge.dataset.badge = name;
  badge.textContent = "Checking";
  h2.replaceWith(head);
  head.append(tile, h2, badge);
}

function sectionStatus(name: string, text: string, ready: boolean) {
  const badge = document.querySelector<HTMLElement>(`[data-badge="${name}"]`);
  if (badge) {
    badge.textContent = ready ? "Ready" : "Set up";
    badge.className = ready ? "badge" : "badge strong";
  }
  const el = document.querySelector<HTMLElement>(`[data-status="${name}"]`);
  if (!el) return;
  el.replaceChildren();
  const b = document.createElement("b");
  b.textContent = ready ? "Ready. " : "Not set up. ";
  el.append(b, text);
}

function renderStatus(s: Settings) {
  const v = (k: string) => s[k]?.value ?? null;
  sectionStatus(
    "shop",
    `${v("shop_name") ?? "No name"}. ${v("shop_gstin") ? `GSTIN ${v("shop_gstin")} on quotes.` : "No GSTIN on quotes."}`,
    s.shop_name?.source !== "default",
  );
  sectionStatus(
    "ai",
    v(KEY) ? `Model ${v("groq_model")}.` : "Add a Groq API key; the assistant cannot answer without it.",
    Boolean(v(KEY)),
  );
  sectionStatus(
    "pay",
    v("shop_upi_id") ? `Payment links go to ${v("shop_upi_id")}.` : "Add a UPI ID to send payment links with quotes.",
    Boolean(v("shop_upi_id")),
  );
}

function render(s: Settings) {
  renderStatus(s);
  const app = s.public_app_url?.value;
  sectionStatus(
    "host",
    app ? `Customer links open ${app}.` : "Customer links use this computer's address until the hosted URL is set.",
    Boolean(app),
  );
  for (const [name, field] of Object.entries(s)) {
    const label = form.querySelector<HTMLSpanElement>(`[data-source="${name}"]`);
    if (label) label.textContent = field.source ? `(from ${field.source})` : "(not set)";
    if (SECRETS.includes(name)) {
      // The server never returns a secret, only its last 4 characters.
      input(name).value = "";
      input(name).placeholder = field.value ? `saved ${field.value}, type to replace` : "";
    } else {
      input(name).value = field.value ?? "";
    }
  }
}

async function request(method: "GET" | "PUT", body?: Record<string, string>): Promise<Settings> {
  const res = await fetch("/api/settings", {
    method,
    headers: { "content-type": "application/json" },
    body: body ? JSON.stringify(body) : undefined,
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(data.error ?? `HTTP ${res.status}`);
  return data as Settings;
}

form.addEventListener("submit", async (e) => {
  e.preventDefault();
  const body: Record<string, string> = {};
  for (const name of PLAIN) body[name] = input(name).value;
  for (const name of SECRETS) {
    const value = input(name).value.trim();
    if (value) body[name] = value;
  }
  try {
    render(await request("PUT", body));
    show("Saved.", "ok");
    loadWhatsApp().catch(() => {});
  } catch (err) {
    show(`Not saved: ${(err as Error).message}`, "error");
  }
});

clearKey.addEventListener("click", async () => {
  try {
    render(await request("PUT", { [KEY]: "" }));
    show("Saved API key removed; the .env key applies if there is one.", "ok");
  } catch (err) {
    show(`Not removed: ${(err as Error).message}`, "error");
  }
});

request("GET")
  .then(render)
  .catch((err) => show(`Cannot load settings: ${(err as Error).message}`, "error"));

// WhatsApp setup status (docs/whatsapp.md).
const waStatus = document.querySelector<HTMLParagraphElement>("#wa-status")!;
const waMessage = document.querySelector<HTMLParagraphElement>("#wa-message")!;
const waTo = document.querySelector<HTMLInputElement>("#wa-to")!;

type WaStatus = {
  configured: boolean;
  provider: "meta" | "twilio" | null;
  meta: { configured: boolean; missing: string[]; webhook_url: string | null };
  missing: string[];
  webhook_url: string | null;
  public_url_is_https: boolean;
  account: { ok: boolean; name?: string; error?: string } | null;
};

function waShow(text: string, kind: "ok" | "error") {
  waMessage.textContent = text;
  waMessage.className = kind;
}

async function loadWhatsApp(check = false) {
  const res = await fetch(`/api/whatsapp/status${check ? "?check=true" : ""}`);
  const st = (await res.json()) as WaStatus;
  const parts: string[] = [];
  if (st.provider === "meta") {
    parts.push("Using Meta's Cloud API.");
    if (st.meta.webhook_url) parts.push(`Callback URL for Meta: ${st.meta.webhook_url}`);
  } else if (st.provider === "twilio") {
    parts.push("Using Twilio.");
    if (st.webhook_url) parts.push(`Webhook URL for Twilio: ${st.webhook_url}`);
  } else {
    parts.push(`Meta needs: ${st.meta.missing.join(", ").replaceAll("_", " ")}. Or fill in Twilio.`);
    if (st.meta.webhook_url) parts.push(`Callback URL for Meta: ${st.meta.webhook_url}`);
  }
  if (!st.public_url_is_https) parts.push("The public URL must start with https://.");
  waStatus.replaceChildren();
  const b = document.createElement("b");
  b.textContent = st.configured ? "Ready. " : "Not set up. ";
  waStatus.append(b, parts.join(" "));
  const waBadge = document.querySelector<HTMLElement>('[data-badge="wa"]');
  if (waBadge) {
    waBadge.textContent = st.configured ? "Ready" : "Optional";
    waBadge.className = "badge";
  }
  if (st.account) {
    waShow(st.account.ok ? `Connection OK: ${st.account.name}` : `Check failed: ${st.account.error}`,
      st.account.ok ? "ok" : "error");
  } else if (check) {
    waShow("Fill in all four WhatsApp settings first.", "error");
  }
}

document.querySelector("#wa-check")!.addEventListener("click", () => {
  waShow("Checking...", "ok");
  loadWhatsApp(true).catch((err) => waShow(`Check failed: ${(err as Error).message}`, "error"));
});

document.querySelector("#wa-test")!.addEventListener("click", async () => {
  const res = await fetch("/api/whatsapp/test", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ to: waTo.value }),
  });
  const data = await res.json().catch(() => ({}));
  if (res.ok) waShow(`Test message sent to ${data.to}.`, "ok");
  else waShow(`Not sent: ${data.error ?? `HTTP ${res.status}`}`, "error");
});

loadWhatsApp().catch((err) => (waStatus.textContent = `WhatsApp status unavailable: ${(err as Error).message}`));

// Shop logo for quotes and invoices (P1/T37). PDFs embed JPEG directly, so any picture
// is redrawn here on white (JPEG has no transparency), at most 600 px, as JPEG.
const logoBox = document.querySelector<HTMLSpanElement>("#logo-box")!;
const logoFile = document.querySelector<HTMLInputElement>("#logo-file")!;
const logoRemove = document.querySelector<HTMLButtonElement>("#logo-remove")!;
let logoUrl: string | null = null;

async function loadLogo() {
  const res = await authFetch(`/api/shop/logo?t=${Date.now()}`);
  if (logoUrl) URL.revokeObjectURL(logoUrl);
  logoUrl = null;
  if (!res.ok) {
    logoBox.replaceChildren("No logo");
    logoRemove.hidden = true;
    return;
  }
  logoUrl = URL.createObjectURL(await res.blob());
  const img = document.createElement("img");
  img.src = logoUrl;
  img.alt = "Shop logo";
  logoBox.replaceChildren(img);
  logoRemove.hidden = false;
}

async function toJpeg(file: File, max = 600): Promise<Blob> {
  const bitmap = await createImageBitmap(file);
  const scale = Math.min(1, max / Math.max(bitmap.width, bitmap.height));
  const canvas = document.createElement("canvas");
  canvas.width = Math.max(1, Math.round(bitmap.width * scale));
  canvas.height = Math.max(1, Math.round(bitmap.height * scale));
  const ctx = canvas.getContext("2d")!;
  ctx.fillStyle = "#ffffff";
  ctx.fillRect(0, 0, canvas.width, canvas.height);
  ctx.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
  bitmap.close();
  const blob = await new Promise<Blob | null>((ok) => canvas.toBlob(ok, "image/jpeg", 0.9));
  if (!blob) throw new Error("this picture could not be read");
  return blob;
}

document.querySelector("#logo-upload")!.addEventListener("click", () => logoFile.click());
logoFile.addEventListener("change", async () => {
  const file = logoFile.files?.[0];
  logoFile.value = "";
  if (!file) return;
  try {
    const body = await toJpeg(file);
    const res = await authFetch("/api/shop/logo", { method: "PUT", headers: { "content-type": "image/jpeg" }, body });
    if (!res.ok) throw new Error((await res.json().catch(() => ({}))).error ?? `HTTP ${res.status}`);
    await loadLogo();
    show("Logo saved. New quotes and invoices show it.", "ok");
  } catch (err) {
    show(`Logo not saved: ${(err as Error).message}`, "error");
  }
});
logoRemove.addEventListener("click", async () => {
  const res = await authFetch("/api/shop/logo", { method: "DELETE" });
  if (res.ok || res.status === 404) {
    await loadLogo();
    show("Logo removed.", "ok");
  } else {
    show(`Logo not removed: HTTP ${res.status}`, "error");
  }
});
loadLogo().catch(() => {});
