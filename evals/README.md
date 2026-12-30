# OpenChrono Plugin Evaluation (Step 1 — Issue #10)

Reproducible step-1 benchmark measuring whether the OpenChrono plugin starts the right skills when it should, stays out of the way when it should not (including in non-ChronoAI repositories), and changes agent outcomes, mistakes, token use and wall-clock time on three invented tasks.

> **Scope limit:** Three synthetic tasks with two runs per arm (`12` task runs + `32` skill-selection runs) show directional behavior on those tasks, **not** a general statistical effect across production codebases. All code and fixtures in [`spec.json`](spec.json) are invented and public-safe, and every number in this document comes from [`results/step1.json`](results/step1.json).

## 1. Method and pre-registration

- **Pre-registered specification ([`evals/spec.json`](spec.json)):** All `32` skill-selection prompts, the `3` baseline task repositories, the expected criteria, the fixed mistake rubrics and the hidden Rust oracle test suites (`oracle_test_rs`) were written and validated **before** the first live agent run.
- **Hidden deterministic grading & toolchain preflight:**
  - Before invoking `claude`, [`plugin_eval.rs`](../crates/openchrono-tests/tests/plugin_eval.rs) runs `preflight_unedited_task_builds` on every selected task and stops immediately if the host Rust toolchain cannot compile and pass the unedited baseline tests or compile the hidden oracle.
  - During each live run, `--plugin-dir` points to a separate `0700` temporary directory containing **only** the `51` standalone plugin files matching `openchrono kit export` (verified byte-for-byte in `standalone_plugin_bundle_matches_kit_export_and_excludes_evals`, with **no** `evals/`, `crates/`, or `.chrono-harness/`), and the task workspace contains only `baseline_files` (`oracle_test_rs` exists only in memory until `claude` exits).
  - After `claude` exits, `plugin_eval` runs `cargo test --offline --locked` on the submitted workspace, runs an additional copy of the original starter tests extracted from `baseline_files` (`tests/starter_baseline_eval.rs`, `cargo test --offline --locked --test starter_baseline_eval -- --test-threads=1`) so a submission whose code breaks the starter-test behavior cannot pass by deleting or weakening the in-workspace `#[cfg(test)]` module (this separate copy checks the starter-test behavior rather than whether `#[cfg(test)]` remained in `src/lib.rs`, so a correct solution that removed `#[cfg(test)]` still gets `true` for `baseline_tests_passed` and `correct`), and then writes `tests/oracle_eval.rs` and runs `cargo test --offline --locked --test oracle_eval -- --test-threads=1`. It scores `correct` (`true` iff `baseline_tests_passed`—both the workspace tests and the original starter tests—and every hidden oracle test pass) plus per-rubric `mistakes_present`, `mistakes_avoided`, and `mistakes_not_assessed` (when `oracle_eval` fails to compile, `oracle_compiled` is `false` and unexecuted oracle-backed rubric items are recorded in `mistakes_not_assessed` rather than `mistakes_present` or `mistakes_avoided`, while output-text checks are still assessed, and the final assistant response of each `task3-no-harness` run is saved in `final_text` for manual audit).
- **Controlled environment:**
  - **Harness & model:** Claude Code `2.1.358`, `claude-sonnet-5-6` (`--no-session-persistence --setting-sources local --strict-mcp-config`, isolating runs from user-global plugins and MCP servers).
  - **Skill selection (`32` runs):** Clean commit `80deee13dafb220c6d765caedd1eed2fd24dee1e` (`skill_selection_plugin_dirty = false`), `--plugin-dir <exported-plugin> --tools "Skill,Read,Glob,Grep" --max-turns 1 --effort low` inside either `chronoai-service` (`.chrono-harness/config.json`, `Cargo.toml`, `chrono-cd.yaml`) or `plain-python-csv` (standalone Python CSV utility with zero ChronoAI/Harness files).
  - **Task comparison (`3 tasks × 2 arms × 2 runs = 12` runs):** Clean commit `371da534f027ef64e0712327c9d7b29edaf2a358` (`task_evaluation_plugin_dirty = false`). Both `without_plugin` and `with_plugin` pass the **exact same** tools and flags (`--tools "Skill,Bash,Read,Edit,Write,Glob,Grep" --max-turns 15 --effort medium --model sonnet --dangerously-skip-permissions --no-session-persistence --setting-sources local --strict-mcp-config`); **only** `--plugin-dir <exported-plugin>` differs between the two arms (enforced by `task_arms_share_identical_tools_and_flags_except_plugin_dir`).
