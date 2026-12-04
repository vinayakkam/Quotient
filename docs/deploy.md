# Deploying the web app on Vercel

```
phone / laptop ──https──> Vercel (web/dist + /api proxy function) ──https──> tunnel ──> Rust server + SQLite (laptop)
```

- **Vercel** serves the built web app and forwards every `/api/...` request to the Rust
  server through one Edge Function (`web/api/proxy.ts`). The browser sees one origin,
  so there is no CORS setup.
- **The Rust server and SQLite stay on the laptop.** Vercel functions are short-lived and
  have no disk, so the server cannot run there. A tunnel gives it a public `https` URL.
  For a permanent setup, run the server on any container host (Fly.io, Railway, a VPS)
  and use that URL instead of the tunnel.

## 1. Run the server with an owner token

Requests that come through Vercel are not local, so the owner pages need `OWNER_TOKEN`.
In `.env`:

```sh
HOST=127.0.0.1                 # the tunnel connects locally; nothing else needs to reach it
OWNER_TOKEN=<32 random characters>   # e.g. openssl rand -hex 16
```

```sh
cargo run --release -p quotient-server
```

## 2. Start a tunnel

```sh
cloudflared tunnel --url http://localhost:3000   # prints https://<words>.trycloudflare.com
# or
ngrok http 3000
```

On the laptop, open settings at `http://localhost:5173/` and save the tunnel
URL as **Public URL of this server** in the WhatsApp card. The server then accepts that
host name. If you do not use WhatsApp, put the tunnel host in `ALLOWED_HOSTS` instead.

## 3. Create the Vercel project

1. https://vercel.com/new → import the `Quotient` GitHub repository.
2. **Root Directory:** `web`. Vercel reads `web/vercel.json` for the rest (Vite, `pnpm build`,
   output `dist`, the `/api` rewrite and headers).
3. **Environment variable:** `QUOTIENT_API_ORIGIN` = the tunnel URL from step 2, for
   example `https://words.trycloudflare.com` (no trailing path).
4. Deploy. You get `https://<project>.vercel.app`.

With the CLI instead: `cd web && npx vercel link`, then
`npx vercel env add QUOTIENT_API_ORIGIN` and `npx vercel --prod`.

A free tunnel URL changes when the tunnel restarts. Then update `QUOTIENT_API_ORIGIN`
in the Vercel project (Settings → Environment Variables) and redeploy: an environment
change only applies to new deployments.

## 4. Tell the server its public address

In settings on the laptop, card **Web app**: set **Public web app URL** to
`https://<project>.vercel.app`. Customer chat links now point there.

## 5. Use it

| Who | Open | Notes |
|---|---|---|
| Owner, any device | `https://<project>.vercel.app/dashboard.html` | Enter `OWNER_TOKEN` once per browser. Install with the *Install* button (Android, desktop Chrome or Edge) or Share → Add to Home Screen (iPhone). |
| Customer | The link from *Customer link* on the chat page | No token or login. Installs as the shop's chat app and opens straight into that conversation. |
| Settings | `http://localhost:5173/` on the laptop only | Changing settings through Vercel is refused on purpose. |

## Check that it works

```sh
curl https://<project>.vercel.app/api/health          # ok
curl https://<project>.vercel.app/api/orders          # 401: needs the owner token
curl -H "Authorization: Bearer $OWNER_TOKEN" https://<project>.vercel.app/api/orders
```

| Symptom | Cause and fix |
|---|---|
| 503 "QUOTIENT_API_ORIGIN is not set" | Add the variable in Vercel and redeploy. |
| 502 "server is not reachable" | The tunnel or the server is down, or the tunnel URL changed. |
| 421 "host is not allowed" | Save the tunnel URL as *Public URL of this server*, or add its host to `ALLOWED_HOSTS`. |
| 401 on every owner page | Wrong or missing owner token. Clear site data in the browser to be asked again. |
| Old page after a deploy | The service worker serves the new page on the next load; reload once. |
