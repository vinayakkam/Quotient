// Approvals list (P2/T19): what waits for the owner, oldest first, with customer, age and
// amount; each row opens P1's approval detail. A Decided tab shows recent decisions.

import "./theme.css";
import "./theme";
import "./shell";
import { ago, api, el, rupees, say } from "./ui";

type Approval = {
  id: number;
  action_type: string;
  status: string;
  created_at: string;
  decided_at: string | null;
  owner_note: string | null;
  customer: string | null;
  payload: {
    quote?: { total_paise?: number; lines?: unknown[] };
    amount_paise?: number;
    enquiry_id?: number;
    order_id?: number;
    replanned_from?: number;
  };
};

const REFRESH_MS = 10_000;
const LABEL: Record<string, string> = {
  send_quote: "Quote",
  reminder: "Payment reminder",
  discount: "Discount",
  payment_link: "Payment link",
};
const STATUS: Record<string, string> = { approved: "Approved", edited: "Edited", rejected: "Rejected" };

const flash = document.querySelector<HTMLParagraphElement>("#flash")!;
const listEl = document.querySelector<HTMLDivElement>("#list")!;
const typeSel = document.querySelector<HTMLSelectElement>("#type")!;
const countEl = document.querySelector<HTMLSpanElement>("#count")!;
const tabs = [...document.querySelectorAll<HTMLButtonElement>('[role="tab"][data-status]')];
let status: "pending" | "decided" = new URLSearchParams(location.search).get("status") === "decided" ? "decided" : "pending";

function reference(a: Approval): string {
  if (a.action_type === "reminder" && a.payload.order_id) return `Order #${a.payload.order_id}`;
  if (a.payload.enquiry_id) return `Enquiry #${a.payload.enquiry_id}`;
  if (a.payload.order_id) return `Order #${a.payload.order_id}`;
  return `Approval #${a.id}`;
}

function row(a: Approval): HTMLAnchorElement {
  const card = el("a", "row-card");
  card.href = `/approval.html?id=${a.id}`;
  const left = el("div");
  const lines = a.payload.quote?.lines?.length;
  const what = [LABEL[a.action_type] ?? a.action_type, reference(a), lines ? `${lines} line${lines === 1 ? "" : "s"}` : ""]
    .filter(Boolean)
    .join(" · ");
  left.append(el("div", "who", a.customer ?? "Unknown customer"), el("div", "meta", what));
  if (a.payload.replanned_from) left.append(el("span", "badge info", "Re-planned"));

  const right = el("div", "right");
  const total = a.payload.quote?.total_paise ?? a.payload.amount_paise;
  if (total !== undefined) right.append(el("span", "amount", rupees(total)));
  if (a.status === "pending") {
    right.append(el("span", "badge strong", "Action required"), el("span", "meta", `Received ${ago(a.created_at)}`));
  } else {
    right.append(el("span", "badge", STATUS[a.status] ?? a.status), el("span", "meta", a.decided_at ? ago(a.decided_at) : ""));
    if (a.owner_note) left.append(el("div", "meta", `Note: ${a.owner_note}`));
  }
  card.setAttribute("aria-label", `${a.customer ?? "Unknown customer"}, ${what}${total !== undefined ? `, ${rupees(total)}` : ""}`);
  card.append(left, right);
  return card;
}

async function load() {
  try {
    const all = await api<Approval[]>(`/api/approvals?status=${status}`);
    const shown = all.filter((a) => !typeSel.value || a.action_type === typeSel.value);
    listEl.replaceChildren(
      ...(shown.length
        ? shown.map(row)
        : [el("p", "empty", status === "pending" ? "Nothing is waiting for you." : "No decisions yet.")]),
    );
    countEl.textContent = status === "pending" ? `${shown.length} waiting` : `${shown.length} recent decisions`;
    flash.textContent = "";
  } catch (e) {
    say(flash, `Cannot load approvals: ${(e as Error).message}`, "error");
  }
}

function select(next: "pending" | "decided") {
  status = next;
  for (const t of tabs) t.setAttribute("aria-selected", String(t.dataset.status === next));
  history.replaceState(null, "", next === "pending" ? location.pathname : `?status=${next}`);
  load();
}

for (const t of tabs) t.addEventListener("click", () => select(t.dataset.status as "pending" | "decided"));
typeSel.addEventListener("change", load);
select(status);
setInterval(() => {
  if (!document.hidden && status === "pending") load();
}, REFRESH_MS);
