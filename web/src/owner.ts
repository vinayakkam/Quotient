// Owner pages (P2/T14): approval queue first. Polls so new drafts appear without a reload.
// All text is set with textContent, never innerHTML.

type Approval = {
  id: number;
  action_type: string;
  payload: Record<string, unknown>;
  status: string;
  owner_note: string | null;
  created_at: string;
};

const flash = document.querySelector<HTMLParagraphElement>("#flash")!;
const approvalsEl = document.querySelector<HTMLDivElement>("#approvals")!;
const POLL_MS = 5000;

const LABELS: Record<string, string> = {
  send_quote: "Send quote",
  reminder: "Payment reminder",
  discount: "Discount",
  payment_link: "Payment link",
};

export async function api<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await fetch(path, {
    ...init,
    headers: { "content-type": "application/json", ...(init?.headers ?? {}) },
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(data.error ?? `HTTP ${res.status}`);
  return data as T;
}

export function el<K extends keyof HTMLElementTagNameMap>(tag: K, cls?: string, text?: string) {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  if (text !== undefined) node.textContent = text;
  return node;
}

export function say(text: string, kind: "ok" | "error") {
  flash.textContent = text;
  flash.className = kind;
}

export function rupees(paise: unknown): string {
  const p = typeof paise === "number" ? paise : 0;
  return `Rs ${(p / 100).toFixed(2)}`;
}

/// Refresh hooks for the other sections, so a decision updates everything at once.
export const refreshers: Array<() => Promise<void>> = [];

async function refreshAll() {
  await Promise.all(refreshers.map((r) => r().catch((e) => say((e as Error).message, "error"))));
}

/// While the owner is typing an edit or a reason, polling must not redraw the queue.
let busy = false;

async function decide(id: number, decision: Record<string, unknown>, done: string) {
  try {
    await api(`/api/approvals/${id}/decision`, { method: "POST", body: JSON.stringify(decision) });
    say(done, "ok");
  } catch (err) {
    say(`Approval ${id}: ${(err as Error).message}`, "error");
  }
  busy = false;
  await refreshAll();
}

function card(a: Approval): HTMLElement {
  const box = el("article", "card");
  const total = (a.payload.quote as Record<string, unknown> | undefined)?.total_paise ?? a.payload.amount_paise;
  box.append(el("h3", undefined, `${LABELS[a.action_type] ?? a.action_type} #${a.id}${total !== undefined ? ` · ${rupees(total)}` : ""}`));
  box.append(el("div", "meta", `Requested ${a.created_at} UTC`));
  const text = a.payload.customer_message ?? a.payload.summary;
  box.append(el("div", "text", typeof text === "string" ? text : JSON.stringify(a.payload, null, 2)));

  const row = el("div", "row");
  const approve = el("button", undefined, "Approve");
  const edit = el("button", undefined, "Edit");
  const reject = el("button", undefined, "Reject");
  row.append(approve, edit, reject);
  box.append(row);

  approve.addEventListener("click", () => decide(a.id, { decision: "approve" }, `Approved #${a.id}.`));

  edit.addEventListener("click", () => {
    busy = true;
    row.replaceChildren();
    const label = el("label", "meta", "Edit the details (JSON). For a quote, change lines[].qty or unit_price_paise; for a reminder, customer_message.");
    const area = el("textarea");
    area.id = `edit-${a.id}`;
    label.htmlFor = area.id;
    area.value = JSON.stringify(a.payload, null, 2);
    const note = el("input");
    note.placeholder = "Note (optional)";
    note.setAttribute("aria-label", "Note");
    const save = el("button", undefined, "Save edit");
    const cancel = el("button", undefined, "Cancel");
    box.append(label, area);
    row.append(note, save, cancel);
    area.focus();
    save.addEventListener("click", () => {
      let payload: unknown;
      try {
        payload = JSON.parse(area.value);
      } catch {
        say("The edit is not valid JSON.", "error");
        return;
      }
      decide(a.id, { decision: "edit", payload, note: note.value || undefined }, `Edited #${a.id}.`);
    });
    cancel.addEventListener("click", () => {
      busy = false;
      refreshAll();
    });
  });

  reject.addEventListener("click", () => {
    busy = true;
    row.replaceChildren();
    const reason = el("input");
    reason.placeholder = "Reason (required)";
    reason.setAttribute("aria-label", "Reason for rejecting");
    const confirm = el("button", undefined, "Confirm reject");
    const cancel = el("button", undefined, "Cancel");
    row.append(reason, confirm, cancel);
    reason.focus();
    confirm.addEventListener("click", () => {
      if (!reason.value.trim()) {
        say("Give a reason to reject.", "error");
        return;
      }
      decide(a.id, { decision: "reject", reason: reason.value }, `Rejected #${a.id}.`);
    });
    cancel.addEventListener("click", () => {
      busy = false;
      refreshAll();
    });
  });
  return box;
}

async function loadApprovals() {
  if (busy) return;
  const list = await api<Approval[]>("/api/approvals");
  approvalsEl.replaceChildren(...(list.length ? list.map(card) : [el("p", "meta", "Nothing waiting.")]));
}

refreshers.push(loadApprovals);
refreshAll();
setInterval(() => {
  if (!busy) refreshAll();
}, POLL_MS);
