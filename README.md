# OpenChrono

**English** · [简体中文](README.zh.md)

**OpenChrono** is ChronoAI's cross-platform agent engineering plugin and formally verified companion CLI (`openchrono`) for **Codex**, **Claude Code**, **Antigravity (`agy`)** and compatible plugin harnesses, built around **[Chrono Harness](https://github.com/chrono-harness/chrono-harness-main)**, ChronoAI's shared infrastructure (`NyxID`, `chrono-cd`) and ChronoAI's standard Rust/Verus/Web stack.

- **Repository scope**: Generic language-agnostic change-graph scheduling, worktree lifecycle, PR policies and receipt execution live upstream in **[Chrono Harness](https://github.com/chrono-harness/chrono-harness-main)**. `OpenChrono` layers ChronoAI-specific engineering conventions (`NyxID`, `chrono-cd`, Rust + strict Verus + Web architecture), the 8-skill agent plugin, and `openchrono` (`gates`, `logs`, `plan`, `check`, `verus`, `rehearse`, `kit`, `ci`, `frontend-scan`).
- **Supported platforms & languages**: `openchrono` is written entirely in Rust with decisions proved in strict Verus (`sh` is used solely for the three Chrono Harness tool-installation scripts `.chrono-harness/ci/bootstrap.sh`, `.chrono-harness/install-tools.sh` and `.chrono-harness/installer/fetch.sh`; zero Python or Node.js). Prebuilt binaries target **`linux-x86_64`** and **`macos-aarch64`** only; if `openchrono` is missing or run on an unsupported platform, skills report that gap and stop rather than treating unchecked gates as passed.

## What installing vs onboarding gives you

Installing the plugin does **not** by itself modify a client repository or turn on CI gates:

1. **Immediately after installing the plugin (zero repository changes):**
   - Your agent gains the 4 shared [guidelines](#shared-guidelines-guidelines) and 8 [lifecycle workflows](#lifecycle-workflows-skills).
   - In repositories with **only** the legacy `.agents/skills/verify/verify` driver, `openchrono plan` and `openchrono check` pass straight through to that verifier and return its result; in repositories with **neither** `.chrono-harness/` nor `.agents/skills/verify/verify`, `openchrono plan` and `openchrono check` stop cleanly (`[INPUT-MISSING]`). Skills work against your existing checkout, branches and native `--locked` build/test commands, report explicitly which Chrono Harness and Verus gates were not checked, and **never** start an unrequested onboarding.
2. **After onboarding a repository via [project-setup](skills/project-setup/SKILL.md) (explicit opt-in):**
   - **Chrono Harness CI & multi-agent governance** ([Chrono Harness](https://github.com/chrono-harness/chrono-harness-main)): committed `.chrono-harness/` `FILEMAP.json` and `projects.json` change-graph test selection, identical local and GitHub Actions execution with SHA-256 process receipts (`openchrono check`), clean-snapshot checks, two-step `contract_freeze` thawing, Rust production contract inventories (`rust-contracts`), strict Verus proofs (`openchrono verus`), `chrono-worktree` isolation and `chrono-pr` delivery.
   - **ChronoAI backend extension gates** ([sample setup](skills/verify/examples/chrono-harness-backend/README.md) · [Chrono Harness CI standard](guidelines/chrono-harness-ci.md#complete-backend-ci-gate-suite)): executed via `openchrono gates` (`crates/openchrono`, proved with strict Verus) to enforce internal and external crate dependency rules (`boundaries`, with `cargo-deny` / `cargo-semver-checks` opt-in via `external_checks`), `tree-sitter-verus` AST `verus-boundary` checks (`boundary-flow`), target-attributed Verus counterexample controls (`proof-controls`) and named unit mutants (`unit-mutants`).
   - **Server-enforced merge protection**: requires repository admin configuration (making `check` a required status check on the target branch and enabling GitHub **Allow auto-merge** if using Dependabot auto-merge).

### Using the guidelines alone (without Chrono Harness)

Repositories that cannot adopt the `.chrono-harness/` layout yet can use the plugin in guidelines-only mode (or link directly to [guidelines/engineering-guidelines.md](guidelines/engineering-guidelines.md) from their own `AGENTS.md` / `CLAUDE.md`). Agents read the 1-page core guideline plus only the topic section a task touches, run the repository's native `--locked` build and test commands, and list unconfigured Harness gates as unverified.

## Install the plugin and released CLI

| Agent Harness | Installation |
| --- | --- |
| **Codex** | `codex plugin marketplace add ChronoAIProject/OpenChrono` then `codex plugin add openchrono@openchrono` |
| **Claude Code** | `/plugin install openchrono --marketplace ChronoAIProject/OpenChrono` (or per-session `claude --plugin-dir /path/to/OpenChrono`) |
| **Antigravity (`agy`)** | `agy plugin install https://github.com/ChronoAIProject/OpenChrono` (or local `agy plugin install /path/to/OpenChrono`) |
| **Other plugin-capable harnesses** | Load `plugin.json` (`https://agent-plugins.org/schemas/1.0.0/plugin.schema.json`) from the repository root |

### Install a released version (`plugin-v0.5.7` / CLI `v0.5.7`)

1. **Pin a released plugin tag**: clone and check out the annotated plugin tag (`git clone --branch plugin-v0.5.7 --depth 1 https://github.com/ChronoAIProject/OpenChrono.git`, tagged on the commit that pins the `v0.5.7` CLI checksums), then point your harness at that local directory (`claude --plugin-dir ./OpenChrono`, `agy plugin install ./OpenChrono`) or export a reproducible standalone bundle (`mise exec -- openchrono kit export ./openchrono-plugin-v0.5.7.zip --root ./OpenChrono`).
2. **Pin the released `openchrono` binary via `mise`** (see [`skills/verify/examples/chrono-harness-backend/.config/mise/conf.d/openchrono.toml`](skills/verify/examples/chrono-harness-backend/.config/mise/conf.d/openchrono.toml) and [GitHub Releases](https://github.com/ChronoAIProject/OpenChrono/releases/tag/v0.5.7)):

   ```toml
   # .config/mise/conf.d/openchrono.toml
   [tools."http:openchrono"]
   version = "0.5.7"
   bin = "openchrono"
   [tools."http:openchrono".platforms]
   linux-x64 = { url = "https://github.com/ChronoAIProject/OpenChrono/releases/download/v0.5.7/openchrono-linux-x86_64", checksum = "sha256:eb9543e233b06b933bd5e28e1f8d68e277ac1b7e08b24ac7a229aa91830e3d9d" }
   macos-arm64 = { url = "https://github.com/ChronoAIProject/OpenChrono/releases/download/v0.5.7/openchrono-macos-aarch64", checksum = "sha256:8c5e597883ddacd0201edc5781a9976a21010a75900869fcd1b51e1014b2649f" }
   ```

   Then run `mise trust && mise install && mise exec -- openchrono --version`.

## Shared guidelines (`guidelines/`)

Skills load the 1-page core guideline first and pull only the owning section a task touches:

- [guidelines/engineering-guidelines.md](guidelines/engineering-guidelines.md) — One-page always-read core invariants, standalone non-Harness usage, and the topic-to-section routing & verification evidence table
- [guidelines/standard-patterns.md](guidelines/standard-patterns.md) — Single-owner implementation rules: NyxID auth, scheduled jobs, 4-layer idempotency, cross-system atomic operations, backpressure, multi-replica fencing, Redis/Valkey rules, 5-step migrations, live events and long-running work
- [guidelines/delivery-and-ops.md](guidelines/delivery-and-ops.md) — Branching & merge evidence, dependency admission, official ChronoAI package maturity & canonical pins, Dependabot upgrades, `chrono-cd` setup and side-by-side version rollouts
- [guidelines/chrono-harness-ci.md](guidelines/chrono-harness-ci.md) — Chrono Harness onboarding, crate & external dependency boundary rules, the 8-gate backend CI suite and `verus-boundary` mechanical I/O forms & scan limits

## Lifecycle workflows (`skills/`)

| Lifecycle phase | Skill | What it owns |
| --- | --- | --- |
| **1. Onboard** | [project-setup](skills/project-setup/SKILL.md) | Explicitly requested repository bootstrap or onboarding onto Chrono Harness, ChronoAI packages, Dependabot and `chrono-cd` |
| **2. Design** | [architect](skills/architect/SKILL.md) | Pre-code architecture specification for boundaries, auth, state/runtime selection, multi-replica coordination and migrations |
| **3. Review** | [interrogate](skills/interrogate/SKILL.md) | Read-only adversarial review of designs, diffs, dependency updates and security/privacy boundaries using counterexamples; [front-end architecture review](skills/interrogate/references/frontend-architecture.md) from counts of history and code (`openchrono frontend-scan`) |
| **4. Build** | [implement](skills/implement/SKILL.md) | Feature implementation, refactoring or user-approved bug repair in ChronoAI repositories, followed automatically by `verify` |
| **5. Verify** | [verify](skills/verify/SKILL.md) | Governed Chrono Harness local CI (`openchrono check`), strict Verus checks (`openchrono verus`) and real caller verification |
| **6. Debug** | [whythishappened](skills/whythishappened/SKILL.md) | Local reproduction, Harness receipt diagnosis or opted-in read-only `chrono-cd` log inspection (`openchrono logs`); explains root cause and asks before fixing |
| **7. Run locally** | [deploy-local](skills/deploy-local/SKILL.md) | Local app preview (`mise run app-dev`), 3-replica failover acceptance (`mise run app-dev check`) or local `chrono-cd` rehearsal (`openchrono rehearse`) |
| **8. Coordinate & ship** | [ship-change](skills/ship-change/SKILL.md) | Multi-agent `chrono-worktree` coordination, PR preparation, staging verification and `@sha256` digest promotion |

## Reference backend CI setup

See [skills/verify/examples/chrono-harness-backend](skills/verify/examples/chrono-harness-backend/README.md) for a two-crate Rust workspace wired to Chrono Harness, strict Verus and `openchrono gates` ([guidelines/chrono-harness-ci.md](guidelines/chrono-harness-ci.md)).

## Self-governance and validating this plugin repository

OpenChrono applies its own rules to this repository:

- `.chrono-harness/` is installed from [`chrono-harness-copier`](https://github.com/chrono-harness/chrono-harness-copier) (`.chrono-harness/template-answers.yml`, compatible with `copier update`) with root `CLAUDE.md` and `AGENTS.md` generated by `chrono-instructions` and extended via the project guide pointing to [guidelines/engineering-guidelines.md](guidelines/engineering-guidelines.md). `openchrono kit export` excludes root `AGENTS.md` and `CLAUDE.md` from exported plugin archives (while `.agents/`, `.claude/` and `.openchrono/` remain forbidden), and `.github/workflows/check.yml` runs Chrono Harness checks (`plugin.json` and marketplace manifests are protected under `contract_freeze`, and `crates/openchrono` passes strict Verus, `rust-contracts`, `rustfmt`, `clippy -D warnings`, `cargo-deny` and all `openchrono gates` self-checks).
- A GitHub ruleset on `main` requires pull requests, a passing `check` status run and merge commits (`--no-ff`), blocks force pushes and deletion, and enables auto-merge only for passing compatible Dependabot updates (single minor or patch updates of stable `>= 1.0` dependencies).
- Development happens in isolated `chrono-worktree` checkouts while keeping the main checkout clean on `main`.

```sh
mise trust && mise run harness-setup
mise exec -- cargo run --quiet --locked --manifest-path crates/openchrono/Cargo.toml --target-dir .chrono-harness/state/openchrono-cargo -- check --json
```
