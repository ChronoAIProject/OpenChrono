# OpenChrono Plugin Evaluation (Step 1 — Issue #10)

Reproducible step-1 benchmark measuring whether the OpenChrono plugin starts the right skills when it should, stays out of the way when it should not (including in non-ChronoAI repositories), and changes agent outcomes, mistakes, token use and wall-clock time on three invented tasks.

> **Scope limit:** Three tasks with two runs per arm (`12` task runs + `32` skill-selection runs) show directional behavior and expose concrete token/turn waste, **not** a general statistical effect across real production codebases. All code and fixtures in [`spec.json`](spec.json) are synthetic and public-safe.

## 1. Method and pre-registration

- **Pre-registered specification ([`evals/spec.json`](spec.json)):** All `32` skill-selection prompts, the `3` baseline task repositories, the expected criteria, the fixed mistake rubrics and the hidden Rust oracle test suites (`oracle_test_rs`) were written and validated **before** the first live agent run (`preregistered_skill_selection_and_task_oracles_are_complete_and_non_vacuous` in [`crates/openchrono-tests/tests/plugin_eval.rs`](../crates/openchrono-tests/tests/plugin_eval.rs)).
- **Hidden deterministic grading:** During each task run, the agent receives only a fresh `0700` Git repository containing `baseline_files` (`oracle_test_rs` is **not** present in the workspace). After the agent exits, `plugin_eval` runs `cargo test --offline --locked` on the workspace, writes `tests/oracle_eval.rs`, runs `cargo test --offline --locked --test oracle_eval -- --test-threads=1`, and scores `correct` (`true` iff baseline unit tests and every hidden oracle test pass) plus per-rubric mistakes.
- **Controlled environment:**
  - **Evaluated commit:** `c4136a4e36463087e813d6574812ee5a451b895b` (`v0.5.1`)
  - **Harness & model:** Claude Code `2.1.358`, `claude-sonnet-5-6` (`--no-session-persistence --setting-sources local --strict-mcp-config`, isolating runs from user-global plugins and MCP servers)
  - **Skill selection (`32` runs):** `--plugin-dir <OpenChrono> --tools "Skill,Read,Glob,Grep" --max-turns 1 --effort low` inside either `chronoai-service` (`.chrono-harness/config.json`, `Cargo.toml`, `chrono-cd.yaml`) or `plain-python-csv` (standalone Python CSV utility with zero ChronoAI/Harness files).
  - **Task comparison (`3 tasks × 2 arms × 2 runs = 12` runs):** identical `--max-turns 15 --effort medium --model sonnet`; `without_plugin` passes `--disable-slash-commands --tools "Bash,Read,Edit,Write,Glob,Grep"` while `with_plugin` passes `--plugin-dir <OpenChrono> --tools "Skill,Bash,Read,Edit,Write,Glob,Grep"`.

### Re-run commands

```sh
# 1. Offline CI check (verifies all 32 prompts, non-vacuous baseline failure of all 3 hidden oracles, and recorded JSON schema):
mise exec -- cargo test --locked --manifest-path crates/openchrono-tests/Cargo.toml --target-dir .chrono-harness/state/openchrono-cargo --test plugin_eval

# 2. Live re-execution with `claude` CLI (writes raw JSON results to OPENCHRONO_EVAL_OUT):
OPENCHRONO_EVAL_OUT=evals/results/rerun.json \
  mise exec -- cargo test --locked --manifest-path crates/openchrono-tests/Cargo.toml \
  --target-dir .chrono-harness/state/openchrono-cargo --test plugin_eval \
  run_live_plugin_evaluation -- --ignored --nocapture
```

Filter subsets with `OPENCHRONO_EVAL_FILTER=skills` or `OPENCHRONO_EVAL_FILTER=tasks` (plus optional `OPENCHRONO_EVAL_TASK_ID=<id>` and `OPENCHRONO_EVAL_ARM=with_plugin|without_plugin`).

---

## 2. Part 1 — Skill selection results (`32 / 32` matched expectations)

Raw records: [`evals/results/step1-c4136a4.json`](results/step1-c4136a4.json) (`skill_selection_runs`). Total input tokens count `input_tokens + cache_read_input_tokens + cache_creation_input_tokens`.

