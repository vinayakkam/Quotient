-- Quotient SQLite schema (docs/plan.md §6). Idempotent: safe to run on every startup.
-- Money is integer paise (1 INR = 100 paise) so GST totals never hit float rounding.
-- GST rate is integer basis points (18% = 1800) so 0.25% and 3% slabs are exact.
-- Timestamps are ISO-8601 UTC text from datetime('now').
-- *_json columns hold JSON text; shape is owned by the code that writes them.

PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS products (
    id            INTEGER PRIMARY KEY,
    name          TEXT    NOT NULL,
    sku           TEXT    NOT NULL UNIQUE,
    unit          TEXT    NOT NULL,                       -- e.g. pcs, kg, m, box
    price_paise   INTEGER NOT NULL CHECK (price_paise >= 0),
    gst_rate_bps  INTEGER NOT NULL CHECK (gst_rate_bps BETWEEN 0 AND 10000),
    stock_qty     INTEGER NOT NULL DEFAULT 0 CHECK (stock_qty >= 0),
    category      TEXT    NOT NULL,
    hsn           TEXT                                    -- HSN code for GST invoices (4, 6 or 8 digits)
);
CREATE INDEX IF NOT EXISTS idx_products_category ON products(category);

CREATE TABLE IF NOT EXISTS customers (
    id     INTEGER PRIMARY KEY,
    name   TEXT NOT NULL,
    phone  TEXT UNIQUE,                                   -- NULL allowed for chat-only customers
    notes  TEXT,
    gstin  TEXT,                                          -- B2B customers only
    link_token TEXT,                                      -- secret of the customer's chat link
    portal_shopper_id INTEGER                             -- portal account (accounts.shoppers) this record belongs to
);

CREATE TABLE IF NOT EXISTS enquiries (
    id           INTEGER PRIMARY KEY,
    customer_id  INTEGER NOT NULL REFERENCES customers(id),
    raw_text     TEXT    NOT NULL,
    parsed_json  TEXT,                                    -- NULL until parse_enquiry runs
    status       TEXT    NOT NULL DEFAULT 'new'
                 CHECK (status IN ('new', 'parsed', 'clarifying', 'quoted', 'closed', 'failed')),
    created_at   TEXT    NOT NULL DEFAULT (datetime('now')),
    -- Set when the customer added items to an earlier quotation: approving this
    -- enquiry's quote replaces that one (order::cancel_for_replacement).
    replaces_quote_id INTEGER REFERENCES quotes(id)
);
CREATE INDEX IF NOT EXISTS idx_enquiries_customer ON enquiries(customer_id, status);

CREATE TABLE IF NOT EXISTS quotes (
    id              INTEGER PRIMARY KEY,
    enquiry_id      INTEGER NOT NULL REFERENCES enquiries(id),
    lines_json      TEXT    NOT NULL,
    subtotal_paise  INTEGER NOT NULL CHECK (subtotal_paise >= 0),
    tax_paise       INTEGER NOT NULL CHECK (tax_paise >= 0),
    total_paise     INTEGER NOT NULL CHECK (total_paise >= 0),
    status          TEXT    NOT NULL DEFAULT 'draft'
                    CHECK (status IN ('draft', 'pending_approval', 'approved', 'sent', 'rejected', 'superseded')),
    pdf_path        TEXT,
    created_at      TEXT    NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS idx_quotes_enquiry ON quotes(enquiry_id);

CREATE TABLE IF NOT EXISTS orders (
    id              INTEGER PRIMARY KEY,
    quote_id        INTEGER NOT NULL UNIQUE REFERENCES quotes(id),
    status          TEXT    NOT NULL DEFAULT 'open'
                    CHECK (status IN ('open', 'confirmed', 'cancelled')),
    payment_status  TEXT    NOT NULL DEFAULT 'unpaid'
                    CHECK (payment_status IN ('unpaid', 'paid')),
    paid_at         TEXT,
    -- How it was paid: 'upi', 'cash' or 'card' (set with paid_at).
    payment_method  TEXT,
    created_at      TEXT    NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS approvals (
    id            INTEGER PRIMARY KEY,
    action_type   TEXT    NOT NULL
                  CHECK (action_type IN ('send_quote', 'discount', 'payment_link', 'reminder')),
    payload_json  TEXT    NOT NULL,
    status        TEXT    NOT NULL DEFAULT 'pending'
                  CHECK (status IN ('pending', 'approved', 'edited', 'rejected')),
    owner_note    TEXT,
    created_at    TEXT    NOT NULL DEFAULT (datetime('now')),
    decided_at    TEXT
);
CREATE INDEX IF NOT EXISTS idx_approvals_status ON approvals(status);

CREATE TABLE IF NOT EXISTS followups (
    id        INTEGER PRIMARY KEY,
    order_id  INTEGER NOT NULL REFERENCES orders(id),
    due_at    TEXT    NOT NULL,
    status    TEXT    NOT NULL DEFAULT 'scheduled'
              CHECK (status IN ('scheduled', 'drafted', 'sent', 'cancelled'))
);
CREATE INDEX IF NOT EXISTS idx_followups_due ON followups(status, due_at);

CREATE TABLE IF NOT EXISTS audit_log (
    id            INTEGER PRIMARY KEY,
    actor         TEXT NOT NULL CHECK (actor IN ('agent', 'owner', 'customer', 'system')),
    action        TEXT NOT NULL,
    details_json  TEXT NOT NULL DEFAULT '{}',
    created_at    TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS idx_audit_created ON audit_log(created_at);

-- Customer chat thread (simulated channel; WhatsApp later). Attachments are filled when
-- an approved quote is sent (quote PDF, UPI link and QR).
CREATE TABLE IF NOT EXISTS chat_messages (
    id           INTEGER PRIMARY KEY,
    customer_id  INTEGER NOT NULL REFERENCES customers(id),
    direction    TEXT    NOT NULL CHECK (direction IN ('in', 'out')),
    text         TEXT    NOT NULL,
    enquiry_id   INTEGER REFERENCES enquiries(id),
    pdf_url      TEXT,
    upi_url      TEXT,
    qr_url       TEXT,
    created_at   TEXT    NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS idx_chat_customer ON chat_messages(customer_id, id);

-- Runtime settings edited from the settings panel (Groq key, model, shop UPI id and name).
-- A row here overrides the matching environment variable. Values are plain text: the DB
-- file is local and gitignored.
CREATE TABLE IF NOT EXISTS settings (
    key         TEXT PRIMARY KEY,
    value       TEXT NOT NULL,
    updated_at  TEXT NOT NULL DEFAULT (datetime('now'))
);

-- One optional photo per product, uploaded by the owner. Kept in the database so the
-- shop's data stays one file. Only PNG, JPEG and WebP (checked by their first bytes).
CREATE TABLE IF NOT EXISTS product_images (
    product_id    INTEGER PRIMARY KEY REFERENCES products(id) ON DELETE CASCADE,
    content_type  TEXT    NOT NULL CHECK (content_type IN ('image/png', 'image/jpeg', 'image/webp')),
    bytes         BLOB    NOT NULL,
    updated_at    TEXT    NOT NULL DEFAULT (datetime('now'))
);

-- The shop's logo for quotes and invoices: one baseline JPEG (the settings page converts
-- any picture to JPEG before upload, because PDFs embed JPEG as it is).
CREATE TABLE IF NOT EXISTS shop_logo (
    id          INTEGER PRIMARY KEY CHECK (id = 1),
    bytes       BLOB    NOT NULL,
    updated_at  TEXT    NOT NULL DEFAULT (datetime('now'))
);
