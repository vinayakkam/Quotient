// Vercel Edge Function: vercel.json rewrites /api/<path> here as /api/proxy?path=<path>,
// and this forwards the request to the Rust server, so the web app
// and its API share one origin (no CORS). The server's address comes from the Vercel
// environment variable QUOTIENT_API_ORIGIN, e.g. https://abc.trycloudflare.com, so a new
// tunnel URL needs no commit. See docs/deploy.md.
//
// The server sees these requests as remote (X-Forwarded-For): owner pages need the
// OWNER_TOKEN, customer links work as they are, and settings stay local-only.

export const config = { runtime: "edge" };

const HOP_BY_HOP = ["host", "connection", "keep-alive", "transfer-encoding", "upgrade", "content-length"];

export default async function handler(req: Request): Promise<Response> {
  const origin = (process.env.QUOTIENT_API_ORIGIN ?? "").replace(/\/+$/, "");
  if (!/^https?:\/\//.test(origin)) {
    return Response.json(
      { error: "QUOTIENT_API_ORIGIN is not set in the Vercel project; see docs/deploy.md" },
      { status: 503 },
    );
  }
  const url = new URL(req.url);
  const path = url.searchParams.get("path") ?? "";
  url.searchParams.delete("path");
  if (path.split("/").some((seg) => seg === ".." || seg === ".")) {
    return Response.json({ error: "bad path" }, { status: 400 });
  }
  const query = url.searchParams.toString();
  const target = `${origin}/api/${path}${query ? `?${query}` : ""}`;
  const headers = new Headers(req.headers);
  for (const h of HOP_BY_HOP) headers.delete(h);
  headers.set("x-forwarded-host", url.host);
  headers.set("x-forwarded-proto", "https");
  // Free ngrok tunnels show a warning page to browsers unless this header is sent.
  headers.set("ngrok-skip-browser-warning", "1");

  const hasBody = req.method !== "GET" && req.method !== "HEAD";
  try {
    const res = await fetch(target, {
      method: req.method,
      headers,
      body: hasBody ? req.body : undefined,
      redirect: "manual",
      // Needed to stream a request body with fetch.
      ...(hasBody ? { duplex: "half" } : {}),
    } as RequestInit);
    const out = new Headers(res.headers);
    for (const h of HOP_BY_HOP) out.delete(h);
    out.set("cache-control", "no-store");
    return new Response(res.body, { status: res.status, statusText: res.statusText, headers: out });
  } catch {
    return Response.json(
      { error: "the shop's server is not reachable right now; try again shortly" },
      { status: 502 },
    );
  }
}
