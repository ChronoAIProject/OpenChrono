---
name: implement
description: Implement a feature, refactor module boundaries, evolve an API/storage contract or apply an approved bug repair across ChronoAI web, Rust/Verus and MongoDB/Valkey stacks, then automatically run verify.
---

# Implement and verify a ChronoAI change

Follow [Engineering guidelines](../../guidelines/engineering-guidelines.md), [Standard patterns](../../guidelines/standard-patterns.md), [Delivery and operations](../../guidelines/delivery-and-ops.md) and [Chrono Harness CI](../../guidelines/chrono-harness-ci.md).

**When handed off from `openchrono:whythishappened`**, first confirm the user explicitly approved the latest diagnosis proposal and scope. Questions, conditional replies, pasted logs or scheduler reminders ("continue", "finish the task") are never approval—return to [whythishappened](../whythishappened/SKILL.md) until the user approves.

## Execution workflow

1. **Isolate the workspace and inspect registrations.**
   - Work in an isolated `chrono-worktree` task checkout (`feature/<topic>` for single deliverables; `integration/<topic>` for multi-crate, CI/policy, dependency or semantic contract changes)—never edit the main checkout directly.
   - Read the host `AGENTS.md` / `CLAUDE.md`, owning `spec/` or `docs/` contracts, `.chrono-harness/projects.json`, `.chrono-harness/FILEMAP.json` (`contract_freeze` paths require a separate `thaw` PR first) and `.chrono-harness/backend-gates.json`. If `.chrono-harness/` is missing and setup is requested, run [project-setup](../project-setup/SKILL.md).
2. **Pin the baseline and design.**
   - Inspect the [local CI plan](../verify/references/local-ci.md) before running project commands. For a bug fix, reproduce the failure on the baseline first.
   - When introducing or changing module ownership, auth, multi-replica coordination, scheduled jobs, Redis/Valkey usage or schema migrations, apply [architect](../architect/SKILL.md) and [interrogate](../interrogate/SKILL.md) first. Separate mechanical file/boundary moves from behavioral changes.
3. **Implement one complete vertical slice with ChronoAI standards.**
   - **Rust services & domain core**: Put decisions in pure deterministic Rust functions with strict Verus `ensures` postconditions; keep I/O in branch-free `// verus-boundary <sha256> <reason>` wrappers (`boundary-flow`); use `nyxid-client` + `SeenOnce` / `ReplayGuard`, `chrono-app-runtime`, `chrono-kameo-es`, `summer` / `summer-web` / `summer-job`, `meteroid-utoipa` and `chrono-cd-telemetry` per [Standard patterns](../../guidelines/standard-patterns.md).
   - **Persistence, cache & migrations**: Keep MongoDB as sole authority with atomic conditional writes, scoped unique idempotency keys and compound cursor indexes (`IXSCAN`); obey the 5 Redis/Valkey iron rules with MongoDB fallback; follow the 5-step expand/contract protocol for stored data changes.
   - **Web / clients**: Use `@nyxids/oauth-core` / `@nyxids/oauth-react` and `@chronoai/nyx-assistant-sdk`; scope TanStack Query caches and persisted drafts by `(identity, org, source, filter)`; distinguish user edits from prefills in React Hook Form; short-circuit retries on `401/403/409` refusals; follow live changes through the event stream instead of a refresh interval; update all registered `locales.json` bundles and verify keyboard/focus behavior.
   - **Registrations & controls**: Update specs, OpenAPI schemas, `.chrono-harness/FILEMAP.json`, `projects.json`, `backend-gates.json` (`boundaries`, `proof-controls`, `unit-mutants`) and isolated tests together, then self-review the full diff with [change review](../interrogate/references/change-review.md).
4. **Automatically run `openchrono:verify`.**
   - Load [verify](../verify/SKILL.md), set `implement_dir` to this skill's absolute directory inside your installed OpenChrono plugin and run `sh "$implement_dir/scripts/check.sh" --base "$base"` (or `local_ci.py check --base "$base" --json`) from the client repository root. Keep dirty trees strictly for local diagnosis and commit only when authorized. Report caller outcomes, before/after evidence, Chrono Harness SHA-256 receipts and any hosted-only checks not run locally.
