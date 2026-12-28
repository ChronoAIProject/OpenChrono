# ChronoAI Engineering Guidelines

One-page always-read core for OpenChrono workflows. **Read this file first, then load only the specific section(s) from the table below that your task touches.** Do not load unrelated guideline files into context.

## Foundational ChronoAI invariants

1. **Language & verification boundary (no exceptions):**

   | Code | Language and rule |
   | --- | --- |
   | Backend services, workers and jobs | Rust. Decisions are proved with strict Verus (`--no-cheating --no-external-by-default`). |
   | Scripts, command-line tools, CI helpers, migration and operations tools, one-off scripts, and the tests of all of these | Rust, with the same rule. No Python, Node.js or shell scripts. A workflow step may call programs one after the other; a step with a branch (`if`, `case`) or a loop (`for`, `while`, `until`) is a script and belongs in a proved Rust command. |
   | Functions that call a database, the network, the file system or another program | Rust, marked `// verus-boundary <sha256> <reason>`, and covered by behavior tests. Verus cannot prove how an external system behaves. |
   | Installing the tools, such as `.chrono-harness/ci/bootstrap.sh` | `sh`, because it runs before any Rust program is available. Nothing else uses `sh`. |
   | Web and mobile front ends | TypeScript stays. Decisions about permissions, money or state belong to the backend. |

   Existing scripts move all at once: a repository that adopts this rule replaces all of its Python, Node.js and shell scripts in one migration rather than keeping a mix of old and new scripts or waiting until a script needs a change. Supported tool platforms are `linux-x86_64` and `macos-aarch64` (Apple silicon); Windows and Intel Macs are not supported.
2. **MongoDB is the sole correctness authority.** Business state, permissions, revocations, grants, ledgers, operation admissions, leases, fences and replay protection live in a MongoDB replica set. When Valkey/Redis or telemetry collectors are down, sign-in, authorization and core mutations must still work correctly.
3. **Live access checks and exact arithmetic.** Never serve permissions, grants, revocations, approvals, quotas or balances from a shared cache. Authenticate at the transport boundary and authorize at the resource boundary through one shared function distinguishing the person, the owning organization and any delegated agent or service account (`sub`). Use checked `i128` minor units or BSON `Decimal128` for money and credits—never floating-point.
4. **Browser and agent OpenAPI parity.** First-party web UIs call no private route an authorized external or agent client cannot call. Expose matching browser routes and `/api/nyxid/openapi.json` operations with identical field visibility, writes and receipts.
5. **One owning document, updated in the same change.** Keep the owning `spec/` or `docs/` contract, `meteroid-utoipa` OpenAPI schema, Verus postconditions and `.chrono-harness/` registries synchronized in one PR (`contract_freeze` paths require a separate `thaw` PR first). Give every fact one owning document in the present tense and link to it instead of repeating it. Report pre-existing code-vs-contract mismatches openly.
6. **Respect authority boundaries and existing working code.** Reproduce bugs locally before editing. Approval to edit code never authorizes pushing, merging, deploying, creating keys or mutating shared environments. Give every agent, job and pipeline its own revocable, least-privilege credential instead of a person's session. In existing services, keep proven working mechanisms unless a concrete defect or requirement justifies migrating ([package maturity & adoption](delivery-and-ops.md#2-dependencies-official-packages-and-standard-library-releases)).

## Using guidelines without Chrono Harness

In a repository without `.chrono-harness/`, apply the invariants above and the relevant topic section below using the repository's existing Git workflow and native `--locked` build/test commands. Never start a Chrono Harness onboarding unless the user explicitly asks for [project-setup](../skills/project-setup/SKILL.md), and always list unconfigured Harness/Verus gates as unverified in your report.

## Match evidence to the change

Load **only** the owning section for each surface your task touches, and collect the matching verification evidence:

