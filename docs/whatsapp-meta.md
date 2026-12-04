# WhatsApp setup with Meta's Cloud API

Meta's WhatsApp Cloud API is the official, direct way (Twilio uses it underneath).
For a demo it is free: Meta gives you a **test number** that can chat with up to 5 phones
you verify, and the shop can reply in its own words for 24 hours after the customer's
last message. That is what Quotient needs; Twilio's new trial only sends fixed templates.

## You need

- A Facebook account (to log in to Meta for Developers).
- Quotient running, reachable through the tunnel:
  `cloudflared tunnel --url http://localhost:3000`, and that URL saved as
  **Public URL of this server** in Settings → WhatsApp.

## 1. Create the Meta app (about 10 minutes)

1. Open https://developers.facebook.com/apps and log in. If asked, register as a developer.
2. **Create app**. For the use case pick **Connect with customers through WhatsApp**
   (older screens: app type **Business**). Give it a name such as "Quotient Shop".
3. When asked for a business portfolio, create one (any shop name works for testing).
4. The app opens on **WhatsApp → API Setup** (also under the left menu).

## 2. Copy the values into Quotient

From **WhatsApp → API Setup**:

| Meta shows | Quotient field (Settings → WhatsApp → Meta) |
|---|---|
| **Phone number ID** (under the test "From" number; a long number, not the phone number itself) | Phone number ID |
| **Temporary access token** (press *Generate access token*) | Access token |

From **App settings → Basic** (left menu): press *Show* next to **App secret** and copy it
into **App secret**.

For **Verify token**, type any word you like, for example `quotient-shop-2026`. You will
type the same word into Meta in step 4.

Press **Save settings**, then **Check connection**. It should say
`Connection OK: Meta, +1 555 …`.

## 3. Add your phone as a test recipient

Still in **API Setup**, under **To**, choose *Manage phone number list*, add your number
with country code (+91…) and enter the code WhatsApp sends you. Up to 5 numbers.

## 4. Point Meta's webhook at Quotient

1. Left menu **WhatsApp → Configuration**. Under **Webhook** press **Edit**.
2. **Callback URL**: the *Callback URL for Meta* shown in Quotient's WhatsApp card:
   `https://<your-tunnel>.trycloudflare.com/api/whatsapp/meta`
3. **Verify token**: the same word you typed in Quotient.
4. **Verify and save**. Meta calls Quotient once; if the token matches it saves.
5. Under **Webhook fields**, find **messages** and press **Subscribe**.

## 5. Try it

1. From your phone, send a WhatsApp message to the test number, for example
   "Need 10 LED bulb 9W". (The customer writes first; that opens the 24-hour window.)
2. The assistant answers in the same chat within a few seconds.
3. Approve the quote in the owner app. The quote with the UPI link arrives on WhatsApp.
4. **Send test** in Settings now works too, for a number that wrote in the last 24 hours.

## When it does not work

| Symptom | Cause and fix |
|---|---|
| Meta says "The callback URL or verify token couldn't be validated" | Quotient's Verify token differs from what you typed in Meta, or the tunnel is not running, or the Public URL in Quotient is not the tunnel URL. Save both again. |
| Check connection: "Invalid OAuth access token" | The temporary token lasts 24 hours. Generate a new one in API Setup, or make a permanent one (below). |
| No reply on WhatsApp | *messages* is not subscribed under Webhook fields; or your number is not in the recipient list; or the server log says "bad or missing signature" (App secret wrong). |
| Send test fails with code 131047 | More than 24 hours since that phone last wrote. Send any message from the phone first. |
| Send test fails with code 131030 | The number is not in the test recipient list (step 3). |

## A token that does not expire

Business settings (https://business.facebook.com/settings) → **Users → System users** →
add a system user (Admin) → **Add assets**: your app, full control → **Generate new
token** for your app with permissions `whatsapp_business_messaging` and
`whatsapp_business_management`. Paste it into **Access token**.

## Security

- Every webhook call must carry `X-Hub-Signature-256`, an HMAC of the exact body made
  with your App secret. Calls without a valid one are refused (401).
- Meta repeats deliveries it thinks failed; Quotient answers at once and skips message
  ids it has already handled, so a customer is never answered twice.
- The access token, App secret and verify token are stored in the shop database and are
  never shown again in full (only their last 4 characters).
