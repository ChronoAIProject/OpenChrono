---
name: ship-change
description: Coordinate parallel multi-agent worktrees and take verified changes through commit, pull request, merge to dev, staging validation, digest-only production promotion or urgent hotfix when explicitly authorized. Not for writing unverified feature code (use implement), local previews (use deploy-local) or unauthorized git/deploy mutations.
---

# Coordinate worktrees and ship verified changes

Read [Engineering guidelines](../../guidelines/engineering-guidelines.md) and [Delivery and operations §§1 & 4](../../guidelines/delivery-and-ops.md#1-branching-worktrees-and-merge-guards) (load [§2](../../guidelines/delivery-and-ops.md#2-dependencies-official-packages-and-standard-library-releases) for library releases or [§3](../../guidelines/delivery-and-ops.md#3-setting-up-cd-and-observability-with-chrono-cd) for `chrono-cd` rollouts). Stop at the exact authority boundary the user requested: committing, opening a PR, merging, verifying staging and promoting to `main` / production each require explicit authorization.

## Coordinate parallel agents without collisions

1. **Split only independent work.** Check open PRs and active assignees first. Give each endpoint, file or stored format one owner; small fixes cost less to do directly than to delegate.
2. **Isolate every implementer.** Give each agent its own `chrono-worktree` checkout (or standard `git worktree` if `.chrono-harness/` is absent—never start unrequested onboarding), branch (`feature/` or `integration/`), `CARGO_TARGET_DIR` and isolated test database. Provide a standalone brief with pinned base SHA, behavioral requirements, unchanged invariants, baseline-failing tests, time bounds, fallback instructions when the brief is wrong, and task-scoped revocable credentials (zero raw secrets in briefs).
3. **Lead while they work.** The lead answers questions promptly, alone decides when to ask a person, inspects live states and delivered files directly rather than trusting finish notices, and caps parallel builds to machine memory/disk.
4. **Integrate and review as sole owner.** Review every patch with [change review](../interrogate/references/change-review.md) ("not covered" items count as open findings), combine coupled changes on an `integration/` branch, and run full [verify](../verify/SKILL.md) on the combined tree.
5. **Leave nothing behind.** After confirming merge, stop owned agents and clean only the worktrees, containers, build outputs and test databases you created (verifying zero unmerged work). On handover, record revision, uncommitted work, running jobs, open questions and active approvals.

## Prepare, merge and promote

1. **Open one reviewable PR** (`chrono-pr` when `.chrono-harness/` is configured; `gh pr create` otherwise, reporting unconfigured Harness gates). Separate mechanical moves from behavioral changes, keep contracts/registries clean, include exact [verify](../verify/SKILL.md) evidence and unexercised paths with zero secrets or exploit details ([private vulnerability handling](../interrogate/SKILL.md#private-vulnerability-handling)), and merge release branches with `--no-ff` merge commits per [Delivery and operations §1](../../guidelines/delivery-and-ops.md#1-branching-worktrees-and-merge-guards).
2. **Promote and roll out safely.** Follow [staging-to-production digest promotion and hotfix rules](../../guidelines/delivery-and-ops.md#1-branching-worktrees-and-merge-guards), [library release rules](../../guidelines/delivery-and-ops.md#2-dependencies-official-packages-and-standard-library-releases) or the [5-step data migration protocol](../../guidelines/standard-patterns.md#8-zero-downtime-data-migrations-5-step-expandcontract-protocol), and apply [side-by-side rollout checks](../../guidelines/delivery-and-ops.md#4-rollouts-while-old-and-new-versions-run-together) (recording rollback digests/generation before deploy, reading `/status` + `CD_VERIFY_GENERATION=<N>` on timeout, rolling back via previous `@sha256` digests with `If-Match: <generation>` on regression and investigating via [whythishappened](../whythishappened/SKILL.md), and closing with live revision, user impact and unexercised paths).
