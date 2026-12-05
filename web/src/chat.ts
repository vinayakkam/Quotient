// Customer chat (docs/ui.md): phone-first conversation with the shop. Two modes:
// - customer link `?c=<token>`: the customer's own chat, full screen, no owner token;
// - otherwise the owner's simulator, writing as any customer.
// Both are customer windows: no owner navigation (shell.ts skips this page).
// Polls the thread so quotes the owner approves show up without a reload.
// All text is set with textContent, never innerHTML.

import "./theme.css";
import "./theme";
import "./shell";
import { authFetch } from "./auth";
import { installButton, isInstalled, isIos, useManifest } from "./pwa";
import { icon } from "./icons";
import { extraText, quoteCard, quoteIdFrom, type QuoteCard } from "./quote-card";
import { openMyOrders, type ShopInfo } from "./my-orders";
import { themeButton } from "./theme-button";
import { ApiError } from "./ui";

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
type Me = { customer: { name: string }; shop: ShopInfo; messages: Message[]; quotes: number[] };

const select = document.querySelector<HTMLSelectElement>("#customer")!;
const phone = document.querySelector<HTMLInputElement>("#phone")!;
const thread = document.querySelector<HTMLDivElement>("#thread")!;
const form = document.querySelector<HTMLFormElement>("form.send")!;
const input = document.querySelector<HTMLTextAreaElement>("#message")!;
const sendButton = document.querySelector<HTMLButtonElement>("#send")!;
const mic = document.querySelector<HTMLButtonElement>("#mic")!;
const lang = document.querySelector<HTMLSelectElement>("#lang")!;
const stateEl = document.querySelector<HTMLParagraphElement>("#state")!;
const title = document.querySelector<HTMLHeadingElement>("#title")!;
const subtitle = document.querySelector<HTMLParagraphElement>("#subtitle")!;
const avatar = document.querySelector<HTMLSpanElement>("#avatar")!;
// Header buttons: theme for everyone, My orders and All shops for customers.
const headActions = document.createElement("div");
headActions.className = "head-actions";
headActions.append(themeButton());
document.querySelector(".chat-head")!.append(headActions);

const STATES: Record<string, string> = {
  clarifying: "The shop asked a question.",
  awaiting_approval: "The shop is preparing your quotation.",
  no_match: "The shop could not find these items.",
  out_of_stock: "These items are out of stock; the shop will contact you.",
  needs_owner: "A person from the shop will reply.",
};
const POLL_MS = 3000;
let lastRendered = "";
let waiting = false;

const token = new URLSearchParams(location.search).get("c");
const base = token ? `/api/c/${encodeURIComponent(token)}` : null;

sendButton.append(icon("send"));
mic.append(icon("mic"));

async function api<T>(path: string, init?: RequestInit): Promise<T> {
  const res = base ? await fetch(path, init) : await authFetch(path, init);
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new ApiError(data.error ?? `HTTP ${res.status}`, res.status);
  return data as T;
}

let loadError = false;
function status(text: string, error = false) {
  loadError = false;
  stateEl.textContent = text;
  stateEl.className = error ? "error" : "";
}

