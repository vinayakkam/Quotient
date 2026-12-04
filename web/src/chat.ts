// Customer side of the chat (simulated WhatsApp). Polls the thread so quotes the owner
// approves show up without a reload. All text is set with textContent, never innerHTML.

import "./theme.css";
import "./theme";
import "./shell";
import { authFetch } from "./auth";
import { installButton, isInstalled, isIos, useManifest } from "./pwa";

type Customer = { id: number; name: string; phone: string | null };
type Message = {
  id: number;
  customer_id: number;
  direction: "in" | "out";
  text: string;
  pdf_url: string | null;
  upi_url: string | null;
  qr_url: string | null;
  created_at: string;
};
type Reply = { enquiry_id: number; reply: Message | null; state: string };

const select = document.querySelector<HTMLSelectElement>("#customer")!;
const phone = document.querySelector<HTMLInputElement>("#phone")!;
const thread = document.querySelector<HTMLDivElement>("#thread")!;
const form = document.querySelector<HTMLFormElement>("form.send")!;
const input = document.querySelector<HTMLInputElement>("#message")!;
const sendButton = document.querySelector<HTMLButtonElement>("#send")!;
const stateEl = document.querySelector<HTMLParagraphElement>("#state")!;

const STATES: Record<string, string> = {
  clarifying: "The shop asked a question.",
  awaiting_approval: "The shop is preparing your quotation.",
  no_match: "The shop could not find these items.",
  out_of_stock: "These items are out of stock; the shop will contact you.",
  needs_owner: "A person from the shop will reply.",
};
const POLL_MS = 3000;
let lastRendered = "";

// Customer link (`?c=<token>`): the customer's own chat, no owner token, no customer
// picker. Without it this page is the owner's simulator for any customer.
const token = new URLSearchParams(location.search).get("c");
const base = token ? `/api/c/${encodeURIComponent(token)}` : null;
type Me = { customer: { name: string }; shop: { name: string }; messages: Message[] };

async function api<T>(path: string, init?: RequestInit): Promise<T> {
  const res = base ? await fetch(path, init) : await authFetch(path, init);
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(data.error ?? `HTTP ${res.status}`);
  return data as T;
}

function status(text: string, error = false) {
  stateEl.textContent = text;
  stateEl.className = error ? "error" : "";
}

function el<K extends keyof HTMLElementTagNameMap>(tag: K, cls?: string, text?: string) {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  if (text !== undefined) node.textContent = text;
  return node;
}

function link(href: string, label: string) {
  const a = el("a", undefined, label);
  a.href = href;
  a.target = "_blank";
  a.rel = "noopener";
  return a;
}

function render(messages: Message[]) {
  const key = messages.map((m) => m.id).join(",");
  if (key === lastRendered) return;
  lastRendered = key;
  thread.replaceChildren(
    ...messages.map((m) => {
      const bubble = el("div", `msg ${m.direction}`, m.text);
      if (m.pdf_url || m.upi_url || m.qr_url) {
        const files = el("div", "files");
        if (m.pdf_url) files.append(link(m.pdf_url, "Quotation PDF"));
        if (m.upi_url) files.append(link(m.upi_url, "Pay with UPI"));
        if (m.qr_url) {
          const img = el("img");
          img.src = m.qr_url;
          img.alt = "UPI payment QR code";
          files.append(img);
        }
        bubble.append(files);
      }
      bubble.append(el("div", "meta", m.created_at));
      return bubble;
    }),
  );
  thread.scrollTop = thread.scrollHeight;
}

async function refresh() {
  if (base) {
    try {
      render((await api<Me>(base)).messages);
    } catch (err) {
      status(`Cannot load chat: ${(err as Error).message}`, true);
    }
    return;
  }
  const id = Number(select.value);
  if (!id) return;
  try {
    render(await api<Message[]>(`/api/chat/${id}`));
  } catch (err) {
    status(`Cannot load chat: ${(err as Error).message}`, true);
  }
}

async function loadCustomers(selectId?: number) {
  const customers = await api<Customer[]>("/api/customers");
  select.replaceChildren(
    ...customers.map((c) => {
      const opt = el("option", undefined, `${c.name}${c.phone ? ` (${c.phone})` : ""}`);
      opt.value = String(c.id);
      return opt;
    }),
  );
  if (selectId) select.value = String(selectId);
}

