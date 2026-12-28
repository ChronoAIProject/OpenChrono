# Execute direct Verus operations

Start in a trusted checkout and follow [Chrono Harness CI](../../../guidelines/chrono-harness-ci.md). Use the project-provided Verus executable on `PATH` (for `mise`-managed repositories, prefix commands with `mise exec --`). Focused runs via [verus.sh](../scripts/verus.sh) accelerate proof authoring and debugging; run `local_ci.py check` for governed CI receipts.

Set `verify_dir` to the absolute `skills/verify` directory inside your installed OpenChrono plugin and keep the working directory at the client repository root:

```sh
runner="$verify_dir/scripts/verus.sh"
sh "$runner" --list
sh "$runner" --operation "$operation"
sh "$runner" --all
```

The runner inspects `.chrono-harness/projects.json` and `.chrono-harness/FILEMAP.json` without evaluating shell strings from registry data, verifies `--no-cheating` and `--no-external-by-default`, writes temporary compiler outputs into a private `TMPDIR` directory, and validates the pinned Verus version and commit SHA against `.output_contract`.

For standalone proof experiments without a `.chrono-harness/` registry (such as [remaining.rs](../examples/verus/remaining.rs) or [reservation.rs](../examples/verus/reservation.rs)):

```sh
sh "$verify_dir/scripts/verus.sh" --source "$verify_dir/examples/verus/remaining.rs"
```

## Read the result

Each passing operation prints a single-line JSON summary (`operation`, `source`, `version`, `commit`, `verified`, `errors: 0`). Raw Verus JSON, diagnostics and exit codes stay in the private temporary directory printed on stderr. A parser/type error, empty selection, version mismatch or unscheduled function never establishes a property—always pair passing Verus proofs with `rust-contracts`, `proof-controls` and caller behavior tests.
