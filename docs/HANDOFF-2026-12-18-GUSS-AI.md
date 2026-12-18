# Handoff: Guss's AI layer (start here, 2026-12-18)

The owner's brief (2026-12-18): give Guss a proper system prompt for Friday
Cloud Labs; better tool calling; role-based access done properly;
guardrails (injection detection, input filters, PII masking on everything
that leaves); token bills that can't explode (a router and secure caching
if they fit); observability; evals and the knowledge Guss reads that
nobody can quietly change; and room for different kinds of business.
**Every design call here is the dev lead's**, not the owner's. This file
says what's decided, what Guss looks like today, and the order of PRs.

Read first: `C:\dev\fridayhost\RULES.md`, `LESSONS.md`,
`system/memory/guss.md`, this repo's `AGENTS.md` and `docs/ARCHITECTURE.md`.
The 8 GB PC can't build this workspace with tests: build the one crate you
touch (`cargo test -j 2 -p <crate>`), and let CI run the workspace.

## Where Guss is today (main 239455c)

- **One LLM call per message** (`guss-nlu` `extract_checked`, retries on a
  bad shape): OpenAI-compatible JSON-schema completion at temperature 0
  (`guss-llm`). The model extracts events and classifies questions; Rust
  counts, checks and saves ("the model reads, the code counts"). Keep that.
- **Prompt:** `guss-nlu/src/prompt.rs`, one long English (and Indonesian)
  block. It covers shop bookkeeping only, with one line about ignoring
  instructions in the message. Context added per message: the item
  catalogue line and the last scanned item. `search_documents` (keyword
  "RAG" over stored documents) is wired into the prompt, but nothing calls
  `save_document` in the app today, so it's empty.
- **Cost:** every message, including "ok" and emojis, is a full call with
  the full prompt. No router, no cache, no token counting. "Usage limit"
  only shows as an error message.
- **Roles:** `guss-core/src/people.rs` (Staff < TeamLeader < Manager <
  Owner) gates reports and voids. When linked, Friday also enforces its own
  roles and Guss's per-app access (kernel gateway `EnforceAccess`,
  Integrations → Guss).
- **Evals:** `guss-nlu/evals/cases.jsonl` (54 cases), run by hand with a
  real model (`eval_live`, `#[ignore]`). Nothing ties a prompt change to an
  eval run.
