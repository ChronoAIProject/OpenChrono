---
name: deploy-local
description: Run a ChronoAI app locally, execute multi-replica local cluster or fault-lab acceptance checks, or rehearse a deployment against an explicitly local Chrono CD target. Excludes staging and production releases.
---

# Run, test multi-replica behavior or rehearse Chrono CD locally

Read [Engineering guidelines](../../guidelines/engineering-guidelines.md), [Standard patterns](../../guidelines/standard-patterns.md) and [Delivery and operations](../../guidelines/delivery-and-ops.md) first. Determine whether the user asked to leave a local preview running, run an isolated acceptance check that cleans up its own temporary state, or rehearse `chrono-cd` locally. Never target staging or production from this workflow.

| Local goal | Standard ChronoAI path | Required evidence |
| --- | --- | --- |
| **Interactive local app preview** | `mise run app-dev` (or the repo's documented Compose / native dev start) binding loopback ports (`5173` web, `3001..3003` API replicas, `13921`/`3000` local NyxID, isolated MongoDB replica set & AOF Redis) | Reach the active revision, verify `/api/app` and exercise the changed journey without touching shared/remote databases. |
| **Multi-replica & failover acceptance** | `mise run app-dev check` (or k3d `mise run app-dev lab-up` + `lab-*` fault actions on repos like Lean4Human) | Login on replica A → callback on B → session read on C, concurrent conflicting writes, WebSocket first-frame snapshot, and single-replica stop/restart recovery with zero duplicate commits. |
| **Local `chrono-cd` API or cluster rehearsal** | [Local Chrono CD procedure](references/chrono-cd.md) and [rehearse.sh](scripts/rehearse.sh) against a verified **local** control plane and local Docker/k3d context | Generation `If-Match: 0` create, `If-Match: 1` update, `409 stale_generation` refusal, running `@sha256` digest readback and `/status` `phase: ready`. |

## Safety and execution rules

1. **Verify effective endpoints before launching.** Inspect active `DOCKER_CONTEXT`, kubeconfig, `.env` and proxy targets—a local terminal command or localhost tunnel can still point at a shared staging/production cluster or database. Reuse or stop only processes/containers owned by the current Git common-dir / worktree lock (`mise run app-dev down` preserves local dev volumes and keys).
2. **Wait within startup budgets and read back on timeout.** Distinguish container start, `/healthz` + `/api/healthz` readiness, and an end-to-end user or `nyxid` proxy request. If a local `chrono-cd` apply times out, read back `/status` and generation before retrying.
3. **Report accurately.** Give the exact command, tested commit SHA, loopback URL, observed multi-replica or rehearsal results, remaining background processes, safe stop command and any prerequisites unavailable on this machine.
