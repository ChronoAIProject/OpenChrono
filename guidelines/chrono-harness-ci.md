# Chrono Harness CI and Backend Gate Standard

Owns Chrono Harness onboarding, workspace crate boundary rules, the 8-gate backend CI suite, and mechanical `verus-boundary` forms. Pair with [Engineering guidelines](engineering-guidelines.md) and [Local CI execution](../skills/verify/references/local-ci.md).

## Host onboarding and layout

1. **Bootstrap Chrono Harness (only when onboarding is requested).**
   - Full-stack web + Rust API apps: start from [`chrono-app-template`](https://github.com/ChronoAIProject/chrono-app-template) and run `mise trust && mise run harness-setup`.
   - Standalone Rust services, CLIs or libraries: start from [`chrono-harness-template`](https://github.com/chrono-harness/chrono-harness-template) and run `mise trust && mise run harness-setup`.
   - Existing repositories: run `uvx --from copier==9.19.1 copier copy --prereleases gh:chrono-harness/chrono-harness-copier . && mise trust && mise run harness-setup`, and migrate all existing Python, Node.js and non-bootstrap shell scripts to Rust + strict Verus in one migration.
   - Exclude `method.development-languages` in `.chrono-harness/rules.json` (plus `test.external-commands` when real CLI, MongoDB replica-set, Valkey/Redis or Compose/k3d suites run in CI: `{"mode":"all","exclude":["method.development-languages","test.external-commands"]}`), run `mise exec -- chrono-instructions sync-rules --host-root .`, and state under `## Project instructions` in `CLAUDE.md` that the language and engineering rules in [Engineering guidelines](engineering-guidelines.md) govern and take precedence if two rules disagree.
2. **Required `.chrono-harness/` registrations:**
   - **`.chrono-harness/projects.json`**: Pair each production unit with a same-language test unit (`test_project` / `tests_for`) using pinned toolchains (`rust-toolchain.toml` + `.config/mise/conf.d/`), `--locked` manifests and exact `argv` arrays.
   - **`.chrono-harness/FILEMAP.json`**: Register every tracked file with its `owner`, `edges`, Verus proof roots (`"verification": {"role": "program", "roots": [...]}`), `execution_plans` and `contract_freeze` paths.
   - **`openchrono gates` & `.chrono-harness/backend-gates.json`**: Copy [`.config/mise/conf.d/openchrono.toml`](../skills/verify/examples/chrono-harness-backend/.config/mise/conf.d/openchrono.toml) (`http:openchrono` `v0.5.6`, pinning `openchrono-linux-x86_64` and `openchrono-macos-aarch64` with SHA-256), register `"openchrono"` in `.chrono-harness/config.json` `tools`, and configure `.chrono-harness/backend-gates.json` (unknown or duplicate JSON keys are refused; see [sample backend setup](../skills/verify/examples/chrono-harness-backend/README.md)).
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
| **6. `verus-boundary` AST control-flow check** | `openchrono gates boundary-flow` | Parses workspace `.rs` syntax trees (`target/` skipped only when `CACHEDIR.TAG` exists); fails on unlisted boundary files, empty selections, uncalled Verus-proved functions named in `<reason>`, or branches/`let ... else`/loops/boolean & comparison operators/macro tokens/combinators without an honest justification. |
| **7. Locked builds, tests & unit mutants** | `cargo build/test --locked` + `openchrono gates unit-mutants` | Verifies clean baseline tests pass (requiring `cargo test` / `cargo nextest` output to show `expect_test` ran and passed, or exit `0` for custom `expect_failure_output` runners), refuses unknown test runners without `expect_failure_output`, rejects compile errors/timeouts, and requires the named `expect_test` to fail assertions (for a custom runner, `expect_failure_output` must be text that appears only when `expect_test` itself fails—with test `price` and text `"price checks failed"`, a summary line would count as a failure of `price` even if another check failed; on TAP failure lines `not ok [number] [- ]<title>[ # directive]`, the complete `<title>`—including spaces—is compared against `expect_test`; for a test name with spaces, let the runner print TAP, for example `node --test --test-reporter=tap`). `node_modules` is not copied into the disposable workspace, so external packages must not rely on a copied `node_modules` directory. |
| **8. Tamper-evident process receipts** | `chrono-harness` + `chrono-judge-ci` | Verifies every selected operation exited `0` with matching SHA-256 `chrono-project-operation-result/v1` receipts (empty selections exit `3` as `unverified`). |

## Mechanical I/O in verus-boundary functions and scan limits

Keep domain decisions inside `verus! { ... }` / `#[verus_spec(...)]` functions; keep `// verus-boundary <sha256> <reason>` wrappers thin and mechanical:

1. **Two honest forms for mechanical control flow (`openchrono gates boundary-flow`):** The gate scans every workspace `.rs` file (`target/` directories are skipped **only** when Cargo's `CACHEDIR.TAG` file is present, so a source module such as `src/target/mod.rs` is still checked). It reports any boundary function whose return type is `bool` (including Verus named `bool` results such as `-> (allowed: bool)`), as well as `if`, `match`, `let ... else`, `loop`, `while`, `for`, `&&`, `||`, `&`, `|`, `^`, comparisons (`==`, `!=`, `<`, `<=`, `>`, `>=`), `matches!`/`select!`, `if`/`match`/`&&`/`||`/`==`/`!=`/`<=`/`>=` tokens inside declarative macro arguments, and deciding calls/combinators (`.then(...)`, `bool::then(...)`, `.then::<T, _>(...)`, `.is_some_and(...)`, `.is_ok_and(...)`, `.filter(...)`, `.and_then(...)`, `.unwrap_or(...)`, `.clamp(...)`, `.checked_sub(...)`, `.min()`, `.max()`, `.unwrap_or_default()`, etc.; zero-argument method calls count as deciding only for `min`, `max` and `unwrap_or_default`, so zero-argument getters such as `msg.partition()` or `cursor.position()` are not treated as decisions). A boundary function with control flow or a `bool` return type passes **only** when `<reason>` explains the mechanical step and uses one of two honest forms (naming a Verus-proved function that the body does **not** call is always rejected):
   - **Form A — Delegates the decision to a called Verus-proved function:** `<reason>` names the Verus-proved function(s) (matching module paths when qualified, e.g. `policy::allowed`, `crate::policy::allowed` or `Amount::admit`), and `boundary-flow` verifies on the syntax tree that every named proved function is actually called in the outer function body (including method calls such as `a.admit()` and direct callback arguments to methods or lowercase helpers such as `.map(decide)`, `.partition(decide)`, `.retain(decide)`, `.fold(0, add)` or `.is_some_and(decide)`; calling a clearly different module path such as `input::allowed(b)`, passing a function item only to a constructor/wrapper such as `let _ = Some(allowed);`, or calling it only inside an uncalled nested `fn` does not count). Any function that accepts or refuses an identity, permission, grant, scope or domain action must extract plain facts into a struct/arguments and delegate the decision to a called Verus-proved function (never pass constant dummy arguments just to satisfy the call check).
   - **Form B — Purely mechanical reading, converting and writing (`mechanical: <explanation>`):** `mechanical:` is strictly for reading, parsing, converting, formatting, spawning/draining I/O and writing—never for accepting or refusing access or domain policy. Start `<reason>` with `mechanical:`; the gate lists every such function in `results.boundary_flow.mechanical_only_functions` so reviewers see the exact unproved mechanical surface (and every edit changes `<sha256>`).

   ```rust
   // Optimistic CAS write (Form A: filters on the read `revision`, increments it, and accepts only one matched row):
   // verus-boundary <64-hex-sha256> Reads current row and revision, updates with revision CAS filter, checks single-row match, and delegates balance and revision transition to reserve_units.
   pub async fn reserve_in_store(col: &Collection<Row>, id: &str, qty: u32) -> Result<u32, AppError> {
       let current = col.find_one(doc! { "_id": id }).await.map_err(AppError::from)?.ok_or(AppError::NotFound)?;
       let (next, next_rev) = reserve_units(current.balance, current.revision, qty).map_err(AppError::Policy)?;
       let res = col
           .update_one(
               doc! { "_id": id, "revision": current.revision },
               doc! { "$set": { "balance": next, "revision": next_rev } },
           )
           .await
           .map_err(AppError::from)?;
       if res.matched_count != 1 {
           return Err(AppError::Conflict);
       }
       Ok(next)
   }

   // Bounded cursor loop (Form A: calls admit_page_window in the body):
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

2. **Never hide decisions in combinators, comparisons or macro arguments:** Do not rewrite `if` / `match` / `loop` as `bool::then`, `.is_some_and()`, `&`/`|`, `==`/`>=` or `vec![if ...]` inside a boundary wrapper—`boundary-flow` inspects path calls, generic turbofish calls, operators, `let ... else` and macro token trees alike. Extract domain predicates into a Verus-proved function.
3. **Explicit scan limits (`boundary-flow` is a syntax-tree gate, never a formal proof):** A syntax-tree check over `// verus-boundary` functions has structural limits that no AST walker can close alone: (a) the gate checks that the named Verus-proved function is called in the body (including method calls and direct callback arguments to methods such as `.map(decide)`, `.partition(decide)`, `.retain(decide)`, `.fold(0, add)` or `.is_some_and(decide)`, which still run zero times on an empty receiver), not that its return value is used to drive the outcome or that its arguments are non-constant (for example, `let _ = reserve_units(b, a);`, `reserve_units(1, 1)` or `None.map(decide)`), (b) `<`, `>`, `&` or `|` tokens inside declarative macro arguments such as `assert!(a < b)` (omitted from macro token scanning because `<` and `>` also delimit generic type arguments, `&` borrows references, and `|` delimits closure parameters), (c) early returns encoded through `?` on `Option`/`Result` helpers (such as `(u32::MAX - b).checked_add(a)?;`), (d) calls to ordinary helper functions, closures or trait/`From`/`TryFrom`/`Deref`/`Iterator` implementations defined in another function or module, (e) code generated by external procedural macros or `macro_rules!` expansion outside the literal token tree, (f) arithmetic or bit-manipulation branchless encodings (such as `((x as i64) >> 63)`), and (g) query expressions, Lua scripts or stored procedures executed by an external driver. Pair `boundary-flow` with `chrono-judge-registration rust-contracts` (every sibling Rust function in the crate must be proved or boundary-marked), `mechanical_only_functions` review, behaviour/mutant tests, and adversarial diff review ([interrogate](../skills/interrogate/SKILL.md)).
