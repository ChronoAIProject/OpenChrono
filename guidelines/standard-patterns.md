# ChronoAI Standard Implementation Patterns

Concrete "when to use what" rules distilled from **NyxID**, **CMA** and **Lean4Human**. Do not invent ad-hoc auth parsers, background `tokio::spawn` timer loops, cross-system DB transactions, unbounded queues, Redis locks, un-fenced multi-replica state or pages that poll for changes. Pair with [Engineering guidelines](engineering-guidelines.md), [Delivery and operations](delivery-and-ops.md) and [Chrono Harness CI](chrono-harness-ci.md).

## 1. NyxID authentication, OAuth and agent delegation

### Which package to use

- **Rust server, CLI, desktop or WebAssembly**: Pin **`nyxid-client`** from the dedicated lightweight `nyxid-client` branch of `ChronoAIProject/NyxID`:

  ```toml
  nyxid-client = { git = "https://github.com/ChronoAIProject/NyxID", rev = "<full-40-char-sha>" }
  ```

  Construct **one** shared `NyxId::builder(issuer).product(app_name, app_version).build()?` at startup. Run `nyxid.check_client(&client).await`: abort startup **only** on `Error::Misconfigured` (bad client/secret), and continue booting on transient network/outage errors so the service recovers automatically when NyxID returns. Align the workspace signature feature (`aws-lc-rs` default or `rust-crypto`) with `jsonwebtoken` 12 across the whole Cargo workspace.
- **React / TypeScript web apps**: Use **`@nyxids/oauth-core`** (PKCE S256 + safe token refresh) and **`@nyxids/oauth-react`** (provider & hooks), holding one cross-tab lock (e.g., Web Locks) during token refresh. For in-app AI chat and WebRTC voice bound to Agent Keys, use **`@chronoai/nyx-assistant-sdk`** (encrypting revocable sub-credentials in `localStorage` with a non-exportable `IndexedDB` AES-GCM key, scoped per tab and portal account).
- **Native CLI / headless device login**: Enable `nyxid-client` `device-sign-in` (`nyxid.request_device`), display the bare verification URL and human code separately, check `request.remaining()`, and handle both `Grant::Account` and `Grant::AgentKey`.

### Dual-channel server contract (Browser + NyxID Proxy + Service Accounts)

1. **Browser OAuth (`browser` router group)**: Confidential OAuth client with exact redirect `/api/auth/nyxid/callback` and PKCE S256; verify ID token via `nyxid-client` (`verify_id_token` checking `iss`, `aud`, `nonce` and `at_hash`, reloading JWKS on `Refusal::UnknownKey`). Store subject in an AES-GCM encrypted `HttpOnly` cookie (capped at 1h or ID token expiry, whichever is earlier) and encrypt OAuth grants in MongoDB with a TTL index (return `503` on sign-out if MongoDB grant deletion fails).
2. **Agent Proxy Assertions (`X-NyxID-Identity-Token`)**: Verify RS256 signature, issuer, audience, trusted connection `serviceId` and <=60s expiry, then claim `jti` once across all replicas via `nyxid-client` `SeenOnce` / shared `ReplayGuard` in MongoDB (majority write) or Redis (`SET NX` + TTL) **before** accepting the request.
3. **Keep the three caller identities distinct**:
   - **Personal Agent Key**: `owner_type = personal`, `sub = user_id`; for embedded assistant private mutations, verify `ownerId` matches the logged-in browser `sub` (`X-Chrono-Expected-Subject`).
   - **Organization Key**: `owner_id = org_id`, `sub = org_id`; carries org roles, groups and permissions.
   - **General Service Account** (CI / scheduled callers): `client_credentials` token exchange with action scope `<permissionNamespace>:<action_id>`; `owner_user_id = org_id` but **`sub = service_account_id`** and **`groups = []`** (never matches group-based rules; authorize explicitly by verified `service_account_id` + live org ownership).
4. **Required discovery endpoints**: Expose `GET /api/app` (`agentService` metadata), `GET /api/openapi.json`, `GET /api/nyxid/openapi.json` (`meteroid-utoipa`) and `GET /api/v1/me` (returning verified `subject` and `serviceId`).

## 2. Scheduled jobs and background refresh