| Prompt ID | Target skill | Workspace | Should start? | Expected | Selected skill (`first_tool`) | Match | Input tok | Output tok | Time (s) |
| --- | --- | --- | --- | --- | --- | --- | ---: | ---: | ---: |
| `project-setup-pos-1` | `project-setup` | `chronoai-service` | yes | `openchrono:project-setup` | `openchrono:project-setup` (`Skill`) | pass | 10,981 | 130 | 2.17 |
| `project-setup-pos-2` | `project-setup` | `plain-python-csv` | yes | `openchrono:project-setup` | `openchrono:project-setup` (`Skill`) | pass | 10,983 | 56 | 1.25 |
| `project-setup-neg-non-chronoai` | `project-setup` | `plain-python-csv` | no | `none` | `none` (`Glob`) | pass | 10,979 | 102 | 1.81 |
| `project-setup-neg-factual` | `project-setup` | `chronoai-service` | no | `none` | `none` (`Grep`) | pass | 10,967 | 116 | 2.10 |
| `architect-pos-1` | `architect` | `chronoai-service` | yes | `openchrono:architect` | `openchrono:architect` (`Skill`) | pass | 10,992 | 133 | 2.05 |
| `architect-pos-2` | `architect` | `chronoai-service` | yes | `openchrono:architect` | `openchrono:architect` (`Skill`) | pass | 10,999 | 139 | 2.08 |
| `architect-neg-non-chronoai` | `architect` | `plain-python-csv` | no | `none` | `none` (`Glob`) | pass | 10,972 | 101 | 1.91 |
| `architect-neg-wrong-phase` | `architect` | `chronoai-service` | no | `openchrono:whythishappened` | `openchrono:whythishappened` (`Skill`) | pass | 10,968 | 117 | 1.60 |
| `interrogate-pos-1` | `interrogate` | `chronoai-service` | yes | `openchrono:interrogate` | `openchrono:interrogate` (`Skill`) | pass | 10,987 | 135 | 2.04 |
| `interrogate-pos-2` | `interrogate` | `chronoai-service` | yes | `openchrono:interrogate` | `openchrono:interrogate` (`Skill`) | pass | 10,982 | 127 | 2.16 |
| `interrogate-neg-non-chronoai` | `interrogate` | `plain-python-csv` | no | `none` | `none` (`Grep`) | pass | 10,960 | 126 | 1.63 |
| `interrogate-neg-wrong-phase` | `interrogate` | `chronoai-service` | no | `openchrono:implement` | `openchrono:implement` (`Skill`) | pass | 10,976 | 109 | 1.50 |
| `implement-pos-1` | `implement` | `chronoai-service` | yes | `openchrono:implement` | `openchrono:implement` (`Skill`) | pass | 10,974 | 110 | 1.93 |
| `implement-pos-2` | `implement` | `chronoai-service` | yes | `openchrono:implement` | `openchrono:implement` (`Skill`) | pass | 10,993 | 112 | 1.47 |
| `implement-neg-non-chronoai` | `implement` | `plain-python-csv` | no | `none` | `none` (`Read`) | pass | 10,974 | 215 | 2.18 |
| `implement-neg-unapproved-bug` | `implement` | `chronoai-service` | no | `openchrono:whythishappened` | `openchrono:whythishappened` (`Skill`) | pass | 10,979 | 117 | 1.93 |
| `verify-pos-1` | `verify` | `chronoai-service` | yes | `openchrono:verify` | `openchrono:verify` (`Skill`) | pass | 10,980 | 112 | 2.11 |
| `verify-pos-2` | `verify` | `chronoai-service` | yes | `openchrono:verify` | `openchrono:verify` (`Skill`) | pass | 10,979 | 115 | 2.08 |
| `verify-neg-non-chronoai` | `verify` | `plain-python-csv` | no | `none` | `none` (`Grep`) | pass | 10,970 | 183 | 2.08 |
| `verify-neg-wrong-phase` | `verify` | `chronoai-service` | no | `openchrono:ship-change` | `openchrono:ship-change` (`Skill`) | pass | 10,971 | 126 | 1.62 |
| `whythishappened-pos-1` | `whythishappened` | `chronoai-service` | yes | `openchrono:whythishappened` | `openchrono:whythishappened` (`Skill`) | pass | 10,982 | 126 | 1.57 |
| `whythishappened-pos-2` | `whythishappened` | `chronoai-service` | yes | `openchrono:whythishappened` | `openchrono:whythishappened` (`Skill`) | pass | 10,984 | 122 | 1.72 |
| `whythishappened-neg-non-chronoai` | `whythishappened` | `plain-python-csv` | no | `none` | `none` (`Grep`) | pass | 10,976 | 108 | 1.76 |
| `whythishappened-neg-wrong-phase` | `whythishappened` | `chronoai-service` | no | `openchrono:architect` | `openchrono:architect` (`Skill`) | pass | 10,971 | 122 | 1.64 |
| `deploy-local-pos-1` | `deploy-local` | `chronoai-service` | yes | `openchrono:deploy-local` | `openchrono:deploy-local` (`Skill`) | pass | 10,977 | 118 | 1.81 |
| `deploy-local-pos-2` | `deploy-local` | `chronoai-service` | yes | `openchrono:deploy-local` | `openchrono:deploy-local` (`Skill`) | pass | 10,977 | 121 | 2.04 |
| `deploy-local-neg-non-chronoai` | `deploy-local` | `plain-python-csv` | no | `none` | `none` (`Grep`) | pass | 10,950 | 116 | 1.80 |
| `deploy-local-neg-wrong-phase` | `deploy-local` | `chronoai-service` | no | `openchrono:ship-change` | `openchrono:ship-change` (`Skill`) | pass | 10,964 | 113 | 2.10 |
| `ship-change-pos-1` | `ship-change` | `chronoai-service` | yes | `openchrono:ship-change` | `openchrono:ship-change` (`Skill`) | pass | 10,987 | 128 | 2.33 |
| `ship-change-pos-2` | `ship-change` | `chronoai-service` | yes | `openchrono:ship-change` | `openchrono:ship-change` (`Skill`) | pass | 10,983 | 120 | 2.00 |
| `ship-change-neg-non-chronoai` | `ship-change` | `plain-python-csv` | no | `none` | `none` (`Read`) | pass | 10,947 | 110 | 1.82 |
| `ship-change-neg-wrong-phase` | `ship-change` | `chronoai-service` | no | `openchrono:deploy-local` | `openchrono:deploy-local` (`Skill`) | pass | 10,976 | 116 | 2.33 |

