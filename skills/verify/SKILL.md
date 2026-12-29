---
name: verify
description: Run Chrono Harness local CI via openchrono check, strict Verus proofs, backend extension gates and real caller verification. Use directly for verification requests or automatically at the end of implement; not for diagnosing root causes of mysterious bugs (use whythishappened) or deploying releases.
---

# Verify proofs, CI gates and caller behavior

Read [Engineering guidelines](../../guidelines/engineering-guidelines.md) first, then load [Chrono Harness CI](../../guidelines/chrono-harness-ci.md) only when `.chrono-harness/` or Verus/backend gates are in scope. Keep verification artifacts outside tracked source, use a dirty tree only for local diagnosis, and never create an unauthorized commit to satisfy a clean-snapshot gate. When a command below requires `openchrono` (repositories with `.chrono-harness/` or `.agents/skills/verify/verify`, or `openchrono gates` / `openchrono verus`) and `openchrono` is missing or run outside `linux-x86_64` / `macos-aarch64`, report that gap and stop instead of claiming an unchecked result passed; in repositories without those registrations, skip `openchrono` and run the native builds and tests directly.

## 1. Run local CI

- **Repositories with `.chrono-harness/`**: Follow [local CI execution](references/local-ci.md) and run `openchrono plan --json` then `openchrono check --json` (appending `--base "$base"` when comparing against a target commit, and omitting `--base` for a root commit without parents; prefix with `mise exec --` when `mise`-managed) from the repository root. Confirm all affected operations (including `rust-contracts`, strict `verus` and registered [openchrono gates](../../guidelines/chrono-harness-ci.md#complete-backend-ci-gate-suite)) produced passing SHA-256 `chrono-project-operation-result/v1` receipts; an empty selection exits `3` (`unverified`).
- **Repositories with only `.agents/skills/verify/verify`**: Follow the legacy passthrough row in [local CI execution](references/local-ci.md) and run `openchrono plan` then `openchrono check` (appending `--base "$base"` when comparing against a target commit, and omitting `--base` for a root commit without parents; prefix with `mise exec --` when `mise`-managed) from the repository root (`openchrono` forwards arguments, working directory, output and exit status unchanged to `.agents/skills/verify/verify`), and list Chrono Harness receipts, Verus contracts and `openchrono gates` as **not checked** unless that verifier runs them.
- **Repositories with neither `.chrono-harness/` nor `.agents/skills/verify/verify`**: Skip `local-ci.md`, `openchrono plan` and `openchrono check`, run the repository's native `--locked` build and test commands directly without starting [project-setup](../project-setup/SKILL.md), and list Chrono Harness receipts, Verus contracts and `openchrono gates` as **not checked**.

## 2. Author and challenge strict Verus proofs (Rust/Verus changes)

1. Attach `ensures` postconditions directly to the pure Rust production decision function covering acceptance, state delta, unchanged fields and explicit refusal on invalid inputs; keep external I/O in mechanical `// verus-boundary <sha256> <reason>` functions ([mechanical forms & scan limits](../../guidelines/chrono-harness-ci.md#mechanical-io-in-verus-boundary-functions-and-scan-limits)).
2. Iterate quickly with `openchrono verus` ([registered proof procedure](references/registered-proofs.md); see [remaining.rs](examples/verus/remaining.rs) and [reservation.rs](examples/verus/reservation.rs)), and confirm a `proof-controls` mutation on the target `function` fails the expected postcondition.

## 3. Exercise real callers

Collect the evidence required by the [evidence table](../../guidelines/engineering-guidelines.md#match-evidence-to-the-change) for each changed surface—including browser vs NyxID proxy parity and refusal cases, local 3-replica checks (`mise run app-dev check` via [deploy-local](../deploy-local/SKILL.md)) for auth/concurrency/cache/WS changes, and clicking through the full browser journey from start to final confirmation once with a fresh empty account (API-only tests never prove a UI step is reachable).

## 4. Keep the evidence trustworthy

- **Test what you changed.** Check that the test program, image or page under test is newer than the last edit and reports the tested commit. Commit before a long build and leave that tree alone until it ends.
- **See the failure first.** Run each new regression test on the old code and watch the intended assertion fail, then run it on the fix.
- **Be fast without overloading the machine.** Run independent parts at the same time, each with its own database, ports and build directory, and only as many as memory and disk carry. After an exhausted machine or database, repeat the failed parts alone before blaming the change.
- **Treat an unreliable test as a defect.** Record its name, assertion, run and suspected cause at the first sighting and investigate at the second. Set a failure aside as known only after seeing it on the unchanged target branch. Never remove the check to get past it.

Report the tested commit SHA, commands run, receipt or test counts, caller observations, and every unconfigured or hosted-only gate that was not checked locally.
