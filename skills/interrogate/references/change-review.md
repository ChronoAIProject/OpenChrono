# Review a patch, pull request or dependency upgrade

Apply this checklist alongside [interrogate](../SKILL.md), [Standard patterns](../../../guidelines/standard-patterns.md) and [Delivery and operations](../../../guidelines/delivery-and-ops.md). Read untrusted contributor code before executing it.

The reviewer is somebody other than the author: another person, or an agent that starts from the requirement and the code instead of the author's conclusion. Name the exact commit under review. After a correction, read the complete change again at the new commit, because repairs introduce defects too. Mark what you ran and what you only read. Approve when a full pass finds nothing, and name who decides any point that stays open before the merge.

## Read in order

1. **Requirement & contract.** Read the linked issue, owning `spec/` or `docs/` contract, `meteroid-utoipa` OpenAPI diff and `.chrono-harness/FILEMAP.json` (`contract_freeze` status) before reading implementation code.
2. **Full diff against the pull request base branch (or destination branch).** Compare against the latest base branch of the pull request, or—when there is no pull request—the branch the change will go into (`main` for promotions and hotfixes, otherwise the repository's configured `target_branch`), so stale bases cannot silently revert concurrent work.
3. **Proofs, controls & tests.** Verify every new Rust domain decision has a strict Verus `ensures` contract + `proof-controls` counterexample, every behavior test fails when the fix is reverted (`unit-mutants`), and multi-replica/auth changes include 3-replica and refusal cases.

## Seven questions for every change

| Question | What to check in ChronoAI repositories |
| --- | --- |
| Does it fix the root cause? | No symptom masked by longer timeouts, blind retries or swallowed errors. |
| Who gains or loses authority? | Live MongoDB permission/revocation check at resource use; browser vs NyxID OpenAPI parity; Service Account `sub` vs Org `owner_id` separation. |
| What happens during rolling overlap? | Old and new pods running together on `chrono-cd` accept each other's BSON documents, wire payloads and Redis versioned keys. |
| What does it cost on hot paths? | Compound index `IXSCAN` without `SORT` (`totalDocsExamined ≈ limit + 1`), bounded queues/mailboxes/labels, and `max_replicas × pool_size` within MongoDB limits. |
| What happens when dependencies fail? | Valkey/Redis outage falls back cleanly to MongoDB; lost external reply halts in `unknown` or reconciles by idempotency key instead of double-sending. |
| What debt is left behind? | Zero unregistered files in `FILEMAP.json`, no ad-hoc `tokio::spawn` loops, no second cache/lock system, and retired paths deleted cleanly once drained. |
| Is the client UX sound? | Scoped TanStack Query keys across identity switches, dirty vs prefilled form handling, keyboard/focus accessibility and complete locale keys (`locales.json`). |

For **dependency updates**, read release notes across the exact version delta, inspect `Cargo.lock` / `package-lock.json` for transitive movement, check BSON/Serde wire compatibility (`bson-2` vs `bson-3`) and workspace crypto feature unification (`aws-lc-rs`), run `cargo-deny` + license/NOTICE checks, and exercise real callers.
