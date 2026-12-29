---
name: deploy-local
description: Preview a ChronoAI app locally, run local multi-replica failover acceptance checks or rehearse against an explicitly local chrono-cd target. Not for staging or production deployments (use ship-change), code edits (use implement) or production incident debugging (use whythishappened).
---

# Run, test multi-replica behavior or rehearse Chrono CD locally

Read [Engineering guidelines](../../guidelines/engineering-guidelines.md) first; load [Multi-replica coordination](../../guidelines/standard-patterns.md#6-multi-replica-coordination-and-rolling-updates) for 3-replica checks or [Chrono CD setup](../../guidelines/delivery-and-ops.md#3-setting-up-cd-and-observability-with-chrono-cd) for local `chrono-cd` rehearsals. Never target staging or production from this workflow.

| Local goal | Standard path | Required evidence |
| --- | --- | --- |
| **Interactive local app preview** | `mise run app-dev` (or the repo's documented local Compose / native dev command) on loopback ports | Reach the active revision, verify `/api/app` and exercise the changed journey without touching shared/remote databases. |
| **Multi-replica & failover acceptance** | `mise run app-dev check` (plus any repo-defined local cluster / fault targets) | Login on replica A → callback on B → session read on C, concurrent conflicting writes, initial stream snapshot, and single-replica stop/restart recovery with zero duplicate commits. |
| **Local `chrono-cd` rehearsal** | [Local Chrono CD procedure](references/chrono-cd.md) via `openchrono rehearse` against a verified **local** control plane and Docker/k3d context | `If-Match: 0` create, `If-Match: 1` update, `409 stale_generation` refusal, `@sha256` digest readback and `/status` readback with a non-empty `phase` and `pods` array (`progressing` with zero pods is normal because Kubernetes is simulated). |

## Safety and execution rules

1. **Verify effective endpoints and platform support before launching.** `openchrono` supports `linux-x86_64` and `macos-aarch64` only; if `openchrono` is missing or the platform is unsupported, say so and stop. Inspect `DOCKER_CONTEXT`, kubeconfig, `.env` and proxy targets so a localhost command or tunnel cannot hit a shared staging/production cluster or database. Stop only containers/processes owned by the current Git worktree (`mise run app-dev down` retains local dev data and keys).
2. **Respect startup budgets and read back on timeout.** Distinguish container launch, `/healthz` + `/api/healthz` readiness, and an end-to-end request. On a timeout against a local `chrono-cd` control plane that keeps running, read `/status` and generation before retrying; after an `openchrono rehearse` timeout (which removes the disposable control plane and its volumes when it ends), read the saved evidence, report the result of the write as unknown, and start a new rehearsal.
3. **Report accurately.** State the command run, commit SHA, loopback URL, multi-replica or rehearsal results, remaining background processes, safe stop command and any missing local prerequisites.
