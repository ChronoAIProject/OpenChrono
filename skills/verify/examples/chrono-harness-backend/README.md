# Sample Chrono Harness Backend CI Setup

Reference two-crate Rust workspace showing how a ChronoAI backend configures **[Chrono Harness](https://github.com/chrono-harness/chrono-harness-main)** alongside `openchrono gates` so local runs and GitHub Actions execute the exact same checks with tamper-evident receipts.

## Registered gates

1. **File inventory, delta selection and contract freeze**: `.chrono-harness/FILEMAP.json` registers every tracked file with an explicit owner—routing crate sources, manifests, toolchains, tests and active CI/gate configs to `test:policy-tests`, `test:adapter-tests` or `test:rust-contract-inventory` while keeping `edges: []` on documentation, ignore files and non-executing host metadata—and freezes `crates/policy/Cargo.toml` until thawed in a prerequisite PR.
2. **Production Rust function contract inventory**: `chrono-judge-registration rust-contracts` checks that every function in `crates/policy` and `crates/adapter` either carries a scheduled Verus `ensures` postcondition or a `// verus-boundary <sha256> <reason>` token digest.
3. **Strict Verus formal proof + target-attributed counterexample control (`verify.policy` + `verify.proof-controls`)**: runs `verus --no-cheating --no-external-by-default` on `crates/policy/src/lib.rs`, then runs `openchrono gates proof-controls` against an intentional wrong mutation in `reserve_units` to prove the target function's postcondition is non-vacuous.
4. **Internal + external crate boundaries & `verus-boundary` AST control-flow check (`verify.crate-boundaries` + `verify.boundary-flow`)**: checks `cargo metadata --locked` against acyclic `allowed_dependencies` (`sample-adapter -> sample-policy` only) and `allowed_external_dependencies: []` on `sample-policy` (rejecting accidental drivers like `mongodb`), and parses all workspace `.rs` syntax trees via `tree-sitter-verus` so unlisted boundary files, empty selections and unexplained branches/combinators fail.
5. **Locked tests + named unit-test mutation control (`test.policy`, `test.adapter`, `verify.unit-mutants`)**: runs locked Cargo tests and verifies in a disposable copy that mutating adapter write logic makes the named `expect_test` (`persists_verified_remainder_and_preserves_balance_on_refusal`) fail real assertions.

## Adopt in a client repository

1. Bootstrap Chrono Harness at the client repository root (`uvx --from copier==9.19.1 copier copy --prereleases gh:chrono-harness/chrono-harness-copier . && mise trust && mise run harness-setup`).
2. Copy [`.config/mise/conf.d/openchrono.toml`](.config/mise/conf.d/openchrono.toml) (pinning released `http:openchrono` `v0.5.2` `openchrono-linux-x86_64` and `openchrono-macos-aarch64` with SHA-256), run `mise trust && mise install && mise exec -- openchrono --version`, register `"openchrono"` in `.chrono-harness/config.json` `tools`, configure `.chrono-harness/backend-gates.json`, and register `openchrono gates ...` actions in `.chrono-harness/projects.json` and `.chrono-harness/FILEMAP.json`.
