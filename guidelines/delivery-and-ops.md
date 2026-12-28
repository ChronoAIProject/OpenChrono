# ChronoAI Delivery, Branching, Package Updates and Chrono CD Standard

Operational standards shared across **NyxID**, **CMA**, **Lean4Human** and ChronoAI standard libraries. Pair with [Engineering guidelines](engineering-guidelines.md), [Standard patterns](standard-patterns.md) and [Chrono Harness CI](chrono-harness-ci.md).

## 1. Branching, worktrees and merge guards

### Repository branch topology

- **Deployed applications and services** (`chrono-app-template`, NyxID, Lean4Human, CMA):
  - Integration branch: **`dev`** (`target_branch: "dev"` in `.chrono-harness/workflow.json`; `develop` in legacy CMA). Pushes/merges to `dev` deploy automatically to **staging**.
  - Production branch: **`main`**, protected by GitHub Rulesets and **Main Merge Guard**.
- **Single-track plugins or standalone libraries** (e.g., `OpenChrono`, `chrono-kameo-es`, `chrono-app-runtime`): Register **`main`** (or `dev`) as `target_branch` and release via immutable annotated Git tags.

### `chrono-worktree` task isolation and PR merge rules

1. **Main checkout stays clean and read-only on `target_branch`.** Two agents or developers never share a working tree. Create an isolated task worktree from the latest `origin/<target_branch>` via `chrono-worktree` (`.chrono-harness/worktree.json`):
   - **`feature/<topic>`**: A single, independently testable feature, bug repair or documentation change.
   - **`integration/<topic>`**: Cross-crate/cross-service changes, CI/judge/policy edits, dependency migrations or semantic contract updates (`"semantic_changes_require_integration": true`).
2. **Staleness & merge commits**: Keep branches within `workflow.json` staleness bounds (`max_behind_commits: 3`, `max_age_hours: 24`). Merge into `dev` and `main` using **merge commits (`--no-ff` / Create a merge commit)**—never squash release branches, because staging-to-production digest promotion and Main Merge Guard verify exact Git commit ancestry.
3. **Commit-pinned PRs & DCO**: Open and inspect PRs at exact commit SHAs via `chrono-pr` (`.chrono-harness/pr-policy.json`, required status check `check`). Add `Signed-off-by: Name <public-address>` on repos enforcing DCO (such as CMA). Separate mechanical moves from behavioral changes into distinct PRs.

### Evidence for merging and releasing

