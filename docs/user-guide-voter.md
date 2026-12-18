# Voter Guide

This guide explains how to enroll your phone and cast your vote during the event.

## 1. Before You Start

- Connect your phone to the venue Wi-Fi network.
- Scan the event QR code shown by the operator (or open the web address displayed at the venue).
- Keep your browser tab open on the same phone browser throughout the event — your enrollment is tied to this phone browser.

## 2. Enroll Your Phone

Enrollment is open before voting begins.

1. **Enter your details (`/enroll`):**
   - Type your **License number** without dashes (for example, `AB12345`).
   - Type your **Birthdate** as year, month, and day without dashes (for example, `19500327` for March 27, 1950).
   - Tap **Continue**.
2. **Check your details (`/enroll/confirm`):**
   - Review your name, birthdate, district, section, and license level.
   - If everything is right, tap **Save and continue**.
   - If something is wrong, update the field and tap **Save and continue** — your change is sent to the operator's corrections queue.
   - If the venue requires operator approval, wait until an operator approves your enrollment, then refresh the page.
3. **Choose a 4-digit PIN (`/enroll/pin`):**
   - Enter a 4-digit PIN and enter it again to confirm.
   - Avoid easy-to-guess PINs: repeated digits (`1111`), pairs (`1212`, `1122`), sequences (`1234`, `4321`), keypad lines (`2580`), or your birth year/month/day.
   - Tap **Complete Enrollment**. Remember your PIN — you will need it each time you vote.

## 3. Vote When a Position Opens

1. **Unlock (`/vote/unlock`):**
   - When the operator opens a position, open `/vote/unlock` (or refresh your bookmark), enter your 4-digit PIN, and tap **Unlock**.
   - If you enter the wrong PIN too many times, your device locks. Ask an operator at the desk to clear the lockout.
2. **Wait for the ballot (`/vote`):**
   - The page shows the current position, stage name (for example, **Stage 1: Nomination**), who may vote, and the time left.
   - When **Open the ballot** appears, tap it.
3. **Choose and review (`/vote/ballot`):**
   - Tap a nominee card (or **Abstain (choose nobody)**). The chosen card is marked with a blue border and **✓ Selected**.
   - Tap **Review my choice**.
   - On **Check your choice**, confirm the name shown. Tap **No, go back and change** to pick someone else, or **Yes, submit my ballot** to cast your vote.
   - Once submitted, your vote cannot be changed, and you can only vote once per session.

## 4. Keep Your Receipt

After you submit:

- The screen shows **Your vote was recorded**, an **Inclusion code**, a **Participation stamp**, and a QR code.
- This receipt proves your ballot was counted without showing who you chose. Take a screenshot or write down the inclusion code if you want to check it later.
- Tap **I am finished** (or let the screen auto-lock after one minute) so nobody else can use your phone.

## 5. Check Published Results and Your Receipt

- Open `/results` (or watch the venue display) after the operator publishes the tally.
- To verify your receipt, open `/results/{session_id}/check` (linked from each published result) and enter your **Inclusion code** or **Participation stamp**.

## Troubleshooting

- **"Enrollment is not open":** Enrollment closes as soon as voting opens. Ask an operator if you arrived late.
- **"The server is busy":** Wait a moment — the page retries automatically. Do not close the tab while submitting.
- **"Voting is paused":** Wait for the operator to resume or close the session.
