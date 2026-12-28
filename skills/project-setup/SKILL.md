---
name: project-setup
description: Bootstrap a new repository or onboard an existing service, app or standard library onto Chrono Harness CI, NyxID, Chrono CD and ChronoAI engineering standards.
---

# Bootstrap or onboard a ChronoAI repository

Follow [Engineering guidelines](../../guidelines/engineering-guidelines.md), [Standard patterns](../../guidelines/standard-patterns.md), [Delivery and operations](../../guidelines/delivery-and-ops.md) and [Chrono Harness CI](../../guidelines/chrono-harness-ci.md). Create or modify repository files only when onboarding or setup is part of the user's request.

## Onboarding workflow

1. **Choose the canonical starting template.**
   - **Full-stack web + Rust API app** (like Lean4Human): create from [`chrono-app-template`](https://github.com/ChronoAIProject/chrono-app-template) and run `mise trust && mise run harness-setup`.
   - **Standalone Rust service, CLI or standard library** (like `chrono-app-runtime` or `chrono-kameo-es`): create from [`chrono-harness-template`](https://github.com/chrono-harness/chrono-harness-template) and run `mise trust && mise run harness-setup`.
   - **Existing repository lacking `.chrono-harness/`**: run `uvx --from copier==9.19.1 copier copy --prereleases gh:chrono-harness/chrono-harness-copier . && mise trust && mise run harness-setup`.
   - **Already onboarded**: preserve managed `AGENTS.md` / `CLAUDE.md` blocks and pinned toolchains; append repo-specific commands below `<!-- chrono-instructions:end -->`.
2. **Configure branches, worktrees and Dependabot.**
   - Set `.chrono-harness/workflow.json` `target_branch` (`dev` for deployed apps/services with `main` reserved for staging-promoted releases; `main` or `dev` for single-track libraries), configure `.chrono-harness/worktree.json` and `.chrono-harness/pr-policy.json` (`required_checks: ["check"]`), and add daily `.github/dependabot.yml` (3-day npm cooldown excluding `@chronoai/*` and `@nyxids/*`) plus `check`-gated auto-merge per [Delivery and operations](../../guidelines/delivery-and-ops.md).
   - When real isolated MongoDB replica-set, Valkey or Compose/k3d suites run in CI, exclude `test.external-commands` in `.chrono-harness/rules.json` and run `mise exec -- chrono-instructions sync-rules --host-root .`.
3. **Wire ChronoAI crates, backend CI gates and `chrono-cd`.**
   - Pin official ChronoAI packages (`nyxid-client` on branch `nyxid-client`, `@nyxids/oauth-core`, `@nyxids/oauth-react`, `@chronoai/nyx-assistant-sdk`, `chrono-app-runtime`, `chrono-kameo-es`, `summer` / `summer-web` / `summer-job`, `meteroid-utoipa`, `chrono-cd-telemetry`) by exact tag or full 40-char commit SHA per [Standard patterns](../../guidelines/standard-patterns.md).
   - Pair production and test projects in `.chrono-harness/projects.json`, register all files, Verus proof roots and `contract_freeze` paths in `.chrono-harness/FILEMAP.json`, copy [backend_gates.py](../verify/scripts/backend_gates.py) into `.chrono-harness/verification/backend_gates.py` alongside `.chrono-harness/backend-gates.json` (see [sample backend setup](../verify/examples/chrono-harness-backend/README.md)), and configure `units` in `.chrono-harness/ci/{check.json,github.json}`.
   - For deployed services, configure same-origin `:8080` `/healthz` and `/api/healthz` containers, `addons.mongodb` (and opt-in `redis`), and isolated `staging` (`dev`) / `production` (`main`) `chrono-cd` workflows per [Delivery and operations](../../guidelines/delivery-and-ops.md).
4. **Verify end-to-end.** From a clean committed `chrono-worktree` checkout, run [verify](../verify/SKILL.md) (`local_ci.py plan --json` and `local_ci.py check --json`), confirm every SHA-256 receipt passes, and exercise one authenticated and one refused caller path.
