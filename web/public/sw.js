// Quotient service worker (docs/ui.md §3). Caches the app shell only:
// - pages: network first, cached copy when offline;
// - hashed build assets and icons: cache first (their names change with their content);
// - /api: never cached, so prices, stock and approvals are always live.

const CACHE = "quotient-shell-v13";
const PAGES = ["/portal.html", "/dashboard.html", "/approvals.html", "/enquiries.html", "/orders.html", "/customers.html", "/owner.html", "/approval.html", "/edit-quote.html", "/chat.html", "/catalog.html", "/database.html", "/metrics.html", "/audit.html", "/"];

self.addEventListener("install", (event) => {
  event.waitUntil(caches.open(CACHE).then((c) => c.addAll(PAGES)).catch(() => {}));
  self.skipWaiting();
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((keys) => Promise.all(keys.filter((k) => k !== CACHE).map((k) => caches.delete(k))))
      .then(() => self.clients.claim()),
  );
});

self.addEventListener("fetch", (event) => {
  const req = event.request;
  const url = new URL(req.url);
  if (req.method !== "GET" || url.origin !== self.location.origin || url.pathname.startsWith("/api/")) {
    return;
  }
  if (req.mode === "navigate") {
    // Cache by path only: a customer link's ?c= token is never stored as a cache key.
    const key = url.pathname;
    event.respondWith(
      fetch(req)
        .then((res) => {
          if (res.ok) {
            const copy = res.clone();
            caches.open(CACHE).then((c) => c.put(key, copy));
          }
          return res;
        })
        .catch(() => caches.match(key).then((hit) => hit ?? caches.match("/dashboard.html"))),
    );
    return;
  }
  if (url.pathname.startsWith("/assets/") || url.pathname.startsWith("/icons/")) {
    event.respondWith(
      caches.match(req).then(
        (hit) =>
          hit ??
          fetch(req).then((res) => {
            if (res.ok) {
              const copy = res.clone();
              caches.open(CACHE).then((c) => c.put(req, copy));
            }
            return res;
          }),
      ),
    );
  }
});
