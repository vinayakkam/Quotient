# Many shops on one Quotient

Since P1/T38 one Quotient server serves any number of shops. Each shop signs up with
an email and password and sees only its own customers, products, quotes, orders,
approvals, chats, audit log, settings, logo and WhatsApp connection.

## How the data is kept apart

- **One database per shop.** Every shop has its own database with the normal schema
  (`SHOP_DATABASE_URL`, default `sqlite://shops/shop-{id}.db`). No query can reach
  another shop's rows, because they are in another database.
- **Accounts database** (`ACCOUNTS_DATABASE_URL`, default `sqlite://accounts.db`):
  shops, owners and login sessions. Passwords are hashed with Argon2id; session tokens
  are random and stored only as SHA-256, in an HttpOnly, SameSite=Lax cookie
  (Secure over HTTPS).
- **Request routing** (`crates/server/src/tenants.rs`): the session decides the shop for
  owner pages; customer chat links carry the shop (`/chat.html?c=s3-<token>`); WhatsApp
  webhooks have one URL per shop (`/api/s/3/whatsapp/meta`, `/api/s/3/whatsapp/webhook`),
  shown in each shop's settings. The business routes themselves are unchanged.
- **Reminders** run for every shop on one timer.

## Shop databases on Turso

With `TURSO_API_TOKEN` (a Platform API token) and `TURSO_ORG` (the organisation slug)
set, sign-up creates each new shop's database on Turso
(`POST https://api.turso.tech/v1/organizations/{org}/databases` with
`{"name": "quotient-shop-{id}", "group": TURSO_GROUP}`) and stores `libsql://<Hostname>`
as the shop's database URL. Without them, shops stay local files from `SHOP_DATABASE_URL`.

- `TURSO_GROUP` (default `default`): the group the databases go in.
- `TURSO_AUTH_TOKEN`: one group token (`turso group tokens create <group>`) that opens
  every shop database in the group.
- `TURSO_DB_PREFIX` (default `quotient-shop-`): change it when two servers share one
  organisation, so their shop ids cannot clash.
- Accounts on Turso: create one database for them and set
  `ACCOUNTS_DATABASE_URL=libsql://<its hostname>` (same group, so the same token works).
- If Turso refuses or is unreachable, the sign-up fails with "try again" and leaves no
  shop behind; a database made for a sign-up that then fails is deleted again.
- Shops that already exist keep their database; there is no automatic copy to Turso.

## The database from before accounts

On first start the existing `DATABASE_URL` database (`quotient.db`) is registered as
shop 1 with no owner. The first owner who **creates a shop on the machine running the
server** gets it, with all its data. Sign-ups from other devices always get a new,
empty shop (or the demo data if they tick it).

After the switch:
- Old customer chat links (without `s1-`) stop working: make new ones from the chat page.
- WhatsApp webhook URLs gain `/api/s/1/...`: copy the new URL from Settings into Meta or Twilio.

## Sign-up and login

- `/login.html`: **Sign in**, or **Create a shop** (shop name, email, password, optional
  logo, optional demo data).
- Every owner page sends you there when you are signed out. Sign out is at the bottom
  of the sidebar (phones: More).
- Settings now belong to the signed-in owner, from any device; the old
  "this computer only" rule and `OWNER_TOKEN` are no longer used.

## Customers: phone login and shop portal

Customers can also have one account for every shop on this Quotient (P1/T42).

- `/login.html#customer`, tab **Customer**: sign in with phone and password, or create an
  account (name, phone with country code, password of 8 or more characters).
- `/portal.html` lists every shop with its logo, type and address. **Chat and order**
  opens that shop's chat (`/chat.html?c=s3-<token>&from=portal`), with an **All shops**
  link back.
- Accounts live in the accounts database (`shoppers`, `shopper_sessions`), with the same
  Argon2id passwords and hashed session tokens as owners, in their own cookie
  (`quotient_shopper`). An owner's cookie never opens the portal, and a customer's
  cookie never opens an owner page.
- The phone number is **not verified** at sign-up. So a portal account never takes over
  an existing customer at a shop, even one with the same phone: the first time it opens
  a shop, the shop gets a new customer record tied to that portal account
  (`customers.portal_shopper_id`, notes "Signed up in the customer portal"). A customer
  who also talks to the shop on WhatsApp or through a link the owner shared shows up as
  two customers until phone verification exists.

| Route | Who | Does |
|---|---|---|
| `POST /api/shopper/signup` `{name, phone, password}` | anyone | account, signed in |
| `POST /api/shopper/login` `{phone, password}` | anyone | signs in (rate-limited per phone) |
| `POST /api/shopper/logout` | customer | ends the session |
| `GET /api/shopper/me` | customer | `{id, phone, name}` |
| `GET /api/portal/shops` | customer | every shop: `{id, name, type, address, has_logo}` |
| `GET /api/portal/shops/{id}/logo` | anyone | the shop's logo |
| `POST /api/portal/shops/{id}/chat` | customer | `{path}`: this customer's chat link at that shop |
