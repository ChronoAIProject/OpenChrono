# Run local CI through Chrono Harness

`openchrono plan` and `openchrono check` run from the client repository root using the repository's pinned `openchrono` binary (`linux-x86_64` and `macos-aarch64` only). Keep `.chrono-harness/` registrations, toolchain pins, execution budgets and business tests in the client repository. If `openchrono` is not installed or the host platform is unsupported, report that gap and stop—never report an unchecked result as passed.

## Plan before execution

From the client repository root (prefix with `mise exec --` when tools are pinned in `mise`):

```sh
openchrono plan --json
openchrono check --json
```

Append `--base "$base"` when comparing against a target commit. [implement](../../implement/SKILL.md) invokes the same `openchrono check` subcommand at completion.

1. Read the repository's `AGENTS.md` / `CLAUDE.md`, `.chrono-harness/` registries, manifests and workflows before running project code. Follow the host's worktree, service and resource limits.
2. Compare the registered Chrono Harness operations against required formatting, lints, builds, unit/integration tests, Verus proofs and backend extension gates.
3. Run the complete check on a clean committed candidate and inspect the selected operations and receipts before claiming acceptance.

## Authority in the client repository

Start at the client repository root (`openchrono` resolves the enclosing Git worktree root, refuses Git directory/index overrides, and refuses a nested CI registration when started inside that subfolder; a run from the repository root checks only the root registration and does not look for registrations in subfolders, so the root plan must cover them).

| Registration at project root | Execution and authority |
| --- | --- |
| `.chrono-harness/config.json` with `canonical_check.profile` | **Standard ChronoAI & Chrono Harness path.** Delegates to `.chrono-harness/bin/chrono-harness check`, which owns change-graph selection, scheduling, execution and SHA-256 receipts. |
| `.agents/skills/verify/verify` | Legacy native workspace verifier passthrough during migration; arguments, working directory, output and exit status pass through unchanged. |
| No registration yet | Stops with `[INPUT-MISSING]` (exit `1`). Run the repository's documented `--locked` native build/test commands, mark Chrono Harness gates unverified, or onboard onto Chrono Harness via [project-setup](../../project-setup/SKILL.md) when requested. |

Stop if competing authorities coexist at one root or if a comparison base had a registered verifier that was removed without an explicit migration.

## Use Chrono Harness and backend extension gates

An active v5 Chrono Harness host declares `.chrono-harness/bin/chrono-harness check` with a `chrono-ci-check/v3` (or existing `v2`) profile under `.chrono-harness/` outside `state/`. Prepare pinned tools with `mise trust && mise run harness-setup`. Preserve uncommitted edits for local diagnosis; a global check requires a clean committed Git candidate (allowing only untracked paths authorized in both `config.json` `tracked: false` `artifacts` and `policy.artifacts`). Never create commits automatically. For a root commit without parents, omit `--base` and verify the host's initial inventory.

### Standard ChronoAI backend gates registered in Chrono Harness

Follow the [complete backend CI gate suite](../../../guidelines/chrono-harness-ci.md#complete-backend-ci-gate-suite) and the runnable [sample Chrono Harness backend setup](../examples/chrono-harness-backend/README.md). Pin `openchrono` via `mise`, configure `.chrono-harness/backend-gates.json`, and register `openchrono gates` actions in `.chrono-harness/FILEMAP.json` and `.chrono-harness/projects.json` so local checks and GitHub Actions run the identical gates (`rust-contracts`, strict `verus`, `proof-controls`, `boundaries`, `boundary-flow`, locked `cargo test` and `unit-mutants`).

### Receipt verification and exit codes

`openchrono check` verifies the candidate, base, entry, configuration, original report (`chrono-check-report/v1`), execution plan, terminal state and every `chrono-project-operation-result/v1` SHA-256 receipt through Verus-proved decision functions (`admit_harness_registration`, `is_untracked_artifact_allowed`, `is_process_receipt_passing`, `admit_harness_report`). Scoped runs, external streams (`chrono-check-reference/v1`, `chrono-check-report/v2`) and reused evidence remain unverified by the local wrapper and must be inspected with the host's own reader.

| Observation | Decision |
| --- | --- |
| Clean candidate ran selected operations and all SHA-256 receipts passed | Exit `0` for local CI scope and list any hosted-only GitHub workflow gates not executed locally |
| Host accepted an empty selection (or empty/reverted commit with identical Git trees and zero operations) | Exit `3` and report `unverified` with zero executed operations |
| Dirty candidate, missing/conflicting registrations, stale/mismatched digest or failed operation | Exit `1` and preserve original evidence under `.chrono-harness/state/` |

### Diagnose a Harness failure

Use [whythishappened](../../whythishappened/SKILL.md) to locate the earliest failed operation without modifying the checkout or rerunning the full build. Match `report_path` against `diagnostic_sha256` when present, check `transport_failure`, `publication.snapshot_failure` and `response.results` (`ci.inventory` / `ci.post-snapshot`), then follow `response.evidence.executed` to the first failed operation's `receipt.process` and bounded stderr digest inside `.chrono-harness/state/`.