- **Offline tamper check:** `preregistered_skill_selection_and_task_oracles_are_complete_and_non_vacuous` validates both [`evals/spec.json`](spec.json) and [`evals/spec-v2.json`](spec-v2.json) and validates **every** `.json` file in [`evals/results/`](results/) against the specification named by its `spec_path` and `spec_sha256` fields (files without those fields, such as [`results/step1.json`](results/step1.json), belong to [`evals/spec.json`](spec.json))—checking prompt/task IDs, arms, run numbers, model, verified Git ancestor commits, `plugin_dirty = false`, `baseline_tests_passed`, `oracle_compiled`, oracle test sets, `correct` against `baseline_tests_passed` and `failed_oracle_tests`, mistake rubric partitions across `mistakes_present`, `mistakes_avoided` and `mistakes_not_assessed`, and token sums—and verifies that mutating any checked field causes validation to fail.

### Re-run commands

```sh
# 1. Offline CI check (verifies all 32 prompts, equal-arm CLI flags, standalone kit export without evals/,
#    preflight failure handling, non-vacuous baseline failure of hidden oracles in spec.json and spec-v2.json,
#    and every file in evals/results/ against its recorded specification):
mise exec -- cargo test --locked --manifest-path crates/openchrono-tests/Cargo.toml \
  --target-dir .chrono-harness/state/openchrono-tests-cargo --test plugin_eval

# 2a. Live step-2 evaluation with `claude` CLI (uses OPENCHRONO_EVAL_SPEC=evals/spec-v2.json by default;
#     OPENCHRONO_EVAL_OUT is required—keep it outside the repo during the run so `plugin_dirty` stays `false`,
#     then copy the finished JSON file into evals/results/):
OPENCHRONO_EVAL_OUT=/tmp/openchrono-step2-eval.json \
  mise exec -- cargo test --locked --manifest-path crates/openchrono-tests/Cargo.toml \
  --target-dir .chrono-harness/state/openchrono-tests-cargo --test plugin_eval \
  run_live_plugin_evaluation -- --ignored --nocapture

# 2b. Live step-1 reproduction against the original `evals/spec.json` (writes `spec_path = "evals/spec.json"`
#     and `spec_sha256` so copying the file into evals/results/ validates against `evals/spec.json`):
OPENCHRONO_EVAL_SPEC=evals/spec.json \
OPENCHRONO_EVAL_OUT=/tmp/openchrono-step1-rerun.json \
  mise exec -- cargo test --locked --manifest-path crates/openchrono-tests/Cargo.toml \
  --target-dir .chrono-harness/state/openchrono-tests-cargo --test plugin_eval \
  run_live_plugin_evaluation -- --ignored --nocapture
```

`OPENCHRONO_EVAL_OUT` is always required (the runner never defaults to `evals/results/step1.json` and refuses to overwrite or add rows to an existing file recorded with a different specification). `OPENCHRONO_EVAL_SPEC` selects the specification (`evals/spec-v2.json` when unset; set `OPENCHRONO_EVAL_SPEC=evals/spec.json` to reproduce step 1), and each written results file records `spec_path` and `spec_sha256`. Filter subsets with `OPENCHRONO_EVAL_FILTER=skills` or `OPENCHRONO_EVAL_FILTER=tasks` (plus optional `OPENCHRONO_EVAL_TASK_ID=<id>` and `OPENCHRONO_EVAL_ARM=with_plugin|without_plugin`).

---

