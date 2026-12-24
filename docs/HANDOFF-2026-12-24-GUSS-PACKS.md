# Handoff 2026-12-24: Guss for restaurants, properties and every trade (next session)

Dev lead, end of 2026-12-24. Read `C:\dev\fridayhost\LESSONS.md` (top entries), then `docs/SKILL-PACKS.md` (the design),
then this. Owner's ask (2026-12-23): "Guss should be able to work for restaurants, properties etc, so everyone should be
able to use Guss differently." **Not in scope:** Guss for the demo shop (owner 2026-12-24: tutorials will be videos on
YouTube instead; leave the demo bot alone).

## 1. Where it stands

| Pack | State | Where |
|---|---|---|
| Core (sales, stock, expenses, debts, totals) | live, through the model | `guss-nlu` prompt + `dto.rs` |
| Deliveries (Fleets) | live, no model: "delivered WB-1042", "where is WB-12", "assign WB-12 to Otieno" | `crates/guss-channels/src/deliveries.rs`, `telegram.rs` (`delivery`) — Guss #52 |
| Restock (Inventory) | live, no model: "what should I buy?", "nini ninunue", "low stock" | `crates/guss-channels/src/restock.rs` — Guss #52 |
| **Hospitality** | **to build** | this handoff §2 |
| **Properties** | **to build** | this handoff §3 |

Guss #52 is merged; it reaches the running Guss at its next update. Friday side of everything below is live after the
owner's Update (Friday #307-#318).

## 2. Hospitality pack (restaurants, bars, hotels)