| Change kind | Owning guideline section (load on demand) | Required verification evidence |
| --- | --- | --- |
| Core domain rule or state transition | [Chrono Harness CI](chrono-harness-ci.md#complete-backend-ci-gate-suite) | Scheduled strict Verus proof (`rust-contracts` + `verus`) on the production function plus a `proof-controls` counterexample mutation failing the intended postcondition (or explicit unverified notice if `.chrono-harness/` is absent). |
| Crate boundaries, I/O adapters or Chrono Harness CI | [Chrono Harness CI & boundary rules](chrono-harness-ci.md#crate-and-package-boundary-rules) | Internal + external `boundaries`, `boundary-flow`, `--locked` build/tests and killed `unit-mutants` (or explicit unverified notice if `.chrono-harness/` is absent). |
| New dependency, official package choice or library release | [Dependencies & official packages](delivery-and-ops.md#2-dependencies-official-packages-and-standard-library-releases) | Package maturity check, single version across `Cargo.lock` (`cargo tree -d`), `--locked` build/tests, license/advisory check, and `contract_freeze` / SemVer check. |
| NyxID sign-in, OAuth, proxy assertions or service accounts | [NyxID auth & delegation](standard-patterns.md#1-nyxid-authentication-oauth-and-agent-delegation) | Browser session vs NyxID proxy/service-account parity (`/api/v1/me` + `/api/nyxid/openapi.json`), refusal with zero side effects, and duplicate-`jti` replay rejection. |
| Scheduled jobs or periodic read snapshots | [Scheduled jobs & refresh](standard-patterns.md#2-scheduled-jobs-and-background-refresh) | Drift-free UTC next-boundary scheduling, fenced single-runner lease takeover (`ExclusiveJob`), and clean timer shutdown. |
| Idempotent writes or cross-system long operations | [4-layer idempotency](standard-patterns.md#3-four-layer-idempotency-standard) · [Long operations](standard-patterns.md#4-long-transactions-and-cross-system-atomic-operations) | Same-key replay + changed-payload `409`, crash/lost-reply injection at each step (`Committed` vs sealed rollback / `unknown` halt), and stale-fence write rejection. |
| High-concurrency paths, streaming or rate limits | [High concurrency & backpressure](standard-patterns.md#5-high-concurrency-backpressure-and-overload-protection) | Bounded queues/mailboxes, pre-enqueue + pre-execute deadline check, `429`/`503` load-shedding, and stream cancellation on client drop. |
| Multi-replica state, peer forwarding or Valkey/Redis | [Multi-replica](standard-patterns.md#6-multi-replica-coordination-and-rolling-updates) · [Redis/Valkey](standard-patterns.md#7-saving-and-projecting-data-into-redis--valkey) | Local 3-replica check (`mise run app-dev check`) including mid-traffic replica stop, plus Valkey-down MongoDB fallback and `governor` per-pod caps. |
| Stored BSON schema or MongoDB index evolution | [Zero-downtime migrations](standard-patterns.md#8-zero-downtime-data-migrations-5-step-expandcontract-protocol) | Old/new reader BSON fixtures, 5-step expand/contract plan, and `.explain("executionStats")` showing `IXSCAN` with no `SORT` (`totalDocsExamined ≈ limit + 1`). |
| Live event streams or jobs/agents outliving a request | [Live events](standard-patterns.md#9-live-events-for-boards-progress-and-activity) · [Long-running work](standard-patterns.md#10-work-that-outlives-a-request-jobs-agents-and-people-in-the-loop) | Offline edit + reconnect cursor, forced `gap`, server restart, slow reader and mid-stream access revocation; worker paused past lease, one failed child among siblings, and unanswered approval expiry. |
| Branching, PR merge, `chrono-cd` or version rollout | [Branching & merge](delivery-and-ops.md#1-branching-worktrees-and-merge-guards) · [Chrono CD](delivery-and-ops.md#3-setting-up-cd-and-observability-with-chrono-cd) · [Rollouts](delivery-and-ops.md#4-rollouts-while-old-and-new-versions-run-together) | Exact-SHA CI receipts, old + new replicas serving one database, new writes gated until all replicas report readiness, rehearsed rollback point, and `@sha256` digest readback. |
| Browser UI journey | Invariants #3–#5 above | Identity/org-scoped TanStack Query keys, dirty-form vs prefill distinction, no retry on `401/403/409`, keyboard/focus flow and real-browser click-through with a fresh empty account. |
