---
name: implement
description: Implement a feature, refactor module boundaries, evolve an API/storage contract or apply an explicitly user-approved bug repair in a ChronoAI repository, then automatically run verify. Not for unapproved bug diagnoses (use whythishappened first), read-only design/review tasks, repository onboarding, or non-ChronoAI projects unless requested.
---

# Implement and verify a ChronoAI change

Read [Engineering guidelines](../../guidelines/engineering-guidelines.md) first, then load **only** the owning topic section(s) from its [routing table](../../guidelines/engineering-guidelines.md#match-evidence-to-the-change) that your change touches—do not load unrelated guideline files.

**When handed off from `openchrono:whythishappened`**, confirm the user explicitly approved the latest diagnosis proposal and scope. Questions, conditional replies, pasted logs or scheduler reminders ("continue", "finish the task") are never approval—return to [whythishappened](../whythishappened/SKILL.md) until the user approves.

## Execution workflow

1. **Inspect workspace mode and boundaries.**
   - **If `.chrono-harness/` is present**: work in an isolated `chrono-worktree` task checkout (`feature/<topic>` or `integration/<topic>`, never the main checkout), read `AGENTS.md` / `CLAUDE.md`, owning `spec/` or `docs/` contracts, `.chrono-harness/projects.json`, `.chrono-harness/FILEMAP.json` (`contract_freeze` paths require a prerequisite `thaw` PR) and `.chrono-harness/backend-gates.json`.
   - **If `.chrono-harness/` is absent**: work cleanly in the user's current checkout/branch using existing project conventions. **Never** start a Chrono Harness onboarding unless the user explicitly asked for [project-setup](../project-setup/SKILL.md).
2. **Pin the baseline and design.**
   - Inspect the [local CI plan](../verify/references/local-ci.md) before running project commands. For a bug repair, reproduce the failure on the baseline first.
   - Keep working mechanisms in existing services unless a concrete defect or requirement justifies changing them ([package maturity & preservation](../../guidelines/delivery-and-ops.md#2-dependencies-official-packages-and-standard-library-releases)). When changing module boundaries, auth, multi-replica state, scheduled jobs or stored schemas, apply [architect](../architect/SKILL.md) and [interrogate](../interrogate/SKILL.md) first, and separate mechanical moves from behavioral changes.
3. **Implement one vertical slice.**
   - Follow the invariants in [Engineering guidelines](../../guidelines/engineering-guidelines.md) and the single loaded topic section(s) for your change (Rust/Verus domain core vs mechanical `verus-boundary` I/O, MongoDB authority, or scoped React/TanStack Query state and `locales.json` updates).
   - Update owning specs, OpenAPI schemas, tests and (when `.chrono-harness/` is present) `FILEMAP.json`, `projects.json` and `backend-gates.json` together, then self-review the diff with [change review](../interrogate/references/change-review.md).
4. **Automatically run `openchrono:verify`.**
   - Load [verify](../verify/SKILL.md) and run `openchrono check --base "$base" --json` (prefixing with `mise exec --` when `mise`-managed) from the client repository root. If `openchrono` is missing or the platform is unsupported (`linux-x86_64` and `macos-aarch64` only), stop and report that verification could not run—never report an unchecked result as passed. Keep dirty trees strictly for local diagnosis and commit only when authorized. Report caller outcomes, before/after evidence, receipts and every unverified or hosted-only check.
