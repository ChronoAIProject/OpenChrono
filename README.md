# OpenChrono

**English** · [简体中文](README.zh.md)

**OpenChrono** is ChronoAI's cross-platform agent plugin built on **[Chrono Harness](https://github.com/chrono-harness/chrono-harness-main)** and distilled directly from ChronoAI's production engineering across **NyxID**, **CMA** and **Lean4Human**.

Any client repository developed with OpenChrono automatically inherits:

- **Full Chrono Harness CI & multi-agent governance** ([Chrono Harness](https://github.com/chrono-harness/chrono-harness-main)): explicit `FILEMAP.json` change-graph test selection, identical local and GitHub Actions execution with SHA-256 process receipts, clean-snapshot enforcement, two-step `contract_freeze` thawing, production Rust contract inventories (`rust-contracts`), strict Verus proofs (`--no-cheating --no-external-by-default`), isolated `chrono-worktree` checkouts and commit-bound `chrono-pr` delivery.
- **ChronoAI backend CI extension gates** ([sample setup](skills/verify/examples/chrono-harness-backend/README.md) · [gate runner](skills/verify/scripts/backend_gates.py)): wired directly as Chrono Harness operations to enforce **crate dependency boundaries & SemVer/advisories** (`boundaries`), **`verus-boundary` control-flow anti-escape** (`boundary-flow`), **proof counterexample controls** (`proof-controls`) and **unit-test mutation controls** (`unit-mutants`).
- **ChronoAI official crates, infrastructure & operational standards**: **`nyxid-client`** (Rust), **`@nyxids/oauth-core`** & **`@nyxids/oauth-react`** (web OAuth PKCE), **`@chronoai/nyx-assistant-sdk`**, **`chrono-app-runtime`**, **`chrono-kameo-es`**, **`summer` / `summer-web` / `summer-job`**, **`meteroid-utoipa`**, **`chrono-cd-telemetry`**, MongoDB replica-set authority + Valkey/Redis 5-rule caching/projections, fenced multi-replica coordination, 5-step zero-downtime data migrations and **`chrono-cd`** digest-only staging-to-production promotion.

This repository contains pure plugin manifests, shared guidelines and 8 non-overlapping lifecycle skills—no host `.agents`, `.claude`, `AGENTS.md` or `CLAUDE.md` files. It works across **Codex**, **Claude Code**, **Antigravity (`agy`)** and any mainstream plugin-capable agent harness.

## Install the plugin

| Agent Harness | Installation |
| --- | --- |
| **Codex** | `codex plugin marketplace add ChronoAIProject/OpenChrono` then `codex plugin add openchrono@openchrono` |
| **Claude Code** | `/plugin install openchrono --marketplace ChronoAIProject/OpenChrono` (or per-session `claude --plugin-dir /path/to/OpenChrono`) |
| **Antigravity (`agy`)** | `agy plugin install https://github.com/ChronoAIProject/OpenChrono` (or local `agy plugin install /path/to/OpenChrono`) |
| **Other plugin-capable harnesses** | Load `plugin.json` (`https://agent-plugins.org/schemas/1.0.0/plugin.schema.json`) from the repository root |

## Shared guidelines (`guidelines/`)

All workflows reference four centralized ChronoAI engineering standards distilled from NyxID, CMA and Lean4Human:

- [guidelines/engineering-guidelines.md](guidelines/engineering-guidelines.md) — Foundational invariants, **crate/package boundary rules**, **package dependency rules**, official ChronoAI crates & SDKs table, and verification evidence matrix
- [guidelines/standard-patterns.md](guidelines/standard-patterns.md) — "When to use what" recipes: NyxID dual-channel auth, 3 scheduled-job patterns, **4-layer idempotency**, **cross-system atomic long operations**, **high-concurrency backpressure**, multi-replica fencing, Redis/Valkey 5 rules & projections, 5-step zero-downtime migrations, **live event streams** and **long-running work with agents and people in the loop**
- [guidelines/delivery-and-ops.md](guidelines/delivery-and-ops.md) — `dev` + `chrono-worktree` branching, Main Merge Guard staging-to-production `@sha256` promotion, evidence for merging and releasing, standard library releases & Dependabot upgrades, `chrono-cd` CD/telemetry setup, and rollouts with old and new versions side by side
- [guidelines/chrono-harness-ci.md](guidelines/chrono-harness-ci.md) — Chrono Harness onboarding, `.chrono-harness/` registrations and the 8-gate backend CI suite

## Lifecycle workflows (`skills/`)

| Lifecycle phase | Skill | What it owns |
| --- | --- | --- |
| **1. Onboard** | [project-setup](skills/project-setup/SKILL.md) | Bootstrap a new app/library or onboard an existing repo onto Chrono Harness, ChronoAI crates, Dependabot and `chrono-cd` |
| **2. Design** | [architect](skills/architect/SKILL.md) | Design module boundaries, NyxID auth, `chrono-app-runtime` / `chrono-kameo-es` state, multi-replica fencing and 5-step migrations before coding |
| **3. Review** | [interrogate](skills/interrogate/SKILL.md) | Adversarially review designs, PR diffs, dependency updates and security/privacy boundaries with counterexamples (read-only) |
| **4. Build** | [implement](skills/implement/SKILL.md) | Implement features, refactors or approved bug fixes across web, Rust/Verus and MongoDB/Valkey, then automatically invoke `verify` |
| **5. Verify** | [verify](skills/verify/SKILL.md) | Run Chrono Harness local CI, strict Verus proofs (`verus.sh`), `backend_gates.py` 4 extension gates and real caller/multi-replica checks |
| **6. Debug** | [whythishappened](skills/whythishappened/SKILL.md) | Reproduce bugs locally, inspect Harness receipts or read hosted `chrono-cd` logs via production NyxID; explain root cause and ask before fixing |
| **7. Run locally** | [deploy-local](skills/deploy-local/SKILL.md) | Preview the app (`mise run app-dev`), run 3-replica failover checks (`app-dev check` / `lab-up`) or rehearse against a local `chrono-cd` target |
| **8. Coordinate & ship** | [ship-change](skills/ship-change/SKILL.md) | Coordinate multi-agent `chrono-worktree` tasks, open commit-bound `chrono-pr` PRs, verify staging and promote `@sha256` digests to `main` / hotfix |

## Reference backend CI setup

See [skills/verify/examples/chrono-harness-backend](skills/verify/examples/chrono-harness-backend/README.md) for a complete two-crate Rust workspace wired to Chrono Harness, strict Verus and [backend_gates.py](skills/verify/scripts/backend_gates.py).

## Validate this plugin repository (Chrono Harness CI)

This repository governs itself with Chrono Harness CI hardgates (`.chrono-harness/` and `.github/workflows/check.yml`, with `plugin.json` and marketplace manifests protected under `contract_freeze`) without adding host `AGENTS.md` or `CLAUDE.md` files:

```sh
mise trust && mise run harness-setup
python3 -B skills/verify/scripts/local_ci.py check --json
```