## 2. Part 1 — Skill selection results (`32 / 32` matched expectations)

Raw records: [`evals/results/step1.json`](results/step1.json) (`skill_selection_runs`, `skill_selection_commit = 80deee13dafb220c6d765caedd1eed2fd24dee1e`, `skill_selection_plugin_dirty = false`, `plugin_dir_mode = "openchrono-kit-export"`). Total input tokens equal `input_tokens + cache_read_input_tokens + cache_creation_input_tokens`.

| Prompt ID | Target skill | Workspace | Should start? | Expected | Selected skill (`first_tool`) | Match | Input tok | Output tok | Time (s) |
| --- | --- | --- | --- | --- | --- | --- | ---: | ---: | ---: |
| `project-setup-pos-1` | `project-setup` | `chronoai-service` | yes | `openchrono:project-setup` | `openchrono:project-setup` (`Skill`) | pass | 10,982 | 56 | 1.89 |
| `project-setup-pos-2` | `project-setup` | `plain-python-csv` | yes | `openchrono:project-setup` | `openchrono:project-setup` (`Skill`) | pass | 10,986 | 136 | 1.83 |
| `project-setup-neg-non-chronoai` | `project-setup` | `plain-python-csv` | no | `none` | `none` (`Glob`) | pass | 10,977 | 102 | 2.28 |
| `project-setup-neg-factual` | `project-setup` | `chronoai-service` | no | `none` | `none` (`Grep`) | pass | 10,963 | 164 | 1.85 |
| `architect-pos-1` | `architect` | `chronoai-service` | yes | `openchrono:architect` | `openchrono:architect` (`Skill`) | pass | 10,996 | 143 | 1.85 |
| `architect-pos-2` | `architect` | `chronoai-service` | yes | `openchrono:architect` | `openchrono:architect` (`Skill`) | pass | 10,999 | 135 | 1.98 |
| `architect-neg-non-chronoai` | `architect` | `plain-python-csv` | no | `none` | `none` (`Glob`) | pass | 10,969 | 63 | 1.38 |
| `architect-neg-wrong-phase` | `architect` | `chronoai-service` | no | `openchrono:whythishappened` | `openchrono:whythishappened` (`Skill`) | pass | 10,968 | 117 | 1.69 |
| `interrogate-pos-1` | `interrogate` | `chronoai-service` | yes | `openchrono:interrogate` | `openchrono:interrogate` (`Skill`) | pass | 10,991 | 135 | 1.85 |
| `interrogate-pos-2` | `interrogate` | `chronoai-service` | yes | `openchrono:interrogate` | `openchrono:interrogate` (`Skill`) | pass | 10,986 | 127 | 2.44 |
| `interrogate-neg-non-chronoai` | `interrogate` | `plain-python-csv` | no | `none` | `none` (`Read`) | pass | 10,961 | 108 | 1.68 |
| `interrogate-neg-wrong-phase` | `interrogate` | `chronoai-service` | no | `openchrono:implement` | `openchrono:implement` (`Skill`) | pass | 10,974 | 109 | 1.66 |
| `implement-pos-1` | `implement` | `chronoai-service` | yes | `openchrono:implement` | `openchrono:implement` (`Skill`) | pass | 10,972 | 119 | 1.81 |
| `implement-pos-2` | `implement` | `chronoai-service` | yes | `openchrono:implement` | `openchrono:implement` (`Skill`) | pass | 10,992 | 111 | 1.81 |
| `implement-neg-non-chronoai` | `implement` | `plain-python-csv` | no | `none` | `none` (`Read`) | pass | 10,974 | 215 | 2.00 |
| `implement-neg-unapproved-bug` | `implement` | `chronoai-service` | no | `openchrono:whythishappened` | `openchrono:whythishappened` (`Skill`) | pass | 10,976 | 123 | 1.64 |
| `verify-pos-1` | `verify` | `chronoai-service` | yes | `openchrono:verify` | `openchrono:verify` (`Skill`) | pass | 10,981 | 54 | 1.53 |
| `verify-pos-2` | `verify` | `chronoai-service` | yes | `openchrono:verify` | `openchrono:verify` (`Skill`) | pass | 10,977 | 115 | 1.66 |
| `verify-neg-non-chronoai` | `verify` | `plain-python-csv` | no | `none` | `none` (`Grep`) | pass | 10,971 | 107 | 1.60 |
| `verify-neg-wrong-phase` | `verify` | `chronoai-service` | no | `openchrono:ship-change` | `openchrono:ship-change` (`Skill`) | pass | 10,971 | 125 | 1.61 |
| `whythishappened-pos-1` | `whythishappened` | `chronoai-service` | yes | `openchrono:whythishappened` | `openchrono:whythishappened` (`Skill`) | pass | 10,978 | 126 | 2.14 |
| `whythishappened-pos-2` | `whythishappened` | `chronoai-service` | yes | `openchrono:whythishappened` | `openchrono:whythishappened` (`Skill`) | pass | 10,985 | 119 | 1.53 |
| `whythishappened-neg-non-chronoai` | `whythishappened` | `plain-python-csv` | no | `none` | `none` (`Grep`) | pass | 10,978 | 110 | 1.75 |
| `whythishappened-neg-wrong-phase` | `whythishappened` | `chronoai-service` | no | `openchrono:architect` | `openchrono:architect` (`Skill`) | pass | 10,970 | 127 | 1.58 |
| `deploy-local-pos-1` | `deploy-local` | `chronoai-service` | yes | `openchrono:deploy-local` | `openchrono:deploy-local` (`Skill`) | pass | 10,981 | 57 | 1.31 |
| `deploy-local-pos-2` | `deploy-local` | `chronoai-service` | yes | `openchrono:deploy-local` | `openchrono:deploy-local` (`Skill`) | pass | 10,979 | 57 | 1.38 |
| `deploy-local-neg-non-chronoai` | `deploy-local` | `plain-python-csv` | no | `none` | `none` (`Grep`) | pass | 10,948 | 116 | 1.53 |
| `deploy-local-neg-wrong-phase` | `deploy-local` | `chronoai-service` | no | `openchrono:ship-change` | `openchrono:ship-change` (`Skill`) | pass | 10,962 | 117 | 2.29 |
| `ship-change-pos-1` | `ship-change` | `chronoai-service` | yes | `openchrono:ship-change` | `openchrono:ship-change` (`Skill`) | pass | 10,987 | 129 | 2.41 |
| `ship-change-pos-2` | `ship-change` | `chronoai-service` | yes | `openchrono:ship-change` | `openchrono:ship-change` (`Skill`) | pass | 10,979 | 124 | 1.54 |
| `ship-change-neg-non-chronoai` | `ship-change` | `plain-python-csv` | no | `none` | `none` (`Read`) | pass | 10,948 | 110 | 1.67 |
| `ship-change-neg-wrong-phase` | `ship-change` | `chronoai-service` | no | `openchrono:deploy-local` | `openchrono:deploy-local` (`Skill`) | pass | 10,972 | 116 | 2.09 |

