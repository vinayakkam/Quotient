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