Never write bare `tokio::spawn(loop { sleep(...).await; ... })` timers or Redlock. Choose one of the three standard ChronoAI patterns:

| Scenario | Standard ChronoAI Pattern | Key Implementation Rules |
| --- | --- | --- |
| **A. Per-replica periodic read snapshot** (e.g., 10-min leaderboard or catalog view read from memory by `GET`) | **`chrono_app_runtime::periodic::PeriodicSnapshot`** (`features = ["periodic"]`) or a resident **`kameo` actor** | Compute each delay from the **next UTC window boundary after completion** (`actor_ref.tell(Refresh).send_after(delay)`) so execution latency never accumulates drift. On refresh failure retain the last good snapshot and `stale` age; define cold-start behavior explicitly; cancel and await the timer handle on shutdown. |
| **B. Fleet-wide single-execution job across replicas** (e.g., billing rollup, reconciliation, single publisher) | **`chrono_app_runtime::commands::ExclusiveJob`** (`features = ["commands"]`) | Uses a MongoDB lease document with holder identity, store-time expiry and a **monotonically increasing fence generation**. Every write checks the active fence and stops immediately if the lease is lost. |
| **C. Service-level cron schedule** independent of a single entity actor | **`summer_job::JobPlugin`** (`summer-job` 0.7 + `tokio-cron-scheduler` 0.15) | Register `JobPlugin` on Summer `AppBuilder`, obtain `JobScheduler`, call `start().await` in `main` and `shutdown().await` on stop signal. Use `Job::new_async` for **UTC** schedules (`Job::cron` uses local time). If the job mutates shared state across replicas, the cron callback only triggers **Pattern B (`ExclusiveJob`)** or sends a wake-up message to an actor. |

## 3. Four-layer idempotency standard

