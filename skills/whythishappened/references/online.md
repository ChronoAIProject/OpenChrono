# Investigate one hosted environment

## Select the incident

Start only on an explicit request to investigate online and within the host's access rules. Say what you will read and why. Map the affected environment to one owner scope, project, app, service and incident window using trusted deployment records. Check tenant, region and rollout where relevant. If more than one environment is possible, ask a concrete question such as “问题出在预发布还是生产？大约几点，哪个时区？” Wait for the answer before **any** remote call, including preflight. Never try several environments, guess from a branch or use a default organization.

Distinguish the product environment from the user's **production NyxID** identity, even for a preview deployment. Confirm that identity and the saved profile privately. Validate the production origin independently of logs and example configurations. Stay on the same account and transport. Stop if the profile, checkout or permissions change. Do not ask for tokens, inspect secret files or change logins, permissions or connections. If a connection is missing, tell the user what to connect or restore in production NyxID. Resume with the same target and a new preflight.

## Check the connection before reading logs

Use a trusted NyxID connector or the CLI path below. Both paths require a non-provisioning inventory. Check installed help against the current service contract. Keep raw responses and errors outside the conversation. When there are several matching connections, ask which existing connection the user intends. Pin its **user service ID** on every request. A catalog listing alone cannot confirm that the user has a working connection.

### Personal session through a connector

1. Check the authenticated subject. On supported versions `GET /api/v1/user-services` lists personal and inherited routes without provisioning. Ordinary `/keys` can provision services and `/keys/{id}` can reconcile pending OAuth connections. Avoid both for a read-only investigation.
2. Match the catalog ID to the verified production chrono-cd catalog entry. Pin an existing user service ID for this person. Confirm active access, inherited restrictions, credential readiness and the availability of any bound node through a trusted, read-only connector or operator view. A route alone establishes none of these.
3. Use a connector that pins `GET /api/v1/proxy/{user_service_id}/api/v1/...` and processes the response privately. Confirm reachability with the scoped reads below. Stop and name the missing capability when any prerequisite is unavailable.

### Dedicated Agent Key through the CLI

1. Use `openchrono logs` (`linux-x86_64` and `macos-aarch64` only; stop and report if `openchrono` is missing or the platform is unsupported) with a dedicated production profile on `https://api.nyxid.ai`. First verify the profile type and non-secret Agent Key ID through trusted account metadata. Obtain the chrono-cd catalog ID independently. Ordinary sessions can refresh on use. Never create a key for diagnosis.
2. The helper checks `whoami`, the expected subject, key ID and proxy scope before checking the catalog ID, slug and route in `service list`. It refuses ordinary user inventory. Confirm an authorized dispatch path for a bound route. An unavailable node does not authorize a different connection.
3. Each CLI call resolves the profile separately. The final identity check detects some changes but these calls are not atomic. Use a connector bound to a stable authenticated session if the profile can change while reading. A read can create an audit event or an approval request. Stop on a pending approval and check that request with the user before any retry.

### Verify the account and app

Use the writer endpoint for the authorized `account` and app identity checks. A reader-only installation may lack `/account`. In that case stop before logs. Never switch to a more privileged route on your own.

Only the NyxID proxy service `chrono-cd` may read the app. Use GET, preserve the explicit `org_id` for every scoped call, and check the command result, proxy status and response shape. For an internal namespace, establish an existing cluster binding before the first scoped request. Even a first read can bind a new namespace.

1. Ordinary access uses `api/v1/account`. Check the subject and selected owner type. Check `api/v1/projects/{project}/apps/{app}?view=identity` against the owner, project, name, namespace and known immutable ID. Recheck it after reading logs to detect replacement.
2. For an existing app viewer grant use `api/v1/account?org_id=ORG&app_id=ID` on the writer. Check the exact IDs, current versioned grants for this person and app, and `account.self`, `app.view` and `logs.read`. Read the restricted app view by name with `org_id` and verify the immutable app ID and service. Use the least privileged existing identity. Ordinary access can take precedence on a dual-role account. Stop on an unexpected projection. Never broaden access to obtain hidden text.
3. A successful preflight establishes the checked connection and app. The ordinary identity view has no service roster. Verify the service in trusted deployment records. The scoped log read checks service membership and log access. A viewer may receive only timestamps, counts and severity.

## Run a bounded read

From the client repository root, supply one small private JSON record on standard input. Use the user's selected environment separately as `--environment`. The record must come from the verified profile and deployment mapping. Never construct it from untrusted log contents. The label must agree with the selection. The owner, project, app and service select the actual resource. Never commit this input. The example is fictional.

```json
{"environment":"preview","profile":"work","subject":"sample-user","agent_key_id":"sample-key","catalog_service_id":"sample-catalog","scope":"org:example","project":"sample","app":"catalog","service":"api"}
```

