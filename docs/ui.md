# Quotient UI

The core loop works through the API. This document describes the UI built on top of it
in the UI series (P1/T18–T32, P2/T16–T30 in `TaskSplit.md`).

## 1. Reference mockup

![Quotient mockup](ui/mockup.webp)

`ui/mockup.webp` sets the **layout and content**: the screens, what each one shows, and
where things go. It does **not** set the colours. The mockup uses red, yellow, blue and
green; the real UI is monochrome (§2).

Screens in the mockup:

| Screen | Desktop | Phone |
|---|---|---|
| Dashboard: 4 KPI cards, pending approvals, customer chat preview, shop activity | yes | yes |
| Approvals list | in dashboard | own tab |
| Approval detail: Quote / AI summary / History tabs, Reject, Edit quote, Approve | right panel | full screen |
| Edit quote: qty and unit price per line, live totals, owner note | right panel | full screen |
| Customer chat with quote PDF and "Pay now (UPI)" | simulator card | full screen |
| Orders: All / Unpaid / Paid | sidebar page | own tab |
| Metrics: time saved, enquiries, quotes, paid orders, revenue | sidebar page | own tab |

Navigation: sidebar on desktop (Main: Dashboard, Approvals, Enquiries, Orders, Customers,
Catalog. Insights: Metrics, Audit log. System: Settings). Bottom tab bar on phones (Home,
Approvals, Chat, Orders, More). Top bar: search, notifications with a count, New enquiry.

## 2. Visual rules

Minimal and black and white. Light and dark modes.

- **Two colours only:** black and white, plus greys between them. No brand hues. No
  colour-coded cards or icons.
- **Status without colour:** text labels and fill. Strong states (Action required, Unpaid,
  pending count) are filled black on white (white on black in dark mode). Calm states
  (Paid, Sent) are outlined. Every status also has a word, never colour or icon alone.
- **Errors:** bold text, a border and an icon. No red.
- **Type:** system font stack, tabular figures for money (`font-variant-numeric:
  tabular-nums`). Amounts right-aligned, `Rs 5,144.80` format.
- **Shape (P1/T34):** the mockup's bold style without its colours: 2px black edges,
  hard offset shadows (no blur) on cards, buttons and inputs in focus, 10-14px radius.
  Buttons press in when clicked. White cards on a light grey page. Spacing scale
  4 / 8 / 12 / 16 / 24 / 32.
- **Headings:** Space Grotesk (self-hosted, works offline); body text in the system font.
- **Icons:** one line-icon set (inline SVG, `currentColor`), 20px.
- **Dark mode:** follows the system; a toggle in the top bar stores light / dark / system
  per device.
- **Accessibility:** contrast at least 4.5:1 for text (WCAG AA), visible focus ring, every
  control reachable by keyboard, touch targets at least 44px on phones.

### Tokens

All colours are CSS variables in `web/src/theme.css`. Pages never use raw colours.

| Token | Light | Dark |
|---|---|---|
| `--bg` (cards, bars, inputs) | `#ffffff` | `#0d0d0d` |
| `--surface` | `#f3f3f1` | `#181818` |
| `--text` | `#0a0a0a` | `#f5f5f5` |
| `--muted` | `#5c5c5c` | `#a3a3a3` |
| `--page` (behind cards) | `#f1f1ee` | `#000000` |
| `--border` | `#d4d4d4` | `#2e2e2e` |
| `--shadow` (hard offset) | `#0a0a0a` | `#d4d4d4` |
| `--strong` (filled badges, primary button) | `#0a0a0a` | `#f5f5f5` |
| `--on-strong` | `#ffffff` | `#0a0a0a` |

## 3. Apps and install

One Vite build, two installable web apps (PWA):

- **Quotient for owners:** dashboard, approvals, orders, catalog, settings. Phone and desktop.
- **Customer chat:** one conversation with the shop, quotes with PDF and UPI pay button.
  The shop shares a customer link; the customer opens it and taps "Add to home screen".

Both have a web manifest, icons (192px, 512px, maskable) and a service worker. The
service worker caches the app shell only, never `/api` responses, so prices and stock
are always live.

### Customer access

Owner routes need a signed-in owner (email and password). Customers get a
**customer link** instead, or sign in to the customer portal (`docs/multi-shop.md`): `/chat.html?c=<token>`, where the token is random, stored per
customer, and only allows that customer's chat routes. The owner can revoke it.

## 4. Hosting on Vercel

- Vercel serves the static `web/dist` build.
- `vercel.json` rewrites `/api/*` to the Rust server's public URL (a tunnel to the laptop
  during the demo, or a container host). Same origin for the browser, so no CORS.
- The Rust server and SQLite do not run on Vercel: Vercel functions are short-lived and
  have no persistent disk.
- Settings stay local-only: through Vercel the request is proxied, so `/api/settings`
  refuses it. Change settings on the machine running the server.

Steps are in `docs/deploy.md` (P1/T26).

## 5. Build order

1. Tokens and components (P1/T22), app shell (P1/T23).
2. Customer link (P1/T24), PWA (P1/T25), Vercel (P1/T26).
3. Pages in parallel: P1 customer chat and approvals; P2 dashboard, orders, catalog, metrics.
4. Notifications, accessibility pass, end-to-end run on a phone (P1/T31–T32, P2/T30).

## 6. Accessibility check (P1/T32)

Measured contrast (WCAG 2.2 AA):

| Pair | Light | Dark | Needed |
|---|---|---|---|
| Body text on page | 19.8 | 19.3 | 4.5 |
| Muted text on page / on surface | 6.7 / 6.1 | 8.3 / 7.5 | 4.5 |
| Placeholder (no opacity) | 6.7 | 8.3 | 4.5 |
| Form control edge (`--control`) on page / surface | 3.7 / 3.4 | 3.9 / 3.5 | 3 |
| Time on chat bubbles | 7.6 | 9.3 | 4.5 |

Rules every page follows:

- Every input has a label (visible, or `.sr-only` where the layout has none).
- Icon-only buttons have `aria-label`; the theme button says which theme is on.
- Keyboard: skip link, visible focus ring, approval tabs move with the arrow keys.
- `hidden` always hides; `prefers-reduced-motion` turns animations off.
- Pages that load data show a loading line (`aria-busy`), an empty message and an error message.
- The chat thread is a `log` region that is not read out on every redraw; new shop messages
  are announced once through a separate polite live region.
- Touch targets are at least 44px on phones; sticky action bars sit above the tab bar.