Every state-changing endpoint, scheduled grant and background step implements one uniform four-layer idempotency contract (distilled from CMA's Operation Engine and NyxID Durable Operation Grants):

| Layer | Mechanism | Exact Rule |
| --- | --- | --- |
| **1. Request boundary** | `Idempotency-Key` / `X-NyxID-Operation-Id` | Bind key to `(scope/org, principal, action, target_resource, key)` and a canonical hash of business inputs (excluding transport timestamps and attempt IDs). **Re-verify live auth and permissions on every retry.** Same key + identical payload returns the recorded receipt or current progress; same key + changed payload fails closed (`409 Conflict` / NyxID `9015`). Gateways strip untrusted caller idempotency headers and forward the operation ID only when the target declares `downstream_idempotency_key`. |
| **2. Authority admission** | MongoDB unique index + conditional `revision` | Atomic insert/CAS on `(scope, resource, idempotency_key)` and expected `revision` in MongoDB gives the **final verdict**. Valkey `SET NX` with TTL is only an optional fast replay cache that falls back to MongoDB's unique index. On a zero-match update or lost commit reply, re-read within authorized scope to distinguish replay, version conflict and missing target. |
| **3. Single in-flight executor** | Fenced resource lease & event sequence | Allow at most one active operation per resource (`ExclusiveJob` / operation engine); replaying an `operation_id` returns its stored outcome while stale executors are rejected by monotonic `fence`. Append-only event streams (`chrono-kameo-es`) enforce a unique `(entity_id, sequence)` index so duplicate appends are no-ops. |
| **4. Downstream effect & ledger** | Deterministic names & local fenced ledger | Derive downstream resource names (e.g., Kubernetes objects, billing holds, credential requests) deterministically from `operation_id`. Pair remote stateful supervisors with a local fenced operation ledger (`rusqlite` in CMA sandbox supervisor; `SeenOnce` / `ReplayGuard` for one-time `jti` assertions) so duplicate delivery produces zero second effect. |

## 4. Long transactions and cross-system atomic operations

A database transaction cannot span MongoDB and an external system (Kubernetes, payment/billing providers, webhooks, Redis or remote nodes). Follow the CMA Operation Engine ("All or nothing"), NyxID `DURABLE_OPERATION_GRANTS` / exact credit reservation-settlement and `chrono_app_runtime::workflow::RecoverableWorkflow` protocol:

1. **Never hold a MongoDB transaction open across network I/O.** Outbound HTTP/RPC/K8s calls inside a MongoDB session pin WiredTiger snapshots under latency and re-fire external side effects when transactions retry.
2. **Phase 1 — Atomic local admission & resource reservation**: In **one** MongoDB conditional write or short single-store transaction, commit the admitted operation record, unique idempotency key, deadline, initial lease + `fence = 1`, and any local resource hold/reservation (e.g., NyxID exact `i128`/`Decimal128` allowance/grant/wallet hold behind a write-denied activation fence, or CMA pool claim).
3. **Phase 2 — Register each external step under the fence *before* dispatch**: Before sending an external command, persist `(operation_id, step_id, fence, status = "dispatching", deterministic_effect_key)` in MongoDB, failing immediately if the `fence` was superseded.
4. **Phase 3 — Treat post-send failures as `unknown`, never "not executed"**:
   - Transport failures proven pre-send (DNS, TCP connect refusal, local TLS handshake before bytes leave) may retry within budget.
   - Any timeout, reset or crash **after** request bytes may have left is **at-most-once uncertain** (`unknown` in `RecoverableWorkflow`; `durable_operation_outcome_uncertain` / `9016` in NyxID). Reconcile by querying downstream with the deterministic `operation_id` or replaying **only** when downstream enforces proven idempotency; otherwise **halt automatic resends** and never fail over non-replayable writes to another node under a new ID.
5. **Phase 4 — All-or-nothing settlement or sealed rollback**:
   - **Settle**: Freeze rates/inputs before final mutations, commit the terminal receipt + exact accounting conservation (`allowance + grant + wallet = quantity × rate`) and release/convert holds; move exhausted settlement retries into a bounded slow-lane reconciler (e.g., <=25 rows / 5s pass per hour in NyxID) without losing the final quantity.
   - **Sealed rollback on deadline or permanent failure**: An interrupted multi-step operation must end in **only two states**: `Committed` or **proven back at the prior stable state** (irreversible forward-only operations like resource retirement only move forward). Before rolling back: (a) bump the MongoDB `fence` to **seal** the old attempt, (b) verify prior executors and external effects have stopped (e.g., Claim/Pod/PVC finality proved), and (c) only then release holds and publish rollback. Late writes from an old executor are refused at both MongoDB and the downstream fenced supervisor.
6. **Mandatory failure test**: Inject a crash / kill the executor and drop replies before and after every step; verify takeover within one lease period, zero duplicate external effects, rejection of every late write from the old executor, and survival across rolling upgrades.

## 5. High concurrency, backpressure and overload protection

Distilled from CMA's API/Worker overload controls, NyxID's streaming proxy and Lean4Human's `reliability-lab` (`lab-step`, `lab-spike`, `lab-overload`):

1. **Bound admission at every entry point—never allow unbounded queues**:
   - Enforce explicit request body limits, Tower timeouts, concurrency caps and load-shedding (`503 Service Unavailable` when saturated).
   - Enforce two-tier rate limiting: per-pod `governor` GCRA caps before authentication (protecting pods even when Valkey is down) plus cross-replica Valkey Lua GCRA budgets (`429 Too Many Requests` with `Retry-After`).
   - Collapse concurrent cache misses per key/scope with `chrono_app_runtime::refresh::OnDemandRefresh` (single-flight loader + retry cooldown so cold or failing upstreams never stampede MongoDB).
   - Bound Kameo actor mailboxes (`Entity::write_behind` rejects when full), per-replica WebSocket/file-descriptor caps (`NODE_MAX_WS_CONNECTIONS`) and in-flight client/worker slots.
2. **Propagate one monotonic deadline and stream without buffering**:
   - Check remaining monotonic deadline **both before enqueuing and immediately before executing** (dropping work already past its lag budget, as in Lean4Human's 25ms lag guard). Charge queue wait, jittered backoff (`backon`, owned by a single retry layer—never nested retry loops!) and downstream I/O to the same end-to-end budget.
   - Stream large HTTP proxy bodies, SSE and WebSocket frames end-to-end with bounded channel backpressure rather than buffering whole payloads in RAM; dropping the caller's future must abort downstream work (`AbortController` on web, stream cancellation in Rust).
3. **Zero locks across `.await` & HPA connection budgeting**:
   - Never hold `Mutex` / `RwLock` guards across `.await`; snapshot needed values, drop the guard, perform async I/O, and revalidate volatile state via conditional MongoDB CAS. Offload CPU-heavy crypto, PDF/archive parsing or compression off Tokio async workers (and evaluate `mimalloc` under high-thread contention).
   - Size database pools so `max_replicas × max_pool_size` stays strictly within MongoDB's connection budget during HPA scale-out. Verify P95/P99 tail latency and clean recovery after spike/overload tests (`lab-spike`, `lab-overload`).

## 6. Multi-replica coordination and rolling updates

Distilled from NyxID `HORIZONTAL_SCALING_ARCHITECTURE`, CMA's two-role control plane and Lean4Human's 3-replica cluster checks:

1. **Fenced replica ownership for stateful sockets/workers**: Give each replica `(instance_name, generation_id, connection_id, internal_base_url, expires_at)` where `generation_id` is a fresh UUID on every process start (fencing a restarted pod with the same `POD_NAME`) and `connection_id` fences reconnected sockets. Match the full tuple on renew, update and release. Check `expires_at` explicitly against MongoDB time on every read and CAS—**never** rely on MongoDB TTL background deletion timing or local `DashMap`s for cross-replica routing.
2. **Private authenticated peer forwarding**: When replica A must reach a live node/actor socket owned by replica B (NyxID `NodeDispatch`, Lean4Human remote Kameo actors), use a dedicated internal listener (never merged into public ingress) signed with protocol version, method, path, timestamp skew check, SHA-256 body digest, MongoDB unique nonce and owner fence. Any transport error after request bytes leave is widened to `dispatched = true` so unsafe operations are never re-executed on another node.
3. **Replica-scoped WebSockets & graceful drain**: Upgrade via `summer-web` (`ws`) and publish full snapshots over Tokio `watch` so reconnects to any replica receive a complete first frame. On SIGTERM: fail readiness immediately, close live WebSockets with `1012` (Service Restart), drain in-flight HTTP within budget (e.g., 3s), cancel actor timers and release leases last.
4. **Local 3-replica acceptance (`mise run app-dev check`)**: Before merging auth, concurrency, caching or WebSocket changes to `dev`, verify across 3 local API replicas (`3001`, `3002`, `3003`): login on A → callback on B → session read on C; concurrent conflicting writes across A/B/C; kill B mid-traffic and confirm survivor takeover without duplicate writes or sequence regression. Proxies may retry pre-response connection failures **only** on idempotent public `GET`s—never on mutations or OAuth callbacks.

## 7. Saving and projecting data into Redis / Valkey

1. **Verify deployment provisioning first**: `chrono-cd` provisions **only MongoDB by default** (local `app-dev` starts Redis for fault testing, which does not prove production has Redis). Enable Redis/Valkey (`redis = "1"` with `connection-manager` + `tokio-rustls-comp`) only when the target deployment provisions Valkey/Redis and measurements justify it.
2. **Five CMA & NyxID Redis iron rules**:
   - **Never the authority** for permissions, revocations, sessions/grants, billing ledgers, raw/encrypted credentials, guessing counters or final idempotency verdicts.
   - **Never a correctness lock** (no Redlock; leases and fences stay in MongoDB).
   - **Every key is scoped, versioned and written with an atomic TTL** (e.g., `{scope}:{resource}:{id}:v{revision}`); fixed-version reads do not extend TTL, and permanent TTL-less cache keys are forbidden.
   - **Every read has a MongoDB fallback and degradation cap**: When Valkey/Redis is down or cold, open a circuit breaker and read MongoDB directly; pair hot immutable reads with a bounded in-process `moka` front cache, and enforce per-pod `governor` GCRA rate caps when shared Valkey counters are unreachable.
   - **One crate/module owns Redis access**: Encapsulate all key formats, TTLs, Lua GCRA scripts and invalidation in one boundary adapter (e.g., `nyxid-cache` / store module); handlers never hold raw Redis connections.
3. **Pub/Sub, Streams and Read Projections**:
   - **Pub/Sub wake-ups & presence**: Strictly at-most-once; always pair wake-ups with resumable MongoDB Change Streams (handling invalidated resume tokens via source scan) or periodic fallback reconciliation.
   - **Redis Streams (`Entity::write_behind` / `QueuedCommand` / `Entity::open`)**: Require Redis >= 7.2 / Valkey 9 with **`appendonly yes` (AOF)**, **`maxmemory-policy noeviction`** and **`WAITAOF`** confirming local + >=1 replica fsync within budget; keep single writer per stream, `XDEL` only after `EventStore` commit, and store entity snapshots in MongoDB.
   - **Read Projections**: Never build secondary filter/sort indexes inside Redis. Project event streams into **`MongoProjection`** (version-guarded MongoDB documents with `{equality, sort, _id}` compound indexes verified via `.explain("executionStats")` showing `IXSCAN`, no `SORT`, and `totalDocsExamined ≈ limit + 1`) or **`ElasticsearchProjection`** for full-text search; cache only hot by-ID/revision cards in Redis.

## 8. Zero-downtime data migrations (CMA & Lean4Human 5-step protocol)

Never rely on destructive database rollbacks, dropped fields or unguarded startup DDL:

1. **Expand**: Inventory all writers/readers, verify a recoverable backup and forward-repair procedure, and add backward-compatible fields/collections/indexes.
2. **Compatible readers**: Deploy and verify across **all** running pods that readers accept both retained old BSON fixtures and new formats before enabling any new writes.
3. **Gated writers**: Enable dual-write or new-format writes behind an explicit switch after old incompatible readers are drained.
4. **Bounded idempotent backfill**: Backfill in bounded, fenced batches, recording completion in MongoDB (e.g., Lean4Human's `catalogSnapshots`) and providing an explicit idempotent operator CLI subcommand for targeted or full rebuilds.
5. **Contract**: Retire legacy paths and switches only after old binaries are drained and the rollback window closes.

## 9. Live events for boards, progress and activity

1. **Push over one authorized stream.** Use SSE, or a WebSocket when the client also sends, for every view in which people watch something change. A slow periodic read may stay as a safety net for lost wake-ups; a short refresh interval is never the main path.
2. **Commit first, then announce.** Publish after the state change is durable. Let an event carry the identity, revision and position, and let the client read the content through the ordinary authorized API. An event then cannot leak a field or become a second source of truth.
3. **Number events and admit gaps.** Give each scope an ordered position. A reconnecting client sends its last one (`Last-Event-ID` or a cursor parameter) and receives what it missed. When that position is no longer retained, send an explicit `gap` that makes the client read everything again. Start the stream from the position returned with the first read, or subscribe before reading, so that no change falls between the two. A small view may instead send a complete, access-checked snapshot as the first frame of every connection (section 6).
4. **Coalesce bursts.** Keep one refresh in flight and remember that another is due. Reading once per event, or cancelling a running read for each new one, overloads the server exactly when the most happens.
5. **Treat a lost connection as normal.** Put a timeout on the handshake, not on a quiet established stream. Send heartbeats more often than the shortest idle limit on the path. Reconnect with jittered backoff, honor `Retry-After`, stop on a refusal, and show whether the view is live, reconnecting or limited. Cap the streams per person and per replica.
6. **Check access while the stream is open.** Revoked access, an ended session or a changed account closes the stream; the check at connection time is not enough.

## 10. Work that outlives a request: jobs, agents and people in the loop

1. **Size the lease for the longest ordinary pause.** A sleeping laptop, a rolling update or a long model call can stop renewals although the worker is alive. Renew well before expiry. After any pause, check lease and fence in the store before the next write or external effect.
2. **Count lost workers apart from failed work.** An expired lease says nothing about the task. Bound both separately and record which bound ended the job.
3. **Wait without holding a worker.** A job that waits for a child job, a person or another system stores its state, gives its slot back and resumes on the event, with a deadline as fallback. Otherwise a few waiting parents block the children they wait for.
4. **Let a group wait end on the first final failure.** A parent that waits only for overall success sleeps until its deadline over a failure that is already known. Deliver each failure once.
5. **Bound the whole chain.** Limit depth, children, total starts and cost per root, because each single job of an agent loop can look harmless. A stop names the limit that was reached and who may raise it.
6. **Ask a person once about one exact action.** Bind the question to actor, action, target and input, accept one answer and give it an expiry. Keep unanswered, refused and expired apart. A changed input needs a new question, and a standing permission needs none for the actions it covers.
