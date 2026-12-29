---
name: implement
description: Implement a feature, refactor module boundaries, evolve an API/storage contract or apply an explicitly user-approved bug repair in a ChronoAI repository, then automatically run verify. Not for unapproved bug diagnoses (use whythishappened first), read-only design/review tasks, repository onboarding, or non-ChronoAI projects unless requested.
---

# Implement and verify a ChronoAI change

Read [Engineering guidelines](../../guidelines/engineering-guidelines.md) first, then load **only** the owning topic section(s) from its [routing table](../../guidelines/engineering-guidelines.md#match-evidence-to-the-change) that your change touches—do not load unrelated guideline files.

**When handed off from `openchrono:whythishappened`**, confirm the user explicitly approved the latest diagnosis proposal and scope. Questions, conditional replies, pasted logs or scheduler reminders ("continue", "finish the task") are never approval—return to [whythishappened](../whythishappened/SKILL.md) until the user approves.

## Execution workflow

1. **Inspect workspace mode and baseline.**
   - **If `.chrono-harness/` is present**: work in an isolated `chrono-worktree` task checkout (`feature/<topic>` or `integration/<topic>`, never the main checkout), inspect `AGENTS.md` / `CLAUDE.md`, owning `spec/` or `docs/` contracts, `.chrono-harness/{projects,FILEMAP,backend-gates}.json` (`contract_freeze` paths require a prerequisite `thaw` PR), and the [local CI plan](../verify/references/local-ci.md).
   - **If only `.agents/skills/verify/verify` is present**: work in the current checkout/branch using existing project conventions without starting [project-setup](../project-setup/SKILL.md), read the legacy-verifier passthrough row in [local CI execution](../verify/references/local-ci.md), and run `openchrono plan` / `openchrono check` (which forward straight to `.agents/skills/verify/verify`).
   - **If neither `.chrono-harness/` nor `.agents/skills/verify/verify` is present**: work in the current checkout/branch using existing project conventions without starting [project-setup](../project-setup/SKILL.md), and skip `local-ci.md`, `openchrono plan` and `openchrono check`.
   - For a bug repair, reproduce the failure on the baseline first. When changing module boundaries, auth, multi-replica state, scheduled jobs or stored schemas, apply [architect](../architect/SKILL.md) and [interrogate](../interrogate/SKILL.md) first, and separate mechanical moves from behavioral changes.
2. **Implement one vertical slice.**
   - Follow [Engineering guidelines](../../guidelines/engineering-guidelines.md) and the loaded topic section(s). Update owning specs, OpenAPI schemas, tests and (when `.chrono-harness/` is present) `FILEMAP.json`, `projects.json` and `backend-gates.json` together, then self-review the diff with [change review](../interrogate/references/change-review.md).
3. **Automatically run `openchrono:verify`.**
   - Load [verify](../verify/SKILL.md) in all three workspace modes.
   - **If `.chrono-harness/` is present**: follow its `.chrono-harness/` path and sections 2–4, running `openchrono check --json` (appending `--base "$base"` when comparing against a target commit, and omitting `--base` for a root commit without parents; prefix with `mise exec --` when `mise`-managed) from the repository root; stop and report if `openchrono` is missing or on an unsupported platform.
   - **If only `.agents/skills/verify/verify` is present**: follow its legacy `.agents/skills/verify/verify` passthrough path and sections 3 and 4, running `openchrono check` (appending `--base "$base"` when comparing against a target commit, and omitting `--base` for a root commit without parents; prefix with `mise exec --` when `mise`-managed) from the repository root and listing Chrono Harness receipts, Verus contracts and `openchrono gates` as unverified unless that verifier runs them; stop and report if `openchrono` is missing or on an unsupported platform.
   - **If neither `.chrono-harness/` nor `.agents/skills/verify/verify` is present**: follow its paragraph for repositories with neither registration and its sections 3 and 4, skipping `local-ci.md`, `openchrono plan` and `openchrono check`, running the repository's native `--locked` build and test commands directly, and listing Chrono Harness receipts, Verus contracts and `openchrono gates` as unverified. Keep dirty trees strictly for local diagnosis and commit only when authorized.
