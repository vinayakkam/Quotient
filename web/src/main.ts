import "./theme.css";

const statusEl = document.querySelector<HTMLSpanElement>("#status")!;
const form = document.querySelector<HTMLFormElement>("#settings")!;
const message = document.querySelector<HTMLParagraphElement>("#message")!;
const clearKey = document.querySelector<HTMLButtonElement>("#clear-key")!;

type Field = { value: string | null; source: "settings" | "env" | "default" | null };
type Settings = Record<string, Field>;

const KEY = "groq_api_key";
// Secrets are never sent back by the server; their fields stay empty unless replaced.
const SECRETS = [KEY, "twilio_auth_token"];
const PLAIN = ["groq_model", "shop_upi_id", "shop_name", "shop_address", "shop_gstin", "twilio_account_sid", "twilio_whatsapp_from", "public_base_url"];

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

function render(s: Settings) {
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