/// A customer link that stopped working (wrong, or replaced by a new one): say so once
/// and stop asking the server.
let dead = false;
function linkDead() {
  dead = true;
  title.textContent = "Chat link not working";
  subtitle.textContent = "";
  status("This chat link does not work. Ask the shop for a new one.", true);
  form.hidden = true;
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

/// Server times are UTC "YYYY-MM-DD HH:MM:SS"; show them in the phone's own time zone.
function when(created: string): Date {
  return new Date(`${created.replace(" ", "T")}Z`);
}

const TIME = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" });
const DAY = new Intl.DateTimeFormat(undefined, { weekday: "short", day: "numeric", month: "short" });

function dayLabel(d: Date): string {
  if (Number.isNaN(d.getTime())) return "";
  const today = new Date();
  const yesterday = new Date(today);
  yesterday.setDate(today.getDate() - 1);
  if (d.toDateString() === today.toDateString()) return "Today";
  if (d.toDateString() === yesterday.toDateString()) return "Yesterday";
  return DAY.format(d);
}

const fetchQuote = (id: number) => api<QuoteCard>(base ? `${base}/quotes/${id}` : `/api/quotes/${id}`);

function bubble(m: Message) {
  const quoteId = quoteIdFrom(m.pdf_url);
  if (quoteId !== null) {
    // A sent quotation: card with items, totals, Pay and PDF instead of the raw text.
    const b = el("div", `msg ${m.direction} has-card`);
    const notes = extraText(m.text);
    if (notes) b.append(el("p", "qc-notes", notes));
    b.append(quoteCard(quoteId, m, fetchQuote, base ? startAdding : undefined));
    const d = when(m.created_at);
    b.append(el("time", "time", Number.isNaN(d.getTime()) ? m.created_at : TIME.format(d)));
    return b;
  }
  const b = el("div", `msg ${m.direction}`, m.text);
  if (m.pdf_url || m.upi_url || m.qr_url) {
    const files = el("div", "files");
    if (m.pdf_url) {
      const invoice = m.pdf_url.endsWith("/invoice.pdf");
      const label = invoice ? "Download tax invoice" : m.pdf_url.endsWith("/catalogue.pdf") ? "Catalogue PDF" : "Quotation PDF";
      const a = link(m.pdf_url, label);
      a.className = "button";
      files.append(a);
    }
    if (m.upi_url) {
      const a = link(m.upi_url, "Pay with UPI");
      a.className = "button primary";
      files.append(a);
    }
    if (m.qr_url) {
      const img = el("img");
      img.src = m.qr_url;
      img.alt = "UPI payment QR code";
      files.append(img);
    }
    b.append(files);
  }
  if (m.direction === "out") b.append(speakButton(m.text));
  const d = when(m.created_at);
  const valid = !Number.isNaN(d.getTime());
  const time = el("time", "time", valid ? TIME.format(d) : m.created_at);
  if (valid) time.dateTime = d.toISOString();
  b.append(time);
  return b;
}

/// Read a shop message aloud with the browser's voice, in the chosen language when the
/// device has a voice for it.
function speakButton(text: string) {
  const btn = el("button", "speak");
  btn.type = "button";
  btn.title = "Read aloud";
  btn.setAttribute("aria-label", "Read this message aloud");
  btn.append(icon("speaker"));
  if (!("speechSynthesis" in window)) btn.hidden = true;
  btn.addEventListener("click", () => {
    const synth = window.speechSynthesis;
    if (synth.speaking) {
      synth.cancel();
      return;
    }
    const u = new SpeechSynthesisUtterance(text);
    const script = /[\u0C80-\u0CFF]/.test(text) ? "kn-IN" : /[\u0900-\u097F]/.test(text) ? "hi-IN" : lang.value || "en-IN";
    u.lang = script;
    const voice = synth.getVoices().find((v) => v.lang.replace("_", "-").startsWith(script.slice(0, 2)));
    if (voice) u.voice = voice;
    synth.speak(u);
  });
  return btn;
}

function typing() {
  const t = el("div", "typing");
  t.setAttribute("role", "img");
  t.setAttribute("aria-label", "The shop is typing");
  t.append(el("span"), el("span"), el("span"));
  return t;
}

let lastMessages: Message[] = [];

function render(messages: Message[], force = false) {
  const key = `${messages.map((m) => m.id).join(",")}|${waiting}`;
  if (key === lastRendered && !force) return;
  lastRendered = key;
  const nearBottom = thread.scrollHeight - thread.scrollTop - thread.clientHeight < 120;
  const nodes: HTMLElement[] = [];
  let lastDay = "";
  for (const m of messages) {
    const day = dayLabel(when(m.created_at));
    if (day && day !== lastDay) nodes.push(el("div", "day", day));
    lastDay = day;
    nodes.push(bubble(m));
  }
  if (waiting) nodes.push(typing());
  if (!nodes.length) {
    nodes.push(
      el(
        "p",
        "empty",
        base ? "Send what you need: item names and quantities, in any language. You can also speak." : "No messages yet.",
      ),
    );
  }
  thread.replaceChildren(...nodes);
  stick = nearBottom || force;
  if (stick) thread.scrollTop = thread.scrollHeight;
}

// Quote cards and QR images load after the thread is drawn and make it taller: keep the
// newest message in view unless the reader has scrolled up.
let stick = true;
thread.addEventListener("scroll", () => {
  stick = thread.scrollHeight - thread.scrollTop - thread.clientHeight < 120;
});
new ResizeObserver(() => {
  if (stick) thread.scrollTop = thread.scrollHeight;
}).observe(thread);
new MutationObserver(() => {
  if (stick) thread.scrollTop = thread.scrollHeight;
}).observe(thread, { childList: true, subtree: true });

async function load(): Promise<Message[] | null> {
  if (base) return (await api<Me>(base)).messages;
  const id = Number(select.value);
  return id ? api<Message[]>(`/api/chat/${id}`) : null;
}

// The thread is redrawn as a whole, so it is not a live region itself; new messages
// from the shop are announced here instead, once each.
const announcer = document.querySelector<HTMLParagraphElement>("#announce")!;
let lastAnnounced = Number.POSITIVE_INFINITY;
function announce(messages: Message[]) {
  const newest = messages.reduce((m, x) => Math.max(m, x.id), 0);
  if (lastAnnounced !== Number.POSITIVE_INFINITY) {
    const fresh = messages.filter((m) => m.id > lastAnnounced && m.direction === "out");
    if (fresh.length) {
      const last = fresh[fresh.length - 1];
      announcer.textContent = `New message from the shop: ${quoteIdFrom(last.pdf_url) !== null ? "a quotation. " : ""}${last.text.slice(0, 200)}`;
    }
  }
  lastAnnounced = newest;
}

async function refresh(force = false) {
  try {
    const messages = await load();
    if (!messages) return;
    announce(messages);
    lastMessages = messages;
    render(messages, force);
    // "Preparing your quotation" and similar end once the shop has written back.
    if (messages.at(-1)?.direction === "out" && Object.values(STATES).includes(stateEl.textContent ?? "")) status("");
    // Back online: a "Cannot load chat" from an earlier poll no longer applies.
    if (loadError) status("");
  } catch (err) {
    if (base && err instanceof ApiError && err.status === 404) return linkDead();
    status(`Cannot load chat: ${(err as Error).message}`, true);
    loadError = true;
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

function grow() {
  input.style.height = "auto";
  input.style.height = `${Math.min(input.scrollHeight, 140)}px`;
}
input.addEventListener("input", grow);
// Enter sends; Shift+Enter starts a new line.
input.addEventListener("keydown", (e) => {
  if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
    e.preventDefault();
    form.requestSubmit();
  }
});

// "Add items": the next message adds to that quotation instead of starting a new one.
let addingTo: number | null = null;
const adding = el("div", "adding");
adding.hidden = true;
const addingText = el("span");
const addingCancel = el("button", "ghost", "Cancel");
addingCancel.type = "button";
addingCancel.addEventListener("click", () => stopAdding());
adding.append(addingText, addingCancel);
form.before(adding);

function startAdding(quoteId: number) {
  addingTo = quoteId;
  addingText.textContent = `Adding to quotation #${quoteId}. Type the extra items.`;
  adding.hidden = false;
  input.placeholder = `Items to add to quotation #${quoteId}`;
  input.focus();
}

function stopAdding() {
  addingTo = null;
  adding.hidden = true;
  input.placeholder = "Type what you need";
}

form.addEventListener("submit", async (e) => {
  e.preventDefault();
  const message = input.value.trim();
  if (!message || waiting) return;
  const target = addingTo;
  const byPhone = base ? "" : phone.value.trim();
  const body = base ? { message } : byPhone ? { phone: byPhone, message } : { customer_id: Number(select.value), message };
  sendButton.disabled = true;
  waiting = true;
  input.value = "";
  grow();
  // Show the message and the typing dots at once; the model takes a few seconds.
  const pending: Message = {
    id: -1,
    customer_id: 0,
    direction: "in",
    text: target ? `Add to quotation #${target}: ${message}` : message,
    pdf_url: null,
    upi_url: null,
    qr_url: null,
    created_at: new Date().toISOString().slice(0, 19).replace("T", " "),
  };
  render([...lastMessages, pending], true);
  status("");
  try {
    const url = base ? (target ? `${base}/quotes/${target}/add` : `${base}/messages`) : "/api/chat";
    const r = await api<Reply>(url, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    });
    if (byPhone) {
      // A new phone number may have created a customer: show and select it. Without a
      // reply (the shop takes over) find it by the number's last 10 digits.
      phone.value = "";
      await loadCustomers(r.reply?.customer_id);
      if (!r.reply) {
        const digits = byPhone.replace(/\D/g, "").slice(-10);
        const match = [...select.options].find((o) => o.textContent?.replace(/\D/g, "").includes(digits));
        if (match) select.value = match.value;
      }
      writingAs();
    }
    waiting = false;
    if (target) stopAdding();
    status(STATES[r.state] ?? "");
    await refresh(true);
  } catch (err) {
    waiting = false;
    input.value = message;
    grow();
    render(lastMessages, true);
    status(`Not sent: ${(err as Error).message}`, true);
  } finally {
    sendButton.disabled = false;
    input.focus();
  }
});

function writingAs() {
  subtitle.textContent = `Writing as ${select.selectedOptions[0]?.textContent ?? "a customer"}.`;
}

select.addEventListener("change", () => {
  lastRendered = "";
  status("");
  writingAs();
  refresh(true);
});

async function startCustomer() {
  document.querySelector<HTMLElement>(".who")!.hidden = true;
  title.textContent = "Loading chat...";
  subtitle.textContent = "";
  // This customer's own installable app: it opens straight into this chat.
  useManifest(`${base}/manifest.webmanifest`);
  const me = await api<Me>(base!);
  title.textContent = me.shop.name;
  avatar.textContent = me.shop.name.trim().charAt(0).toUpperCase() || "Q";
  subtitle.textContent = `Hello ${me.customer.name}. Quotes and payment links arrive here.`;
  document.title = `${me.shop.name} chat`;
  // Opened from the customer portal: a way back to the list of shops.
  if (new URLSearchParams(location.search).get("from") === "portal") {
    const back = el("a", "icon-button chat-back");
    back.href = "/portal.html";
    back.title = "All shops";
    back.setAttribute("aria-label", "All shops");
    back.append(icon("back"));
    document.querySelector(".chat-head")!.prepend(back);
  }
  const orders = el("button", "icon-button");
  orders.type = "button";
  orders.title = "My orders";
  orders.setAttribute("aria-label", "My orders");
  orders.append(icon("orders"));
  orders.addEventListener("click", async () => {
    const fresh = await api<Me>(base!).catch(() => me);
    openMyOrders({
      shop: fresh.shop,
      quoteIds: fresh.quotes ?? [],
      base: base!,
      fetchQuote,
      upiFor: (id) => lastMessages.find((m) => quoteIdFrom(m.pdf_url) === id && m.upi_url)?.upi_url ?? null,
      reorder: (text) => {
        stopAdding();
        input.value = text;
        grow();
        input.focus();
      },
    });
  });
  headActions.prepend(orders);
  if (!isInstalled()) {
    const install = el("div", "install-row");
    install.append(installButton("Add this chat to your home screen"));
    if (isIos()) install.append(el("p", "meta", "On iPhone: tap Share, then Add to Home Screen."));
    document.querySelector(".chat-head")!.after(install);
  }
  lastMessages = me.messages;
  announce(me.messages);
  render(me.messages, true);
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
    shareOut.textContent = `Link for this customer (old link stopped working): ${url} `;
    const open = el("a", undefined, "Open as this customer");
    open.href = `${location.origin}${r.path}`;
    open.target = "_blank";
    open.rel = "noopener";
    shareOut.append(open);
    await navigator.clipboard?.writeText(url).then(
      () => shareOut.insertBefore(document.createTextNode("Copied. "), open),
      () => {},
    );
  } catch (err) {
    status(`No link: ${(err as Error).message}`, true);
  }
});