form.addEventListener("submit", async (e) => {
  e.preventDefault();
  const message = input.value.trim();
  if (!message) return;
  const byPhone = base ? "" : phone.value.trim();
  const body = base ? { message } : byPhone ? { phone: byPhone, message } : { customer_id: Number(select.value), message };
  sendButton.disabled = true;
  status("Sending...");
  try {
    const r = await api<Reply>(base ? `${base}/messages` : "/api/chat", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    });
    input.value = "";
    if (byPhone && r.reply) {
      // A new phone number may have created a customer: show and select it.
      phone.value = "";
      await loadCustomers(r.reply.customer_id);
    }
    status(STATES[r.state] ?? "");
    await refresh();
  } catch (err) {
    status(`Not sent: ${(err as Error).message}`, true);
  } finally {
    sendButton.disabled = false;
    input.focus();
  }
});

select.addEventListener("change", () => {
  lastRendered = "";
  status("");
  refresh();
});

async function startCustomer() {
  document.querySelector<HTMLElement>(".who")!.hidden = true;
  // This customer's own installable app: it opens straight into this chat.
  useManifest(`${base}/manifest.webmanifest`);
  if (!isInstalled()) {
    const install = el("div", "install-row");
    install.append(installButton("Add this chat to your home screen"));
    if (isIos()) {
      install.append(el("p", "meta", "On iPhone: tap Share, then Add to Home Screen, to open this chat like an app."));
    }
    document.querySelector("h1")!.after(install);
  }
  const me = await api<Me>(base!);
  document.querySelector("h1")!.textContent = me.shop.name;
  document.title = `${me.shop.name} chat`;
  status(`Hello ${me.customer.name}. Send what you need; the shop replies here.`);
  render(me.messages);
}

// Owner: make a chat link for the selected customer to send them (WhatsApp, SMS).
const shareOut = document.querySelector<HTMLParagraphElement>("#share-out")!;
document.querySelector("#share")!.addEventListener("click", async () => {
  const id = Number(select.value);
  if (!id) return;
  try {
    const r = await api<{ path: string; url: string | null }>(`/api/customers/${id}/link`, { method: "POST" });
    const url = r.url ?? `${location.origin}${r.path}`;
    shareOut.hidden = false;
    shareOut.textContent = `Link for this customer (old link stopped working): ${url}`;
    await navigator.clipboard?.writeText(url).then(
      () => (shareOut.textContent += " Copied."),
      () => {},
    );
  } catch (err) {
    status(`No link: ${(err as Error).message}`, true);
  }
});

if (base) {
  startCustomer().catch(() => status("This chat link does not work. Ask the shop for a new one.", true));
} else {
  loadCustomers()
    .then(refresh)
    .catch((err) => status(`Cannot load customers: ${(err as Error).message}`, true));
}
setInterval(refresh, POLL_MS);

// Voice input with the browser's speech recognition (Chrome and Edge). The transcript is
// put in the message box for the customer to check before sending; nothing is sent by voice.
type Recognition = {
  lang: string;
  interimResults: boolean;
  start(): void;
  stop(): void;
  onresult: ((e: { results: ArrayLike<ArrayLike<{ transcript: string }>> }) => void) | null;
  onerror: ((e: { error: string }) => void) | null;
  onend: (() => void) | null;
};
type RecognitionCtor = new () => Recognition;

const mic = document.querySelector<HTMLButtonElement>("#mic")!;
const lang = document.querySelector<HTMLSelectElement>("#lang")!;
const w = window as unknown as { SpeechRecognition?: RecognitionCtor; webkitSpeechRecognition?: RecognitionCtor };
const SpeechRecognitionCtor = w.SpeechRecognition ?? w.webkitSpeechRecognition;

if (!SpeechRecognitionCtor) {
  mic.disabled = true;
  lang.disabled = true;
  mic.title = "Voice input needs Chrome or Edge";
} else {
  let active: Recognition | null = null;
  const setListening = (on: boolean) => {
    mic.setAttribute("aria-pressed", String(on));
    mic.textContent = on ? "Stop" : "Speak";
  };
  mic.addEventListener("click", () => {
    if (active) {
      active.stop();
      return;
    }
    const rec = new SpeechRecognitionCtor();
    rec.lang = lang.value;
    rec.interimResults = true;
    const before = input.value.trim();
    rec.onresult = (e) => {
      const heard = Array.from(e.results, (r) => r[0].transcript).join(" ").trim();
      input.value = before ? `${before} ${heard}` : heard;
    };
    rec.onerror = (e) => status(`Voice input failed: ${e.error}`, true);
    rec.onend = () => {
      active = null;
      setListening(false);
      input.focus();
    };
    active = rec;
    setListening(true);
    status("Listening...");
    rec.start();
  });
}
