# Quotient

AI operations copilot for Indian micro and small businesses: enquiry to quote to payment, with owner approval at every step. Built for TechSiege 2026.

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

Pages: `/` settings, `/chat.html` customer chat, `/owner.html` owner view (metrics, approval queue, orders with Mark paid, audit log).

Check: `curl localhost:3000/api/health` returns `ok`.

The server also runs the payment follow-up scheduler: an unpaid order gets a reminder drafted into the approval queue `FOLLOWUP_DELAY_MINUTES` after it was created (default 2, for the demo). Set `SHOP_UPI_ID` to enable payment links. When the money arrives, the owner confirms the order with `POST /api/orders/{id}/paid` (body `{}` or `{"reference": "<UPI transaction id>"}`), which also stops its reminders.

The five demo scenarios from the plan run end to end through the API, with the model mocked, in one test:

```sh
cargo test -p quotient-server e2e
```

`GET /api/metrics` shows the demo numbers: time per enquiry and minutes saved against a manual baseline (`METRICS_BASELINE_MINUTES`, default 12), actions done automatically against those the owner approved, errors recovered, and orders and revenue.

Try the agent from the command line (needs `GROQ_API_KEY`; uses the demo data):

```sh
cargo run -p quotient-agent --bin quotient-cli -- --enquiry 1
cargo run -p quotient-agent --bin quotient-cli -- --customer 1 "Need 20 PVC pipe half inch and 30 elbow"
```

## Team

- P1: Vinayak Kamath
- P2: Kashish R Shetty

## WhatsApp (optional, Twilio sandbox)

1. Expose the server with a tunnel, e.g. `ngrok http 3000`.
2. In the settings panel (`http://localhost:5173/`) fill in the Twilio account SID, auth token, WhatsApp sender (`whatsapp:+14155238886` for the sandbox) and the tunnel's https URL.
3. In the Twilio console set the sandbox "When a message comes in" webhook to `<tunnel URL>/api/whatsapp/webhook` (HTTP POST).
4. Join the sandbox from your phone and send an order. Replies come back on WhatsApp; approved quotes are pushed there with the UPI link.

Requests without a valid Twilio signature are refused. The quote PDF is not attached on WhatsApp (Twilio would need a public URL for it); it stays in the web chat.
