---
name: project-setup
description: Bootstrap a new ChronoAI repository or onboard an existing repository onto Chrono Harness CI, ChronoAI official packages, Dependabot and chrono-cd when explicitly requested. Not for ordinary feature coding, bug fixes, reviews or repositories whose owner has not asked to onboard.
---

# Bootstrap or onboard a ChronoAI repository

Run this workflow **only when the user explicitly asks to create, bootstrap or onboard a repository**. Never invoke it automatically from another skill just because `.chrono-harness/` is missing.

Read [Engineering guidelines](../../guidelines/engineering-guidelines.md), [Host onboarding and layout](../../guidelines/chrono-harness-ci.md#host-onboarding-and-layout) and [Delivery and operations §§1–3](../../guidelines/delivery-and-ops.md#1-branching-worktrees-and-merge-guards).

## Onboarding workflow

1. **Bootstrap the requested host layout.** Follow [Host onboarding and layout](../../guidelines/chrono-harness-ci.md#host-onboarding-and-layout) to select `chrono-app-template`, `chrono-harness-template` or `chrono-harness-copier` (preserving managed blocks on already-onboarded repositories), exclude `method.development-languages` (and `test.external-commands` when real CLI/database/container suites run) in `.chrono-harness/rules.json`, regenerate `CLAUDE.md` via `chrono-instructions sync-rules`, and link [Engineering guidelines](../../guidelines/engineering-guidelines.md) as authoritative under `## Project instructions`.
2. **Configure branches, worktrees and Dependabot.** Set `target_branch`, `.chrono-harness/worktree.json`, the pull-request policy file (`.chrono-harness/pr-policy.json` in `chrono-harness-template` and `chrono-app-template`, or `.chrono-harness/pr.json` in `chrono-harness-copier`; `required_checks: ["check"]`), `.github/dependabot.yml` and `dependabot-auto-merge.yml` per [Delivery and operations §§1–2](../../guidelines/delivery-and-ops.md#1-branching-worktrees-and-merge-guards). Remind the repository admin that GitHub branch protection (`check` required) and **Allow auto-merge** must be enabled in repository settings before server-side blocking and auto-merge take effect.
3. **Wire packages, backend gates and optional `chrono-cd`.**
   - Pin official packages by their maturity and canonical template versions in [Delivery and operations §2](../../guidelines/delivery-and-ops.md#2-dependencies-official-packages-and-standard-library-releases), keeping existing working mechanisms intact unless a concrete gap justifies migration.
   - Replace all existing Python, Node.js and non-bootstrap shell scripts (plus their tests) with Rust + strict Verus in one migration per [Engineering guidelines invariant #1](../../guidelines/engineering-guidelines.md#foundational-chronoai-invariants)—never leave a mix of old and new scripts.
   - Register `.chrono-harness/projects.json`, `.chrono-harness/FILEMAP.json`, `openchrono gates` + `.chrono-harness/backend-gates.json` and `.chrono-harness/ci/{check.json,github.json}` per [Chrono Harness CI](../../guidelines/chrono-harness-ci.md#host-onboarding-and-layout).
   - For deployed services, configure `:8080` probes, managed add-ons and isolated `staging` / `production` environments per [Delivery and operations §3](../../guidelines/delivery-and-ops.md#3-setting-up-cd-and-observability-with-chrono-cd).
4. **Verify end-to-end.** From a clean committed checkout, run [verify](../verify/SKILL.md) (`openchrono plan --json` and `openchrono check --json`), confirm passing SHA-256 receipts, and exercise one authorized and one refused caller path.
