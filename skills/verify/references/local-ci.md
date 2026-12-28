# Run local CI through Chrono Harness

The [local CI launcher](../scripts/local_ci.py) ships inside the OpenChrono plugin. Run it from the client repository root with Python 3.9+ and the repository's pinned tools. Keep `.chrono-harness/` registrations, toolchain pins, execution budgets and business tests in the client repository.

## Plan before execution

Set `verify_dir` to the absolute directory of the loaded [verify](../SKILL.md) skill inside your installed OpenChrono plugin. From the client repository root:

```sh
python3 -IB "$verify_dir/scripts/local_ci.py" plan --json
python3 -IB "$verify_dir/scripts/local_ci.py" check --json
```

Append `--base "$base"` when comparing against a target commit. The [implementation check](../../implement/scripts/check.sh) calls the same entrypoint.

1. Read the repository's `AGENTS.md` / `CLAUDE.md`, `.chrono-harness/` registries, manifests and workflows before running project code. Follow the host's worktree, service and resource limits.
2. Compare the registered Chrono Harness operations against required formatting, lints, builds, unit/integration tests, Verus proofs and backend extension gates.
3. Run the complete check on a clean committed candidate and inspect the selected operations and receipts before claiming acceptance.

## Authority in the client repository

Start at the client repository root (in Git checkouts the launcher resolves the enclosing worktree root and refuses Git directory/index overrides).

| Registration at project root | Execution and authority |
| --- | --- |
| `.chrono-harness/config.json` with `canonical_check.profile` | **Standard ChronoAI & Chrono Harness path.** Delegates to `.chrono-harness/bin/chrono-harness check`, which owns change-graph selection, scheduling, execution and SHA-256 receipts. |
| `.agents/skills/verify/verify` | Legacy native workspace verifier passthrough during migration; arguments, working directory, output and exit status pass through unchanged. |
| No registration yet | Runs read-only conventional discovery (`discover.py`) for initial diagnosis only. Onboard the repository onto Chrono Harness via [project-setup](../../project-setup/SKILL.md) for governed CI. |

Stop if competing authorities coexist at one root or if a comparison base had a registered verifier that was removed without an explicit migration. Never fall back from a failed or broken Chrono Harness registration to weaker discovery.

## Use Chrono Harness and backend extension gates

An active v5 Chrono Harness host declares `.chrono-harness/bin/chrono-harness check` with a `chrono-ci-check/v3` (or existing `v2`) profile under `.chrono-harness/` outside `state/`. Prepare pinned tools with `mise trust && mise run harness-setup`. Preserve uncommitted edits for local diagnosis; a global check requires a clean committed Git candidate (allowing only untracked paths authorized in both `config.json` `tracked: false` `artifacts` and `policy.artifacts`). Never create commits automatically. For a root commit without parents, omit `--base` and verify the host's initial inventory.

### Standard ChronoAI backend gates registered in Chrono Harness

Follow the [complete backend CI gate suite](../../../guidelines/chrono-harness-ci.md#complete-backend-ci-gate-suite) and the runnable [sample Chrono Harness backend setup](../examples/chrono-harness-backend/README.md). Copy [backend_gates.py](../scripts/backend_gates.py) to `.chrono-harness/verification/backend_gates.py`, configure `.chrono-harness/backend-gates.json`, and register both in `.chrono-harness/FILEMAP.json` and `.chrono-harness/projects.json` so local checks and GitHub Actions run the identical committed gates (`rust-contracts`, strict `verus`, `proof-controls`, `boundaries`, `boundary-flow`, locked `cargo test` and `unit-mutants`).

### Receipt verification and exit codes

`harness.py` checks the candidate, base, entry, configuration, original report (`chrono-check-report/v1`), execution plan, terminal state and every `chrono-project-operation-result/v1` SHA-256 receipt. Scoped runs, external streams (`chrono-check-reference/v1`, `chrono-check-report/v2`) and reused evidence remain unverified by the local wrapper and must be inspected with the host's own reader.

| Observation | Decision |
| --- | --- |
| Clean candidate ran selected operations and all SHA-256 receipts passed | Exit `0` for local CI scope and list any hosted-only GitHub workflow gates not executed locally |
| Host accepted an empty selection (or empty/reverted commit with identical Git trees and zero operations) | Exit `3` and report `unverified` with zero executed operations |
| Dirty candidate, conflicting registrations, stale/mismatched digest or failed operation | Exit `1` and preserve original evidence under `.chrono-harness/state/` |

### Diagnose a Harness failure

Use [whythishappened](../../whythishappened/SKILL.md) to locate the earliest failed operation without modifying the checkout or rerunning the full build. Match `report_path` against `diagnostic_sha256` when present, check `transport_failure`, `publication.snapshot_failure` and `response.results` (`ci.inventory` / `ci.post-snapshot`), then follow `response.evidence.executed` to the first failed operation's `receipt.process` and bounded stderr digest inside `.chrono-harness/state/`.

## Diagnostic discovery for uninitialized repositories

When a repository has not yet onboarded Chrono Harness, `local_ci.py` can inspect conventional Python (`pytest` / `unittest` with `python3 -B`), Node.js, Go (`go vet` + `go test -json -count=1`) and locked Rust Cargo workspaces for read-only diagnosis. Any nonstandard workspace, custom test selection or multi-component repository stops discovery and directs onboarding onto `.chrono-harness/projects.json` and `.chrono-harness/FILEMAP.json`.
