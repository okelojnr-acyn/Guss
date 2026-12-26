# Skill packs: Guss for every trade

Owner, 2026-12-23: "Guss should be able to work for restaurants, properties etc, so everyone should be able to use Guss
differently." Dev plan: `system/dev/PLAN-2026-12-23-TRADES-DEMO-LOGISTICS.md` §5.

## The idea

A **pack** is what Guss can do for one Friday app: the commands and questions it understands, the Friday API it calls,
and the least role that may use each. Guss turns a pack on for a business only when that app is on in Friday and Guss
may use it (Friday: Apps & integrations, Guss); each person gets the parts their role allows. The shared core (sales,
stock, expenses, debts, today's totals) is always on.

| Pack | Friday app | Commands and questions | State |
|---|---|---|---|
| Core | Invoicing, Inventory | sold / bought / spent / returned / paid debt, "how many X left", "today" | live (model) |
| Deliveries | Fleets | "delivered WB-1042", "picked up parcel 12", "WB-3 returned", "where is WB-12", "assign WB-12 to Otieno"; the scan page's Parcels | **live (no model), 2026-12-24** |
| Restock | Inventory | "what should I buy?", "nini ninunue", "low stock" (Inventory `GET /restock`) | **live (no model), 2026-12-24** |
| Hospitality | Hospitality | "what's sold out", "pilau portions left", "portions left", "mpesa prompt table 4 0712 345 678" (the bill to the guest's phone; paying closes the table) (`hospitality.rs`); "pilau finished" / "pilau back on" (asks Yes/No first, `pack_writes.rs`); next: "table 4 two chai" | **questions live (no model), 2026-12-24** |
| Properties | Properties | "who hasn't paid rent", "nani hajalipa kodi", "which units are empty", "send rent prompt to B3" (Friday `POST /invoices/{id}/mpesa-prompt`, FRI #320) (`properties.rs`); "log a leak in B3", "B3 paid 25000 by mpesa" (asks Yes/No first, oldest bill first, never more than owed) | **questions live (no model), 2026-12-24** |

## Two ways a pack is read

1. **Without the model** (deliveries): a command with an unmistakable shape. A delivery command must hold a parcel
   code (letters and digits with a dash, or a number after "parcel", "order", "#"), so "sold 3 rice" or "delivered 5
   bags of maize" never match and go to the model exactly as before. Costs no AI message; parser unit-tested
   (`crates/guss-channels/src/deliveries.rs`).
2. **With the model** (hospitality, properties, restock questions): the pack adds typed variants to the model schema
   (`guss-nlu::dto`) and lines to the prompt, offered only when the pack is on. The prompt is tuned against
   `eval_live`; a pack that touches it lands only with an eval run before and after **on a separate eval key**, never
   the shop's live key (LESSONS 2026-12-18). That waits for the eval key (the Gemini key / AI router thread).

## Rules every pack keeps

- Runs as the person, with their own Friday token: Friday re-checks role, location and Guss's access to the app.
  Guss's own `tools.rs` check (least role) comes first.
- Writes say what happened per item ("WB-1: delivered", "WB-2: not done, it's with Juma").
- Names compare without case, spaces or dots ("Juma K." = "juma k"), like Friday's till names; two matches ask for the
  full name rather than guess.
- Each pack has unit tests for its parser or schema, and an eval file once it uses the model.
