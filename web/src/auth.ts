// Owner token for using the pages from another device (the server's OWNER_TOKEN).
// On the machine running the server no token is needed and none is asked for.

const KEY = "quotient_owner_token";

/// fetch() that adds `Authorization: Bearer <token>` when one is saved. If the server
/// asks for the owner token, prompts once, saves it in this browser and retries.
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
  const entered = window.prompt("Owner token (OWNER_TOKEN on the server):");
  if (!entered?.trim()) return res;
  localStorage.setItem(KEY, entered.trim());
  const retry = await send();
  // A wrong token is not kept, so the next request asks again.
  if (retry.status === 401) localStorage.removeItem(KEY);
  return retry;
}