if (base) {
  startCustomer().catch(linkDead);
} else {
  // The owner's simulator: a way back to the owner pages, which this page leaves out.
  const back = el("a", "icon-button chat-back");
  back.href = "/dashboard.html";
  back.setAttribute("aria-label", "Back to the dashboard");
  back.title = "Back to the dashboard";
  back.append(icon("back"));
  document.querySelector(".chat-head")!.prepend(back);
  loadCustomers()
    .then(() => select.dispatchEvent(new Event("change")))
    .catch((err) => status(`Cannot load customers: ${(err as Error).message}`, true));
}
const poll = setInterval(() => {
  if (dead) clearInterval(poll);
  else if (!waiting) refresh();
}, POLL_MS);

// Voice input with the browser's speech recognition (Chrome, Edge, Android). The
// transcript goes into the message box to check before sending; nothing is sent by voice.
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

const w = window as unknown as { SpeechRecognition?: RecognitionCtor; webkitSpeechRecognition?: RecognitionCtor };
const SpeechRecognitionCtor = w.SpeechRecognition ?? w.webkitSpeechRecognition;

if (!SpeechRecognitionCtor) {
  mic.hidden = true;
  lang.hidden = true;
} else {
  let active: Recognition | null = null;
  const setListening = (on: boolean) => {
    mic.setAttribute("aria-pressed", String(on));
    mic.setAttribute("aria-label", on ? "Stop listening" : "Speak");
    mic.replaceChildren(icon(on ? "stop" : "mic"));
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
      grow();
    };
    rec.onerror = (e) => status(`Voice input failed: ${e.error}`, true);
    rec.onend = () => {
      active = null;
      setListening(false);
      status("");
      input.focus();
    };
    active = rec;
    setListening(true);
    status("Listening... speak now.");
    rec.start();
  });
}
