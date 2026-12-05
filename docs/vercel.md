# Quotient fully on Vercel

Since P2/T34 the whole of Quotient can run on Vercel from the GitHub repository: the web
app as static files and the Rust API as one Vercel Function. No laptop or tunnel is
needed. The data lives on Turso, because a function has no disk.

```
phone / laptop ──https──> Vercel: web/dist + api/main.rs (Rust function) ──> Turso
                          Vercel Cron, once a day ──> GET /api/cron/followups
```

## What is in the repository

- `Cargo.toml` at the root has a `[package]` with one `[[bin]]`, `api/main.rs`. Vercel's
  Rust runtime builds it. It serves the same API as `cargo run -p quotient-server`
  (`quotient_server::app_from_env`), wrapped with `vercel_runtime`'s `VercelLayer`.
- `vercel.json` at the root: builds `web` with pnpm, serves `web/dist`, sends every
  `/api/...` request to the function (`maxDuration` 60 s), and runs the follow-up cron.

## 1. Turso

Install the Turso CLI and sign in, then:

```sh
turso group create quotient                       # or use the default group
turso db create quotient-accounts --group quotient
turso db show quotient-accounts --url            # libsql://quotient-accounts-<org>.turso.io
turso group tokens create quotient               # TURSO_AUTH_TOKEN: opens every database in the group
turso auth api-tokens mint quotient-vercel       # TURSO_API_TOKEN: lets sign-up create shop databases
```

Keep the API next to the data: every query is a network round trip. `vercel.json` runs
the function in `hnd1` (Tokyo) for a group in `aws-ap-northeast-1`; for a group elsewhere,
change `regions` to the Vercel region closest to it (for example `bom1` for Mumbai).

## 2. Import the repository

1. https://vercel.com/new: import the `Quotient` GitHub repository.
2. **Root Directory:** leave it at the repository root (not `web`).
3. Framework preset: **Other**. The root `vercel.json` sets the build.

## 3. Environment variables

| Variable | Value |
|---|---|
| `ACCOUNTS_DATABASE_URL` | `libsql://quotient-accounts-<org>.turso.io` |
| `TURSO_AUTH_TOKEN` | the group token |
| `TURSO_API_TOKEN` | the Platform API token |
| `TURSO_ORG` | your Turso organisation slug |
| `TURSO_GROUP` | `quotient` (or `default`) |
| `CRON_SECRET` | 16 or more random characters, e.g. `openssl rand -hex 16` |
| `FOLLOWUP_DELAY_MINUTES` | optional; how long after an order its reminder is due |

Groq, UPI, WhatsApp and the shop details are set per shop in each shop's Settings
page, not here. Do not set `DATABASE_URL` or `SHOP_DATABASE_URL` on Vercel: every new
shop gets its own Turso database at sign-up (`docs/multi-shop.md`).

Deploy. Every push to `main` deploys again.

## 4. Check it

```sh
curl https://<project>.vercel.app/api/health     # ok
curl https://<project>.vercel.app/api/orders     # 401: login required
```

Then open `https://<project>.vercel.app/login.html`, create a shop, and check the
dashboard. Customers use `https://<project>.vercel.app/login.html#customer`.

## Limits on Vercel

- **Reminders run once a day.** On the Hobby plan Vercel Cron runs at most daily (here
  03:30 UTC, about 9 am IST); on Pro, change the schedule in `vercel.json`, for example
  `*/15 * * * *`. Owners can always send a reminder now from the Orders page.
- **WhatsApp replies are made inside the webhook request** (nothing runs after a
  function answers). Replies that need the model take a few seconds; Meta and Twilio
  both wait that long, and Meta's retries are answered once.
- **Each request can take at most 60 s** (`maxDuration`). A long "Make JSON with AI"
  conversion should be pasted in parts.
- **Cold starts:** the first request after a quiet spell opens the databases again.
- **Old data:** shops on the laptop are not copied to Turso automatically.
