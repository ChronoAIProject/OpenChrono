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

### Promoting `dev` (staging) to `main` (production) and urgent hotfixes

Follow the unified NyxID (`main-merge-guard.yml` + `cut-release.sh`), CMA (`staging-cd.yml` → `prod-cd.yml`) and Lean4Human (`release/current` / `hotfix/<topic>`) release flow:

| Release path | Branch & Guard Rule | Image & Rollout Behavior |
| --- | --- | --- |
| **Batch promotion** | Freeze a staging-verified `dev` commit SHA as `release/current` (Lean4Human) or `release/YYYY-MM-DD` (NyxID) and open a PR into `main`. | **Never rebuilds.** Promotes the exact immutable GHCR `@sha256:...` digests already verified on staging. Delete `release/current` with `--force-with-lease` only after production readback passes. |
| **Single urgent fix** | Branch `hotfix/<name>` from `main` carrying only the minimal fix and required dependencies; also merge/cherry-pick to `dev` and verify on staging + production candidate. | Main Merge Guard verifies `hotfix/<name>` contains current `main` tip and stays synchronized with `dev` so `main` and `dev` never diverge. |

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
   Pair with `dependabot-auto-merge.yml` using `enablePullRequestAutoMerge` bound to `expectedHeadOid: $HEAD_SHA` so compatible updates merge automatically **only** after the required `check` gate passes.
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
