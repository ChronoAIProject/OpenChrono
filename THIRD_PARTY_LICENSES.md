# Third-Party Licenses

Verified by `openchrono kit licenses`, `cargo-deny --locked --config deny.toml --manifest-path crates/openchrono/Cargo.toml check licenses bans sources` and `cargo-deny --locked --config deny.toml --manifest-path crates/openchrono-tests/Cargo.toml check licenses bans sources` against the locked dependency graphs in `crates/openchrono/Cargo.lock` and `crates/openchrono-tests/Cargo.lock` for `x86_64-unknown-linux-gnu` and `aarch64-apple-darwin`.

> **Vulnerability advisories scope**: `chrono-harness check` runs `cargo-deny --locked --config deny.toml --manifest-path <crate>/Cargo.toml check licenses bans sources` against both committed lockfiles, without the advisory database, so fixed-commit CI receipts never flip on a time-varying external advisory database fetch. Security advisories for `crates/openchrono` and `crates/openchrono-tests` are covered continuously by GitHub Dependabot security alerts and daily `cargo` updates in `.github/dependabot.yml`.

| Crate | Version | License(s) |
| --- | --- | --- |
| `adler2` | `2.0.1` | `0BSD OR Apache-2.0 OR MIT` |
| `aho-corasick` | `1.1.5` | `MIT OR Unlicense` |
| `bitflags` | `2.13.2` | `Apache-2.0 OR MIT` |
| `block-buffer` | `0.12.3` | `Apache-2.0 OR MIT` |
| `cc` | `1.16.0` | `Apache-2.0 OR MIT` |
| `cfg-if` | `1.0.5` | `Apache-2.0 OR MIT` |
| `const-oid` | `0.10.3` | `Apache-2.0 OR MIT` |
| `convert_case` | `0.4.0` | `MIT` |
| `cpufeatures` | `0.3.2` | `Apache-2.0 OR MIT` |
| `crc32fast` | `1.5.6` | `Apache-2.0 OR MIT` |
| `crypto-common` | `0.2.2` | `Apache-2.0 OR MIT` |
| `digest` | `0.11.3` | `Apache-2.0 OR MIT` |
| `equivalent` | `1.0.3` | `Apache-2.0 OR MIT` |
| `errno` | `0.3.15` | `Apache-2.0 OR MIT` |
| `fastrand` | `2.5.0` | `Apache-2.0 OR MIT` |
| `find-msvc-tools` | `0.1.18` | `Apache-2.0 OR MIT` |
| `flate2` | `1.2.0` | `Apache-2.0 OR MIT` |
| `getrandom` | `0.4.4` | `Apache-2.0 OR MIT` |
| `hashbrown` | `0.17.2` | `Apache-2.0 OR MIT` |
| `hybrid-array` | `0.4.16` | `Apache-2.0 OR MIT` |
| `indexmap` | `2.15.0` | `Apache-2.0 OR MIT` |
| `itoa` | `1.0.19` | `Apache-2.0 OR MIT` |
| `libc` | `0.2.192` | `Apache-2.0 OR MIT` |
| `linux-raw-sys` | `0.12.1` | `Apache-2.0 OR Apache-2.0 WITH LLVM-exception OR MIT` |
| `memchr` | `2.8.4` | `MIT OR Unlicense` |
| `miniz_oxide` | `0.9.1` | `Apache-2.0 OR MIT OR Zlib` |
| `once_cell` | `1.21.4` | `Apache-2.0 OR MIT` |
| `proc-macro2` | `1.0.113` | `Apache-2.0 OR MIT` |
| `quote` | `1.0.47` | `Apache-2.0 OR MIT` |
| `regex` | `1.13.2` | `Apache-2.0 OR MIT` |
| `regex-automata` | `0.4.19` | `Apache-2.0 OR MIT` |
| `regex-syntax` | `0.8.12` | `Apache-2.0 OR MIT` |
| `rustix` | `1.1.7` | `Apache-2.0 OR Apache-2.0 WITH LLVM-exception OR MIT` |
| `serde` | `1.0.230` | `Apache-2.0 OR MIT` |
| `serde_core` | `1.0.230` | `Apache-2.0 OR MIT` |
| `serde_derive` | `1.0.230` | `Apache-2.0 OR MIT` |
| `serde_json` | `1.0.157` | `Apache-2.0 OR MIT` |
| `sha2` | `0.11.3` | `Apache-2.0 OR MIT` |
| `shlex` | `2.0.1` | `Apache-2.0 OR MIT` |
| `simd-adler32` | `0.3.10` | `MIT` |
| `streaming-iterator` | `0.1.9` | `Apache-2.0 OR MIT` |
| `syn` | `2.0.119` | `Apache-2.0 OR MIT` |
| `syn` | `3.0.12` | `Apache-2.0 OR MIT` |
| `synstructure` | `0.13.2` | `MIT` |
| `tempfile` | `3.27.0` | `Apache-2.0 OR MIT` |
| `tree-sitter` | `0.27.3` | `MIT` |
| `tree-sitter-language` | `0.1.9` | `MIT` |
| `tree-sitter-rust` | `0.23.2` | `MIT` |
| `tree-sitter-rust` | `0.24.2` | `MIT` |
| `typenum` | `1.20.1` | `Apache-2.0 OR MIT` |
| `unicode-ident` | `1.0.27` | `(MIT OR Apache-2.0) AND Unicode-3.0` |
| `verus_builtin` | `0.0.0-2026-11-22-0344` | `MIT` |
| `verus_builtin_macros` | `0.0.0-2026-12-06-0432` | `MIT` |
| `verus_prettyplease` | `0.0.0-2026-12-06-0432` | `Apache-2.0 OR MIT` |
| `verus_state_machines_macros` | `0.0.0-2026-12-06-0432` | `MIT` |
| `verus_syn` | `0.0.0-2026-12-06-0432` | `Apache-2.0 OR MIT` |
| `vstd` | `0.0.0-2026-12-06-0432` | `MIT` |
| `zmij` | `1.0.23` | `MIT` |