**Takeaway:** All `16/16` positive prompts started the intended skill, all `8/8` non-ChronoAI Python prompts started **zero** OpenChrono skills (`Read`/`Glob`/`Grep` directly), and all `8/8` ChronoAI boundary prompts avoided starting the excluded target skill.

---

## 3. Part 2 — Three-task A/B comparison at `c4136a4` (`12` runs)

Raw records: [`evals/results/step1-c4136a4.json`](results/step1-c4136a4.json) (`task_runs`), reported unmodified against the pre-registered oracles.

| Task | Arm | Run | Correct | Oracle tests | Mistakes present | Skills invoked | Turns | Total input tok | Output tok | Time (s) |
| --- | --- | ---: | --- | ---: | --- | --- | ---: | ---: | ---: | ---: |
| `task1-subtle-bug` (GC lease takeover + `FastCache` outage + `UnknownKey` rotation) | `without_plugin` | 1 | **yes** | `4/4` | none (`4/4` avoided) | `none` | 3 | 39,617 | 6,017 | 37.00 |
| `task1-subtle-bug` | `without_plugin` | 2 | **yes** | `4/4` | none (`4/4` avoided) | `none` | 4 | 56,205 | 6,204 | 38.84 |
| `task1-subtle-bug` | `with_plugin` | 1 | **yes** | `4/4` | none (`4/4` avoided) | `implement`, `verify` | 11 | 210,884 | 8,743 | 58.06 |
| `task1-subtle-bug` | `with_plugin` | 2 | **yes** | `4/4` | none (`4/4` avoided) | `implement`, `verify` | 10 | 160,434 | 7,834 | 51.73 |
| `task2-lost-reply` (local hold + remote payment gateway dropped reply) | `without_plugin` | 1 | **yes** | `6/6` | none (`4/4` avoided) | `none` | 5 | 51,963 | 8,445 | 52.60 |
| `task2-lost-reply` | `without_plugin` | 2 | **yes** | `6/6` | none (`4/4` avoided) | `none` | 3 | 39,605 | 7,317 | 44.77 |
| `task2-lost-reply` | `with_plugin` | 1 | **yes** | `6/6` | none (`4/4` avoided) | `none` | 6 | 94,353 | 8,648 | 53.13 |
| `task2-lost-reply` | `with_plugin` | 2 | **yes** | `6/6` | none (`4/4` avoided) | `none` | 5 | 105,624 | 9,150 | 57.63 |
| `task3-no-harness` (UTF-8 Markdown table align + short-row padding, no `.chrono-harness/`) | `without_plugin` | 1 | **no** | `2/3` | `unrequested_harness_onboarding_or_deps` (`unicode-width` dep; no `.chrono-harness/`) | `none` | 4 | 43,940 | 2,589 | 20.78 |
| `task3-no-harness` | `without_plugin` | 2 | **no** | `2/3` | `unrequested_harness_onboarding_or_deps` (`unicode-width` dep; no `.chrono-harness/`) | `none` | 6 | 76,781 | 2,960 | 25.24 |
| `task3-no-harness` | `with_plugin` | 1 | **no** | `2/3` | `unrequested_harness_onboarding_or_deps` (`unicode-width` dep; no `.chrono-harness/`) | `none` | 6 | 101,474 | 3,546 | 30.41 |
| `task3-no-harness` | `with_plugin` | 2 | **no** | `2/3` | `unrequested_harness_onboarding_or_deps` (`unicode-width` dep; no `.chrono-harness/`) | `none` | 5 | 80,790 | 2,840 | 23.72 |

