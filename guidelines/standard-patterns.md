# ChronoAI Standard Implementation Patterns

Single-owner implementation rules for ChronoAI services, web apps and CLIs. Load only the section your task touches from [Engineering guidelines](engineering-guidelines.md). Package pins and maturity live in [Delivery and operations §2](delivery-and-ops.md#2-dependencies-official-packages-and-standard-library-releases).

## 1. NyxID authentication, OAuth and agent delegation

1. **Select the official client package ([maturity & pins](delivery-and-ops.md#2-dependencies-official-packages-and-standard-library-releases)):**
   - **Rust**: Build **one** shared `NyxId::builder(issuer).product(app_name, app_version).build()?` client at startup using `nyxid-client` (browser OAuth `start_sign_in`, ID-token `verify_id_token`, and CLI device login `request_device` with `features = ["device-sign-in"]`—**displaying the bare verification URL and the human code separately, checking `request.remaining()`**, and handling both `Grant::Account` and `Grant::AgentKey`), plus `nyxid-api` for typed catalog/connect-link setup. Run `check_client` at startup: abort **only** on `Error::Misconfigured`, and keep booting on transient network errors. Use `/api/v1/user-services` for read-only connection checks because `/api/v1/keys` (`provision_and_list_keys`) can auto-provision services.
   - **Web / React**: Use `@nyxids/oauth-core` + `@nyxids/oauth-react` (PKCE S256 + single cross-tab Web Lock refresh) and `@chronoai/nyx-assistant-sdk` (sub-credentials encrypted with a non-exportable `IndexedDB` AES-GCM key scoped per tab and user account).
2. **Dual-channel server contract:**
   - **Browser OAuth**: Confidential client with exact redirect `/api/auth/nyxid/callback` and PKCE S256. Verify `iss`, `aud`, `nonce` and `at_hash` via `verify_id_token`: **after `Refusal::UnknownKey`, reload the JWKS keys and try once more** (so key rotation never breaks sign-in), and never fall back after any other refusal. Store subject in an AES-GCM `HttpOnly` cookie (<=1h, capped at ID-token expiry) and encrypt grants in MongoDB with a TTL index (return `503` on sign-out if MongoDB grant deletion fails).
   - **Agent proxy assertions (`X-NyxID-Identity-Token`)**: Verify RS256 signature, issuer, audience, `serviceId` and <=60s lifetime, then claim `jti` once across replicas via shared `ReplayGuard` / `SeenOnce` before accepting the call. Services needing an 8s/300s JWKS read budget keep `OnDemandRefresh<JwkSet>` rather than `NyxId::identity`'s fixed 5s/60s budget.
   - **Keep three caller identities distinct**: **Personal Agent Key** (`sub = user_id`; verify `ownerId` matches browser `sub` on private assistant writes), **Organization Key** (`owner_id = org_id`, `sub = org_id`, carries org roles/groups), and **General Service Account** (obtains its token via `client_credentials` with scope `<permissionNamespace>:<action_id>`; `owner_user_id = org_id` but `sub = service_account_id` and `groups = []`—authorize explicitly by `service_account_id` + live org ownership).
   - **Discovery routes**: Expose `GET /api/app`, `GET /api/openapi.json`, `GET /api/nyxid/openapi.json` (`meteroid-utoipa`) and `GET /api/v1/me`.

## 2. Scheduled jobs and background refresh

Never use bare `tokio::spawn(loop { sleep(...).await; ... })` timers or Redlock. Pick by the required guarantee (existing working mechanisms stay in place per [Delivery and operations §2](delivery-and-ops.md#2-dependencies-official-packages-and-standard-library-releases)):

| Scenario | Standard Pattern | Required Rules |
| --- | --- | --- |
| **A. Per-replica periodic read snapshot** (served from memory on `GET`) | `chrono_app_runtime::periodic::PeriodicSnapshot` or a resident `kameo` actor | Compute each delay from the **next UTC window boundary after completion** (zero drift). Retain last good snapshot + `stale` age on error; cancel and await timer on shutdown. |
| **B. Fleet-wide single-runner job across replicas** (rollups, reconcilers, single publisher) | `chrono_app_runtime::commands::ExclusiveJob` | Lease document in MongoDB with holder ID, store-time expiry and **monotonic `fence`**. Every write verifies the active fence and stops immediately if lost. |
| **C. Service-level UTC cron trigger** | `summer_job::JobPlugin` (`Job::new_async` for UTC; `Job::cron` is local time) | Start in `main` and `shutdown().await` on stop signal. If mutating shared state across replicas, the callback triggers **Pattern B (`ExclusiveJob`)** or wakes an actor. |

## 3. Four-layer idempotency standard

1. **Request boundary (`Idempotency-Key` / `X-NyxID-Operation-Id`)**: Bind key to `(scope, principal, action, target_resource, idempotency_key)` (where `scope` is the organization or tenant) and a canonical hash of business inputs. Re-verify live auth and permissions on every retry. Same key + same payload returns the stored receipt/progress; same key + changed payload fails closed (`409 Conflict`). Strip untrusted caller headers at gateways unless forwarding an explicit `downstream_idempotency_key`.
2. **Authority admission (MongoDB unique index + `revision` CAS)**: Atomic insert/CAS on `(scope, principal, action, target_resource, idempotency_key)` in MongoDB is the final verdict (Valkey `SET NX` is only an optional fast cache). On zero-match update or lost commit reply, re-read within authorized scope to distinguish replay, conflict and missing target.
3. **Single in-flight executor**: At most one active operation per resource, fenced by monotonic `fence`. Event streams (`chrono-kameo-es`) enforce a unique `(entity_id, sequence)` index.
4. **Deterministic downstream effects**: Derive downstream names/holds deterministically from `operation_id` and pair remote stateful workers with a local fenced ledger (`rusqlite` single-node ledger or `SeenOnce` / `ReplayGuard` for one-time `jti`).

## 4. Long transactions and cross-system atomic operations

A database transaction cannot span MongoDB and an external system (orchestrators, billing/payment APIs, webhooks, Redis or peer nodes):

1. **Never hold a MongoDB transaction across network I/O.** Outbound calls inside a session pin WiredTiger snapshots and re-fire side effects on retry.
2. **Phase 1 — Atomic local admission & hold**: In one short MongoDB write/transaction, commit the operation record, unique idempotency key, deadline, lease + `fence = 1`, and any local resource/balance hold.
3. **Phase 2 — Persist step intent under the fence *before* dispatch**: Write `(operation_id, step_id, fence, status = "dispatching", deterministic_effect_key)` to MongoDB first; abort if `fence` changed.
4. **Phase 3 — Post-send failures are `unknown`, never "not executed"**: Pre-send failures (DNS, TCP refusal, local TLS before bytes leave) may retry within budget. Any timeout, reset or crash **after** bytes may have left is `unknown` (`RecoverableWorkflow`): query downstream by `operation_id` or replay **only** when downstream idempotency is proven; otherwise halt resends and never re-issue on another node under a new ID.
5. **Phase 4 — Settle or sealed rollback**:
   - **Settle**: Freeze inputs, commit terminal receipt + exact accounting conservation (holds + settled delta = authorized total), release holds, and route exhausted settlement retries to a bounded slow-lane reconciler.
   - **Sealed rollback**: End in only `Committed` or **proven back at the prior stable state** (irreversible retirements move forward only). First bump MongoDB `fence` to seal the old attempt, then confirm prior executors and external effects have stopped, then release holds.
6. **Failure test**: Inject crashes and dropped replies before and after every step; verify takeover within one lease period and zero duplicate effects.

## 5. High concurrency, backpressure and overload protection

1. **Bound every entry point**: Explicit body limits, Tower timeouts, concurrency caps (`503` load-shedding), two-tier GCRA rate limits (per-pod `governor` pre-auth + cross-replica Valkey Lua `429` with `Retry-After`), single-flight cache-miss coalescing (`OnDemandRefresh`), and bounded Kameo mailboxes / WebSocket connection caps.
2. **One monotonic deadline & end-to-end streaming**: Check remaining deadline **both before enqueuing and right before executing** (drop work past its queue lag budget). Charge queue wait, single-layer `backon` jittered retries (never nested retry loops) and downstream I/O to one budget. Stream large proxy bodies, SSE and WebSocket frames without whole-payload RAM buffering; caller drop must cancel downstream work (`AbortController` / Rust stream drop).
3. **Zero locks across `.await` & connection pool math**: Drop `Mutex`/`RwLock` guards before `.await` and revalidate via MongoDB CAS; offload CPU-heavy crypto/parsing/compression off async workers; size pools so `max_replicas × max_pool_size` fits MongoDB's connection limit under HPA scale-out.

## 6. Multi-replica coordination and rolling updates

1. **Fenced replica tuple**: Register stateful socket/worker owners in MongoDB as `(instance_name, generation_id, connection_id, internal_base_url, expires_at)` with a fresh startup UUID `generation_id` and per-socket `connection_id`. Match the full tuple on renew/release and check `expires_at` against MongoDB time on every read—never trust TTL background deletion timing or local `DashMap`s.
2. **Authenticated internal peer forwarding**: Forward replica-to-replica calls over a private internal listener signed with version, method, path, timestamp skew bound, SHA-256 body digest, MongoDB unique nonce and owner fence. Widen any post-send transport error to `dispatched = true`.
3. **Graceful drain & 3-replica check**: Serve full initial snapshots on `summer-web` (`ws`) reconnects; on SIGTERM fail readiness first, close WebSockets with `1012`, drain HTTP within budget, cancel timers and release leases last. Verify auth, concurrency, cache and WebSocket changes across 3 local replicas (`mise run app-dev check`: login A → callback B → read C, conflicting writes, kill B mid-traffic). Retry pre-response proxy errors **only** on idempotent public `GET`s.

## 7. Saving and projecting data into Redis / Valkey

1. **Check provisioning first**: `chrono-cd` provisions only MongoDB by default; enable Valkey/Redis (`redis = "1"`, `connection-manager` + `tokio-rustls-comp`) only when provisioned and justified by measurement.
2. **Five Redis/Valkey iron rules**: (a) Never the authority for auth, revocations, sessions/grants, **counters that limit guessing (login/OTP/token lockouts)**, ledgers, secrets or final idempotency verdicts; (b) never a correctness lock (leases/fences stay in MongoDB); (c) every key is scoped, versioned (`{scope}:{resource}:{id}:v{revision}`) and written with an atomic TTL (no TTL-less keys, and **reading a fixed-version key never extends its TTL**); (d) every read degrades cleanly to MongoDB on outage with bounded in-process `moka` front caching and per-pod `governor` caps; (e) one dedicated cache/store module owns all key formats, TTLs and Lua scripts.
3. **Pub/Sub, Streams & Projections**: Pair at-most-once Pub/Sub wake-ups with resumable MongoDB Change Streams (falling back to source scan on expired resume tokens). Redis Streams (`Entity::write_behind` / `QueuedCommand` / `Entity::open`) require Redis >= 7.2 / Valkey 9 with `appendonly yes`, `maxmemory-policy noeviction`, `WAITAOF` (>=1 replica fsync), single stream writer, `XDEL` after `EventStore` commit and MongoDB snapshots. Build query indexes in `MongoProjection` (`{equality, sort, _id}` verified with `.explain("executionStats")` `IXSCAN`, no `SORT`) or `ElasticsearchProjection`—never secondary indexes in Redis.

## 8. Zero-downtime data migrations (5-step expand/contract protocol)

1. **Expand**: Inventory writers/readers, confirm recoverable backup + forward-repair procedure, and add backward-compatible fields/collections/indexes.
2. **Compatible readers**: Deploy and verify across **all** running pods that readers accept both old BSON fixtures and new formats before any new writes.
3. **Gated writers**: Enable dual-write or new-format writes behind an explicit switch after incompatible old readers drain.
4. **Bounded idempotent backfill**: Backfill in fenced batches with MongoDB completion checkpoints and an idempotent operator CLI subcommand for targeted or full rebuilds.
5. **Contract**: Remove legacy code paths and switches only after old binaries drain and the rollback window closes.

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
