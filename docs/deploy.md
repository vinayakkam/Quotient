# Running Quotient

Two ways. Owners sign in with email and password in both; customers use a shop's chat
link or the customer portal.

| | On Vercel | On a laptop |
|---|---|---|
| Guide | [docs/vercel.md](vercel.md) | this page |
| API | a Vercel Function | `quotient-server` on port 3000 |
| Data | Turso (hosted) | SQLite files next to the server |
| Payment reminders | Vercel Cron, once a day on Hobby | every 30 s |

## On a laptop

```sh
cargo run --release -p quotient-server        # API on 127.0.0.1:3000
cd web && pnpm install && pnpm dev             # web app on http://localhost:5173
```

The accounts database (`accounts.db`) and one database per shop (`shops/shop-{id}.db`)
are created next to the server (`docs/multi-shop.md`). The first shop created on this
machine takes over the database from before accounts (`quotient.db`) with all its data.

1. Open `http://localhost:5173/login.html` and **Create a shop**: name, type of shop,
   address, GSTIN (optional), logo (optional), email and password, and the demo
   catalogue if you want one.
2. In **Settings**: Groq API key and UPI ID.

### Reaching it from phones or WhatsApp

Phones on the same Wi-Fi: start the server with `HOST=0.0.0.0` and open
`http://<laptop IP>:5173`. For WhatsApp webhooks or phones elsewhere, give the server a
public URL with a tunnel (`cloudflared tunnel --url http://localhost:3000`) and save it
as **Public URL of this server** in Settings → WhatsApp.

## Who opens what

| Who | Open | Notes |
|---|---|---|
| Owner | `/login.html` | Lands on the dashboard. Sign out at the bottom of the sidebar (phones: More). Install with the *Install* button or Share, Add to Home Screen (iPhone). |
| Customer with a link | The link from **Customers**, *Create link* | No login. Installs as the shop's chat app. |
| Customer, any shop | `/login.html#customer` | Phone and password, then the portal of all shops. |

## When it does not work

| Symptom | Cause and fix |
|---|---|
| 503 "Quotient could not start: ..." on `/api/health` | The reason follows; on Vercel usually a database URL or token (`docs/vercel.md`, step 3). |
| Sent to the sign-in page on every page | The session ended or the cookie was cleared: sign in again. |
| Old page after a deploy | The service worker serves the new page on the next load; reload once. |
