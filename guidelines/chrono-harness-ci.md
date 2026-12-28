# Chrono Harness CI and Backend Gate Standard

Owns Chrono Harness onboarding, workspace crate boundary rules, the 8-gate backend CI suite, and mechanical `verus-boundary` forms. Pair with [Engineering guidelines](engineering-guidelines.md) and [Local CI execution](../skills/verify/references/local-ci.md).

## Host onboarding and layout

1. **Bootstrap Chrono Harness (only when onboarding is requested).**
   - Full-stack web + Rust API apps: start from [`chrono-app-template`](https://github.com/ChronoAIProject/chrono-app-template) and run `mise trust && mise run harness-setup`.
   - Standalone Rust services, CLIs or libraries: start from [`chrono-harness-template`](https://github.com/chrono-harness/chrono-harness-template) and run `mise trust && mise run harness-setup`.
   - Existing repositories: run `uvx --from copier==9.19.1 copier copy --prereleases gh:chrono-harness/chrono-harness-copier . && mise trust && mise run harness-setup`.
   - When real MongoDB replica-set, Valkey/Redis or Compose/k3d suites run in CI, set `.chrono-harness/rules.json` to `{"mode":"all","exclude":["test.external-commands"]}` and run `mise exec -- chrono-instructions sync-rules --host-root .`.
2. **Required `.chrono-harness/` registrations:**
   - **`.chrono-harness/projects.json`**: Pair each production unit with a same-language test unit (`test_project` / `tests_for`) using pinned toolchains (`rust-toolchain.toml` + `.mise.toml`), `--locked` manifests and exact `argv` arrays.
   - **`.chrono-harness/FILEMAP.json`**: Register every tracked file with its `owner`, `edges`, Verus proof roots (`"verification": {"role": "program", "roots": [...]}`), `execution_plans` and `contract_freeze` paths.
   - **`.chrono-harness/verification/backend_gates.py` & `.chrono-harness/backend-gates.json`**: Copy [backend_gates.py](../skills/verify/scripts/backend_gates.py) into the host repository and register both paths in `FILEMAP.json` and `projects.json` (see [sample backend setup](../skills/verify/examples/chrono-harness-backend/README.md)).
   - **`.chrono-harness/ci/{check.json,github.json}`**: Partition execution plans into `units` for identical local checks and parallel GitHub Actions jobs collected by `chrono-harness check --collect`.

## Crate and package boundary rules

1. **Acyclic layer DAG with zero reverse or skipped edges:**
   - **Public interface crates** (REST, OpenAPI, SSE/WS, MCP): Translate wire payloads and verified identities into domain calls. Never embed domain policy or import storage/provider drivers directly.
   - **Domain core & policy crates**: Pure Rust verified with strict Verus `ensures` postconditions. **No HTTP/Axum, MongoDB/BSON driver, Redis, orchestrator or external provider dependencies** belong here—enforce `"allowed_external_dependencies": []` (or explicit pure-data allowlists) in `.chrono-harness/backend-gates.json`.
   - **Adapter & port crates**: Keep neutral traits separate from concrete provider modules (`mongodb/`, `valkey/`, HTTP clients) and wrap external I/O in `// verus-boundary <sha256> <reason>` functions.
   - **Independent runtimes & sibling deployables**: Separate services never link each other's domain or store crates and never read another service's MongoDB collections; share only zero-I/O wire crates (`*-wire` / `*-core`).
   - **Composition binary crate**: Wires Summer/Axum routers, concrete adapters, lifecycle hooks and startup config validation.
2. **Separate wire, domain and storage types:** Never expose raw MongoDB BSON structs on public OpenAPI responses. In TypeScript packages, keep UI-agnostic protocol cores (`@nyxids/oauth-core`) separate from framework bindings (`@nyxids/oauth-react`).

## Complete backend CI gate suite

| Gate | Tool / operation | What it verifies |
| --- | --- | --- |
| **1. Inventory, clean tree & contract freeze** | `chrono-judge-registration` + `chrono-judge-filemap` | Rejects dirty trees (`E_SNAPSHOT_DIRTY`), unregistered files and unthawed `contract_freeze` edits (`E_CONTRACT_FREEZE`); computes affected test units. |
| **2. Rust production contract inventory** | `chrono-judge-registration rust-contracts` | Requires every production Rust function to carry either a scheduled Verus `ensures` postcondition or a current `// verus-boundary <sha256> <reason>` digest. |
| **3. Strict Verus formal proofs** | `verus --no-cheating --no-external-by-default` | Proves pure domain and policy functions with `.d` dependency verification and blocks reclassifying code as `"role": "data"` (`E_VERUS_COVERAGE`). |
| **4. Proof counterexample controls** | `backend_gates.py proof-controls` | Mutates a private temporary copy and requires Verus verification (not syntax parsing) to fail on the expected postcondition. |
| **5. Crate dependency boundaries** | `backend_gates.py boundaries` | Checks `cargo metadata --locked` against acyclic `allowed_dependencies`; runs `cargo-deny` or `cargo-semver-checks` **only when opted in** via `boundaries.external_checks`. |
| **6. `verus-boundary` control-flow check** | `backend_gates.py boundary-flow` | Checks `// verus-boundary` functions so domain control-flow decisions stay in Verus-proved functions rather than I/O wrappers. |
| **7. Locked builds, tests & unit mutants** | `cargo build/test --locked` + `backend_gates.py unit-mutants` | Runs `rustfmt`, `clippy` and locked tests, then mutates code in a temporary copy and requires unit test assertions to fail. |
| **8. Tamper-evident process receipts** | `chrono-harness` + `chrono-judge-ci` | Verifies every selected operation exited `0` with matching SHA-256 `chrono-project-operation-result/v1` receipts (`local_ci.py` exits `3` when `0` operations are selected). |

## Mechanical I/O in verus-boundary functions and scan limits

Keep domain decisions inside `verus! { ... }` / `#[verus_spec(...)]` functions; keep `// verus-boundary <sha256> <reason>` wrappers thin and mechanical:

1. **Document mechanical steps and the proven decision function:** Whenever a `// verus-boundary` function performs mechanical stream/cursor reading or driver error propagation, state what the mechanical step does and **name the Verus-proved function that makes the decision** directly in `<reason>` (every edit changes `<sha256>`, forcing review). For example, collect a bounded driver cursor (`cursor.take(limit)` / `.limit(limit)` + `TryStreamExt::try_collect`) or map transport errors (`.map_err(AppError::from)?`), then pass extracted facts to a pure Verus policy function.
2. **Never hide decisions in combinators:** Do not rewrite `if` / `match` / `loop` as `.then()`, `.filter()`, `&&` or `||` combinators inside a boundary wrapper—extract the predicate into a Verus-proved function.
3. **Gate scope limits (`boundary-flow` is a syntax check, never a formal proof):** A syntax/token gate cannot prove behavior inside unmarked helper functions, trait/`From` implementations or external crates; pair it with `chrono-judge-registration rust-contracts` (which requires every sibling function in the crate to be proved or boundary-marked) and diff review ([interrogate](../skills/interrogate/SKILL.md)).
