# ChronoAI Delivery, Dependencies, Official Packages and Chrono CD

Owns branching and merge evidence, dependency admission, official ChronoAI package maturity and pins, `chrono-cd` deployment, and side-by-side version rollouts. Pair with [Engineering guidelines](engineering-guidelines.md).

## 1. Branching, worktrees and merge guards

### Branch topology and `chrono-worktree` isolation

- **Deployed applications and services** (e.g., apps created from `chrono-app-template`): integrate on **`dev`** (`target_branch: "dev"`, auto-deployed to **staging**) and promote verified digests to **`main`** (**production**) through a main-branch merge guard.
- **Single-track plugins or standalone libraries** (e.g., `OpenChrono`, `chrono-kameo-es`, `chrono-app-runtime`): integrate on **`main`** (or `dev`) and release via immutable annotated Git tags.
- **Isolated worktrees**: Keep the main checkout clean on `target_branch`. In Chrono Harness repositories, create an isolated `chrono-worktree` per task (`feature/<topic>` for single deliverables; `integration/<topic>` for multi-crate, CI/policy, dependency or contract changes) within `.chrono-harness/workflow.json` staleness bounds (`max_behind_commits: 3`, `max_age_hours: 24`). Merge into `dev` and `main` with **merge commits (`--no-ff`)**—never squash release branches. Add `Signed-off-by` where DCO is required, and separate mechanical moves from behavioral changes.

### Evidence for merging and releasing

