# Deploying Quotient

There are two ways to put Quotient online. Owners sign in with their email and password
in both (no `OWNER_TOKEN`), and customers use a shop's chat link or the customer portal.

| | Everything on Vercel | Server on the laptop |
|---|---|---|
| Guide | [docs/vercel.md](vercel.md) | this page |
| Where the API runs | a Vercel Function | the shop laptop, through a tunnel |
| Data | Turso (hosted) | SQLite files on the laptop |
| Laptop must stay on | no | yes |
| Payment reminders | Vercel Cron, once a day on Hobby | every 30 s, on the laptop |

Use **everything on Vercel** for a shared or long-running setup. Use the laptop setup to
demo with data you already have on the laptop.

## Server on the laptop, web app on Vercel

```
phone / laptop ──https──> Vercel (web/dist + /api proxy function) ──https──> tunnel ──> Rust server + SQLite (laptop)
```

- **Vercel** serves the built web app and forwards every `/api/...` request to the Rust
  server through one Edge Function (`web/api/proxy.ts`). The browser sees one origin,
  so there is no CORS setup and the sign-in cookie works.
- **The Rust server and the databases stay on the laptop.** A tunnel gives the server a
  public `https` URL. A container host (Fly.io, Railway, a VPS) works the same way with
  its own URL instead of the tunnel.

### 1. Run the server

```sh
cargo run --release -p quotient-server
```

It listens on `127.0.0.1:3000`; the tunnel connects locally, so nothing else needs to
reach it. The accounts database (`accounts.db`) and one database per shop
(`shops/shop-{id}.db`) are created next to it (`docs/multi-shop.md`).

### 2. Start a tunnel

```sh
cloudflared tunnel --url http://localhost:3000   # prints https://<words>.trycloudflare.com
# or
ngrok http 3000
```

### 3. Create the Vercel project

1. https://vercel.com/new: import the `Quotient` GitHub repository.
2. **Root Directory:** `web`. Vercel then reads `web/vercel.json` (Vite, `pnpm build`,
   output `dist`, the `/api` rewrite to the proxy and the headers). Leaving the root at
   the repository root deploys the full-Vercel setup instead.
3. **Environment variable:** `QUOTIENT_API_ORIGIN` = the tunnel URL from step 2, for
   example `https://words.trycloudflare.com` (no trailing path).
4. Deploy. You get `https://<project>.vercel.app`.

With the CLI instead: `cd web && npx vercel link`, then
`npx vercel env add QUOTIENT_API_ORIGIN` and `npx vercel --prod`.

A free tunnel URL changes when the tunnel restarts. Then update `QUOTIENT_API_ORIGIN`
in the Vercel project (Settings, Environment Variables) and redeploy: an environment
change only applies to new deployments.

### 4. Create the shop and fill in its settings

1. Open `https://<project>.vercel.app/login.html` and **Create a shop**: name, type of
   shop, address, GSTIN (optional), logo (optional), email and password, and the demo
   catalogue if you want one.
   - On the laptop itself (`http://localhost:5173/login.html`), the first shop created
     takes over the database from before accounts (`quotient.db`) with all its data.
2. In **Settings** (any device, signed in): Groq API key, UPI ID, and under **Web app**
   the **Public web app URL** `https://<project>.vercel.app`, so customer chat links
   point there. For WhatsApp, the webhook URL to paste into Meta or Twilio is shown in
   the WhatsApp card (`/api/s/<shop id>/whatsapp/...`).

### 5. Use it

| Who | Open | Notes |
|---|---|---|
| Owner, any device | `https://<project>.vercel.app/login.html` | Email and password; lands on the dashboard. Sign out at the bottom of the sidebar (phones: More). Install with the *Install* button (Android, desktop Chrome or Edge) or Share, Add to Home Screen (iPhone). |
| Customer with a link | The link from **Customers**, *Create link* | No login. Installs as the shop's chat app and opens straight into that conversation. |
| Customer, any shop | `https://<project>.vercel.app/login.html#customer` | Phone and password, then the portal of all shops (`/portal.html`); **Chat and order** opens that shop's chat. |

### Check that it works

```sh
curl https://<project>.vercel.app/api/health      # ok
curl https://<project>.vercel.app/api/orders      # 401: login required
```

| Symptom | Cause and fix |
|---|---|
| 503 "QUOTIENT_API_ORIGIN is not set" | Add the variable in Vercel and redeploy. |
| 502 "server is not reachable" | The tunnel or the server is down, or the tunnel URL changed. The owner app shows its offline copy meanwhile. |
| Sent to the sign-in page on every page | The session ended or the cookie was cleared: sign in again. |
| Old page after a deploy | The service worker serves the new page on the next load; reload once. |
