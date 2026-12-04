# WhatsApp setup (Twilio)

Customers message the shop on WhatsApp. Twilio forwards each message to Quotient, the
assistant answers in the same chat, and approved quotes are sent there too.

For the demo use the free **Twilio WhatsApp Sandbox**. A real business number needs Meta
business verification, which takes days.

## What you need

- A Twilio account (free trial is enough): https://www.twilio.com/try-twilio
- A tunnel that gives the laptop a public `https` URL: `cloudflared` or `ngrok`.
- Quotient running locally: `cargo run -p quotient-server` (port 3000).

## Steps

1. **Start the tunnel** to the server:

   ```sh
   cloudflared tunnel --url http://localhost:3000
   # or
   ngrok http 3000
   ```

   Copy the `https://...` URL it prints. It changes on every restart of a free tunnel.

2. **Join the sandbox from your phone.** In the Twilio Console open
   *Messaging → Try it out → Send a WhatsApp message*. It shows the sandbox number
   (`+1 415 523 8886`) and a code such as `join lucky-tiger`. Send that text from
   WhatsApp to the sandbox number. Every phone that will test (yours, a teammate's,
   a judge's) must do this once. The sandbox drops a phone after 72 hours; send the code
   again then.

3. **Fill in the WhatsApp section in Quotient settings** (`http://localhost:5173/`):

   | Field | Where to find it |
   |---|---|
   | Account SID | Twilio Console home, *Account Info* (starts with `AC`) |
   | Auth token | Same place, click *Show* |
   | WhatsApp sender | `whatsapp:+14155238886` for the sandbox |
   | Public URL of this server | The tunnel URL from step 1 |

   Save. The status line shows what is still missing and the webhook URL.

4. **Check the account.** Press *Check connection*. It asks Twilio whether the
   SID and token are right. It does not send anything.

5. **Point Twilio at Quotient.** In the sandbox page open *Sandbox settings*. In
   *When a message comes in* paste the webhook URL from the status line
   (`https://<tunnel>/api/whatsapp/webhook`). Set the method to `POST` and save.

6. **Send a test message.** Enter your phone with country code (`+91...`) and press
   *Send test*. You get "Quotient test message: WhatsApp is connected."

7. **Try the full loop.** From WhatsApp send the sandbox number something like
   "Need 20 PVC pipe half inch and 30 elbow". The assistant replies. Approve the quote
   on the owner page; the quote and UPI link arrive on WhatsApp. The PDF stays in the
   web chat (Twilio needs a public URL to attach a file).

## When it does not work

| Symptom | Cause and fix |
|---|---|
| No reply on WhatsApp, Twilio debugger shows 403 | Signature check failed. The *Public URL* setting must be exactly the URL Twilio calls, same `https` host, no extra path. Update it after every tunnel restart. |
| Twilio debugger shows 503 | One of the four WhatsApp settings is empty. |
| 421 "host is not allowed" | The tunnel host is not the saved *Public URL*. Save the current tunnel URL. |
| Test message fails with Twilio 63015 / 63016 | The phone has not joined the sandbox, or its 72 hours ran out. Send the `join` code again. |
| Quote reaches the chat page but not WhatsApp | The customer has no phone number, or the last customer message is older than 24 hours (WhatsApp only allows free-form replies inside 24 hours). The owner page audit log shows `whatsapp.failed` with Twilio's reason. |
| Reply says "too many messages" | Rate limit per number, `CHAT_MESSAGES_PER_MINUTE` (default 10). |

## Security

- Every webhook request must carry a valid `X-Twilio-Signature`. Forged requests get 403.
- The auth token is stored in `quotient.db` and is never returned by the API (only the
  last 4 characters).
- Settings can only be changed on the machine running the server, not through the tunnel.
