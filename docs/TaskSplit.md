# Quotient — Task Split

- **P1:** Vinayak Kamath. Agent, LLM, tools, error recovery.
- **P2:** Kashish R Shetty. Data, API, documents, payments, scheduler, metrics.

Rules:
- Every task has its own branch. Create it from the latest `main` only when you start the task. When the task is done, push the branch and open a pull request into `main`. Never merge locally. Pull `main` often and rebase your branch on it.
- Do tasks in ID order. Functionality first; UI tasks come last.
- UI series (P1/T18–T32, P2/T16–T30): follow `docs/ui.md` and its mockup. Monochrome, light and dark, phone first.
- Tasks marked *stretch* are done only if time remains.

## P1 — Vinayak Kamath

| ID | Task | Branch | Depends on |
|---|---|---|---|
| P1/T1 | Project skeleton: Rust workspace, axum server, TypeScript web client, `.env.example` | `p1/t1-project-skeleton` | — |
| P1/T2 | Groq API client wrapper with retry and timeout | `p1/t2-llm-client` | P1/T1 |
| P1/T3 | Tool-use agent loop: call model, run tool, return result, repeat | `p1/t3-agent-loop` | P1/T2 |
| P1/T4 | `parse_enquiry` with structured output and schema validation | `p1/t4-parse-enquiry` | P1/T3 |
| P1/T5 | Wire tool definitions to P2's DB functions | `p1/t5-tool-wiring` | P1/T3, P2/T3, P2/T4 |
| P1/T6 | CLI test binary: raw enquiry in, draft quote out | `p1/t6-cli-test` | P1/T4, P1/T5 |
| P1/T7 | `request_approval` pause/resume: agent waits for owner decision | `p1/t7-approval-flow` | P1/T5, P2/T5 |
| P1/T8 | Re-plan on owner edit: recompute quote, re-draft message | `p1/t8-replan-on-edit` | P1/T7 |
| P1/T9 | Simulated chat channel: customer message in, agent reply out | `p1/t9-chat-channel` | P1/T3 |
| P1/T10 | `send_message` for text and PDF to the chat channel | `p1/t10-send-message` | P1/T9, P2/T8 |
| P1/T11 | Error recovery: out-of-stock, ambiguous item, unknown customer, duplicate enquiry | `p1/t11-error-recovery` | P1/T5 |
| P1/T12 | LLM failure handling: retry, re-prompt on invalid output, escalate to owner | `p1/t12-llm-failure-handling` | P1/T3 |
| P1/T13 | Timestamps on agent steps for time-saved metric | `p1/t13-step-timestamps` | P1/T3 |
| P1/T14 | Minimal chat simulator page (customer side) | `p1/t14-chat-ui` | P1/T9 |
| P1/T15 | *Stretch:* WhatsApp sandbox and voice input | `p1/t15-whatsapp-voice` | P1/T10 |
| P1/T16 | Settings panel: Groq key and model, shop UPI id and name, saved in the DB without editing `.env` (local machine only) | `p1/t16-settings-panel` | P1/T10, P2/T9 |
| P1/T17 | Fixes from the demo run: competing-order warning, tell the customer what an owner edit changed, safe substitutes only, honest out-of-stock reply | `p1/t17-demo-fixes` | P1/T16 |
| P1/T18 | UI plan: mockup and visual rules in `docs/ui.md`, UI series in this file | `p1/t18-ui-plan` | — |
| P1/T19 | GSTIN: shop GSTIN in settings, optional customer GSTIN, checksum validation, both on the quote PDF and message | `p1/t19-gstin` | P1/T18 |
| P1/T20 | WhatsApp setup: connection check endpoint, webhook URL shown in settings, step-by-step guide `docs/whatsapp.md` | `p1/t20-whatsapp-setup` | P1/T19 |
| P1/T21 | Settings page in sections (Shop and GST, AI model, Payments, WhatsApp) with a status line per section | `p1/t21-settings-sections` | P1/T20 |
| P1/T22 | Design tokens and components: monochrome light and dark theme, buttons, inputs, cards, badges, tables, tabs | `p1/t22-design-tokens` | P1/T18 |
| P1/T23 | App shell: sidebar on desktop, bottom tab bar on phones, top bar with search slot, notifications slot, theme toggle | `p1/t23-app-shell` | P1/T22 |
| P1/T24 | Customer links: per-customer token allowing only that customer's chat, create and revoke from the owner side | `p1/t24-customer-links` | P1/T18 |
| P1/T25 | Installable web apps (PWA): owner and customer manifests, icons, service worker caching the app shell only | `p1/t25-pwa` | P1/T23, P1/T24 |
| P1/T26 | Vercel deployment: `vercel.json` with `/api` rewrite to the Rust server, `docs/deploy.md` | `p1/t26-vercel` | P1/T25 |
| P1/T27 | Customer chat redesign: phone-first conversation, voice button, typing state | `p1/t27-chat-redesign` | P1/T23 |
| P1/T28 | Quote card in chat: line summary, total, PDF download, Pay now (UPI) and QR | `p1/t28-quote-card` | P1/T27 |
| P1/T29 | Approval detail: Quote, AI summary and History tabs; warnings banner; Reject, Edit, Approve | `p1/t29-approval-detail` | P1/T23 |
| P1/T30 | Edit quote screen: qty and unit price per line, remove line, live totals, owner note | `p1/t30-edit-quote` | P1/T29 |
| P1/T31 | Notifications: pending count in the top bar and tab bar, browser notification on a new approval | `p1/t31-notifications` | P1/T29 |
| P1/T32 | Accessibility and states pass: loading, empty and error states, keyboard, focus, contrast on every page | `p1/t32-a11y-pass` | all P1 UI tasks |
| P1/T33 | Product pictures: generic line icon per item from name and category, owner photo upload (PNG, JPEG, WebP up to 2 MB, shrunk to 800 px) stored in SQLite | `p1/t33-product-images` | P2/T23 |
| P1/T34 | Visual polish: bolder monochrome look from the mockup (hard offset shadows, display font, icon tiles, KPI cards) | `p1/t34-visual-polish` | P1/T33 |
| P1/T35 | UI polish 2: settings section icons and status badges, customer avatar, owner sign-in dialog instead of the browser prompt | `p1/t35-ui-polish-2` | P1/T34 |
| P1/T36 | WhatsApp through Meta's Cloud API as an alternative to Twilio (webhook with signature check, replies, settings) | `p1/t36-meta-whatsapp` | P1/T20 |
| P1/T37 | Quote and tax invoice redesign: shop logo upload, Helvetica layout with header, party boxes, ruled tables, totals band | `p1/t37-pdf-design-logo` | P2/T28 |
| P1/T38 | Many shops: sign-up and login (email, password), one database per shop, sessions, per-shop links and webhooks, logo at sign-up | `p1/t38-multi-shop` | P1/T37 |
| P1/T39 | Hosted database: move shop and accounts databases to Turso (libSQL) so the server needs no local disk | `p1/t39-turso` | P1/T38 |
| P1/T40 | Backend on Vercel: Rust API as a Vercel Function, follow-ups by Vercel Cron, one deploy for web and API | `p1/t40-vercel-backend` | P1/T39 |
| P1/T41 | Quick JSON import and export of products and customers, and Make JSON with AI from any pasted price list or notes | `p1/t41-json-import` | P1/T38 |
| P1/T42 | Shop type, address and GSTIN at sign-up, demo data per shop type, owners land on the dashboard (done); customer phone login and shop portal handed to P2/T32 | `p1/t42-customer-portal` | P1/T38 |

