---
name: ship-change
description: Coordinate multi-agent chrono-worktree tasks and take verified changes through commit, chrono-pr pull request, merge to dev, staging validation, digest-only production promotion or urgent hotfix.
---

# Coordinate worktrees and ship verified changes

Follow [Engineering guidelines](../../guidelines/engineering-guidelines.md), [Delivery and operations](../../guidelines/delivery-and-ops.md) and [Chrono Harness CI](../../guidelines/chrono-harness-ci.md). Stop at the exact authority boundary the user requested: preparing a commit, opening a PR, merging to `dev`, verifying staging and promoting to `main` / production each require explicit authorization.

## Coordinate parallel agents without collisions

When splitting work across multiple agents or contributors:

1. **Isolate every implementer.** Give each agent its own `chrono-worktree` checkout, branch (`feature/` or `integration/`), `CARGO_TARGET_DIR` and isolated test database—never share a working tree. Write a standalone brief naming the pinned base SHA, numbered behavioral requirements, invariants that must stay unchanged, required baseline-failing tests and forbidden external actions.
2. **Integrate and review as sole owner.** Review every returned patch in full with [change review](../interrogate/references/change-review.md) ("remaining" or "not covered" items count as open findings). Combine patches that touch related routes/queries onto an `integration/` branch, run full [verify](../verify/SKILL.md) on the combined tree, and clean up finished worktrees/containers only after confirming merge completion.

## Prepare, merge and promote along ChronoAI release lines

1. **Prepare one reviewable PR (`chrono-pr`).**
   - Keep mechanical moves separate from behavioral changes. Ensure `spec/` / `docs/`, OpenAPI schemas, `.chrono-harness/FILEMAP.json`, `projects.json` and `Signed-off-by` trailers (where required) are complete and the working tree is clean.
   - Write a self-contained PR summary (user-facing problem, behavior change, exact [verify](../verify/SKILL.md) receipts and 3-replica / migration checks run, plus any unexercised paths) with zero secrets, internal URLs or exploit details (use private security reporting for vulnerabilities per [interrogate](../interrogate/SKILL.md#private-vulnerability-handling)).
   - Require the `check` status gate on the exact candidate `HEAD` SHA and merge with a **merge commit (`--no-ff`)**—never squash `dev` or `main` release branches.
2. **Follow the canonical release path** (NyxID, CMA & Lean4Human standard):

| Release type | Required procedure |
| --- | --- |
| **Ordinary delivery (`dev` → staging)** | Merge PR into `dev` (`develop` in CMA). Wait for `chrono-cd` staging rollout to reach the new generation, confirm `phase: ready`, pod `@sha256` `image_id` digests and `/api/app`, then exercise the real user/agent journey on staging before closing the tracking issue. |
| **Batch production promotion (`release/*` → `main`)** | Freeze a staging-verified `dev` SHA into `release/current` (Lean4Human) or `release/YYYY-MM-DD` (NyxID `cut-release.sh`) and open a PR into `main` under **Main Merge Guard**. Promote the **exact staging-verified GHCR `@sha256` digests without rebuilding**, verify production `/status` and live behavior, then release `release/current` with `--force-with-lease`. |
| **Urgent single fix (`hotfix/<name>` → `main` + `dev`)** | Branch `hotfix/<name>` from `main` with only the minimal fix, merge/sync with `dev`, verify on staging and the production candidate, merge to `main` via Main Merge Guard, confirm live recovery, and ensure `dev` retains the commit. |
| **Standard library release** | Confirm `contract_freeze` / `cargo-semver-checks` (or scratch TS consumer build) and `chrono-harness check` pass on the default branch, then push an immutable annotated `vMAJOR.MINOR.PATCH` tag. |
| **Data migration** | Execute the 5-step protocol in [Standard patterns](../../guidelines/standard-patterns.md), recording the last safe rollback point before each phase. |

3. **Verify live and recover safely.** If a `chrono-cd` rollout times out, inspect `/status` and run read-only `CD_VERIFY_GENERATION=<N>` before retrying. If live behavior regresses, roll back using the previous compatible `@sha256` `images.patch.json` with a fresh `If-Match: <generation>` and investigate via [whythishappened](../whythishappened/SKILL.md).
