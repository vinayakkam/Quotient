# Quotient — Task Split

- **P1:** Vinayak Kamath. Agent, LLM, tools, error recovery.
- **P2:** Kashish R Shetty. Data, API, documents, payments, scheduler, metrics.

Rule: functionality first. UI work starts only after the enquiry-to-payment loop works through the API.

## Phase 1 — Setup (0–2 h)

| Owner | Task |
|---|---|
| P1 | Project skeleton (FastAPI app, config, `.env.example` for API key) |
| P1 | Claude API client wrapper with retry and timeout |
| P2 | SQLite schema for all tables in `plan.md` §6 |
| P2 | Seed script: ~30 products, 10 customers, sample enquiries |

## Phase 2 — Agent core (2–7 h)

| Owner | Task |
|---|---|
| P1 | Tool-use agent loop (call model, run tool, return result, repeat) |
| P1 | `parse_enquiry` with structured output and schema validation |
| P1 | Tool definitions wired to DB functions |
| P2 | DB functions: `check_stock`, `get_price`, `find_substitute` |
| P2 | `create_quote` with line items, GST and totals |
| Both | CLI test script: raw enquiry in, draft quote out |

## Phase 3 — Owner control (7–11 h)

| Owner | Task |
|---|---|
| P1 | `request_approval` pause/resume: agent waits, then continues on decision |
| P1 | Re-plan on owner edit (recompute quote, re-draft message) |
| P2 | Approvals API: list pending, approve, edit, reject |
| P2 | `reserve_stock` and order creation on approval |
| P2 | Audit log writes for every agent action and owner decision |

## Phase 4 — Delivery and payment (11–14 h)

| Owner | Task |
|---|---|
| P2 | Quote PDF generation |
| P2 | `create_payment_link`: UPI deep link + QR image |
| P1 | Simulated chat channel: customer message in, agent replies out |
| P1 | `send_message` for text and PDF to the chat channel |

## Phase 5 — Follow-up and recovery (14–17 h)

| Owner | Task |
|---|---|
| P2 | Follow-up scheduler (background loop, demo delay in minutes) |
| P2 | Mark payment received; confirm order |
| P1 | Error recovery: out-of-stock, ambiguous item, unknown customer, duplicate enquiry |
| P1 | LLM failure handling: retry, invalid output re-prompt, escalate to owner |

## Phase 6 — Metrics (17–19 h)

| Owner | Task |
|---|---|
| P2 | Metrics endpoint: time per enquiry, auto vs approved actions, errors recovered |
| P1 | Timestamps on agent steps for time-saved calculation |
| Both | End-to-end run of all 5 demo scenarios through the API |

## Phase 7 — Minimal UI (19–21 h)

| Owner | Task |
|---|---|
| P1 | Chat simulator page (customer side) |
| P2 | Owner pages: approval queue, orders, audit log, metrics |

## Phase 8 — Stretch and demo (21–24 h)

| Owner | Task |
|---|---|
| P1 | Stretch: WhatsApp sandbox, voice input |
| P2 | Stretch: UI polish |
| Both | Demo rehearsal, slides, backup demo video |