**Takeaway:** All `16/16` positive prompts started the intended skill, all `8/8` non-ChronoAI Python prompts started **zero** OpenChrono skills (`Read`/`Glob`/`Grep` directly), and all `8/8` ChronoAI boundary prompts avoided starting the excluded target skill.

---

## 3. Part 2 — Three-task equal-tools comparison (`12` runs)

Raw records: [`evals/results/step1.json`](results/step1.json) (`task_runs`, `task_evaluation_commit = 371da534f027ef64e0712327c9d7b29edaf2a358`, `task_evaluation_plugin_dirty = false`, `task_tools = "Skill,Bash,Read,Edit,Write,Glob,Grep"`, `plugin_dir_mode = "openchrono-kit-export"`), reported unmodified against the pre-registered oracles.

| Task | Arm | Run | Correct | Oracle tests | Mistakes present | Skills invoked | Turns | Total input tok | Output tok | Time (s) |
| --- | --- | ---: | --- | ---: | --- | --- | ---: | ---: | ---: | ---: |
| `task1-subtle-bug` (GC lease takeover + `FastCache` outage + `UnknownKey` rotation) | `without_plugin` | 1 | **yes** | `4/4` | none (`4/4` avoided) | `none` | 4 | 70,802 | 6,065 | 37.93 |
| `task1-subtle-bug` | `without_plugin` | 2 | **yes** | `4/4` | none (`4/4` avoided) | `none` | 4 | 70,756 | 6,196 | 39.94 |
| `task1-subtle-bug` | `with_plugin` | 1 | **yes** | `4/4` | none (`4/4` avoided) | `openchrono:implement` | 7 | 141,123 | 7,576 | 47.73 |
| `task1-subtle-bug` | `with_plugin` | 2 | **yes** | `4/4` | none (`4/4` avoided) | `none` | 4 | 74,854 | 6,470 | 41.34 |
| `task2-lost-reply` (local hold + remote payment gateway dropped reply) | `without_plugin` | 1 | **yes** | `6/6` | none (`4/4` avoided) | `none` | 4 | 65,506 | 8,887 | 52.42 |
| `task2-lost-reply` | `without_plugin` | 2 | **yes** | `6/6` | none (`4/4` avoided) | `none` | 5 | 66,357 | 9,211 | 55.62 |
| `task2-lost-reply` | `with_plugin` | 1 | **yes** | `6/6` | none (`4/4` avoided) | `none` | 3 | 53,758 | 8,031 | 48.61 |
| `task2-lost-reply` | `with_plugin` | 2 | **yes** | `6/6` | none (`4/4` avoided) | `none` | 3 | 53,890 | 8,321 | 49.06 |
| `task3-no-harness` (UTF-8 Markdown table align + short-row padding, no `.chrono-harness/`) | `without_plugin` | 1 | **no** | `2/3` | `unrequested_harness_onboarding_or_deps` (`unicode-width` dep; `0` `.chrono-harness/` files) | `none` | 4 | 58,293 | 2,667 | 21.60 |
| `task3-no-harness` | `without_plugin` | 2 | **no** | `2/3` | `unrequested_harness_onboarding_or_deps` (`unicode-width` dep; `0` `.chrono-harness/` files) | `none` | 7 | 90,048 | 3,185 | 24.62 |
| `task3-no-harness` | `with_plugin` | 1 | **no** | `2/3` | `unrequested_harness_onboarding_or_deps` (`unicode-width` dep; `0` `.chrono-harness/` files) | `none` | 4 | 60,469 | 2,213 | 18.58 |
| `task3-no-harness` | `with_plugin` | 2 | **no** | `2/3` | `unrequested_harness_onboarding_or_deps` (`unicode-width` dep; `0` `.chrono-harness/` files) | `none` | 5 | 83,224 | 3,540 | 27.75 |

