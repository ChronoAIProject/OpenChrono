---
name: verify
description: Run Chrono Harness local CI, strict Verus proofs, ChronoAI backend extension gates (boundaries, boundary-flow, proof-controls, unit-mutants) and real caller/multi-replica verification. Use directly or automatically at the end of implement.
---

# Verify proofs, Chrono Harness CI gates and caller behavior

Apply [Engineering guidelines](../../guidelines/engineering-guidelines.md), [Standard patterns](../../guidelines/standard-patterns.md), [Delivery and operations](../../guidelines/delivery-and-ops.md) and [Chrono Harness CI](../../guidelines/chrono-harness-ci.md). Keep verification evidence outside tracked source; use a dirty tree only for local diagnosis and never create an unauthorized commit just to satisfy a clean-snapshot gate.

## 1. Run governed Chrono Harness local CI and backend gates

Follow the [local CI execution guide](references/local-ci.md). Set `verify_dir` to this skill's absolute directory inside your installed OpenChrono plugin and run from the client repository root:

```sh
python3 -IB "$verify_dir/scripts/local_ci.py" plan --base "$base" --json
python3 -IB "$verify_dir/scripts/local_ci.py" check --base "$base" --json
```

Confirm that Chrono Harness executed every affected operation—including `rust-contracts`, strict `verus`, and registered [backend_gates.py](scripts/backend_gates.py) gates (`boundaries`, `boundary-flow`, `proof-controls`, `unit-mutants`; see [sample backend setup](examples/chrono-harness-backend/README.md))—with passing SHA-256 `chrono-project-operation-result/v1` receipts. An empty selection exits `3` (`unverified`); if `.chrono-harness/` is missing on a target repository, report that gap or onboard via [project-setup](../project-setup/SKILL.md) when requested.

## 2. Author, challenge and run strict Verus proofs

1. **Specify production decisions.** Attach `ensures` postconditions directly to the pure Rust production function called by handlers, actors or recovery tasks—covering acceptance, exact state delta, unchanged fields and explicit refusal on invalid inputs (avoid preconditions that assume invalid inputs away). Keep external I/O in branch-free `// verus-boundary <sha256> <reason>` functions (`boundary-flow`).
2. **Run focused proof targets during iteration.** Follow the [registered proof procedure](references/registered-proofs.md) using [verus.sh](scripts/verus.sh) (`--list`, `--operation NAME`, `--all` or `--source FILE.rs`), which enforces `--no-cheating` and `--no-external-by-default`. Compare reference contracts in [remaining.rs](examples/verus/remaining.rs) (exact subtraction and refusal) and [reservation.rs](examples/verus/reservation.rs) (pool conservation, idempotent replay and conflict).
3. **Challenge contract strength (`proof-controls`).** Mutate the implementation outcome in a private temporary copy (e.g., returning `Insufficient` on a replay or `None` on equal inputs) and confirm Verus fails on the intended postcondition rather than compiling vacuously or failing on syntax.

## 3. Exercise real callers and multi-replica boundaries

Check the [evidence matrix](../../guidelines/engineering-guidelines.md#match-evidence-to-the-change) and drive the real entry point with synthetic data:

- **API, auth & storage**: Exercise both browser session and NyxID proxy/service-account paths (`/api/v1/me`, `/api/nyxid/openapi.json`), nearest refusal case (zero unintended writes), competing writers on an isolated MongoDB replica set, lost-reply `Idempotency-Key` replay and Valkey-down fallback.
- **Multi-replica & browser journeys**: For auth, concurrency, cache or WebSocket changes, run local 3-replica checks (`mise run app-dev check` via [deploy-local](../deploy-local/SKILL.md)). For web changes, verify account/org switch isolation during in-flight reads, keyboard/focus flow and real browser rendering. Walk the person's own path by clicking, from the page where they start to the last confirmation, once with a new and empty account. A test that calls the API for a step does not show that the step can be reached.

## 4. Keep the evidence trustworthy

- **Test what you changed.** Check that the test program, image or page under test is newer than the last edit and reports the tested commit. Commit before a long build and leave that tree alone until it ends.
- **See the failure first.** Run each new regression test on the old code and watch the intended assertion fail, then run it on the fix.
- **Be fast without overloading the machine.** Run independent parts at the same time, each with its own database, ports and build directory, and only as many as memory and disk carry. After an exhausted machine or database, repeat the failed parts alone before blaming the change.
- **Treat an unreliable test as a defect.** Record its name, assertion, run and suspected cause at the first sighting and investigate at the second. Set a failure aside as known only after seeing it on the unchanged target branch. Never remove the check to get past it.

Report the tested commit SHA, commands executed, SHA-256 receipt counts, Verus functions verified, counterexamples killed, caller observations and any hosted-only GitHub gates still pending.