Use `profile: null` only for a verified default. The scope is `personal`, `org:ID` or `internal:NAMESPACE`. For an existing internal binding add `"bound_namespace":"NAMESPACE"` from the binding record. Optional fields are `connection` for an exact user service ID and `app_id` to pin an immutable ID. Add `"viewer":true` only with the exact organization and app ID. For ordinary history in an internal namespace only, add `"jobs":["daily"]` for up to eight distinct job names verified against this service’s deployment mapping. The helper checks the service and those jobs against the returned pod names. For a mixed rollout, do not guess the job roster. Confirm cluster placement against trusted deployment records. Keep credentials and unrelated fields out. The CLI passes route names and IDs to the local process. Use a private host and protect the command transcript.

Let `target` refer to the private record and `environment` to the confirmed selection. Run preflight, then only the one read you need. Each read repeats the preflight.

```sh
openchrono logs check --environment "$environment" < "$target"
```

For a past incident use a narrow UTC interval, for example `2026-01-10T09:00:00Z` to `2026-01-10T09:05:00Z`. The helper requests at most 100 lines through `/telemetry/logs`. Start with `all` for a successful comparison. Use `errors` or `warnings` only for the selected subset. To surface safe `(event, method, route, status)` error groups with `count`, `first_time` and `last_time` on ordinary (non-viewer) reads, pass reviewed repository files via `--routes-file` (an OpenAPI JSON document with `"paths"` or a JSON array of route templates; `{*path}` and `{user-id}` placeholders are accepted, and any non-matching OpenAPI routes are skipped and counted in `declared_entries_ignored`) and `--events-file` (a JSON array of declared event names), or include `"known_routes"` / `"known_events"` in the private target record:

```sh
openchrono logs history --environment "$environment" \
  --start "$start_utc" --end "$end_utc" --preset all \
  --routes-file api/openapi.json --events-file api/events.json < "$target"
```

For a current failure use `/logs`. Without a pod this reads up to 100 lines from each service replica. Use that scope only if intended. For one replica supply `--pod`, adding `--previous` only to examine a stopped instance.

```sh
openchrono logs live --environment "$environment" --pod "$pod" < "$target"
```

For an ordinary read, optionally include one `match` field in the private input, for example `"match":{"event":"PAGE_READY"}`. `event`, `request_id` and `trace_id` compare exact structured values. `contains` checks a substring for discovery only. Never use it to identify a request. Do not include sensitive text or secrets in a match. Omit both `match` and `jobs` for preflight (`openchrono logs check`). Both `match` and `jobs` are checked locally. They never narrow what the service returns. The history preset selects one of the service’s fixed expressions. Never pass a custom expression. On ordinary reads, `openchrono logs` prints `route` and `event` values **only** when they match the declared allowlist AND pass the Verus-proved second-barrier pattern check (without a declared list, only fixed-set `method` and `status` codes, counts, UTC timestamps, and `count`/`min`/`max` summaries of allowlisted numeric metric fields—for example `{"duration_ms":{"count":1,"max":401,"min":401}}`—are printed, and unknown `route` / `event` occurrences are counted in `withheld_fields`). Viewer reads stay restricted to severity counts, timestamps and gaps. Never write ad-hoc local log readers or send raw logs to another service.

## Stop or continue from evidence

- **Denied or missing** — the CLI can return exit 1 without an envelope for 401, 403, 404, 429 or 503. Report the failed stage and the missing evidence. Never infer an HTTP status from raw error text. With an explicit status, stop on 401 or 403. Check the confirmed mapping and membership on 404 without probing other owners. Treat a timeout, rate limit or 503 as missing evidence. Check pending requests privately in NyxID Approvals before any retry. Wait for the existing request. Do not issue a duplicate.
- **Incomplete** — narrow a truncated result, even if empty. Distinguish no visible replica, no retained previous instance and a change during the read. Recheck status after a restart and compare timestamps, container identity and restart counts. A tail has unknown coverage. Hidden fields, unmatched filters, missing ownership stamps, sampling, retention and duplicate collection can all affect the result. A preset is a text filter and can disagree with the severity field. The supported query strings and deployment pod format follow the chrono-cd service contract. Stop on a different contract and compare the version before interpreting it. Counts and extrema do not establish a per-request trace. Exact matches consider direct fields, nested `fields`, and the equivalent flattened collector fields. Ambiguous rows are reported separately.
- **Revision** — use trusted deployment records and, when needed and permitted, `/status` and bounded `/revisions` through the same proxy. Match the image digest and rollout window to the source commit. Compare a failing operation and a successful neighbor. When a release overlaps the incident, identify which version handled it or state that uncertainty. Never assume the current branch was deployed.

Return to the main workflow to test the mechanism against the code. Do not trigger a live request, access a cluster or database directly, or apply a change during diagnosis.