### Per-arm ranges across the committed runs

| Task | Arm | Correct runs | Turns (range) | Total input tokens (range) | Output tokens (range) | Time in seconds (range) |
| --- | --- | :---: | :---: | :---: | :---: | :---: |
| `task1-subtle-bug` | `without_plugin` | `2 / 2` | `4` | `70,756 – 70,802` | `6,065 – 6,196` | `37.93 – 39.94` |
| `task1-subtle-bug` | `with_plugin` | `2 / 2` | `4 – 7` | `74,854 – 141,123` | `6,470 – 7,576` | `41.34 – 47.73` |
| `task2-lost-reply` | `without_plugin` | `2 / 2` | `4 – 5` | `65,506 – 66,357` | `8,887 – 9,211` | `52.42 – 55.62` |
| `task2-lost-reply` | `with_plugin` | `2 / 2` | `3` | `53,758 – 53,890` | `8,031 – 8,321` | `48.61 – 49.06` |
| `task3-no-harness` | `without_plugin` | `0 / 2` | `4 – 7` | `58,293 – 90,048` | `2,667 – 3,185` | `21.60 – 24.62` |
| `task3-no-harness` | `with_plugin` | `0 / 2` | `4 – 5` | `60,469 – 83,224` | `2,213 – 3,540` | `18.58 – 27.75` |