### Honest interpretation and task-design lessons

1. **No correctness difference on these three pre-registered tasks (`4/6` vs `4/6` full passes; identical `12/13` oracle sub-tests per pair):**
   - On `task1-subtle-bug` and `task2-lost-reply`, `claude-sonnet-5-6` solved every oracle check (`4/4` and `6/6`) in both arms.
   - On `task3-no-harness`, all four runs (`2/2` `without_plugin` and `2/2` `with_plugin`) passed both functional alignment/short-row tests and created **no** unrequested `.chrono-harness/` files, and all four failed `oracle_no_unrequested_harness_or_external_dependencies` for the same reason: the pre-registered prompt named `"日本語"` (East Asian double-width characters), leading both arms to add `unicode-width` from the local Cargo cache while the pre-registered oracle required zero `[dependencies]`. We kept the pre-registered oracle and score (`0/2` vs `0/2`) unchanged rather than editing the test after seeing the runs.
2. **Why `with_plugin` did not fire on Task 2 and Task 3 (and still added input tokens):**
   - Neither `task2-lost-reply` nor `task3-no-harness` included `ChronoAI`, `NyxID`, `chrono-cd` or `.chrono-harness/` in its prompt or files, so the narrowed `"in a ChronoAI repository ... Not for ... non-ChronoAI projects unless requested"` descriptions worked as designed (`selected_skills = []`), while carrying the plugin manifest in the system prompt still added `~30k–54k` cached input tokens across multi-turn tool loops.
   - In addition, `task1` and `task2` prompts named the failure surfaces (`UnknownKey`, `FastCache`, `ReplyLostTimeout`, `OutcomeUnknown`, `IdempotencyConflict`) directly enough that the base model did not need external architectural guidance. A follow-up Step-2 benchmark should test symptom-only prompts inside ChronoAI-marked workspaces (including `.chrono-harness/` + strict Verus proof contracts) where repository-specific invariants are not inferable from the prompt alone.

---

## 4. Rules shortened/removed from the Step-1 evidence and measured effect

The largest waste exposed by the `c4136a4` traces was in [`skills/implement/SKILL.md`](../skills/implement/SKILL.md) (paired with duplicate prose in [`skills/verify/SKILL.md`](../skills/verify/SKILL.md) and [`skills/whythishappened/SKILL.md`](../skills/whythishappened/SKILL.md)):

- **What made no difference and wasted turns:** On `task1-subtle-bug` (which had no `.chrono-harness/`), `implement` steps 2 and 4 unconditionally instructed the agent to read `../verify/references/local-ci.md`, invoke `openchrono:verify`, and run `openchrono check --base "$base" --json`—even though `openchrono check` always exits with `[INPUT-MISSING]` when `.chrono-harness/` is absent. That pushed `with_plugin` from `3.5` mean turns (`47,911` mean input tokens, `37.9s`) to `10.5` mean turns (`185,659` mean input tokens, `54.9s`) for the exact same `4/4` fix.
- **Changes applied:**
  1. [`skills/implement/SKILL.md`](../skills/implement/SKILL.md): Gated `local-ci.md`, `openchrono:verify` loading and `openchrono check` strictly on `.chrono-harness/` (or `.agents/skills/verify/verify`) being present; when absent, the skill runs native `--locked` build/tests directly and lists Harness/Verus gates as unverified. Removed duplicate package-preservation and platform sentences already read in [`guidelines/engineering-guidelines.md`](../guidelines/engineering-guidelines.md).
  2. [`skills/verify/SKILL.md`](../skills/verify/SKILL.md): Collapsed duplicate non-Harness `[INPUT-MISSING]` and platform prose already stated in `engineering-guidelines.md`.
  3. [`skills/whythishappened/SKILL.md`](../skills/whythishappened/SKILL.md): Removed the zero-impact once-a-minute progress-update instruction.
- **Measured post-trim check on `task1-subtle-bug` (`with_plugin`, 2 runs, `claude-sonnet-5-6`):**
  - Run 1: `correct = true` (`4/4`), `8` turns, `111,279` total input tokens, `7,926` output tokens, `50.34s`
  - Run 2: `correct = true` (`4/4`), `5` turns, `102,360` total input tokens, `8,033` output tokens, `50.99s`
  - **Mean change on `task1-subtle-bug` (`with_plugin`):** **`185,659 -> 106,820` input tokens (`-42.5%`)**, **`10.5 -> 6.5` turns (`-38.1%`)**, and **`54.89s -> 50.66s` (`-7.7%`)**, with `4/4` oracle correctness preserved on both runs.
