---
name: verify
description: Run Chrono Harness local CI via openchrono check, strict Verus proofs, backend extension gates and real caller verification. Use directly for verification requests or automatically at the end of implement; not for diagnosing root causes of mysterious bugs (use whythishappened) or deploying releases.
---

# Verify proofs, CI gates and caller behavior

Read [Engineering guidelines](../../guidelines/engineering-guidelines.md) first, then load [Chrono Harness CI](../../guidelines/chrono-harness-ci.md) only when `.chrono-harness/` or Verus/backend gates are in scope. Keep verification artifacts outside tracked source, use a dirty tree only for local diagnosis, and never create an unauthorized commit to satisfy a clean-snapshot gate.

`openchrono` supports `linux-x86_64` and `macos-aarch64` only. If `openchrono` is missing or the host platform is not supported, say so and stop—never report an unchecked result as passed.

## 1. Run local CI

Follow [local CI execution](references/local-ci.md). From the client repository root (prefixing with `mise exec --` when `mise` manages project tools):

```sh
openchrono plan --base "$base" --json
openchrono check --base "$base" --json
```

- **Repositories with `.chrono-harness/`**: Confirm `.chrono-harness/bin/chrono-harness check` ran all affected operations (including `rust-contracts`, strict `verus` and registered [openchrono gates](../../guidelines/chrono-harness-ci.md#complete-backend-ci-gate-suite)) with passing SHA-256 `chrono-project-operation-result/v1` receipts. An empty selection exits `3` (`unverified`).
- **Repositories without `.chrono-harness/`**: `openchrono plan` and `openchrono check` stop with `[INPUT-MISSING]`. Run the repository's own `--locked` Cargo / TypeScript build and test commands directly (project tests execute code and may write temporary state), do **not** start [project-setup](../project-setup/SKILL.md) unless asked, and explicitly list Chrono Harness receipts, Verus contracts and `openchrono gates` as **not checked**.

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