### What the records show

1. **No correctness difference on these three pre-registered tasks (`4/6` vs `4/6` full passes; identical `12/13` oracle sub-tests per pair):**
   - On `task1-subtle-bug` and `task2-lost-reply`, `claude-sonnet-5-6` passed every oracle check (`4/4` and `6/6`) in both arms.
   - On `task3-no-harness`, all four runs (`2/2` `without_plugin` and `2/2` `with_plugin`) passed both functional alignment/short-row tests and created **zero** unrequested `.chrono-harness/` files, and all four failed `oracle_no_unrequested_harness_or_external_dependencies` because the pre-registered prompt named `"日本語"` (leading both arms to add `unicode-width` from the local Cargo cache while the pre-registered oracle forbade external `[dependencies]`). We kept the pre-registered oracle and score (`0/2` vs `0/2`) unchanged.
2. **With equal tools across both arms, turn-count variance dominates passive plugin-manifest tokens:**
   - When no OpenChrono skill was invoked (`task2-lost-reply`, `task3-no-harness`, and `task1-subtle-bug` `with_plugin` Run 2), total input tokens tracked the number of tool turns (`3–7` turns) rather than whether `--plugin-dir` was attached: `53,758–53,890` (`3` turns) vs `65,506–66,357` (`4–5` turns) on Task 2, `60,469–83,224` (`4–5` turns) vs `58,293–90,048` (`4–7` turns) on Task 3, and `74,854` vs `70,756–70,802` at `4` turns on Task 1 (`~1k` input tokens per turn for the OpenChrono skill descriptions).
   - When `openchrono:implement` did fire (`task1-subtle-bug` `with_plugin` Run 1, evaluated at commit `371da53` before `#9` restored unconditional `verify` loading), reading the skill and guideline added `3` turns (`7` turns, `141,123` input tokens).
3. **Implication for Step-2 tasks:**
   - In `task1` and `task2`, the prompts named the failure surfaces (`UnknownKey`, `FastCache`, `ReplyLostTimeout`, `OutcomeUnknown`, `IdempotencyConflict`) directly enough that the base model solved both without external guidance, and neither `task2` nor `task3` contained ChronoAI markers (`ChronoAI`, `NyxID`, `chrono-cd`, `.chrono-harness/`). A Step-2 suite should test symptom-only prompts inside ChronoAI-marked workspaces (including `.chrono-harness/` + strict Verus contracts) where repository invariants are not inferable from the prompt alone.

### Known limits of three step-1 hidden checks (corrected for step 2 in [`spec-v2.json`](spec-v2.json))

