# Chrono Harness CI and Backend Gate Standard

Owns Chrono Harness onboarding, workspace crate boundary rules, the 8-gate backend CI suite, and mechanical `verus-boundary` forms. Pair with [Engineering guidelines](engineering-guidelines.md) and [Local CI execution](../skills/verify/references/local-ci.md).

## Host onboarding and layout

1. **Bootstrap Chrono Harness (only when onboarding is requested).**
   - Full-stack web + Rust API apps: start from [`chrono-app-template`](https://github.com/ChronoAIProject/chrono-app-template) and run `mise trust && mise run harness-setup`.
   - Standalone Rust services, CLIs or libraries: start from [`chrono-harness-template`](https://github.com/chrono-harness/chrono-harness-template) and run `mise trust && mise run harness-setup`.
   - Existing repositories: run `uvx --from copier==9.19.1 copier copy --prereleases gh:chrono-harness/chrono-harness-copier . && mise trust && mise run harness-setup`, and migrate all existing Python, Node.js and non-bootstrap shell scripts to Rust + strict Verus in one migration.
   - When real MongoDB replica-set, Valkey/Redis or Compose/k3d suites run in CI, set `.chrono-harness/rules.json` to `{"mode":"all","exclude":["test.external-commands"]}` and run `mise exec -- chrono-instructions sync-rules --host-root .`.
2. **Required `.chrono-harness/` registrations:**
   - **`.chrono-harness/projects.json`**: Pair each production unit with a same-language test unit (`test_project` / `tests_for`) using pinned toolchains (`rust-toolchain.toml` + `.config/mise/conf.d/`), `--locked` manifests and exact `argv` arrays.
   - **`.chrono-harness/FILEMAP.json`**: Register every tracked file with its `owner`, `edges`, Verus proof roots (`"verification": {"role": "program", "roots": [...]}`), `execution_plans` and `contract_freeze` paths.
   - **`openchrono gates` & `.chrono-harness/backend-gates.json`**: Pin `http:openchrono` (`openchrono-linux-x86_64` and `openchrono-macos-aarch64` with SHA-256) in `mise`, register `"openchrono"` in `.chrono-harness/config.json` `tools`, and configure `.chrono-harness/backend-gates.json` (unknown or duplicate JSON keys are refused; see [sample backend setup](../skills/verify/examples/chrono-harness-backend/README.md)).
   - **`.chrono-harness/ci/{check.json,github.json}`**: Partition execution plans into `units` for identical local checks and parallel GitHub Actions jobs collected by `chrono-harness check --collect`.

## Crate and package boundary rules

1. **Acyclic layer DAG with zero reverse or skipped edges:**
   - **Public interface crates** (REST, OpenAPI, SSE/WS, MCP): Translate wire payloads and verified identities into domain calls. Never embed domain policy or import storage/provider drivers directly.
   - **Domain core & policy crates**: Pure Rust verified with strict Verus `ensures` postconditions. **No HTTP/Axum, MongoDB/BSON driver, Redis, orchestrator or external provider dependencies** belong here—enforce `"allowed_external_dependencies": []` (or an explicit pure-data allowlist such as `["vstd", "serde"]`) and/or `"forbidden_external_dependencies"` in `.chrono-harness/backend-gates.json`.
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
| **4. Proof counterexample controls** | `openchrono gates proof-controls` | Validates safe control `id`s, mutates a private temporary copy, and requires Verus verification (not syntax parsing) to fail inside the named `function` span with the required `expect_output`. |
| **5. Crate dependency boundaries** | `openchrono gates boundaries` | Proves topological rank acyclicity and checks `cargo metadata --locked` against internal `allowed_dependencies` and external `allowed_external_dependencies` / `forbidden_external_dependencies`; runs `cargo-deny` or `cargo-semver-checks` **when opted in** via `boundaries.external_checks`. |
| **6. `verus-boundary` AST control-flow check** | `openchrono gates boundary-flow` | Parses all workspace `.rs` syntax trees with `tree-sitter-verus`; fails on unlisted boundary files, empty selections, or branches/loops/`&&`/`||`/deciding combinators not justified in `<reason>` with a named Verus-proved decision function. |
| **7. Locked builds, tests & unit mutants** | `cargo build/test --locked` + `openchrono gates unit-mutants` | Verifies clean baseline tests pass, refuses unknown test runners without `expect_failure_output`, rejects compile errors/timeouts, and requires the named `expect_test` to fail assertions. |
| **8. Tamper-evident process receipts** | `chrono-harness` + `chrono-judge-ci` | Verifies every selected operation exited `0` with matching SHA-256 `chrono-project-operation-result/v1` receipts (empty selections exit `3` as `unverified`). |

## Mechanical I/O in verus-boundary functions and scan limits

Keep domain decisions inside `verus! { ... }` / `#[verus_spec(...)]` functions; keep `// verus-boundary <sha256> <reason>` wrappers thin and mechanical:

1. **Accepted forms for cursor loops and driver error mapping:** `openchrono gates boundary-flow` parses the syntax tree and reports every `if`, `match`, `loop`, `while`, `for`, `&&`, `||`, `matches!`/`select!` and deciding combinator (`.then()`, `.filter()`, `.and_then()`, `.unwrap_or()`, `.fold()`, `.any()`, `.all()`, etc.). A boundary function may contain mechanical control flow **only** when `<reason>` states what the mechanical step does and **names the Verus-proved function** that makes the decision (every edit changes `<sha256>`, forcing review):

   ```rust
   // Straight-line error mapping (zero branches; `?` + `.map_err` propagate transport errors):
   // verus-boundary <64-hex-sha256> Reads raw balance row, maps driver errors via AppError::from, and delegates admission to reserve_units without branching.
   pub async fn reserve_in_store(col: &Collection<Row>, id: &str, qty: u32) -> Result<u32, AppError> {
       let current = col.find_one(doc! { "_id": id }).await.map_err(AppError::from)?;
       let next = reserve_units(current_balance(&current), qty).map_err(AppError::Policy)?;
       col.update_one(doc! { "_id": id }, doc! { "$set": { "balance": next } }).await.map_err(AppError::from)?;
       Ok(next)
   }

   // Bounded cursor loop (reason explains the mechanical loop and names the proven batch-admission function):
   // verus-boundary <64-hex-sha256> Iterates over a bounded database cursor to collect raw rows and delegates page admission to admit_page_window.
   pub async fn read_bounded_page(mut cursor: Cursor<Row>, cap: usize) -> Result<Vec<Row>, AppError> {
       let checked_cap = admit_page_window(cap).map_err(AppError::Policy)?;
       let mut out = Vec::with_capacity(checked_cap);
       while out.len() < checked_cap {
           let Some(row) = cursor.try_next().await.map_err(AppError::from)? else { break; };
           out.push(row);
       }
       Ok(out)
   }
   ```

2. **Never hide decisions in combinators:** Do not rewrite `if` / `match` / `loop` as `.then()`, `.filter()`, `&&` or `||` combinators inside a boundary wrapper—`tree-sitter-verus` detects combinator calls and boolean operators on the syntax tree just like `if` and `match`. Extract predicates into a Verus-proved function.
3. **Explicit scan limits (`boundary-flow` is a syntax-tree gate, never a formal proof):** Even an AST check over `// verus-boundary` functions cannot detect decisions hidden inside (a) unmarked private helper functions or closures moved outside the boundary function, (b) trait, `From`/`TryFrom`, `Deref` or `Iterator` implementations, (c) external procedural or declarative macros, or (d) query expressions / Lua scripts / stored procedures executed by an external driver. Pair `boundary-flow` with `chrono-judge-registration rust-contracts` (which requires every sibling Rust function in the crate to be proved or boundary-marked), behaviour/mutant tests, and adversarial diff review ([interrogate](../skills/interrogate/SKILL.md)).