## P2 — Kashish R Shetty

| ID | Task | Branch | Depends on |
|---|---|---|---|
| P2/T1 | SQLite schema for all tables in `plan.md` §6 | `p2/t1-db-schema` | P1/T1 |
| P2/T2 | Seed script: ~30 products, 10 customers, sample enquiries | `p2/t2-seed-data` | P2/T1 |
| P2/T3 | Catalog functions: `check_stock`, `get_price`, `find_substitute` | `p2/t3-catalog-functions` | P2/T1 |
| P2/T4 | `create_quote` with line items, GST and totals | `p2/t4-create-quote` | P2/T3 |
| P2/T5 | Approvals API: list pending, approve, edit, reject | `p2/t5-approvals-api` | P2/T1 |
| P2/T6 | `reserve_stock` and order creation on approval | `p2/t6-orders-stock` | P2/T4, P2/T5 |
| P2/T7 | Audit log writes for every agent action and owner decision | `p2/t7-audit-log` | P2/T1 |
| P2/T8 | Quote PDF generation | `p2/t8-quote-pdf` | P2/T4 |
| P2/T9 | `create_payment_link`: UPI deep link and QR image | `p2/t9-upi-payment-link` | P2/T6 |
| P2/T10 | Follow-up scheduler: background loop, demo delay in minutes | `p2/t10-followup-scheduler` | P2/T6 |
| P2/T11 | Mark payment received; confirm order | `p2/t11-payment-confirmation` | P2/T9 |
| P2/T12 | Metrics endpoint: time per enquiry, auto vs approved actions, errors recovered | `p2/t12-metrics-api` | P2/T7, P1/T13 |
| P2/T13 | End-to-end run of all 5 demo scenarios through the API | `p2/t13-e2e-scenarios` | all tasks above except UI |
| P2/T14 | Minimal owner pages: approval queue, orders, audit log, metrics | `p2/t14-owner-ui` | P2/T5, P2/T12 |
| P2/T15 | *Stretch:* UI polish | `p2/t15-ui-polish` | P1/T14, P2/T14 |
| P2/T16 | Dashboard API: enquiries, quotes sent, orders paid, time saved, each with change since yesterday | `p2/t16-dashboard-api` | P1/T18 |
| P2/T17 | Activity feed API from the audit log, and one search API across enquiries, orders, customers and products | `p2/t17-activity-search-api` | P2/T16 |
| P2/T18 | Dashboard page: KPI cards, pending approvals, chat preview, shop activity | `p2/t18-dashboard-page` | P1/T23, P2/T16, P2/T17 |
| P2/T19 | Approvals list page with age and customer, opens P1's approval detail | `p2/t19-approvals-page` | P1/T23 |
| P2/T20 | Enquiries page: list, status filter, detail, retry for failed ones | `p2/t20-enquiries-page` | P1/T23 |
| P2/T21 | Orders page: All / Unpaid / Paid, mark paid, send reminder, payment link | `p2/t21-orders-page` | P1/T23 |
| P2/T22 | Customers page: list, history per customer, GSTIN field, customer link button | `p2/t22-customers-page` | P1/T19, P1/T24 |
| P2/T23 | Catalog page and API: products, price and stock edit, low-stock marker, HSN code | `p2/t23-catalog-page` | P1/T23 |
| P2/T24 | Metrics page: time saved, counts, revenue, monochrome charts | `p2/t24-metrics-page` | P1/T23 |
| P2/T25 | Audit log page: filter by actor and action, timeline view | `p2/t25-audit-page` | P1/T23 |
| P2/T26 | Global search in the top bar using the search API | `p2/t26-global-search` | P2/T17, P1/T23 |
| P2/T27 | New enquiry dialog: owner types a phone or walk-in enquiry for a customer | `p2/t27-new-enquiry` | P1/T23 |
| P2/T28 | Tax invoice PDF on payment: GSTIN, HSN, CGST and SGST or IGST split by place of supply | `p2/t28-tax-invoice` | P1/T19, P2/T23 |
| P2/T29 | Owner app offline view: last loaded dashboard and orders readable without network, clearly marked stale | `p2/t29-offline-view` | P1/T25 |
| P2/T30 | End-to-end UI run of the 5 demo scenarios on a phone and a laptop through Vercel; fix list | `p2/t30-ui-e2e` | all UI tasks |
| P2/T31 | Transparent logos: a PNG logo with a transparent background prints with a black box (the browser turns it into JPEG). Accept PNG or JPEG logos; in `pdfdoc.rs` make the image type generic; decode PNG with `png`, blend it on white, embed as FlateDecode with `flate2` (both crates already added); upload PNG from Settings and sign-up (JPEG on white only if the PNG is over 1 MB) | `fix/logo-transparency` (started) | P1/T37 |
| P2/T32 | Finish customer phone login and shop portal: the routes (`/api/shopper/*`, `/api/portal/shops`, logo, chat link), the Customer tab on the login page, `portal.html` and the chat's "All shops" link are built. Left: Rust tests (sign-up, login, logout, portal list, chat link, owner and customer cookies never accepted for each other), a "Customers: phone login and shop portal" section in `docs/multi-shop.md`, full tests and clippy, a browser check, clean commit messages, PR | `p1/t42b-customer-portal-done` (started) | P1/T42 |
| P2/T33 | Shop databases on Turso: when `TURSO_API_TOKEN` and `TURSO_ORG` are set, sign-up creates the shop's database with `POST https://api.turso.tech/v1/organizations/{org}/databases` (`{"name": "quotient-shop-{id}", "group": TURSO_GROUP}`) and stores `libsql://<Hostname>`; one group token in `TURSO_AUTH_TOKEN` opens every shop database (`db.rs` already reads it). Accounts database on Turso via `ACCOUNTS_DATABASE_URL` | `p2/t33-turso-shops` | P1/T39 |
| P2/T34 | Backend on Vercel, deployed from GitHub: finish the server library split (`app_from_env`, `serve`; started on the branch); repository-root `Cargo.toml` `[package]` with `[[bin]] api/main.rs` using `vercel_runtime` 2 (feature `axum`, `ServiceBuilder::new().layer(VercelLayer::new()).service(app)`); root `vercel.json` (build `web`, output `web/dist`, rewrite `/api/(.*)` to the function, `maxDuration`); `GET /api/cron/followups` checking `Authorization: Bearer $CRON_SECRET` plus a `crons` entry (Hobby plans run crons once a day); Meta WhatsApp replies awaited inline when `VERCEL` is set (no background tasks on serverless); `docs/vercel.md`: import the repo, env vars, Turso setup | `p1/t40-vercel-backend` (started) | P2/T33 |
| P2/T35 | Page switch bug: opening Orders from the top menu sometimes shows the old plain top nav instead of the app shell (the page's script did not run). Reproduce on the dev server and on a build, check the console, fix | `p2/t35-shell-load-fix` | P1/T23 |
| P2/T36 | Docs for the new sign-in: update `docs/demo-run.md` and `docs/deploy.md` for owner accounts (email and password, no `OWNER_TOKEN`), shop types at sign-up, the customer portal, and the Vercel-only deployment | `p2/t36-docs-signin` | P2/T32, P2/T34 |

## Both — no branch

- Demo rehearsal, slides, backup demo video (last 2 hours).