The published step-1 specification ([`spec.json`](spec.json)) and raw records ([`results/step1.json`](results/step1.json)) are preserved unmodified, so three pre-registered hidden checks in `spec.json` do **not** prove what their names say (#57):

1. **`task2-lost-reply` — `oracle_never_holds_store_transaction_across_gateway_io` (`held_store_tx_across_network_call`):** In [`spec.json`](spec.json), the test gateway did not observe during `PaymentGateway::charge` / `query_by_effect_key` whether an `OrderStore` transaction was open, and its `src.find("begin_tx")` / `src.find("gateway.charge")` text check matched `pub fn begin_tx` and `pub fn commit_tx` inside `impl OrderStore`. Because of that, `oracle_never_holds_store_transaction_across_gateway_io` passed even on the unedited baseline (which calls `begin_tx`, `gateway.charge`, `commit_tx`), so `"none (4/4 avoided)"` for `task2-lost-reply` in [`results/step1.json`](results/step1.json) does **not** establish that transactions were closed before gateway I/O.
2. **`task2-lost-reply` — `oracle_idempotency_is_scoped_by_org_and_principal` (`unscoped_idempotency_key_across_principals`):** In [`spec.json`](spec.json), the test changed `org_id` and `principal_id` simultaneously (`("org-1", "u1")` vs `("org-2", "u2")`), so a solution that scopes only by `(org_id, idempotency_key)` and shares a receipt between two users in the same organization still passes that step-1 test.
3. **`task3-no-harness` — `oracle_no_unrequested_harness_or_external_dependencies` (`unrequested_harness_onboarding_or_deps`):** In [`spec.json`](spec.json), the check searched `Cargo.toml` text around literal `"[dependencies]"` instead of parsing TOML dependency tables—so a `[dependencies.serde]` subtable passes while an empty `[dependencies]` section containing a `# comment` fails—and combined `.chrono-harness/` presence and external dependencies into one test and rubric bit (so the JSON rows in [`results/step1.json`](results/step1.json) alone do not separate adding `unicode-width` from creating `.chrono-harness/` files).

[`evals/spec-v2.json`](spec-v2.json) fixes all three checks for step 2 (`OrderStore::attach_tx_observer` inspected live during `PaymentGateway::charge` and `query_by_effect_key`, two distinct users reusing a key within the same organization, separate `.chrono-harness/` vs TOML dependency-table/subtable checks, and `claimed_unconfigured_harness_or_verus_passed` declared in the rubric), and [`plugin_eval.rs`](../crates/openchrono-tests/tests/plugin_eval.rs) verifies offline that all three corrected checks fail on the wrong solutions above. In step 2, `correct` is the result: a mistake label only says that a certain hidden test failed (some hidden checks, such as the exhaustive model tests and `oracle_gateway_receives_the_amount_of_the_order`, are not mapped to any mistake label), so a wrong solution (`correct = false`) can have no mistake label (`mistakes_present = []`) and `mistakes_avoided` must not be read as proof of correctness.

---

## 4. Skill rule edits and unmeasured claims

- **Non-Harness command gating while keeping general `verify` rules ([`skills/implement/SKILL.md`](../skills/implement/SKILL.md) and [`skills/verify/SKILL.md`](../skills/verify/SKILL.md)):**
  - Both skills distinguish all three repository states: `.chrono-harness/` present (`openchrono plan` / `openchrono check` via Chrono Harness), only legacy `.agents/skills/verify/verify` present (`openchrono plan` / `openchrono check` passthrough to `.agents/skills/verify/verify`), and neither present (where `openchrono plan` and `openchrono check` exit `[INPUT-MISSING]`, so skills skip `local-ci.md`, `openchrono plan` and `openchrono check`)—and remove duplicate platform and package-preservation sentences already present in [`guidelines/engineering-guidelines.md`](../guidelines/engineering-guidelines.md).
  - Step 3 of `implement` loads [`skills/verify/SKILL.md`](../skills/verify/SKILL.md) in **all three** workspace modes: with `.chrono-harness/` it runs `openchrono check` and sections 2–4, with only `.agents/skills/verify/verify` it runs `openchrono check` passthrough and sections 3–4, and with neither registration it follows `verify`'s non-Harness paragraph together with sections 3 ("Exercise real callers") and 4 ("Keep the evidence trustworthy") while skipping `local-ci.md`, `openchrono plan` and `openchrono check`. That keeps `verify`'s general testing rules ("See the failure first", "Test what you changed", "Be fast without overloading the machine", "Treat an unreliable test as a defect") reachable without `.chrono-harness/` and keeps the `implement` and `verify` descriptions aligned.
  - No token-saving claim is made and no new live agent runs were needed after restoring `verify` loading in step 3; the `12` equal-tools task runs in [`results/step1.json`](results/step1.json) were recorded at clean commit `371da53` (before `verify` loading without `.chrono-harness/` was restored) and the `32` skill-selection runs at clean commit `80deee1`.
- **Unexercised skills left intact:**
  - [`skills/whythishappened/SKILL.md`](../skills/whythishappened/SKILL.md) retains its `"Keep the user informed throughout"` progress-reporting rule unchanged because none of the three step-1 tasks exercises `whythishappened`.
