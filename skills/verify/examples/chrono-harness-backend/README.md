# Sample Chrono Harness Backend CI Setup

Reference two-crate Rust workspace showing how a ChronoAI backend configures **[Chrono Harness](https://github.com/chrono-harness/chrono-harness-main)** alongside OpenChrono's backend extension gates so local runs and GitHub Actions execute the exact same checks with tamper-evident receipts.

## Registered gates

1. **File inventory, delta selection and contract freeze**: `.chrono-harness/FILEMAP.json` maps every file to `test:policy-tests`, `test:adapter-tests` or `test:rust-contract-inventory`, and freezes `crates/policy/Cargo.toml` until thawed in a prerequisite PR.
2. **Production Rust function contract inventory**: `chrono-judge-registration rust-contracts` checks that every function in `crates/policy` and `crates/adapter` either carries a scheduled Verus `ensures` postcondition or a `// verus-boundary <sha256> <reason>` token digest.
3. **Strict Verus formal proof + counterexample control (`verify.policy` + `verify.proof-controls`)**: runs `verus --no-cheating --no-external-by-default` on `crates/policy/src/lib.rs`, then runs `backend_gates.py proof-controls` against an intentional wrong mutation in a disposable copy to prove the postcondition is non-vacuous.
4. **Crate dependency boundaries & `verus-boundary` anti-escape (`verify.crate-boundaries` + `verify.boundary-flow`)**: checks `Cargo.toml` workspace dependencies against the acyclic `allowed_dependencies` allowlist (`sample-adapter -> sample-policy` only) and rejects hidden `if / else / match / loop / while / for` branching inside `// verus-boundary` adapter functions.
5. **Locked tests + unit-test mutation control (`test.policy`, `test.adapter`, `verify.unit-mutants`)**: runs locked Cargo tests and verifies in a disposable copy that mutating adapter write logic causes unit tests to fail.

## Adopt in a client repository

1. Bootstrap Chrono Harness at the client repository root (`uvx --from copier==9.19.1 copier copy --prereleases gh:chrono-harness/chrono-harness-copier . && mise trust && mise run harness-setup`).
2. Copy `skills/verify/scripts/backend_gates.py` from the loaded OpenChrono plugin into `.chrono-harness/verification/backend_gates.py`, adapt `.chrono-harness/backend-gates.json`, and register both paths in `.chrono-harness/FILEMAP.json` and `.chrono-harness/projects.json` so local checks and GitHub Actions run the identical committed script.
