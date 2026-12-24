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

## 5. Also open (not Guss)

- Friday: the owner presses **Update** in Friday Host (everything #307-#318 waits on it).
- Demo website for Baraka General Stores (Friday Host shop template, the 40 photographed products): in progress
  2026-12-24 if the owner signed in to the demo in Friday Host; see `system/dev/HANDOFF-2026-12-24-DEMO-SHOP-GUSS-TELEGRAM.md`.
