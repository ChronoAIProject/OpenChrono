---
name: architect
description: Design system boundaries, NyxID auth flows, MongoDB/Valkey/Kameo state models, multi-replica coordination or zero-downtime migrations before implementation. For adversarial review use interrogate.
---

# Design around ChronoAI boundaries and invariants

Read [Engineering guidelines](../../guidelines/engineering-guidelines.md), [Standard patterns](../../guidelines/standard-patterns.md), [Delivery and operations](../../guidelines/delivery-and-ops.md) and [Chrono Harness CI](../../guidelines/chrono-harness-ci.md) first. For design-only requests, return a challengeable architecture specification without editing product files.

## Design checklist

1. **Pin the caller promise and revision.** Name the exact caller (browser session, NyxID-proxied personal/org Agent Key, General Service Account or internal worker), the durable guarantee returned at acknowledgement (`Accepted` vs `Committed`), what must still work when Valkey/Redis is down, and one observation that would disprove the design.
2. **Select the standard ChronoAI mechanism—never a custom second system.**
   - **Identity & OpenAPI parity**: `nyxid-client` (pinned from `NyxID` branch `nyxid-client`) + `SeenOnce` / shared `ReplayGuard` on `jti`, `@nyxids/oauth-core` / `@nyxids/oauth-react`, `@chronoai/nyx-assistant-sdk`, live permission evaluation in MongoDB, and matching web + `/api/nyxid/openapi.json` (`meteroid-utoipa`) operations.
   - **State, actors & scheduled work**: Direct conditional MongoDB updates for ordinary documents; `chrono-app-runtime` (`OnDemandRefresh`, `PeriodicSnapshot`, `DurableCommand`, `QueuedCommand`, `ExclusiveJob`, `RecoverableWorkflow`) and `chrono-kameo-es` (`Entity::memory` / `open` / `write_behind`, `MongoProjection`, `ElasticsearchProjection`) for stateful streams; `summer-job` (`JobPlugin`) for service-level cron lifecycles.
   - **Multi-replica & Valkey/Redis boundaries**: Fenced `(instance_name, generation_id, connection_id, expires_at)` ownership in MongoDB (never trusting TTL cleanup timing or local `DashMap`s), authenticated internal peer forwarding with post-send `dispatched = true` ambiguity handling, and the 5 CMA/NyxID Redis iron rules (`moka` + `governor` local degradation when Valkey is unreachable; `AOF + noeviction + WAITAOF` for streams).
3. **Separate pure Verus domain decisions from `verus-boundary` I/O.** Sketch crate edges (checked by `boundaries` in `.chrono-harness/backend-gates.json`), pure Rust decision signatures with strict Verus `ensures` postconditions, and branch-free I/O adapters (`boundary-flow`).
4. **Plan compatible rollout and 5-step data migration.** Whenever stored BSON formats, indexes, wire schemas or multi-replica protocols change, write out the 5-step CMA/Lean4Human transition (`Expand → Compatible readers across all pods → Gated writers → Bounded fenced backfill + rebuild CLI → Contract`) and verify staging-to-production `@sha256` digest promotion safety.
5. **Hand off testable claims.** Give the chosen design, the discarded alternative with measured trade-offs, affected `contract_freeze` paths requiring a `thaw` PR, and the exact Verus `proof-controls` counterexample and 3-replica / Valkey-down failure tests required during [implement](../implement/SKILL.md) and [verify](../verify/SKILL.md). When moving to implementation, [interrogate](../interrogate/SKILL.md) consequential claims first.
