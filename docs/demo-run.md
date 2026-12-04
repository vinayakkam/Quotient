# Demo run: the 5 scenarios on a phone and a laptop (P2/T30)

A run sheet for the end-to-end UI check through Vercel. One person plays the customer on
a phone (customer chat link) and the owner on a laptop (owner pages), then they swap
devices for scenarios 4 and 5. Note every problem in the fix list at the end.

## Before you start

1. Follow `docs/deploy.md`: server with `OWNER_TOKEN`, tunnel, Vercel project, and
   **Public web app URL** set to the Vercel address.
2. Settings on the laptop (`http://localhost:5173/`): Groq API key, `SHOP_UPI_ID`,
   shop name, **shop GSTIN and address** (the tax invoice in scenario 4 prints them).
3. Start from a fresh database (`rm quotient.db`, restart the server) so the demo data
   and metrics are clean. The follow-up delay is in minutes for the demo
   (`FOLLOWUP_DELAY_MINUTES`, see the README).
4. Laptop: open `https://<project>.vercel.app/dashboard.html`, sign in with the owner
   token. Phone: on the laptop open **Customers → Ramesh Patil → Create link**, send the
   link to the phone, open it, and add it to the home screen.
5. Check both themes once: the moon/sun button in the top bar on the laptop, and the
   phone's own dark mode for the chat.

## Scenarios

Each row: who does what, on which device, and what must be true. Tick when it is.

### 1. Normal enquiry to paid quote

| Step | Device | Do | Expect |
|---|---|---|---|
| 1.1 | Phone | Send "Need 20 PVC pipe half inch and 30 elbow half inch" | Typing state, then "quote is being prepared" |
| 1.2 | Laptop | Watch the bell and the Approvals tab | Count goes up within 15 s; browser notification if allowed |
| 1.3 | Laptop | Open the approval: Quote, AI summary, History tabs | Lines, GST and total match the catalog prices |
| 1.4 | Laptop | Approve | Order opens; stock drops on Catalog |
| 1.5 | Phone | Look at the chat | Quote card with lines, total, **Download PDF**, **Pay now** and QR |
| 1.6 | Phone | Open the PDF | Readable on the phone, shop name and GSTIN on top |

### 2. Out of stock: substitute, owner edits the price

| Step | Device | Do | Expect |
|---|---|---|---|
| 2.1 | Laptop | Catalog: set stock of the requested item to 0 (or pick one already out) | Out of stock badge |
| 2.2 | Phone | Ask for that item | Assistant says it is preparing a quote |
| 2.3 | Laptop | Open the approval | Warning banner names the substitute |
| 2.4 | Laptop | Edit: change a unit price, add an owner note, save | Live totals update; a new approval replaces the old one |
| 2.5 | Laptop | Approve the new one | Phone gets the edited quote and note |

### 3. Unclear enquiry: question, answer, quote

| Step | Device | Do | Expect |
|---|---|---|---|
| 3.1 | Phone | Send "need some pipes" | A clarifying question (size, quantity) |
| 3.2 | Phone | Answer "half inch, 10 pieces" | Quote drafted from both messages |
| 3.3 | Laptop | Enquiries: open it | Both messages and the parsed items show |

Also from the laptop: **New enquiry** on the dashboard, *Walk-in*, a new name, "5 elbow
half inch". Expect "Quote drafted" with a link to review it, and nothing in any chat.

### 4. Unpaid order: reminder, payment, tax invoice

| Step | Device | Do | Expect |
|---|---|---|---|
| 4.1 | Laptop | Wait the follow-up delay after scenario 1 | A reminder approval appears |
| 4.2 | Laptop | Approve the reminder (or **Send reminder** on Orders) | Phone gets the reminder with the UPI link |
| 4.3 | Phone | Tap **Pay now** | The UPI app opens with the shop, amount and note filled in. Do not pay |
| 4.4 | Laptop | Orders → **Mark paid** with a UPI reference | Order paid; reminders stop |
| 4.5 | Phone | Look at the chat | "Payment received" with **Tax invoice PDF** |
| 4.6 | Phone | Open the invoice | Invoice number, both GSTINs, place of supply, HSN, CGST + SGST, total in words, the UPI reference |

### 5. Audit log and metrics

| Step | Device | Do | Expect |
|---|---|---|---|
| 5.1 | Laptop | Metrics: 7 and 14 days | Time saved, enquiries, quotes, money in; bars for today; hover shows values; table matches |
| 5.2 | Laptop | Audit log: **Agent** then **Agent tools** | Searches, stock checks, the substitute and the quote, with links |
| 5.3 | Laptop | Audit log: **You** | Approvals, the edit, the payment |
| 5.4 | Phone | Open the owner pages (sign in with the token) and repeat 5.1 | Charts fit the width; tab bar at the bottom |
| 5.5 | Either | Top bar search: "pvc", "ORD-1", a phone number | Grouped hits; Enter opens the first |

### Offline check (owner app)

Load Dashboard and Orders on the phone, then turn on flight mode and reload both. Expect
the **Offline** banner with the time, dashed cards and actions turned off. Turn the
network back on: the banner goes and the data is live again.

## Fix list

| # | Scenario / step | Device, browser, theme | What happened | Expected | Severity | Owner |
|---|---|---|---|---|---|---|
| 1 | | | | | | |
