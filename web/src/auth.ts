// Owner sign-in (P1/T38): the server keeps the login in an HttpOnly session cookie, which
// the browser sends with every same-site request. When it is missing or expired, the API
// answers 401 "login required" and this sends the owner to the sign-in page.

import { clearOffline } from "./offline-store";

/// Signed out or the session ended: offline copies of shop data go too (offline.ts).
export function toLogin() {
  clearOffline();
  const here = `${location.pathname}${location.search}${location.hash}`;
  location.href = `/login.html?next=${encodeURIComponent(here)}`;
}

/// fetch() for owner pages: on 401 "login required", go to the sign-in page.
export async function authFetch(path: string, init: RequestInit = {}): Promise<Response> {
  const res = await fetch(path, { credentials: "same-origin", ...init });
  if (res.status === 401) {
    const body = await res.clone().json().catch(() => ({}));
    if (String(body.error ?? "").includes("login required")) toLogin();
  }
  return res;
}

export type Me = { user_id: number; email: string; shop_id: number; shop_name: string };

/// The signed-in owner, or a redirect to the sign-in page.
/// Only a 401 means signed out: with no network, or the server down behind Vercel (502),
/// the page stays and shows its offline copy instead of bouncing to the sign-in page.
export async function requireLogin(): Promise<Me | null> {
  const res = await fetch("/api/auth/me", { credentials: "same-origin" }).catch(() => null);
  if (res?.ok) return (await res.json()) as Me;
  if (res?.status === 401) toLogin();
  return null;
}

export async function logout() {
  await fetch("/api/auth/logout", { method: "POST", credentials: "same-origin" }).catch(() => {});
  clearOffline();
  location.href = "/login.html";
}
