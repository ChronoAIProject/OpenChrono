---
name: interrogate
description: Adversarially review a design proposal, pull request diff, dependency upgrade or security/privacy boundary using concrete counterexamples. Leaves project code and live services untouched.
---

# Challenge a design, diff or security boundary with evidence

Read [Engineering guidelines](../../guidelines/engineering-guidelines.md), [Standard patterns](../../guidelines/standard-patterns.md) and [Delivery and operations](../../guidelines/delivery-and-ops.md) first. Keep project files and services untouched on review-only tasks; run scratch experiments only in disposable copies. For a patch, pull request or dependency upgrade also apply [change review](references/change-review.md).

## Reconstruct and attack each consequential claim

Rewrite every material claim as `(precondition, input/schedule, observable result)` at the exact pinned revision, then try the smallest discriminating counterexample across distributed systems, auth and storage failure modes:

| Claim or surface | Counterexample to test |
| --- | --- |
| **Crate & boundary layering** | Trace re-exports and `cargo metadata --locked` against `allowed_dependencies` (`boundaries`); scan `// verus-boundary` wrappers for hidden `if / match / loop` policy (`boundary-flow`). |
| **Verus proof strength** | Mutate the production function to return a plausible wrong outcome in a temp copy (`proof-controls`); verify the intended `ensures` postcondition fails rather than passing vacuously. |
| **NyxID auth, delegation & revocation** | Test revoked session/key/sub-credential mid-flight (must fail closed live without waiting for cache TTL), Personal Key vs Org Key vs General Service Account (`groups = []`, `sub = service_account_id`) confusion, replayed `X-NyxID-Identity-Token` `jti` across replicas, and browser account switch while an assistant/TanStack Query request is in flight. |
| **Multi-replica race, retry & takeover** | Race two replicas on the last capacity unit, drop the commit reply and replay the `Idempotency-Key` on another replica, pause a worker past lease expiry then resume its stale write against the higher fence `(instance_name, generation_id, connection_id)`, and kill Valkey/Redis to verify MongoDB fallback and `governor` per-pod caps. |
| **Rolling upgrade & BSON migration** | Feed new writes (e.g., new enum variant or optional field) to an old-version reader pod during a `chrono-cd` rolling overlap; check deep-page MongoDB queries with `.explain("executionStats")` for unexpected `SORT` or full scans. |
| **Live events & long-running work** | Change state while a client is disconnected and between its first read and its subscription; expire its position and expect `gap`; revoke access with the stream open; suspend a worker past its lease; fail one child while its siblings run; let an agent start work that starts work. |
| **Secrets, user URLs, webhooks & PII** | Inspect logs, metrics, `Debug` impls, error payloads and CLI argv for leaked tokens, prompts or bodies; check user-supplied URLs for HTTPS-only, DNS-resolved private-range refusal, no redirects and size/time bounds; verify webhook HMAC over raw bytes before parsing with age + replay bounds; verify every new PII field has an owner, encryption-at-rest inventory entry and export/erasure path. |

## Private vulnerability handling

When a review uncovers or fixes an exploitable weakness, including a way to exhaust the service or to use it without being charged: report through the repository's private security channel; keep exploit details out of public issues, branch names, commit messages, PR titles, test names and CI logs until the fixed version runs everywhere; describe the patch neutrally; check every transport (REST, SSE/WS, NyxID MCP/proxy, CLI, workers) for the same gap; and rotate any exposed secret immediately (git history removal never restores safety).

## Return a verdict

Lead with the verdict and exact revision reviewed. Number each confirmed finding with its file/line, concrete schedule or input, user/security impact and smallest fix. Separate reproduced defects, design counterexamples, open unknowns and claims that survived testing; drop disproved suspicions.
