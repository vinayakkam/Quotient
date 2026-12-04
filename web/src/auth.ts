// Owner token for using the pages from another device (the server's OWNER_TOKEN).
// On the machine running the server no token is needed and none is asked for.

import { clearOffline } from "./offline-store";

const KEY = "quotient_owner_token";

/// fetch() that adds `Authorization: Bearer <token>` when one is saved. If the server
/// asks for the owner token, shows the sign-in dialog once, saves it and retries.
export async function authFetch(path: string, init: RequestInit = {}): Promise<Response> {
  const send = () => {
    const headers = new Headers(init.headers);
    const token = localStorage.getItem(KEY);
    if (token) headers.set("authorization", `Bearer ${token}`);
    return fetch(path, { ...init, headers });
  };
  const res = await send();
  if (res.status !== 401) return res;
  const body = await res.clone().json().catch(() => ({}));
  if (!String(body.error ?? "").includes("owner token")) return res;
  // This browser is not (or no longer) allowed in: drop any offline copies of shop data.
  clearOffline();
  const entered = await askToken();
  if (!entered) return res;
  localStorage.setItem(KEY, entered);
  const retry = await send();
  // A wrong token is not kept, so the next request asks again.
  if (retry.status === 401) localStorage.removeItem(KEY);
  return retry;
}

let asking: Promise<string | null> | null = null;

/// One sign-in dialog at a time: requests that fail together wait for the same answer.
function askToken(): Promise<string | null> {
  asking ??= showDialog().finally(() => {
    asking = null;
  });
  return asking;
}

function showDialog(): Promise<string | null> {
  return new Promise((resolve) => {
    const dialog = document.createElement("dialog");
    dialog.className = "token-dialog";
    dialog.setAttribute("aria-labelledby", "token-title");
    const form = document.createElement("form");
    form.method = "dialog";
    const title = document.createElement("h2");
    title.id = "token-title";
    title.textContent = "Sign in to the shop";
    const help = document.createElement("p");
    help.className = "meta";
    help.textContent = "This device is not the shop laptop. Enter the owner token (OWNER_TOKEN in the server's .env). It is saved in this browser only.";
    const label = document.createElement("label");
    label.htmlFor = "owner-token";
    label.textContent = "Owner token";
    const input = document.createElement("input");
    input.id = "owner-token";
    input.type = "password";
    input.autocomplete = "current-password";
    input.required = true;
    input.minLength = 16;
    const row = document.createElement("div");
    row.className = "token-actions";
    const cancel = document.createElement("button");
    cancel.type = "button";
    cancel.textContent = "Cancel";
    const ok = document.createElement("button");
    ok.type = "submit";
    ok.className = "primary";
    ok.textContent = "Sign in";
    row.append(cancel, ok);
    form.append(title, help, label, input, row);
    dialog.append(form);
    document.body.append(dialog);

    const done = (value: string | null) => {
      dialog.close();
      dialog.remove();
      resolve(value);
    };
    form.addEventListener("submit", (e) => {
      e.preventDefault();
      if (!input.reportValidity()) return;
      done(input.value.trim());
    });
    cancel.addEventListener("click", () => done(null));
    dialog.addEventListener("cancel", (e) => {
      e.preventDefault();
      done(null);
    });
    dialog.showModal();
    input.focus();
  });
}
