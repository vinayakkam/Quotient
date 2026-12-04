# Quotient — Task Split

- **P1:** Vinayak Kamath. Agent, LLM, tools, error recovery.
- **P2:** Kashish R Shetty. Data, API, documents, payments, scheduler, metrics.

Rules:
- Every task has its own branch. Create it from the latest `main` only when you start the task. When the task is done, push the branch and open a pull request into `main`. Never merge locally. Pull `main` often and rebase your branch on it.
- Do tasks in ID order. Functionality first; UI tasks come last.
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

## Both — no branch

- Demo rehearsal, slides, backup demo video (last 2 hours).