1. **Evidence belongs to one commit.** The review, the full test run, the image digest and the revision that the servers report must name the same SHA. A green run on an earlier or similar commit does not carry over, and a new push voids both the run and the review.
2. **Know what the gate skipped.** Path-filtered PR runs, push-only jobs and nightly jobs leave gaps. Before merging, compile every target including the tests, run the complete suite of each changed service, and start push-only jobs by hand on the candidate.
3. **Never merge onto a red `target_branch`** unless the change repairs it: a known failure hides the next one. Test the combined tree when the target has moved, because two changes can pass alone and fail together.
4. **Read a failure before rerunning it.** Rerun only the failed part on the same commit and record it as described in [verify](../skills/verify/SKILL.md#4-keep-the-evidence-trustworthy). When a signing, provenance or scanning service is down, wait for it; never publish without that step.
5. **Freeze the commit, not the team.** A release candidate is a fixed commit, so merges and staging continue while it is checked. An approval covers the release, setting or restart it names and has to be asked for again next time.

### Promoting `dev` (staging) to `main` (production) and urgent hotfixes

Follow the unified NyxID (`main-merge-guard.yml` + `cut-release.sh`), CMA (`staging-cd.yml` → `prod-cd.yml`) and Lean4Human (`release/current` / `hotfix/<topic>`) release flow:

| Release path | Branch & Guard Rule | Image & Rollout Behavior |
| --- | --- | --- |
| **Batch promotion** | Freeze a staging-verified `dev` commit SHA as `release/current` (Lean4Human) or `release/YYYY-MM-DD` (NyxID) and open a PR into `main`. | **Never rebuilds.** Promotes the exact immutable GHCR `@sha256:...` digests already verified on staging. Delete `release/current` with `--force-with-lease` only after production readback passes. |
| **Single urgent fix** | Branch `hotfix/<name>` from `main` carrying only the minimal fix and required dependencies; never merge `dev` into it. The repository's guard decides when `dev` receives the fix: first, so that staging proves it, or after the release, because the guard refuses commits that exist only in `dev`. Release as soon as the fix is proven, without waiting for a planned release, and **merge `main` back into `dev`** before the next release is frozen. | Main Merge Guard verifies that `hotfix/<name>` contains the current `main` tip and, depending on the repository, that `dev` already holds the change or that no unreleased `dev` commit slipped in. The merge back stops `main` and `dev` from diverging. |

## 2. Standard library releases and package updates

### Releasing a ChronoAI standard library

1. **Contract freeze & SemVer check**: Keep internal Rust crates `publish = false` (or publish a dedicated lightweight library branch like `NyxID`'s `nyxid-client` branch so downstream Cargo fetches stay tiny). Register public Rust APIs, wire schemas and BSON formats under `contract_freeze` in `.chrono-harness/FILEMAP.json`. Run `cargo-semver-checks` via `backend-gates.json` `external_checks` for Rust crates, and build/install TypeScript packages (`@nyxids/oauth-*`, `@chronoai/nyx-assistant-sdk`) into a minimal scratch consumer with `tsc --noEmit` before tagging.
2. **Immutable tags**: Incompatible changes require a dedicated `thaw` PR first. Once `chrono-harness check` passes on the default branch, cut an annotated `vMAJOR.MINOR.PATCH` tag.

### Updating dependencies in downstream repositories

1. **Pinning & lockfiles**: Pin ChronoAI Git dependencies to exact tags or full 40-char commit SHAs, commit `Cargo.lock` / `package-lock.json`, enforce `--locked` across all builds/tests, and verify third-party licenses/NOTICE inventories + `cargo-deny` advisories.
2. **Daily Dependabot + `check`-gated auto-merge**: Configure `.github/dependabot.yml` across:
   - `github-actions` (daily, grouping `chrono-harness/*` bootstrap/pr/release actions),
   - `cargo` (daily on `/api` or workspace root),
   - `npm` (daily on `/web` or `/frontend` with a **3-day `cooldown`** for third-party npm packages to mitigate supply-chain compromise, excluding internal `@chronoai/*` and `@nyxids/*` packages).
   Pair with `dependabot-auto-merge.yml` using `enablePullRequestAutoMerge` bound to `expectedHeadOid: $HEAD_SHA` so compatible updates merge automatically **only** after the required `check` gate passes. Auto-merge waits only for checks that the repository requires: allow auto-merge and make `check` a required status check on the target branch first, otherwise the request is refused or the update merges without waiting for it.
3. **Breaking, BSON or toolchain upgrades**: Handle Cargo major/0.x breaks (`0.20` → `0.21`), MongoDB/BSON major transitions (`bson-2` vs `bson-3`), and `rust-toolchain.toml` / `.mise.toml` updates on an `integration/` branch with stored-format BSON fixtures tested across old and new readers.

## 3. Setting up CD and observability with `chrono-cd`

Pure libraries and plugins run `chrono-harness` CI and tag releases without `chrono-cd`. Full-stack apps and backend services deploy through **`chrono-cd`**:

1. **Same-origin container & probe contract**:
   - `web`: route `/`, container port `8080`, health probe `/healthz`, non-root numeric UID.
   - `api`: route `/api` (longest-prefix ingress on the same HTTPS origin), container port `8080`, health probe `/api/healthz` (readiness separate from liveness), non-root numeric UID.
   - **Multi-replica floor**: Staging and production run multi-replica floors (e.g., Lean4Human: **2 Web + 3 API replicas**, CPU HPA `60%` scaling `Web 2..10` and `API 3..10`; CMA: >=2 control-plane replicas with rolling overlap).
2. **Managed add-ons, secrets & immutable digests**:
   - Declare `addons: { mongodb: {} }` (and `redis: {}` only when required) so `chrono-cd` provisions isolated credentials and injects `MONGODB_URI` / `MONGODB_DATABASE` directly into `api`—store **zero** database passwords in GitHub. Put OAuth secrets (`NYXID_OAUTH_CLIENT_SECRET`, `NYXID_OAUTH_ENCRYPTION_KEY`) in `chrono-cd` service `secrets` using `If-Match: <generation>`.
   - Copy CI-tested container artifacts to `ghcr.io` with `skopeo copy --all --preserve-digests`, verify `skopeo manifest-digest` on readback, and deploy exclusively by **`@sha256:...` digest**.
3. **Environment isolation & least-privilege `CHRONO_CD_API_KEY`**:
   - First deployment: run `Publish Nyx app` manually with full `candidate` and `base` SHAs, then create the app from the owner's `nyxid` CLI with `PUT` and **`If-Match: 0`** (preventing accidental overwrite).
   - Automated CD: isolate `staging` (`dev` branch, `STAGING_CD_ORG`) and `production` (`main` branch, `CD_ORG`) in separate GitHub Environments with independent databases. Both trust the production NyxID issuer/JWKS while verifying distinct target `serviceId` and JWT `audience`.
   - Mint a 90-day expiring NyxID Agent Key (`nyxid api-key create --allowed-services chrono-cd --expires-in-days 90`) and narrow it via `nyxid api-key operations --inputs` to **only** the two exact `GET` endpoints (app spec + `/status`) and one `PUT` endpoint for that `(project, app, org_id)`. Refresh operation scopes whenever the deployment spec changes; rotate by verifying the new key live before revoking the old key.
4. **Concurrency-locked rollout & readback verification**:
   - Under GitHub `concurrency` lock, re-fetch the branch tip and skip deployment if a newer commit already modified release inputs (`web`, `api` or `spec`).
   - Submit updates with **`If-Match: <current_generation>`**, then verify `/status` (`phase: ready`, expected ready replicas, every pod's `app_container.image_id` matching the target `@sha256:...` digest, `route.serving: true`) and hit `/api/app`. On rollout timeout, run read-only `CD_VERIFY_GENERATION=<N>` and inspect `/status` before any retry.
5. **Standard `chrono-cd` logging & telemetry**:
   - Emit structured JSON `http_request` stdout lines correlated by `X-Request-Id` (`fields.event`, `fields.request_id`, `fields.method`, `fields.route` template without raw URLs/tokens/PII, `fields.status`, `fields.duration_ms`) and wire `chrono-cd-telemetry` (`opentelemetry = "=0.31.0"`).
   - Diagnose hosted incidents read-only through production NyxID (`nyxid proxy request chrono-cd .../logs` with `previous=true` when `app_restarts > 0`, and `.../telemetry/logs` over 90-day VictoriaLogs history).

## 4. Rollouts while old and new versions run together

Every rolling update serves two versions at once, and a rollback brings the old one back. Plan for both.

1. **Ship readers before writers.** New stored values, enum variants, required inputs and protocol messages go live only after every running replica declares that it understands them. Judge readiness by what the replicas report, not by a deployment having started, and keep the feature switched off until then.
2. **Switching a feature off is not a rollback.** It stops new use, but the data already written stays. Drain or convert that data before an older binary returns, and keep old readers out of the fleet once they can no longer read it.
3. **Prepare the way back first.** Before deploying, record the running `@sha256` digests, the configuration generation and the last point from which a rollback is safe. Rehearse the rollback command outside production. Past that point the only direction is forward, so name it in the release notes.
4. **Order settings with the code that reads them.** Add a setting shortly before the version that needs it, after proving that the running version tolerates it. Read it back, and compare the other settings to be sure that nothing else changed.
5. **Keep browsers off the seam.** One replica can serve a page that names hashed files which only the other replica has, and a CDN can store that miss for everybody. Keep the previous assets available, never let error responses for assets be cached, and start browser walk-throughs only when a single version serves.
6. **Release one version at a time and watch longer than the rollout.** Compare new error kinds, restarts, latency and connection use with an equal window before the release, and repeat the action that used to fail. Finish when ordinary traffic has used the new path, then start the next release.