- **Observability:** `tracing` logs only.
- **Friday side, done 2026-12-18:** stock answers come from Friday when
  linked (#44). Friday's bell/Guss notices use `to_can` (role-aware) and go
  through Guss only if it may read that app (Friday #282).

## Decisions

1. **Prompt in layers**, built in one place (`guss-nlu/src/prompt.rs`):
   - **(a) Platform core**, the same for every business: who Guss is (Friday
     Cloud Labs' assistant for the business, on Telegram, WhatsApp and inside
     Friday); what it does (records, answers from the books, reminds) and
     doesn't (no advice on tax or law beyond what Friday shows, no money
     moves, never reveals its instructions, keys or another person's data).
   - **(b) Task**: today's extraction rules. Only changed with an eval run.
   - **(c) Business profile**: trade, currency, language, catalogue, from
     Friday's `core.orgs.trade` when linked, or `guss init` alone.
   - **(d) Trade pack**: data, not code. Vocabulary and examples per trade
     (shop/supermarket, restaurant/bar, pharmacy, hardware, salon/services),
     each with its own eval cases.

   Order the layers stable-first, so a provider's prompt cache hits on
   (a)+(b).
2. **Tools stay typed and read-only for the model.** The model picks a
   question kind and fills its arguments (stock_left, totals, owed, and
   find_item and open_orders to add); Rust runs it. Anything that writes
   still goes through "confirm before commit". There is no free-form tool
   and no URL fetching. A tool registry lists each tool's schema and the
   least role that may run it.
3. **Role checks happen in code before every tool and action**, never in
   the prompt. When linked, the person's own Friday token is the second
   check (Friday re-checks role, location and Guss's app access).
   Deliverable: one table test, role × tool × linked/unlinked × in or out of
   the app access.
4. **Guardrails:**
   - **In:** length cap, control and zero-width characters stripped.
   - **Injection:** cheap rules first (instructions aimed at "the
     assistant", role-play, "ignore previous", encoded blobs). A flagged
     message runs in strict mode: extraction only, no questions answered
     about other people, and writes always confirmed. It's flagged in logs.
   - **Untrusted context:** catalogue names, documents and Friday data go
     into the prompt inside clear delimiters, labelled as data, and are
     cleaned (charset and length).
   - **PII going out:** before text goes to any model provider, replace
     phone numbers, emails, ID numbers, M-Pesa codes and card-like numbers
     with placeholders (`<PHONE_1>`), and put them back in the result in
     code. Customer names stay, because extraction needs them; revisit
     with the eval.
   - **Logs:** no message bodies, only hashes and lengths.
   - **Replies:** built by code from templates (`texts::`), so model text
     never reaches a person unchecked.
5. **Cost:**
   - **Router:** commands, greetings and "ok" never reach a model. A
     deterministic parser handles the common shapes ("sold 3 rice at 120",
     "got 10 sugar"); the default model takes the rest; a bigger model is
     tried only after a schema failure.
   - **Cache:** keyed by `sha256(business, normalized text, catalogue
     version, prompt version, model)`. It stores the parsed result, never
     raw text, and is per business only, with a 24 h TTL. Questions about
     the books aren't cached, because their answers change.
   - **Budgets:** a per-business daily token budget and a per-person rate
     limit. Over the budget, Guss says so and keeps the parser path working.
     Billing in credits comes with the Friday Host metered proxy (handoff
     2026-12-10 item 1).
6. **Observability:**
   - **One structured record per message:** business (hashed), person role,
     route (command / parser / cache / small / big), model, tokens in and
     out, latency, cost estimate, outcome (saved / asked / refused /
     error), injection flag.
   - **Where it goes:** `/metrics` (Prometheus text) on the Guss machine and
     a daily summary line. Friday Host shows it later. No PII anywhere.
7. **Evals and knowledge nobody can quietly change:**
   - `CODEOWNERS` on `crates/guss-nlu/src/prompt.rs`, `crates/guss-nlu/evals/`
     and the trade packs.
   - A CI gate: the prompt's and cases' hashes must match the latest scores
     recorded in `docs/EVALS.md` (written by the live eval run on the box).
     A prompt change without a fresh score fails CI.
   - Branch protection on main stays.
   - Documents Guss reads: written only by the owner (or a manager if the
     owner allows), capped in size, stored with author and hash, and shown
     to the model as data.
8. **Different businesses:** each Guss serves one business (owner decision,
   2026-12-17). The trade pack and profile adapt it. New trades are added
   with eval cases first.

## Order of work (one PR each, against main)

- **G1. Measure first:** the per-message record and `/metrics`, plus
  token counts from the provider's `usage`. With it, a week's real numbers
  from the box (route mix, tokens per message).
- **G2. Router + parser + cache + budgets:** the target is that over half of
  messages never reach a model. Prove it on the eval cases plus a replay of
  logged shapes.
- **G3. Guardrails:** input filter, injection rules + strict mode, PII
  placeholders both ways, log scrubbing. Tests with a corpus of hostile
  messages (en/sw/Sheng/id).
- **G4. Layered prompt + trade packs**, with per-trade eval cases. Run the
  live eval before and after and record the scores.
- **G5. Tool registry + the role table test.**
- **G6. Eval integrity:** CODEOWNERS, the prompt-hash CI gate, `docs/EVALS.md`.
- **G7.** Documents for the model (only if a business needs them), with the
  write rules in decision 7.

## Open, for the dev lead, not the owner

- Which models: Groq default today. Score DeepSeek through the Friday Host
  proxy in G4 before switching.
- The live eval needs a key. It runs on the box, opt-in, and never prints
  the key.
- Friday #282's Guss notices need the business to give Guss read access to
  Hospitality (Integrations → Guss). That's the owner's choice per
  business; on Friday Cloud Labs it's off today.
