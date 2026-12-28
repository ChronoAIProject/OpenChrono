# ChronoAI Engineering Guidelines

Shared engineering baseline for all OpenChrono workflows across ChronoAI repositories built on **[Chrono Harness](https://github.com/chrono-harness/chrono-harness-main)**, **NyxID** client SDKs and **Chrono CD**. Pair this file with:

- [Standard patterns ("when to use what")](standard-patterns.md) — NyxID crates & auth, scheduled jobs, 4-layer idempotency, cross-system atomic long operations, high-concurrency backpressure, multi-replica fencing, Redis/Valkey rules & projections, 5-step zero-downtime migrations, live events and long-running work
- [Delivery and operations](delivery-and-ops.md) — Branching & merge guards, standard library releases & Dependabot upgrades, `chrono-cd` staging-to-production promotion, and rollouts with old and new versions side by side
- [Chrono Harness CI](chrono-harness-ci.md) — Host onboarding, `.chrono-harness/` registrations and the 8-gate backend CI suite

## Foundational ChronoAI invariants

1. **MongoDB is the sole correctness authority.** Business state, permissions, revocations, grants, billing ledgers, operation admissions, leases, fences and replay protection live in a MongoDB replica set. With Valkey/Redis or telemetry collectors completely down, user sign-in, proxy authorization and core mutations must still work correctly.
2. **Access and revocations are checked live.** Never serve permissions, grants, revocations, approvals, quotas or wallet balances from a shared cache. Authenticate at the transport boundary, then evaluate permissions at the resource boundary through **one shared authorization function** distinguishing the human principal, the organization that owns a credential, and any delegated agent or service account (`sub`). For money/credits, use checked exact integer/Decimal128 arithmetic (checked `i128` minor units or BSON `Decimal128`)—never floating-point or saturating rounding.
3. **Public interface parity across browser and agents.** First-party web UIs may call no private route an authorized external/agent client could not call. Expose matching browser routes and discoverable NyxID OpenAPI operations (`/api/nyxid/openapi.json`) with identical field visibility, writes and receipts.
4. **Update specs and contracts in the same change.** Keep the owning `spec/` or `docs/` contract, `meteroid-utoipa` OpenAPI schema, examples, Verus postconditions and `.chrono-harness/` registrations synchronized in one PR. Files under `contract_freeze` in `.chrono-harness/FILEMAP.json` require a dedicated prerequisite `thaw` PR before modification. Give every fact one owning document: edit it in place, in the present tense, and link to it from elsewhere. When code and contract already disagree, report the difference instead of quietly bending the contract to the code.
5. **Prove decisions with strict Verus; keep I/O wrappers branch-free.** Put domain decisions in pure deterministic Rust functions verified with `verus --no-cheating --no-external-by-default` (`ensures` postconditions + `proof-controls` counterexample mutations). Keep external I/O in thin `// verus-boundary <sha256> <reason>` functions with zero business `if / else / match / loop` branching (`boundary-flow`).
6. **Respect authority boundaries.** Reproduce bugs locally before editing. Approval to implement a code repair grants no permission to push, merge, deploy, provision keys or mutate shared staging/production data. Give every agent, job and pipeline its own revocable credential limited to the operations it needs; never lend it a person's session.

## Crate and package boundary rules

Structure workspaces around explicit, machine-checked layer boundaries:

1. **Path names the layer; dependencies form a strict acyclic DAG with zero skipped layers or reverse edges**:
   - **Public interface / projection crates** (REST, OpenAPI, SSE/WS, MCP): Translate transport wire payloads and verified identities into domain calls. Never invent operations absent from the domain core, embed business policy, or import storage/provider adapters directly.
   - **Domain core & policy crates**: Protocol-agnostic and provider-agnostic—**no HTTP/Axum, MongoDB/BSON driver, Redis, Kubernetes or external provider implementation names** belong in core types, identifiers or traits. All core invariants and state transitions carry strict Verus `ensures` postconditions.
   - **Adapter & port crates** (storage, cache and external service transports): Keep neutral adapter traits separate from concrete provider modules (`mongodb/`, `valkey/`, external HTTP/RPC clients). Wrap external effects in branch-free `// verus-boundary <sha256> <reason>` functions enforced by `backend_gates.py boundary-flow`.
   - **Independent runtimes & sibling services**: Separate deployables **never** link each other's domain or store crates and never read another service's MongoDB collections; share **only** pure zero-I/O wire-protocol crates (`*-wire` / `*-core`).
   - **Composition binary crate**: Assembles Summer/Axum routers, concrete adapters, lifecycle hooks and startup configuration validation.
2. **Keep wire, domain and storage representations separate**: Never expose raw MongoDB BSON storage structs directly on public OpenAPI responses (internal fields must not leak as wire contracts, and legacy BSON fields normalize into clean domain types). In TypeScript SDKs, keep protocol cores (`@nyxids/oauth-core`) free of UI framework dependencies and expose framework bindings (`@nyxids/oauth-react`) as separate packages with peer dependencies.
3. **Enforce boundaries by machine**: Declare every workspace crate's explicit `allowed_dependencies` in `.chrono-harness/backend-gates.json` (`backend_gates.py boundaries` rejects any undeclared edge, reverse dependency or cycle via `cargo metadata --locked`) and guard public contract files under `contract_freeze` in `.chrono-harness/FILEMAP.json`.

## Package dependency rules

1. **Two-gate admission for every new dependency**:
   - **Maturity & license gate**: Must be battle-tested in production at a stable release, actively maintained, and under an approved permissive/compatible license (e.g., BSD-3 Valkey over RSAL/SSPL/AGPL Redis 8). No alpha/prototype saga, ORM or lease crates in production. Every dependency PR commits lockfile updates, passes `cargo-deny` advisory/license checks, and updates third-party license/NOTICE inventories.
   - **No second system in the core path**: Reject dependencies that put an extra stateful server or database on the core correctness path (why Temporal, Kafka/NATS and Redlock are excluded from core admission/coordination). Always reuse official ChronoAI packages below before introducing third-party equivalents.
2. **Minimal features, pure-Rust TLS and Cargo workspace feature unification**:
   - Set `default-features = false` on heavy crates (`reqwest`, `mongodb`, `redis`, `kameo`, `summer-web`, `jsonwebtoken`, `opentelemetry*`) and enable `rustls` (avoid system OpenSSL build/container coupling).
   - **Prevent workspace feature collisions**: Cargo unifies features across every crate built in the same workspace—align mutually exclusive or coupled features workspace-wide (e.g., `nyxid-client` and `jsonwebtoken` 12 must share `aws-lc-rs` or `rust-crypto`; lock coupled `opentelemetry = "=0.31.0"` crates together; verify `mongodb` + `bson-2` vs `bson-3` serialization against stored BSON fixtures).
3. **Exact pins, single lockfile and `--locked` CI**:
   - Pin internal ChronoAI Git dependencies to an **exact release tag or full 40-character commit `rev`** (using dedicated lightweight branches like `NyxID`'s `nyxid-client` branch—never floating branch names). Maintain one committed `Cargo.lock` / `package-lock.json` per workspace, build/test exclusively with `--locked`, check public library compatibility with `cargo-semver-checks`, and update via daily Dependabot (3-day cooldown on third-party npm) gated on `check` per [Delivery and operations](delivery-and-ops.md).

## Official ChronoAI crates, SDKs and stack standard

| Need | Official ChronoAI / Standard Package | Source & Pinning Rule |
| --- | --- | --- |
| **Rust NyxID sign-in, token/assertion verification & device auth** | **`nyxid-client`** (+ `SeenOnce` replay guard) | `nyxid-client = { git = "https://github.com/ChronoAIProject/NyxID", rev = "<full-40-char-sha>" }` pinned from the lightweight **`nyxid-client`** branch. Align workspace crypto feature (`aws-lc-rs` default or `rust-crypto`) with `jsonwebtoken` 12. |
| **Web / React NyxID OAuth 2.0 + PKCE** | **`@nyxids/oauth-core`** & **`@nyxids/oauth-react`** | `ChronoAIProject/NyxID` (`sdk/oauth-core`, `sdk/oauth-react`); PKCE S256 + cross-tab Web Locks refresh. |
| **Embedded Nyx Assistant (text + WebRTC voice)** | **`@chronoai/nyx-assistant-sdk`** | `"github:ChronoAIProject/nyx-assistant-sdk#v0.3.0"` (or latest release tag), bound to verified personal/org Agent Keys. |
| **Rust runtime patterns (refresh, periodic snapshots, exclusive jobs, workflows)** | **`chrono-app-runtime`** | `git = "https://github.com/ChronoAIProject/chrono-app-runtime", rev = "<sha>"` (`OnDemandRefresh`, `PeriodicSnapshot`, `DurableCommand`, `QueuedCommand`, `ExclusiveJob`, `RecoverableWorkflow`). |
| **Kameo event-sourced actors & read projections** | **`chrono-kameo-es`** + **`kameo` 0.22** | `git = "https://github.com/ChronoAIProject/chrono-kameo-es", tag = "v0.5.1"` (`Entity::memory`, `Entity::open`, `Entity::write_behind`, `MongoProjection`, `ElasticsearchProjection`). |
| **Rust HTTP, DI assembly, WebSockets, OpenAPI & cron lifecycle** | **`axum` 0.8**, **`summer` 0.7**, **`summer-web` 0.7 (`ws`)**, **`summer-job` 0.7**, **`meteroid-utoipa` 6** | Assemble shared components via Summer `AppBuilder`, expose OpenAPI via `utoipa = { package = "meteroid-utoipa", features = ["axum_extras"] }`, validate inputs via `validator` + Verus policy functions, enforce RBAC via `casbin`. |
| **`chrono-cd` telemetry, messaging, analytics & storage** | **`chrono-cd-telemetry`**, **`chrono-pubsub`**, **`chrono-analytics`**, **`chrono-cd-storage`** | `ChronoAIProject/*` pinned by tag/`rev`; OpenTelemetry `=0.31.0` + W3C `traceparent` + JSON `http_request` stdout logs correlated by `X-Request-Id`. |
| **Persistence, disposable cache, rate limits & retries** | **`mongodb` 3.x** (`rustls-tls`), **`redis` 1.x** (`connection-manager`, `tokio-rustls-comp`), **`moka`**, **`governor`**, **`backon`**, **`rusqlite`** | MongoDB 7.0/8.0 replica set as sole authority; Valkey 9 / Redis >= 7.2 for disposable cache/counters/wake-ups/AOF streams; `moka` in-process front cache; `governor` per-pod fallback cap; `rusqlite` only for single-node fenced local ledgers. |
| **Web, Mobile & Native CLI** | **React 19**, **TypeScript 5.9+** (`strict`, `noUncheckedIndexedAccess`), **Vite 7/8**, **TanStack Query 5**, **Zustand 5**, **React Hook Form 7** | TanStack Router + Zod 4 for typed routed apps; React Aria + CSS Modules or Radix + Tailwind 4 per repo precedent; Vitest 4 + Testing Library + Playwright; React Native + Expo + SecureStore for mobile; Rust + `clap` 4 + `cargo-dist` for CLIs. |

## Match evidence to the change

| Change kind | Required verification evidence |
| --- | --- |
| Core domain rule or state transition | Scheduled strict Verus proof (`rust-contracts` + `verus`) on the production function plus a `proof-controls` counterexample mutation failing the intended postcondition. |
| Crate boundaries, dependencies or I/O adapter | Acyclic `allowed_dependencies` + `cargo-deny` / `cargo-semver-checks` (`boundaries`), branch-free `// verus-boundary` wrappers (`boundary-flow`), `--locked` tests and killed `unit-mutants`. |
| NyxID auth, API or OpenAPI contract | Browser session vs NyxID proxy/service-account parity (`/api/v1/me` + `/api/nyxid/openapi.json`), refusal with zero side effects, and `SeenOnce` / `ReplayGuard` duplicate-`jti` rejection. |
| Idempotent write, cross-system workflow or high-concurrency path | Duplicate key replay + conflicting payload `409`, crash/lost-reply injection at every workflow step (`Committed` vs `RolledBack` / `unknown` halt), step/spike/overload backpressure (`429`/`503`) and local 3-replica (`3001/3002/3003`) failover check. |
| Persistent schema or index evolution | Old-reader / new-reader stored-format BSON fixtures, 5-step expand/contract rollout plan, and `.explain("executionStats")` confirming `IXSCAN` without `SORT` (`totalDocsExamined ≈ limit + 1`). |
| Live events or long-running work | A change made while the client is disconnected, a forced `gap`, a server restart, a slow reader and access revoked mid-stream; a worker paused past its lease, one failed child among running ones and a question nobody answers. |
| Release or configuration rollout | Old and new versions serving one database, a new writer refused before every replica is ready, a rehearsed way back, and every replica reporting the reviewed commit. |
| Browser journey | Scoped TanStack Query keys across account/org switches, dirty-form vs prefill distinction, definitive-refusal retry short-circuit, keyboard/focus accessibility and Playwright interaction. |
