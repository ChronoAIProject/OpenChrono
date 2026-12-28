# Execute direct Verus operations

Start in a trusted checkout and follow [Chrono Harness CI](../../../guidelines/chrono-harness-ci.md). Ensure `openchrono` and the project-provided `verus` executable are on `PATH` (for `mise`-managed repositories, prefix commands with `mise exec --`). Focused runs via `openchrono verus` accelerate proof authoring and debugging; run `openchrono check` for governed CI receipts. If `openchrono` or `verus` is unavailable or the host platform is unsupported (`linux-x86_64` and `macos-aarch64` only), stop and report the proof as unverified.

From the client repository root:

```sh
openchrono verus --list
openchrono verus --operation "$operation"
openchrono verus --all
```

`openchrono verus` parses `.chrono-harness/projects.json` and `.chrono-harness/FILEMAP.json` directly in Rust without evaluating shell strings, verifies `--no-cheating` and `--no-external-by-default`, writes temporary compiler outputs into a private `TMPDIR` directory, and validates the pinned Verus version and commit SHA against `.output_contract` via `verified_receipts::is_verus_run_verified`.

For standalone proof experiments without a `.chrono-harness/` registry (such as [remaining.rs](../examples/verus/remaining.rs) or [reservation.rs](../examples/verus/reservation.rs)), set `verify_dir` to the absolute `skills/verify` directory inside your installed OpenChrono plugin:

```sh
openchrono verus --source "$verify_dir/examples/verus/remaining.rs"
```

## Read the result

Each passing operation prints a single-line JSON summary (`operation`, `source`, `version`, `commit`, `verified`, `errors: 0`). Raw Verus JSON, diagnostics and exit codes stay in the private temporary directory printed on stderr. A parser/type error, empty selection, version mismatch or unscheduled function never establishes a property—always pair passing Verus proofs with `rust-contracts`, `proof-controls` and caller behavior tests.
