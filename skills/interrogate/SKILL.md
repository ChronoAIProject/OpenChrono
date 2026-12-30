---
name: interrogate
description: Adversarially review a design proposal, pull request diff, dependency upgrade or security/privacy boundary using concrete counterexamples without modifying code or live services. Not for implementing fixes (use implement) or debugging unexplained runtime incidents (use whythishappened).
---

# Challenge a design, diff or security boundary with evidence

Read [Engineering guidelines](../../guidelines/engineering-guidelines.md) first, then load **only** the owning topic section(s) from its [routing table](../../guidelines/engineering-guidelines.md#match-evidence-to-the-change) that the reviewed change touches. Keep project files and live services untouched; run scratch checks only in disposable copies. For a patch, pull request or dependency upgrade also apply [change review](references/change-review.md). When the question is whether a web or mobile front end is built soundly (recurring UI defects, state out of sync, a planned rewrite), follow [front-end architecture review](references/frontend-architecture.md), which starts from `openchrono frontend-scan`.

## Reconstruct and attack each consequential claim

Rewrite every material claim as `(precondition, input/schedule, observable result)` at the exact pinned revision, then test the smallest discriminating counterexample for the affected surface:

| Affected surface | Counterexample to test |
| --- | --- |
| **Boundaries & Verus proofs** | Check internal + external crate edges (`boundaries`), hidden combinators or unlisted markers in `// verus-boundary` functions ([scan limits](../../guidelines/chrono-harness-ci.md#mechanical-io-in-verus-boundary-functions-and-scan-limits)), and whether mutating the target function fails its intended `ensures` clause (`proof-controls`). |
| **Auth, delegation & revocation** | Revoke session/key mid-flight, test Personal Key vs Org Key vs Service Account (`groups = []`, `sub = service_account_id`) separation, replay `X-NyxID-Identity-Token` `jti` across replicas, and switch browser accounts during an in-flight query ([NyxID §1](../../guidelines/standard-patterns.md#1-nyxid-authentication-oauth-and-agent-delegation)). |
| **Concurrency, retries & multi-replica** | Race two replicas on the last capacity unit, drop a post-send reply and replay `Idempotency-Key` on another replica, pause a worker past lease expiry and attempt a stale-fence write, and stop Valkey/Redis to verify MongoDB fallback ([Standard patterns §§3–7](../../guidelines/standard-patterns.md#3-four-layer-idempotency-standard)). |
| **Rollouts, BSON & queries** | Feed new writes to an old-version reader pod ([Rollouts](../../guidelines/delivery-and-ops.md#4-rollouts-while-old-and-new-versions-run-together)) and inspect deep-page `.explain("executionStats")` for missing `IXSCAN` or unexpected `SORT`. |
| **Live events & long-running work** | Mutate state while a client is disconnected and between initial read and stream subscribe; force `gap`; revoke access mid-stream; pause a worker past its lease; fail one child among running siblings; chain nested agent spawns ([Standard patterns §§9–10](../../guidelines/standard-patterns.md#9-live-events-for-boards-progress-and-activity)). |
| **Secrets, URLs, webhooks & PII** | Check logs, metrics, `Debug` impls, error bodies and CLI argv for leaked secrets/PII; verify user URLs enforce HTTPS, DNS private-range refusal, no redirects and byte/time caps; verify raw-byte webhook HMAC + replay bounds; confirm new PII fields have encryption-at-rest and erasure coverage. |

## Private vulnerability handling

When a review uncovers or fixes an exploitable weakness, including a way to exhaust the service or to use it without being charged: report through the repository's private security channel; keep exploit details out of public issues, branch names, commit messages, PR titles, test names and CI logs until the fixed version runs everywhere; describe the patch neutrally; check every transport (REST, SSE/WS, NyxID proxy, CLI, workers) for the same gap; and rotate any exposed secret immediately (git history removal never restores safety).

## Return a verdict

Lead with the verdict and exact revision reviewed. Number each confirmed finding with its file/line, concrete input or schedule, user/security impact and smallest fix. Separate reproduced defects, design counterexamples, unverified items (including absent `.chrono-harness/` gates) and claims that survived testing; drop disproved suspicions.
