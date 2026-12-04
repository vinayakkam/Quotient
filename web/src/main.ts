const statusEl = document.querySelector<HTMLSpanElement>("#status")!;
const form = document.querySelector<HTMLFormElement>("#settings")!;
const message = document.querySelector<HTMLParagraphElement>("#message")!;
const clearKey = document.querySelector<HTMLButtonElement>("#clear-key")!;

type Field = { value: string | null; source: "settings" | "env" | "default" | null };
type Settings = Record<string, Field>;

const KEY = "groq_api_key";
const PLAIN = ["groq_model", "shop_upi_id", "shop_name"];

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
    if (name === KEY) {
      // The server never returns the key, only its last 4 characters.
      input(KEY).value = "";
      input(KEY).placeholder = field.value ? `saved ${field.value}, type to replace` : "gsk_...";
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
  const key = input(KEY).value.trim();
  if (key) body[KEY] = key;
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
