# Demo run: the 5 scenarios on a phone and a laptop (P2/T30)

A run sheet for the end-to-end UI check through Vercel. One person plays the customer on
a phone (customer chat link) and the owner on a laptop (owner pages), then they swap
devices for scenarios 4 and 5. Note every problem in the fix list at the end.

## Before you start

1. Deploy: everything on Vercel with Turso (`docs/vercel.md`), or the laptop server
   behind Vercel (`docs/deploy.md`).
2. Laptop: open `https://<project>.vercel.app/login.html` and **Create a shop** for the
   demo: type **Hardware and building materials** (the scenarios use its catalogue and
   customers), address, a GSTIN (the tax invoice in scenario 4 prints it), a logo, and
   **Start with a demo catalogue**. You land on the dashboard. A new shop per run keeps
   the metrics clean; there is nothing to delete.
3. **Settings** (signed in, any device): Groq API key and UPI ID. On the laptop setup
   also the **Public web app URL**.
4. Phone, as the customer, either way:
   - **Shop's link:** on the laptop open **Customers, Ramesh Patil, Create link**, send
     the link to the phone, open it, and add it to the home screen.
   - **Customer portal:** open `https://<project>.vercel.app/login.html#customer`,
     create an account (name, phone, password), pick the demo shop, **Chat and order**.
     This customer is a new one at the shop, not Ramesh: portal sign-ups are never
     matched to an existing customer by phone.
5. Reminders (scenario 4): on the laptop setup they are drafted
   `FOLLOWUP_DELAY_MINUTES` after an order (see the README). On Vercel the cron runs
   once a day, so trigger it by hand:
   `curl -H "Authorization: Bearer $CRON_SECRET" https://<project>.vercel.app/api/cron/followups`.
6. Check both themes once: the moon/sun button in the top bar on the laptop, and the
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
| 4.1 | Laptop | Wait the follow-up delay after scenario 1 (on Vercel, run the cron by hand, step 5 above) | A reminder approval appears |
| 4.2 | Laptop | Approve the reminder (or **Send reminder** on Orders) | Phone gets the reminder with the UPI link |
| 4.3 | Phone | Tap **Pay now** | The UPI app opens with the shop, amount and note filled in. Do not pay |
| 4.4 | Laptop | Orders → **Mark paid**, pick UPI, Cash or Card, add the reference | Order paid with its method; reminders stop |
| 4.5 | Phone | Look at the chat | "Payment received" with **Tax invoice PDF** |
| 4.6 | Phone | Open the invoice | Invoice number, both GSTINs, place of supply, HSN, CGST + SGST, total in words, how it was paid and the reference |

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
