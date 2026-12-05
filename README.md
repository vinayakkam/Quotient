# Quotient

AI operations copilot for Indian micro and small businesses: enquiry to quote to payment, with owner approval at every step. Built for TechSiege 2026.

Live: [quotient-wine.vercel.app](https://quotient-wine.vercel.app)

## Screenshots

Owner dashboard: pending approvals, the latest customer chat and shop activity.

![Owner dashboard](docs/screenshots/dashboard.webp)

A Hinglish order quoted in about 3 seconds. PPC cement was out of stock, so the assistant chose OPC 53 Grade; 1 sq mm wire became 1.5 sq mm (substitutes are only ever the same or a higher rating). The owner approves, edits or rejects.

![Approval screen](docs/screenshots/approval.webp)

The customer's phone: quote card with UPI payment, My orders, and phone sign-in.

<p>
  <img src="docs/screenshots/phone-quote.webp" alt="Quote card with UPI payment" width="260">
  <img src="docs/screenshots/phone-orders.webp" alt="My orders" width="260">
  <img src="docs/screenshots/phone-login.webp" alt="Customer sign-in" width="260">
</p>

GST tax invoice, sent to the customer's chat when the order is marked paid (UPI, cash or card).

![GST tax invoice](docs/screenshots/invoice.webp)

Metrics, and the dashboard in dark mode.

![Metrics](docs/screenshots/metrics.webp)

![Dashboard in dark mode](docs/screenshots/dashboard-dark.webp)

Screenshots use a demo shop; the GSTIN and UPI ID are made up.

## Layout

| Path | Contents | Owner |
|---|---|---|
| `crates/server` | axum HTTP API, background scheduler (binary `quotient-server`) | Both |
| `crates/agent` | Groq LLM client and tool-use agent loop | P1 |
| `crates/core` | Data layer: catalog, quotes, orders, approvals, audit log | P2 |
| `web` | TypeScript + Vite client | Both |
| `docs` | [plan](docs/plan.md), [task split](docs/TaskSplit.md) | — |

## Run

Requires Rust (stable) and Node with pnpm.

```sh
cp .env.example .env        # then set GROQ_API_KEY
cargo run -p quotient-server   # API on http://localhost:3000
cd web && pnpm install && pnpm dev   # web on http://localhost:5173, proxies /api to :3000
```

Pages: `/dashboard.html` home (today's KPIs, pending approvals, latest chat, shop activity), `/approvals.html` waiting and decided approvals, `/enquiries.html` every enquiry with detail and retry, `/orders.html` orders with mark paid (UPI, cash or card), send reminder and payment link, `/customers.html` customers with history, GSTIN and chat link, `/metrics.html` totals and per-day charts, `/audit.html` audit timeline filtered by who and what, `/` settings, `/chat.html` customer chat (theme toggle, My orders with PDFs and Order again, Add items on an unpaid quote), `/catalog.html` products, stock, GST and HSN, `/database.html` read-only view of every table. The search box in the top bar (`/` or Ctrl+K) finds enquiries, orders, customers and products from any owner page. **New enquiry** on the dashboard and enquiries page lets the owner type in a phone call or walk-in. Without a network, the dashboard and orders show the last loaded data under an Offline banner with its time; actions are off until the connection is back.

Inventory endpoints (owner only): `GET/POST /api/products`, `GET/PATCH /api/products/{id}` (name, unit, price, GST, HSN, category), `POST /api/products/{id}/restock` `{qty, note?}`, `PUT /api/products/{id}/stock` `{stock_qty, reason}`, `PUT /api/categories/{category}/gst` `{gst_rate_bps}`. Read-only database: `GET /api/db`, `GET /api/db/{table}?q=&limit=&offset=` (settings values are never shown). Every change is in the audit log; quotes already drafted keep their prices.

Check: `curl localhost:3000/api/health` returns `ok`.

The server also runs the payment follow-up scheduler: an unpaid order gets a reminder drafted into the approval queue `FOLLOWUP_DELAY_MINUTES` after it was created (default 2, for the demo). Set `SHOP_UPI_ID` to enable payment links. When the money arrives, the owner confirms the order with `POST /api/orders/{id}/paid` (body `{}` or `{"reference": "<UPI transaction id>"}`), which also stops its reminders.

The five demo scenarios from the plan run end to end through the API, with the model mocked, in one test:

```sh
cargo test -p quotient-server e2e
```

`GET /api/dashboard` gives the dashboard cards for the shop's day (IST unless `?tz_offset_minutes=`): enquiries, quotes sent, orders paid (with amount) and time saved per enquiry, each with yesterday's figure and the percent change, plus pending approvals.

`GET /api/activity?limit=&before=` is the shop activity feed (quotes approved and sent, payments, reminders, restocks, with the customer), newest first. `GET /api/search?q=` searches enquiries, orders, customers and products by text, phone, SKU, HSN or GSTIN, and jumps by reference (`ORD-21`, `Q-9`, `ENQ-7`, `#7`).

`GET /api/metrics` shows the demo numbers: time per enquiry and minutes saved against a manual baseline (`METRICS_BASELINE_MINUTES`, default 12), actions done automatically against those the owner approved, errors recovered, and orders and revenue. `GET /api/metrics/daily?days=14` gives the same per shop day (enquiries, quotes sent, orders paid, money in, minutes saved) for the charts.

`GET /api/audit` lists the audit log newest first; `?actor=` (agent, owner, customer, system), `?action=` (an action such as `order.paid` or a group such as `tool`) and `?before=<id>` filter and page it. `GET /api/audit/actions` counts each action.

Tax invoice: once an order is paid, `GET /api/orders/{id}/invoice.pdf` (and the customer's own `/api/c/{token}/orders/{id}/invoice.pdf`) gives a GST tax invoice: invoice number per financial year, shop and customer GSTIN, place of supply, HSN per line, CGST + SGST within the shop's state or IGST across states, and the total in words. Marking an order paid sends it to the customer's chat. Set `SHOP_GSTIN` and `SHOP_ADDRESS` in settings first.

`POST /api/enquiries` with `{"channel": "phone" | "walk_in", "customer_id": 1 | "phone": "98…" | "name": "…", "text": "…"}` records an enquiry the owner took by phone or at the counter and runs the assistant on it. Nothing is sent to the customer; the draft waits for approval.

Try the agent from the command line (needs `GROQ_API_KEY`; uses the demo data):

```sh
cargo run -p quotient-agent --bin quotient-cli -- --enquiry 1
cargo run -p quotient-agent --bin quotient-cli -- --customer 1 "Need 20 PVC pipe half inch and 30 elbow"
```

## Deploy

On Vercel with Turso: [docs/vercel.md](docs/vercel.md). On a laptop: [docs/deploy.md](docs/deploy.md). Installs as an app on phones.

## Many shops

One server, many shops, each with its own login and data: [docs/multi-shop.md](docs/multi-shop.md).

## Team

- P1: Vinayak Kamath
- P2: Kashish R Shetty

## WhatsApp (optional, Twilio sandbox)

Two ways: [Meta Cloud API](docs/whatsapp-meta.md) (recommended, free two-way test number) or [Twilio](docs/whatsapp.md).

1. Expose the server with a tunnel, e.g. `ngrok http 3000`.
2. In the settings panel (`http://localhost:5173/`) fill in the Twilio account SID, auth token, WhatsApp sender (`whatsapp:+14155238886` for the sandbox) and the tunnel's https URL.
3. In the Twilio console set the sandbox "When a message comes in" webhook to the URL shown in the shop's WhatsApp settings card (`<public URL>/api/s/<shop id>/whatsapp/webhook`, HTTP POST).
4. Join the sandbox from your phone and send an order. Replies come back on WhatsApp; approved quotes are pushed there with the UPI link.

Requests without a valid Twilio signature are refused. Every other owner route needs the owner to be signed in. The quote PDF is not attached on WhatsApp (Twilio would need a public URL for it); it stays in the web chat.

## Security

- Owners sign in with email and password (Argon2id hashes, session in an HttpOnly, SameSite=Lax cookie); customers of the portal have their own login and cookie, and neither works as the other (`docs/multi-shop.md`).
- The server listens on `127.0.0.1` by default; `HOST=0.0.0.0` opens it to the network.
- Each shop has its own database, so no request can reach another shop's data.
- Open to everyone: `/api/health`, sign-up and login, customer chat links (checked by their token), the WhatsApp webhooks (checked by Meta's or Twilio's signature), and the follow-up cron (checked by `CRON_SECRET`).
- Each customer (`/api/chat`) and each WhatsApp number may send `CHAT_MESSAGES_PER_MINUTE` messages a minute (default 10), since every message costs a Groq call.

## Contributing

- One branch per task (`docs/TaskSplit.md`), a pull request into `main`; never commit to `main`.
- Conventional Commits (`feat(agent): ...`, `fix(web): ...`, `docs: ...`), small and focused.
- No AI attribution in commits, PR titles or descriptions (no `Co-Authored-By` assistant lines, no "Generated with" footers). Run `git config core.hooksPath .githooks` once per clone: the `commit-msg` hook rejects such lines, and CI (`no-ai-attribution`) checks every PR.
- Before pushing: `cargo test --workspace`, `cargo clippy --workspace --all-targets`, `cd web && pnpm exec tsc --noEmit`.