What people say, and what Guss does (as the person, with their Friday token; Friday re-checks role and Guss's access):

| Message | Friday call |
|---|---|
| "table 4 two chai and a pilau" | find open order for table 4 (`GET /api/hospitality/orders`, `GET /tables`) or open one (`POST /orders {kind: "table", table_id}`), then `POST /orders/{id}/lines {menu_item_id, quantity}` per dish (match names to `GET /menu`) |
| "send table 4 to the kitchen" | the order's send action (read `apps/hospitality/app/main.py` around `/orders/{id}` for the send route) |
| "what's sold out?" / "pilau portions left" | `GET /api/hospitality/menu` + `GET /api/inventory/products`; portions = the web's `portionsLeft` rule (`web/src/lib/hospitality.ts`): fewest of (on hand - promised) / per-serving, ignoring untracked |
| "mark pilau finished" / "pilau back on" | `PUT /menu/{id}` with `available` false/true (the Menu screen's toggle) |
| "how much did the kitchen sell today" | core `totals` already (Invoicing) |

Order of work: **questions first** ("sold out", "portions left": read-only, safe), then **"finished/back on"**, then
**ordering** (writes money: confirm before sending, like core sales do).

## 3. Properties pack (landlords, agents)

| Message | Friday call |
|---|---|
| "who hasn't paid rent?" | `GET /api/properties/leases` (+ the rent page's overdue logic, `web/src/apps/properties/RentPage.tsx`) |
| "B3 paid 25000 by mpesa" | the rent payment route Properties uses (read `apps/properties/app/main.py`; rent bills are Invoicing invoices) — confirm before recording |
| "log a leak in B3" | `POST /api/properties/requests {unit_id, description}` |
| "which units are empty?" | `GET /api/properties/units` (vacant = no live lease) |
| "send statements" | `POST /api/properties/statements/send` (owner/manager only; confirm first) |

Order: "who hasn't paid" and "empty units" (read-only), then "log a request", then payments.

## 4. How to build each pack (the rules, from SKILL-PACKS.md)

1. **No model where the shape is unmistakable.** Unit names ("B3", "A1") and table numbers ("table 4") are strong
   anchors, like parcel codes. Copy `deliveries.rs`: a pure `parse()` + unit tests that also prove ordinary sales
   messages ("sold 3 rice", "nimeuza mchele 3") never match. Wire it in `telegram.rs` next to the deliveries/restock
   hooks, only when linked to Friday.
2. **The model only with evals.** Anything fuzzy ("two chai and a pilau for table 4" with sizes and add-ons) needs new
   `dto.rs` variants + prompt lines, offered only when the pack is on. The prompt is tuned against
   `crates/guss-nlu/tests/eval_live.rs`: run it before and after, record in `docs/EVALS.md`. **Never on the shop's live
   Groq key** (free tier: 100 requests/day; LESSONS 2026-12-18): needs a separate eval key from the owner (the
   Gemini key / AI router thread). Until then, ship the no-model parts only.
3. **Gate by pack:** the business has the app on (`/orgs/me/permissions` apps, or Friday's 403 "guss has no access")
   and Guss may use it (Friday: Apps & integrations, Guss). Role check in `tools.rs` (least role) before calling.
4. **Writes confirm first** (Guss's confirmation-before-commit convention, AGENTS.md), and say per item what happened.
5. **Names:** compare without case/spaces/dots (`deliveries::name_key`); two matches ask, never guess.
6. **Checks before pushing:** `cargo fmt --all` (after the last edit), `cargo clippy -p guss-channels --tests -j 2 --
   -D warnings`, `cargo test -p guss-channels --lib -j 2 -- <module>::` (the full suite OOMs on the 8 GB PC: CI runs it).


## 5. The owner's report: how the store(s) are doing (owner 2026-12-24)

Owner's ask: the report should say **what sold, what the business spent, what it made in profit, what needs
restocking, how much to plan to spend next (day, week, month), what it owes and is owed, and where not to spend**, for
each store. Goal: the owner or manager knows how their store(s) are doing in one read.

### What exists already (build on it, don't rebuild)
- Guss `guss-insights::ReportData` (`crates/guss-insights/src/aggregate.rs`): revenue, expenses, stock bought,
  `net_cash_basis`, `gross_margin` (from average cost), top/bottom sellers by quantity and revenue, low stock,
  recurring revenue/expenses, invoices paid; `friday_report.rs` adds the tills' sales and Friday's stock.
  Rendered by `guss-insights/src/render.rs`; scheduled by `guss-scheduler`; Friday asks for it at `GET /guss/report?window=`.
- Friday: Inventory `GET /api/inventory/restock` (buy now/soon, days left, order quantity; #307/#316);
  Accounting `GET /api/accounting/reports/profit-and-loss`, `/cash-flow`, `/by-location` (per store);
  Invoicing `GET /api/invoicing/reports/ar-aging` (customers who owe, by age); Inventory purchase orders with
  `paid_at` empty (what the business owes suppliers); Inventory `GET /variance` (waste + what counts found missing, #308).

### The best shape (recommendation)
One message, phone-sized, in the order an owner asks the questions. **Every number comes from code; advice comes from
fixed rules and names the number behind it** (never a model inventing figures; the model may only phrase it, later).

```
Baraka General Stores · this week
Made KES 18,400 profit on KES 96,000 sales (+12% on last week)

Sold most: Maize flour 2 kg (KES 14,200), Sugar 1 kg, Bread · Slow: Candles, Exercise books
Spent KES 61,000: stock 44,500 · rent 12,000 · transport 3,100 (2x your usual) · other 1,400
Profit: sales 96,000 - cost of goods 62,000 = 34,000 gross; - expenses 15,600 = 18,400 (19%)
Owed to you KES 7,610 (2 customers, 1 over 30 days: Pwani Builders) · You owe suppliers KES 12,300
Buy now: Cooking oil 500 ml (2), Paraffin (10), Milk (30) ≈ KES 6,900
Plan to spend: tomorrow ≈ KES 7,300 · this week ≈ KES 41,000 · this month ≈ KES 168,000 (you take in ≈ KES 13,700/day)
Don't spend on: Sugar 2 kg (45 days of stock), Candles (sold 3 this month) · transport is up 2x: check it
```
Several stores: the same headline per store, then "Bamburi is behind: sales -18% on last week, waste KES 2,100".

### The rules (deterministic; unit-test each with fixtures)
- **Profit:** gross = sales - cost of goods sold (Friday's P&L when linked; else `gross_margin`); net = gross -
  operating expenses (stock bought is not an expense twice: it becomes cost of goods when sold). Margin % = net / sales.
  Compare with the previous same-length window ("+12% on last week").
- **Spent:** expenses grouped by category; flag a category at **>1.5x its 4-week average** for the window ("2x your usual").
- **Owed:** `ar-aging` totals and anyone over 30 days by name; unpaid supplier POs total.
- **Buy now:** restock rows flagged `now`, with estimated cost = order quantity x cost.
- **Plan to spend for H = 1, 7, 30 days:** stock = Σ over tracked products of max(0, daily x (H + lead) + safety -
  on hand) x cost (the restock rule over a horizon: **add Friday `GET /api/inventory/restock/plan?days=H`** returning the
  total and lines), + recurring expenses due in H (`recurring_expenses`), + average daily other expenses (28 days) x H.
  Compare with average daily cash in (28 days) x H: "you take in ≈ X/day"; if the plan is more than cash in over H,
  say "you'll be short by ≈ Y; buy the 'now' items first".
- **Don't spend on:** overstock (days left > 45, or > shelf life for fresh) -> "don't reorder"; slow sellers (bottom by
  quantity with stock on hand); expense categories flagged above; waste and count gaps from `/variance` over a threshold.
- **Per store:** `/by-location` per store; "behind" = sales down > 15% on the previous window, or waste/gap above the
  others.

### Delivery
- On request: "how are we doing", "report today/week/month", "habari ya biashara" (no model: fixed phrases, like restock).
- Scheduled: daily at closing time (the business's time zone), weekly on Monday morning, monthly on the 1st
  (`guss-scheduler`; the owner turns each on or off).
- Money report = owner/admin/manager only (`tools.rs` least role Manager); staff keep their own totals.
- Same content on Friday's My Store page later (one source: build it in Friday as `GET /api/accounting/reports/owner?window=`
  if two places need it, and let Guss render it).

### Order of work
1. Friday `restock/plan?days=H` + tests. 2. Guss `ReportData` gains owed (ar-aging + unpaid POs), buy-now cost, spend
plan, don't-spend lines, per-store; `render.rs` in the shape above (en + sw + id, like the rest). 3. The fixed phrases
and scheduled sends. 4. Evals only if the model ever phrases it.

## 6. Also open (not Guss)

- Friday: the owner presses **Update** in Friday Host (everything #307-#318 waits on it).
- Demo website for Baraka General Stores (Friday Host shop template, the 40 photographed products): in progress
  2026-12-24 if the owner signed in to the demo in Friday Host; see `system/dev/HANDOFF-2026-12-24-DEMO-SHOP-GUSS-TELEGRAM.md`.
