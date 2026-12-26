# Operator Guide

Setting up an election, signing phones up, running voting and publishing results. Use the browser on the server laptop.

## 1. Sign in

Open `http://localhost:8080/operator`. The first time, the screen is **Create the operator account**; after that, **Operator sign in**. A server restart signs you out.

The tabs are **Prepare**, **Run**, **Check receipt** and **Audit**. You land on **Run**.

## 2. Prepare

The sections open and close with a click. One data folder holds one election.

1. **Event:** enter **Event name**, **Voting date** and **Who votes** (everyone, one district or one section), then **Save event**. After adding positions, set the two stage names and **Minutes per round**, then **Save rounds**.
2. **Positions and nominees:** add a common position with its **Add ...** button, or use **Other position**. Open a position to add nominees from the voter list (import the list first) or a person not on it, then **Mark ready**. **Move up**, **Edit** and **Remove position** are there too.
3. **Voter list:** download the template, choose the `.xlsx` file and click **Check file**. Tick **Accept new districts, sections and license levels** if the file has new ones. Read the rejected rows, then **Import**. **Add one voter** adds a single record.
4. **Districts, sections and license levels:** add, rename or reorder them.
5. **Phone sign-ups:** set **Voter address** (what phones type to reach the laptop) and, if wanted, **Approve each sign-up**, then **Save**.

Click **Start phone sign-ups**. **Show the QR code** gives the page voters scan.

In **Phone sign-ups** you can **Approve** or **Revoke** a phone, **Unlock** one locked by wrong PINs, and **approve** or **reject** a voter's correction. A correction needs a typed reason.

**Open voting** is enabled once nothing is listed above it. It closes sign-ups and fixes the voter list and the registered count (`R`). Only voters in a position's scope with an active phone count toward `R`.

## 3. Run

1. If a time banner shows, check it and click **Time is correct** (once after every server start).
2. Pick a position in the list and click **Start voting**. A position with one nominee is declared elected unopposed instead.
3. While voting is open you see the time left and turnout only, never votes.
4. Use **Close voting**, **Add 1 minute** or **Void round** (needs a reason). After a restart the round is paused: **Resume with 1 minute**.
5. **Vacate**, beside an elected position, needs a reason.

**Venue display** opens the projector screen.

## 4. Count and publish

Counting runs when a round closes. If a check fails, it is named on the screen. If the count did not run, click **Check and count again**.

- A nominee wins stage 1 outright when `3 * votes >= 2 * R`.
- Otherwise choose who goes to the next stage (the top 3 are preselected), then **Approve**.
- On a tie, choose the winner and click **Record winner and publish**.
- Otherwise click **Publish**. Results then show on `/results` and `/display`.

**Download evidence (JSON)** saves the record of that round. **Print sheet** gives the paper tally to sign.

## 5. Check a receipt

On **Check receipt**, type the voter's code. It answers **Counted**, **Recorded, position still open** or **Not found**. It never shows the choice.

## 6. Audit and safekeeping

**Audit** must say **Audit chain verified**; the chain can be downloaded there.

There are no backups. Between positions, stop the server and copy the data folder.