1. **Evidence belongs to one commit.** The review, the full test run, the image digest and the revision that the servers report must name the same SHA. A green run on an earlier or similar commit does not carry over, and a new push voids both the run and the review.
2. **Know what the gate skipped.** Path-filtered PR runs, push-only jobs and nightly jobs leave gaps. Before merging, compile every target including the tests, run the complete suite of each changed service, and start push-only jobs by hand on the candidate.
3. **Never merge onto a red `target_branch`** unless the change repairs it: a known failure hides the next one. Test the combined tree when the target has moved, because two changes can pass alone and fail together.
4. **Read a failure before rerunning it.** Rerun only the failed part on the same commit and record it as described in [verify](../skills/verify/SKILL.md#4-keep-the-evidence-trustworthy). When a signing, provenance or scanning service is down, wait for it; never publish without that step.
5. **Freeze the commit, not the team.** A release candidate is a fixed commit, so merges and staging continue while it is checked. An approval covers the release, setting or restart it names and has to be asked for again next time.

### Promoting `dev` (staging) to `main` (production) and urgent hotfixes

| Release path | Branch & Guard Rule | Image & Rollout Behavior |
| --- | --- | --- |
| **Batch promotion** | Freeze a staging-verified `dev` commit SHA into `release/current` or `release/YYYY-MM-DD` and open a PR into `main`. | **Never rebuilds.** Promotes the exact immutable GHCR `@sha256:...` digests already verified on staging. Delete or advance the temporary release pointer with `--force-with-lease` only after production readback passes. |
| **Single urgent fix** | Branch `hotfix/<name>` from `main` carrying only the minimal fix and required dependencies; never merge `dev` into it. The repository's guard decides when `dev` receives the fix: first, so that staging proves it, or after the release, because the guard refuses commits that exist only in `dev`. Release as soon as the fix is proven, without waiting for a planned release, and **merge `main` back into `dev`** before the next release is frozen. | The main-branch merge guard verifies that `hotfix/<name>` contains the current `main` tip and, depending on the repository, that `dev` already holds the change or that no unreleased `dev` commit slipped in. The merge back stops `main` and `dev` from diverging. |

## 2. Dependencies, official packages and standard library releases

### Dependency admission and existing-service preservation rules

1. **Third-party packages require two gates:**
   - **Maturity & license gate**: Production-proven stable release, active maintenance and permissive/compatible license (e.g., BSD-3 Valkey over RSAL/SSPL/AGPL Redis 8). No alpha third-party saga, ORM or lock crates. Commit lockfile updates, pass `cargo-deny` / license checks and update NOTICE inventories.
   - **No second stateful system on the core path**: Reject dependencies that place an extra stateful coordinator or database on the core correctness path.
2. **First-party ChronoAI packages declare explicit maturity (`stable` vs `pilot`):**
   - Internal ChronoAI packages that have not yet accumulated long multi-service production history are marked **`pilot`** below rather than treated as third-party `stable`. They are admitted for **new ChronoAI applications** only when pinned to an exact commit/tag and covered by strict Verus proofs and fault/recovery tests in their owning repository.
   - **Do not churn working services:** When an existing service already has a working, tested mechanism (for example, its own bounded JWKS cache, lease loop or Summer/Axum wiring), **keep it**. Migrating an existing service onto a `pilot` or newer internal package requires its own concrete defect, missing guarantee or measured operational reason—never migrate solely for uniformity.
3. **Minimal features, `rustls`, single crate versions and `--locked` CI:**
   - Set `default-features = false` on heavy crates (`reqwest`, `mongodb`, `redis`, `kameo`, `summer-web`, `jsonwebtoken`, `opentelemetry*`), use `rustls`, and unify workspace features (`aws-lc-rs` across `nyxid-client` and `jsonwebtoken` 12; coupled `opentelemetry = "=0.31.0"`).
   - Pin Git dependencies to an **exact release tag or full 40-char commit SHA** (never floating branches). Keep [`chrono-app-template`](https://github.com/ChronoAIProject/chrono-app-template) ([`api/Cargo.toml`](https://github.com/ChronoAIProject/chrono-app-template/blob/dev/api/Cargo.toml) and [`web/package.json`](https://github.com/ChronoAIProject/chrono-app-template/blob/dev/web/package.json)) as the canonical version reference so transitive crates (such as `chrono-kameo-es` shared with `chrono-app-runtime`) resolve to **one copy** in `Cargo.lock` (`cargo tree -d`).

### Official ChronoAI packages and stack maturity table

Exact dependency revisions and release tags live in **one canonical place**—[`chrono-app-template/api/Cargo.toml`](https://github.com/ChronoAIProject/chrono-app-template/blob/dev/api/Cargo.toml) for Rust and [`chrono-app-template/web/package.json`](https://github.com/ChronoAIProject/chrono-app-template/blob/dev/web/package.json) (plus each package's GitHub Releases page) for web SDKs—so guidelines never drift from the tested template lockfiles:

| Need | Package | Status & Maturity Evidence | Canonical Source & Pinning Rule |
| --- | --- | --- | --- |
| **Rust NyxID OAuth, ID-token & device auth** | **`nyxid-client`** (and **`nyxid-api`** for typed catalog/key setup) | **`stable`** (production OAuth/PKCE, ID-token & replay client; note `NyxId::identity` uses fixed 60s/5s JWKS limits, so services needing longer read budgets keep `OnDemandRefresh`) | Pin `git = "https://github.com/ChronoAIProject/NyxID", rev = "<40-char-sha>"` (`nyxid-client` branch for client-only fetches), `default-features = false, features = ["aws-lc-rs"]`. |
| **Web / React NyxID OAuth 2.0 + PKCE** | **`@nyxids/oauth-core`** & **`@nyxids/oauth-react`** | **`stable`** (production browser PKCE S256 + Web Locks refresh SDKs) | Pin from [`ChronoAIProject/NyxID`](https://github.com/ChronoAIProject/NyxID) (`sdk/oauth-core`, `sdk/oauth-react`). |
| **Embedded Nyx Assistant (text + WebRTC voice)** | **`@chronoai/nyx-assistant-sdk`** | **`stable`** (shipped in hosted portals & template, `v0.4.0`+ release line tracked daily by Dependabot) | Copy the release tag from [`nyx-assistant-sdk/releases`](https://github.com/ChronoAIProject/nyx-assistant-sdk/releases) or [`chrono-app-template/web/package.json`](https://github.com/ChronoAIProject/chrono-app-template/blob/dev/web/package.json). |
| **Rust runtime contracts (refresh, snapshots, exclusive jobs, workflows)** | **`chrono-app-runtime`** | **`pilot`** (initial `v0.1.x` stable release 2026-12-28; 5 strict Verus modules + fault/recovery suites in `chrono-app-template`) | Copy the exact verified `rev` / tag from [`chrono-app-template/api/Cargo.toml`](https://github.com/ChronoAIProject/chrono-app-template/blob/dev/api/Cargo.toml) for new apps; migrate existing working services only with a concrete need. |
| **Kameo event-sourced actors & projections** | **`chrono-kameo-es`** + **`kameo`** | **`pilot`** (created 2026-12, `v0.7.0`+ release line paired directly with `chrono-app-runtime` `commands` feature) | Copy the exact tag (`v0.7.0`+) and `kameo` version from [`chrono-app-template/api/Cargo.toml`](https://github.com/ChronoAIProject/chrono-app-template/blob/dev/api/Cargo.toml) so `chrono-app-runtime` and the app share one crate copy (`cargo tree -d`). |
| **Rust HTTP, DI host, WebSockets, OpenAPI & cron** | **`axum`**, **`meteroid-utoipa`**, **`summer` / `summer-web` / `summer-job`** | **`axum` / `utoipa`: `stable`**; **`summer*`: `pilot`** (crates.io since 2026-03, ~2k–12k downloads; default host in `chrono-app-template`) | Copy major/minor versions from [`chrono-app-template/api/Cargo.toml`](https://github.com/ChronoAIProject/chrono-app-template/blob/dev/api/Cargo.toml) for new template apps; existing pure-`axum` services keep their working router/lifecycle host without forced migration. |
| **`chrono-cd` telemetry, pubsub, analytics & storage** | **`chrono-cd-telemetry`**, **`chrono-pubsub`**, **`chrono-analytics`**, **`chrono-cd-storage`** | **`pilot` / `stable` host integration** (paired with `chrono-cd` VictoriaLogs & OpenTelemetry) | Pin by exact tag/`rev` and align coupled `opentelemetry` crate versions workspace-wide; emit JSON `http_request` stdout lines correlated by `X-Request-Id` and W3C `traceparent`. |
| **Persistence, disposable cache, rate limits & retries** | **`mongodb`**, **`redis`**, **`moka`**, **`governor`**, **`backon`**, **`rusqlite`** | **`stable`** (battle-tested crates.io releases with `rustls`) | Copy major versions and `rustls` feature flags from [`chrono-app-template/api/Cargo.toml`](https://github.com/ChronoAIProject/chrono-app-template/blob/dev/api/Cargo.toml); `rusqlite` only for single-node fenced local ledgers. |
| **Web, Mobile & Native CLI** | **React**, **TypeScript**, **Vite**, **TanStack Query**, **Zustand**, **clap** | **`stable`** (industry-standard releases) | Copy web major versions from [`chrono-app-template/web/package.json`](https://github.com/ChronoAIProject/chrono-app-template/blob/dev/web/package.json) (`strict`, `noUncheckedIndexedAccess`); Expo + SecureStore for mobile; Rust + `clap` + `cargo-dist` for CLIs. |

### Releasing libraries and running Dependabot updates

1. **Standard library releases**: Keep internal Rust crates `publish = false` (or export a lightweight client branch), guard public APIs/schemas under `contract_freeze` (`thaw` PR required before incompatible edits), run `cargo-semver-checks` (or build TS packages in a scratch consumer with `tsc --noEmit`), and push an immutable annotated `vMAJOR.MINOR.PATCH` tag after `chrono-harness check` passes.
2. **Daily Dependabot + `check`-gated auto-merge**: Configure `.github/dependabot.yml` (`github-actions`, `cargo`, and `npm` with a 3-day `cooldown` on third-party npm packages, excluding `@chronoai/*` and `@nyxids/*`). Pair with `dependabot-auto-merge.yml` bound to `expectedHeadOid: $HEAD_SHA`. **Prerequisite**: enable GitHub **Allow auto-merge** and make `check` a required status check on the target branch first; otherwise GitHub refuses the auto-merge request or merges without waiting. Test breaking/BSON/toolchain upgrades on an `integration/` branch with old/new BSON fixtures.

## 3. Setting up CD and observability with chrono-cd

1. **Same-origin container & probe contract**: `web` serves `/` on `:8080` (`/healthz`), `api` serves `/api` on `:8080` (`/api/healthz`, readiness separate from liveness), both running as non-root numeric UIDs with multi-replica floors (e.g., >=2 Web and >=3 API replicas within the MongoDB connection budget).
2. **Managed add-ons & `@sha256` digests**: Declare `addons: { mongodb: {} }` (and `redis: {}` only when needed) so `chrono-cd` injects `MONGODB_URI` / `MONGODB_DATABASE` with zero DB passwords in GitHub. Store OAuth secrets in `chrono-cd` `secrets` (`If-Match: <generation>`). Copy tested images with `skopeo copy --all --preserve-digests` and deploy solely by `@sha256:...` digest.
3. **Environment isolation & scoped 90-day `CHRONO_CD_API_KEY`**: Trigger first creation with `PUT` + `If-Match: 0` from the owner's `nyxid` CLI. Isolate `staging` (`dev`) and `production` (`main`) in separate GitHub Environments trusting production NyxID JWKS with distinct `serviceId` and `audience`. Narrow a 90-day NyxID Agent Key (`nyxid api-key operations --inputs`) to only the two `GET`s (app + `/status`) and one `PUT` for that `(project, app, org_id)`; verify a new key live before revoking the old key.
4. **Locked rollout, readback & structured logs**: Under GitHub `concurrency` lock, skip superseded commits, update with `If-Match: <generation>`, and verify `/status` (`phase: ready`, pod `image_id` `@sha256` digests, `route.serving: true`) plus `/api/app`. On timeout, inspect `/status` read-only (`CD_VERIFY_GENERATION=<N>`) before retrying. Emit structured JSON `http_request` stdout logs (`event`, `request_id`, `method`, `route` template without raw URLs/tokens/PII, `status`, `duration_ms`) and inspect hosted incidents read-only via [whythishappened](../skills/whythishappened/SKILL.md).

## 4. Rollouts while old and new versions run together

Every rolling update serves two versions at once, and a rollback brings the old one back. Plan for both.

1. **Ship readers before writers.** New stored values, enum variants, required inputs and protocol messages go live only after every running replica declares that it understands them. Judge readiness by what the replicas report, not by a deployment having started, and keep the feature switched off until then.
2. **Switching a feature off is not a rollback.** It stops new use, but the data already written stays. Drain or convert that data before an older binary returns, and keep old readers out of the fleet once they can no longer read it.
3. **Prepare the way back first.** Before deploying, record the running `@sha256` digests, the configuration generation and the last point from which a rollback is safe. Rehearse the rollback command outside production. Past that point the only direction is forward, so name it in the release notes.
4. **Order settings with the code that reads them.** Add a setting shortly before the version that needs it, after proving that the running version tolerates it. Read it back, and compare the other settings to be sure that nothing else changed.
5. **Keep browsers off the seam.** One replica can serve a page that names hashed files which only the other replica has, and a CDN can store that miss for everybody. Keep the previous assets available, never let error responses for assets be cached, and start browser walk-throughs only when a single version serves.
6. **Release one version at a time and watch longer than the rollout.** Compare new error kinds, restarts, latency and connection use with an equal window before the release, and repeat the action that used to fail. Finish when ordinary traffic has used the new path, then start the next release.
