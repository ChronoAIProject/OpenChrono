# Chrono Harness CI and Backend Gate Standard

Every client repository using OpenChrono standardizes local and GitHub CI on **[Chrono Harness](https://github.com/chrono-harness/chrono-harness-main)** together with OpenChrono's backend extension gates ([backend_gates.py](../skills/verify/scripts/backend_gates.py) · [sample backend setup](../skills/verify/examples/chrono-harness-backend/README.md)). Pair with [Engineering guidelines](engineering-guidelines.md), [Standard patterns](standard-patterns.md), [Delivery and operations](delivery-and-ops.md) and [Local CI execution](../skills/verify/references/local-ci.md).

## Host onboarding and layout

1. **Bootstrap Chrono Harness.** New full-stack apps start from [`chrono-app-template`](https://github.com/ChronoAIProject/chrono-app-template) (same foundation as Lean4Human); standalone services, CLIs and standard libraries start from [`chrono-harness-template`](https://github.com/chrono-harness/chrono-harness-template); existing repositories adopt Harness at the root with:

```sh
uvx --from copier==9.19.1 copier copy --prereleases gh:chrono-harness/chrono-harness-copier .
mise trust
mise run harness-setup
```

2. **Worktree & PR discipline.** Keep the main checkout clean on `target_branch` (`dev` for deployed apps/services, `main` for single-track libraries), develop inside isolated `chrono-worktree` task checkouts (`feature/` vs `integration/`), and inspect/open commit-bound PRs with `chrono-pr` per [Delivery and operations](delivery-and-ops.md).
3. **Database & cluster test rule tuning.** When a service runs real isolated MongoDB replica-set, Valkey/Redis or Compose/k3d integration suites, set `.chrono-harness/rules.json` to `{"mode":"all","exclude":["test.external-commands"]}` and sync host guides via `mise exec -- chrono-instructions sync-rules --host-root .`.

## Required Chrono Harness registrations

- **`.chrono-harness/projects.json`**: Pair each production project with one same-language dedicated test project (`test_project` / `tests_for`), pinning toolchain versions (`rust-toolchain.toml` + `.mise.toml`), `--locked` manifests and exact `argv` arrays (no shell string concatenation).
- **`.chrono-harness/FILEMAP.json`** (and optional `filemap.*.json` fragments): Register every tracked file with its `owner`, `edges` (`runtime-input`, `test-execution`), Verus proof roots (`"verification": {"role": "program", "roots": [...]}`), `execution_plans`, and `contract_freeze` entries.
- **`.chrono-harness/verification/backend_gates.py` & `.chrono-harness/backend-gates.json`**: Copy [backend_gates.py](../skills/verify/scripts/backend_gates.py) into `.chrono-harness/verification/backend_gates.py` and register both files in `FILEMAP.json` and `projects.json` so local `chrono-harness check` and GitHub Actions run identical committed gates.
- **`.chrono-harness/ci/check.json` & `.chrono-harness/ci/github.json`**: Partition execution plans into `units` so local runs execute affected units and GitHub Actions fans out parallel unit jobs followed by `chrono-harness check --collect`.

## Complete backend CI gate suite

| Gate | Tool / registered operation | What it verifies |
| --- | --- | --- |
| **1. Inventory, clean tree & contract freeze** | `chrono-judge-registration` + `chrono-judge-filemap` | Rejects dirty working trees (`E_SNAPSHOT_DIRTY`), unregistered files, and unthawed edits to `contract_freeze` files or SPEC entries (`E_CONTRACT_FREEZE`); computes minimal affected test units. |
| **2. Rust production contract inventory** | `chrono-judge-registration rust-contracts` | Verifies every production Rust function either has a scheduled Verus `ensures` postcondition or an up-to-date `// verus-boundary <sha256> <reason>` token fingerprint. |
| **3. Strict Verus formal proofs** | `verus --no-cheating --no-external-by-default` | Proves production domain and policy functions with compiler `.d` input verification and blocks reclassifying code as `"role": "data"` (`E_VERUS_COVERAGE`). |
| **4. Proof counterexample controls** | `backend_gates.py proof-controls` | Applies intentional wrong mutations in a private temporary copy outside the worktree and requires Verus verification (not syntax parsing) to fail on the expected postcondition. |
| **5. Crate boundaries & SemVer/advisories** | `backend_gates.py boundaries` | Enforces an acyclic internal crate dependency graph matching each crate's `allowed_dependencies` allowlist via `cargo metadata --locked`, plus `external_checks` (`cargo-deny`, `cargo-semver-checks`). |
| **6. `verus-boundary` anti-escape** | `backend_gates.py boundary-flow` | Scans `// verus-boundary` functions and rejects hidden `if`, `else`, `match`, `loop`, `while` and `for` branching so business decisions cannot hide inside I/O wrappers. |
| **7. Locked builds, tests & unit mutants** | `cargo build/test --locked` + `backend_gates.py unit-mutants` | Runs `rustfmt`, `clippy`, locked unit/integration and isolated MongoDB replica-set / Valkey tests, then mutates executable code in a temporary copy and requires unit test assertions to fail. |
| **8. Tamper-evident process receipts** | `chrono-harness` + `chrono-judge-ci` | Verifies every selected operation ran with exit `0`, complete streams and matching SHA-256 `chrono-project-operation-result/v1` receipts (`local_ci.py` exits `3` when 0 operations are selected). |
