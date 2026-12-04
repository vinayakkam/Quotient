# Quotient — AI Operations Copilot for Small Businesses

TechSiege 2026 · 24-hour hackathon · Problem statement: *Operations copilot for Indian micro and small businesses*

## 1. Problem

Small businesses handle customer enquiries, orders, stock, quotations, payments and follow-ups across paper, spreadsheets and messaging apps. Each enquiry takes 10–15 minutes of manual work: read the message, check stock, look up prices, write a quote, share payment details, chase payment.

**Goal:** an agentic assistant that completes one high-value workflow end to end, while the owner approves every important action.

**Judging criteria:** end-to-end task completion, measurable time saved, error recovery, owner control.

## 2. Core workflow

```
Customer enquiry (chat / WhatsApp, free text)
  -> Agent parses items, quantities, customer
  -> Checks stock and prices
  -> Drafts quotation
  -> OWNER APPROVAL (approve / edit / reject)
  -> Sends quote PDF + UPI payment link
  -> Creates order, reserves stock
  -> No payment after N minutes -> drafts reminder -> OWNER APPROVAL -> sends
  -> Payment marked received -> order confirmed
```

## 3. Agent tools

| Tool | Purpose |
|---|---|
| `parse_enquiry` | Free text to structured items, quantities, customer details |
| `check_stock` | Current available quantity for a product |
| `get_price` | Unit price, applicable discount, GST rate |
| `find_substitute` | Similar in-stock product when requested item is unavailable |
| `create_quote` | Draft quotation with line items, tax and total |
| `request_approval` | Put an action in the owner approval queue; agent waits |
| `reserve_stock` | Hold stock against an approved quote |
| `create_payment_link` | UPI deep link (`upi://pay?...`) and QR code |
| `send_message` | Send text or document to the customer channel |
| `schedule_followup` | Queue a payment reminder after a delay |

LLM: Groq API (OpenAI-compatible, default model `openai/gpt-oss-120b`) with tool calling. JSON mode for parsing.

## 4. Owner control (approval gate)

Actions that always require owner approval:
- Sending any quote to a customer.
- Any discount, or a price different from the catalog.
- Creating a payment link.
- Sending payment reminders.

Owner options: **Approve**, **Edit** (change price, quantity, message text; agent re-plans with the edit), **Reject** (with reason; agent informs customer politely or stops).

Every agent action and owner decision is written to `audit_log`.

## 5. Error recovery

| Case | Behaviour |
|---|---|
| Item out of stock | Offer substitute or partial quantity; owner approves |
| Ambiguous item ("blue pipe") | Ask customer a clarifying question |
| Unknown customer | Create customer record from message |
| LLM / tool call fails | Retry with backoff, then fall back to owner with the draft so far |
| Invalid LLM output | Validate against schema, re-prompt once, then escalate |
| Owner edits quote | Agent recomputes totals and re-drafts message |
| Duplicate enquiry | Link to existing open quote instead of creating a new one |

## 6. Data model (SQLite)

- `products` (id, name, sku, unit, price, gst_rate, stock_qty, category)
- `customers` (id, name, phone, notes)
- `enquiries` (id, customer_id, raw_text, parsed_json, status, created_at)
- `quotes` (id, enquiry_id, lines_json, subtotal, tax, total, status, pdf_path)
- `orders` (id, quote_id, status, payment_status, paid_at)
- `approvals` (id, action_type, payload_json, status, owner_note, decided_at)
- `followups` (id, order_id, due_at, status)
- `audit_log` (id, actor, action, details_json, created_at)

## 7. Stack

- **Backend:** Rust, axum, tokio, SQLite (`crates/server`, `crates/core`).
- **Agent:** Groq chat completions tool-calling loop over HTTP (`crates/agent`).
- **Channel:** simulated chat page and WhatsApp through Twilio (`docs/whatsapp.md`).
- **Hosting:** web on Vercel, `/api` rewritten to the Rust server; installable as a web app on phones.
- **Documents:** PDF quote generation; UPI deep link + QR code.
- **Scheduler:** tokio background task for follow-ups (demo delay in minutes).
- **UI:** TypeScript + Vite (`web/`), minimal pages (chat simulator, approval queue, orders, audit log). Styling only after the core loop works. UI series design: `docs/ui.md`.

## 8. Priorities

1. **Functionality first.** The complete enquiry-to-payment loop must work through the API before any UI work.
2. Minimal UI: plain forms and tables, enough to demo.
3. UI polish, voice input and WhatsApp integration only after everything above is done.

## 9. Timeline (24 h)

| Hours | Milestone |
|---|---|
| 0–2 | Repo setup, data model, seed catalog (~30 products) and customers |
| 2–7 | Agent loop, tools, enquiry parsing; works from a CLI test binary |
| 7–11 | Approval queue API, quote creation, stock reservation, audit log |
| 11–14 | Quote PDF, UPI link + QR, send_message via simulated chat |
| 14–17 | Follow-up scheduler, payment confirmation, error-recovery paths |
| 17–19 | Metrics: time per enquiry, actions automated, approvals count |
| 19–21 | Minimal UI: chat simulator, approval queue, orders, audit log |
| 21–22 | Stretch: WhatsApp sandbox, voice input, UI polish |
| 22–24 | Demo script rehearsal, slides, backup demo video |

## 10. Metrics shown in demo

- Time per enquiry: manual baseline (~12 min, timed) vs Quotient (seconds of owner time).
- Actions completed automatically vs actions needing approval.
- Errors recovered (out-of-stock, ambiguous, tool failure).

## 11. Demo script

1. Normal enquiry → quote drafted → owner approves → customer gets PDF + UPI link.
2. Out-of-stock enquiry → agent proposes substitute → owner edits price → approved.
3. Ambiguous enquiry → agent asks clarifying question → customer answers → quote.
4. Unpaid order → reminder drafted → owner approves → payment marked received.
5. Show audit log and metrics panel.

## 12. Existing products and our differentiator

| Product | What it does | Gap |
|---|---|---|
| Khatabook, OkCredit | Digital ledger, payment reminders | No enquiry handling or quoting |
| Vyapar, Zoho Invoice, Tally | Billing, inventory, GST invoices | Manual data entry |
| WATI, Interakt, AiSensy, Gupshup | WhatsApp Business automation | Rule-based flows, no stock or pricing awareness |
| Dukaan, Shopify Inbox | Online store order management | Needs a catalog storefront; not for chat-first shops |
| Zoho Zia, Freshworks Freddy | AI copilots | Enterprise focus and pricing |

**Differentiator:** Quotient closes the full loop from a free-text enquiry to a paid order, aware of stock and prices. The owner approves every outward action with one tap.
