// New enquiry dialog (P2/T27): the owner types in a phone call or a walk-in. The
// customer is picked from the list, or added by phone number or by name. The agent then
// drafts the quote as for a chat message; nothing is sent to the customer until the owner
// approves it.

import { api, el } from "./ui";

type Customer = { id: number; name: string; phone: string | null };
type Result = {
  enquiry_id: number;
  customer_id: number;
  state: "awaiting_approval" | "clarifying" | "out_of_stock" | "no_match" | "failed";
  approval_id?: number;
  question?: string;
  summary?: string;
  error?: string;
};

function label(text: string, control: HTMLElement, hint?: string) {
  const l = el("label");
  l.append(el("span", undefined, text), control);
  if (hint) l.append(el("span", "hint", hint));
  return l;
}

function link(href: string, text: string) {
  const a = el("a", undefined, text);
  a.href = href;
  return a;
}

/// What happened, in words, with where to go next.
function outcome(r: Result): HTMLElement[] {
  const enquiry = link(`/enquiries.html?id=${r.enquiry_id}`, `Open enquiry #${r.enquiry_id}`);
  switch (r.state) {
    case "awaiting_approval":
      return [
        el("p", undefined, "Quote drafted. Check it and approve; nothing has gone to the customer yet."),
        link(`/approval.html?id=${r.approval_id}`, "Review the quote"),
        enquiry,
      ];
    case "clarifying":
      return [el("p", undefined, "The assistant needs more detail. Ask the customer:"), el("blockquote", undefined, r.question ?? ""), enquiry];
    case "out_of_stock":
      return [el("p", undefined, "The items are in the catalogue but not in stock, and there is no safe substitute."), enquiry];
    case "no_match":
      return [el("p", undefined, "Nothing in the catalogue matches. Check the wording or add the product."), enquiry];
    case "failed":
      return [el("p", undefined, `Saved, but the assistant failed: ${r.error ?? "unknown error"}. Retry it from the enquiry.`), enquiry];
  }
}

let dialog: HTMLDialogElement | null = null;

/// Opens the dialog; `onDone` runs after an enquiry was saved (to refresh the page).
export async function openNewEnquiry(onDone?: () => void) {
  dialog?.remove();
  const d = el("dialog", "token-dialog enquiry-dialog");
  dialog = d;
  d.setAttribute("aria-labelledby", "ne-title");
  const form = el("form");
  const title = el("h2", undefined, "New enquiry");
  title.id = "ne-title";
  const intro = el("p", "meta", "For a customer who called or came to the counter.");

  const channel = el("fieldset", "channel");
  channel.append(el("legend", undefined, "How they asked"));
  for (const [value, text] of [
    ["phone", "Phone call"],
    ["walk_in", "Walk-in"],
  ]) {
    const l = el("label", "choice");
    const r = el("input");
    r.type = "radio";
    r.name = "channel";
    r.value = value;
    r.checked = value === "phone";
    l.append(r, el("span", undefined, text));
    channel.append(l);
  }

  const who = el("input");
  who.setAttribute("list", "ne-customers");
  who.autocomplete = "off";
  who.placeholder = "Start typing a name or phone";
  const list = el("datalist");
  list.id = "ne-customers";
  const phone = el("input");
  phone.type = "tel";
  phone.inputMode = "tel";
  phone.placeholder = "10-digit mobile";
  phone.autocomplete = "off";
  const text = el("textarea");
  text.rows = 4;
  text.required = true;
  text.maxLength = 2000;
  text.placeholder = "e.g. 20 PVC pipes half inch and 30 elbows";

  const status = el("p", "status");
  status.setAttribute("role", "status");
  const result = el("div", "result");
  const actions = el("div", "actions");
  const cancel = el("button", undefined, "Close");
  cancel.type = "button";
  const submit = el("button", "primary", "Draft quote");
  submit.type = "submit";
  actions.append(cancel, submit);

  const phoneField = label("Phone", phone, "Needed for a new customer who called. Optional for a walk-in.");
  form.append(
    title,
    intro,
    channel,
    label("Customer", who, "Pick from the list, or type a new name."),
    list,
    phoneField,
    label("What they asked for", text),
    status,
    result,
    actions,
  );
  d.append(form);
  document.body.append(d);
  d.showModal();
  who.focus();

  let customers: Customer[] = [];
  const optionText = (c: Customer) => (c.phone ? `${c.name} · ${c.phone}` : `${c.name} · #${c.id}`);
  try {
    customers = await api<Customer[]>("/api/customers");
    list.replaceChildren(...customers.map((c) => new Option(optionText(c))));
  } catch {
    // The list only helps; a new name or phone still works without it.
  }
  const picked = () => customers.find((c) => optionText(c) === who.value.trim()) ?? null;
  who.addEventListener("input", () => {
    // An existing customer already has their number on file.
    phoneField.hidden = picked() !== null;
  });

  cancel.addEventListener("click", () => d.close());
  d.addEventListener("close", () => d.remove());
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    const ch = (form.querySelector<HTMLInputElement>('input[name="channel"]:checked')?.value ?? "phone") as string;
    const c = picked();
    const body: Record<string, unknown> = { channel: ch, text: text.value.trim() };
    if (c) body.customer_id = c.id;
    else {
      if (who.value.trim()) body.name = who.value.trim();
      if (phone.value.trim()) body.phone = phone.value.trim();
      if (ch === "phone" && !body.phone) {
        status.textContent = "Add the caller's phone number, or pick them from the list.";
        status.className = "status error";
        phone.focus();
        return;
      }
      if (!body.phone && !body.name) {
        status.textContent = "Pick a customer, or type their name.";
        status.className = "status error";
        who.focus();
        return;
      }
    }
    if (!body.text) {
      status.textContent = "Write what the customer asked for.";
      status.className = "status error";
      text.focus();
      return;
    }
    submit.disabled = true;
    status.className = "status";
    status.textContent = "Saving and drafting the quote…";
    result.replaceChildren();
    try {
      const r = await api<Result>("/api/enquiries", { method: "POST", body: JSON.stringify(body) });
      status.textContent = `Enquiry #${r.enquiry_id} saved.`;
      status.className = "status ok";
      result.replaceChildren(...outcome(r));
      text.value = "";
      submit.textContent = "Draft another";
      onDone?.();
    } catch (err) {
      status.textContent = `Not saved: ${(err as Error).message}`;
      status.className = "status error";
    }
    submit.disabled = false;
  });
}

/// A "New enquiry" button for a page header.
export function newEnquiryButton(onDone?: () => void): HTMLButtonElement {
  const b = el("button", "primary", "New enquiry");
  b.type = "button";
  b.addEventListener("click", () => openNewEnquiry(onDone));
  return b;
}
