//! Synthetic-data behavior and adversarial redaction tests for `openchrono logs` (`#11`, `#13`).

use openchrono::logs::{
    CliOutcome, MAX_STDERR_BYTES, MAX_STDOUT_BYTES, Stop, execute_with_io, invoke_subprocess,
    parse_cli_args, parse_utc_z,
};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};

const START: &str = "2026-01-10T09:00:00Z";
const END: &str = "2026-01-10T09:05:00Z";
const PRIVATE: &str = "synthetic-private-content";

fn viewer_permissions() -> Vec<&'static str> {
    vec![
        "account.self",
        "app.view",
        "status.read",
        "history.read",
        "files.list",
        "logs.read",
        "metrics.read",
        "traces.read",
    ]
}

fn configured_conn() -> Value {
    json!({
        "id": "connection-a",
        "catalog_service_slug": "chrono-cd",
        "slug": "chrono-cd",
        "catalog_service_id": "chrono-catalog",
        "service_type": "http",
        "is_active": true,
        "credential_missing": false,
        "connected": true,
        "status": "active",
        "connection_status": null,
        "credential_source": {"type": "personal"},
        "label": PRIVATE,
    })
}

fn grant_view(app_id: &str, role: &str) -> Value {
    json!({
        "id": format!("grant-{role}"),
        "version": 1,
        "schema_version": 2,
        "principal_type": "person",
        "principal_id": "sample-subject",
        "role": role,
        "app_id": app_id,
        "path_prefix": "",
        "content_types": [],
        "expired": false,
        "expires_soon": false,
    })
}

fn history_rows(records: &[Value]) -> Value {
    let lines: Vec<Value> = records
        .iter()
        .map(|rec| {
            let mut m = Map::new();
            m.insert("_time".to_owned(), json!(START));
            m.insert("chrono_owner_id".to_owned(), json!("sample-subject"));
            m.insert("chrono_app_id".to_owned(), json!("catalog-id"));
            if let Some(obj) = rec.as_object() {
                for (k, v) in obj {
                    m.insert(k.clone(), v.clone());
                }
            }
            Value::Object(m)
        })
        .collect();
    json!({
        "lines": lines,
        "service": "api",
        "start": START,
        "end": END,
        "query": "*",
        "count": lines.len(),
        "limit": 100,
        "truncated": false,
    })
}

#[derive(Clone)]
enum MockReply {
    Json(Value),
    Raw(i32, Vec<u8>, Vec<u8>),
}

struct LogsHarness {
    target: Value,
    user: Value,
    rows: Vec<Value>,
    account: Value,
    app: Value,
    result: Value,
    replies: BTreeMap<usize, MockReply>,
    env: BTreeMap<String, String>,
    now_utc: (i64, u32),
    commands: Vec<Vec<String>>,
}

impl LogsHarness {
    fn new() -> Self {
        let now_utc = parse_utc_z("2026-01-10T09:00:00Z").expect("valid fixed clock");
        Self {
            target: json!({
                "environment": "preview",
                "project": "sample",
                "app": "catalog",
                "service": "api",
                "profile": "example",
                "scope": "personal",
                "subject": "sample-subject",
                "agent_key_id": "key",
                "catalog_service_id": "chrono-catalog",
            }),
            user: json!({
                "id": "sample-subject",
                "credential_type": "agent_key",
                "agent_key_id": "key",
                "scopes": ["proxy"],
                "allow_all_services": false,
                "status": "active",
                "allowed_service_ids": ["connection-a"],
            }),
            rows: vec![configured_conn()],
            account: json!({
                "subject": "sample-subject",
                "owner_type": "person",
                "can_deploy": false,
                "namespace": "test-ns",
            }),
            app: json!({
                "app_id": "catalog-id",
                "name": "catalog",
                "project": "sample",
                "owner": "sample-subject",
                "namespace": "test-ns",
            }),
            result: json!({
                "service": "api",
                "pods": [{"pod": "api-7d4b-xk2p9", "logs": PRIVATE}],
            }),
            replies: BTreeMap::new(),
            env: BTreeMap::new(),
            now_utc,
            commands: Vec::new(),
        }
    }

    fn run_raw(
        &mut self,
        extra_args: &[&str],
        stdin_override: Option<&[u8]>,
    ) -> (i32, Option<Value>, String) {
        self.commands.clear();
        let mut cli_vec = vec!["--environment".to_owned(), "preview".to_owned()];
        for a in extra_args {
            cli_vec.push((*a).to_owned());
        }
        let mut raw_start_opt: Option<String> = None;
        let mut raw_end_opt: Option<String> = None;
        let mut arg_i = 0usize;
        while arg_i < cli_vec.len() {
            if cli_vec[arg_i] == "--start" {
                raw_start_opt = cli_vec.get(arg_i + 1).cloned();
                arg_i += 2;
                continue;
            }
            if let Some(v) = cli_vec[arg_i].strip_prefix("--start=") {
                raw_start_opt = Some(v.to_owned());
            } else if cli_vec[arg_i] == "--end" {
                raw_end_opt = cli_vec.get(arg_i + 1).cloned();
                arg_i += 2;
                continue;
            } else if let Some(v) = cli_vec[arg_i].strip_prefix("--end=") {
                raw_end_opt = Some(v.to_owned());
            }
            arg_i += 1;
        }
        let expected_start_enc = raw_start_opt.map(|s| s.replace(':', "%3A"));
        let expected_end_enc = raw_end_opt.map(|s| s.replace(':', "%3A"));

        let parsed = match parse_cli_args(&cli_vec) {
            CliOutcome::Parsed(p) => p,
            CliOutcome::UsageError => {
                return (
                    2,
                    None,
                    "Stopped: invalid arguments, see --help\n".to_owned(),
                );
            }
            CliOutcome::Help(h) => return (0, Some(json!(h)), String::new()),
        };

        let target_bytes = match stdin_override {
            Some(b) => b.to_vec(),
            None => self.target.to_string().into_bytes(),
        };

        let expected_conn = self
            .target
            .get("connection")
            .and_then(Value::as_str)
            .unwrap_or("connection-a")
            .to_owned();
        let profile_is_some = !self.target["profile"].is_null();
        let expected_prof = self.target["profile"]
            .as_str()
            .unwrap_or("example")
            .to_owned();
        let user_clone = self.user.clone();
        let rows_clone = self.rows.clone();
        let account_clone = self.account.clone();
        let app_clone = self.app.clone();
        let result_clone = self.result.clone();
        let replies_clone = self.replies.clone();
        let commands_ref = &mut self.commands;

        let mut invoker = |command: &[String]| -> Result<(i32, Vec<u8>, Vec<u8>), Stop> {
            assert_eq!(command[0], "nyxid");
            let mut tail = vec![
                "--base-url".to_owned(),
                "https://api.nyxid.ai".to_owned(),
                "--output".to_owned(),
                "json".to_owned(),
            ];
            if profile_is_some {
                tail.push("--profile".to_owned());
                tail.push(expected_prof.clone());
            }
            assert_eq!(&command[command.len() - tail.len()..], tail.as_slice());
            let invocation: Vec<String> = command[1..command.len() - tail.len()].to_vec();
            commands_ref.push(invocation.clone());
            let call_idx = commands_ref.len();

            if let Some(ov) = replies_clone.get(&call_idx) {
                return match ov {
                    MockReply::Json(v) => {
                        Ok((0, v.to_string().into_bytes(), PRIVATE.as_bytes().to_vec()))
                    }
                    MockReply::Raw(c, out, err) => Ok((*c, out.clone(), err.clone())),
                };
            }

            let reply_json = if invocation == ["whoami"] {
                user_clone.clone()
            } else if invocation == ["service", "list"] {
                json!({ "keys": rows_clone })
            } else {
                assert_eq!(&invocation[..3], ["proxy", "request", "chrono-cd"]);
                assert_eq!(
                    &invocation[4..],
                    [
                        "--method",
                        "GET",
                        "--via-service",
                        expected_conn.as_str(),
                        "--envelope"
                    ]
                );
                let path = &invocation[3];
                let body = if path.starts_with("api/v1/account") {
                    account_clone.clone()
                } else if path.contains("/telemetry/logs?") {
                    let (_, query) = path.split_once('?').expect("history query string");
                    let req_start = query
                        .split('&')
                        .find_map(|kv| kv.strip_prefix("start="))
                        .expect("history query must include start=");
                    let req_end = query
                        .split('&')
                        .find_map(|kv| kv.strip_prefix("end="))
                        .expect("history query must include end=");
                    if let Some(exp_s) = expected_start_enc.as_deref() {
                        assert_eq!(
                            req_start, exp_s,
                            "history request must send exact `start` parameter, got: {path}"
                        );
                    }
                    if let Some(exp_e) = expected_end_enc.as_deref() {
                        assert_eq!(
                            req_end, exp_e,
                            "history request must send exact `end` parameter (distinct from `start`), got: {path}"
                        );
                    }
                    let req_limit: i64 = query
                        .split('&')
                        .find_map(|kv| kv.strip_prefix("limit="))
                        .expect("history query must include limit=")
                        .parse()
                        .expect("integer history limit");
                    let mut body = result_clone.clone();
                    if body.get("limit").is_some() {
                        body["limit"] = json!(req_limit);
                    }
                    assert_eq!(
                        req_limit, 100,
                        "history request must send limit=100, got: {path}"
                    );
                    body
                } else if path.contains("/logs?") {
                    let (_, query) = path.split_once('?').expect("live query string");
                    let req_tail: i64 = query
                        .split('&')
                        .find_map(|kv| kv.strip_prefix("tail="))
                        .expect("live query must include tail=")
                        .parse()
                        .expect("integer live tail");
                    assert_eq!(
                        req_tail, 100,
                        "live request must send tail=100, got: {path}"
                    );
                    let req_previous = query.split('&').any(|kv| kv == "previous=true");
                    let mut body = result_clone.clone();
                    if !req_previous && body.get("previous") == Some(&Value::Bool(true)) {
                        body["previous"] = json!(false);
                    }
                    body
                } else {
                    assert!(
                        path.starts_with("api/v1/projects/sample/apps/catalog?"),
                        "unexpected path: {path}"
                    );
                    app_clone.clone()
                };
                json!({
                    "body": body,
                    "status": 200,
                    "headers": { "x-request-id": PRIVATE },
                })
            };
            Ok((
                0,
                reply_json.to_string().into_bytes(),
                PRIVATE.as_bytes().to_vec(),
            ))
        };

        let outcome = execute_with_io(
            &parsed,
            &target_bytes,
            &self.env,
            self.now_utc,
            &mut invoker,
        );
        match outcome {
            Ok(val) => {
                let s = val.to_string();
                assert!(
                    !s.contains(PRIVATE),
                    "PRIVATE content leaked into stdout JSON: {s}"
                );
                assert!(!format!("{:?}", self.commands).contains(PRIVATE));
                (0, Some(val), String::new())
            }
            Err(Stop(reason)) => {
                let err_str = format!("Stopped: {reason}\n");
                assert!(
                    !err_str.contains(PRIVATE),
                    "PRIVATE content leaked into stderr: {err_str}"
                );
                assert!(!format!("{:?}", self.commands).contains(PRIVATE));
                (1, None, err_str)
            }
        }
    }

    fn invoke_ok(&mut self, args: &[&str]) -> Value {
        let (code, val, err) = self.run_raw(args, None);
        assert_eq!(code, 0, "expected exit 0, got {code} ({err})");
        val.unwrap()
    }

    fn invoke_err(&mut self, args: &[&str], expected_code: i32, stdin: Option<&[u8]>) -> String {
        let (code, _, err) = self.run_raw(args, stdin);
        assert_eq!(
            code, expected_code,
            "expected exit {expected_code}, got {code} ({err})"
        );
        err
    }
}

#[test]
fn preflight_does_not_read_logs_and_checks_readiness() {
    let mut h = LogsHarness::new();
    let res = h.invoke_ok(&["check"]);
    assert_eq!(res["logs"], "not read");
    assert_eq!(h.commands[0], vec!["whoami"]);
    assert_eq!(h.commands[1], vec!["service", "list"]);
    assert_eq!(h.commands[2][3], "api/v1/account");
    assert_eq!(
        h.commands[3][3],
        "api/v1/projects/sample/apps/catalog?view=identity"
    );
    assert_eq!(h.commands[4], vec!["whoami"]);

    h.target["profile"] = Value::Null;
    assert_eq!(h.invoke_ok(&["check"])["app"], "matched");
    h.target["profile"] = json!("example");

    for bad_reason in [
        json!([]),
        json!(false),
        json!(0),
        json!({}),
        json!("offline"),
    ] {
        let mut conn = configured_conn();
        conn["execution_unavailable_reason"] = bad_reason;
        h.rows = vec![conn];
        let err = h.invoke_err(&["check"], 1, None);
        assert!(err.contains("not ready"), "got: {err}");
        assert_eq!(h.commands.len(), 2);
    }
}

#[test]
fn malformed_or_ambiguous_input_and_selectors_fail_locally_before_nyxid() {
    let mut h = LogsHarness::new();
    let oversized = "x".repeat(8193);
    let dup_json = format!(
        "{{\"environment\":\"preview\",{}",
        &h.target.to_string()[1..]
    );
    for blob in [
        "".as_bytes(),
        "{".as_bytes(),
        "null".as_bytes(),
        "[]".as_bytes(),
        oversized.as_bytes(),
        dup_json.as_bytes(),
    ] {
        h.invoke_err(&["check"], 1, Some(blob));
        assert!(h.commands.is_empty());
    }

    for patch_obj in [
        json!({"environment": "production"}),
        json!({"project": "a/b"}),
        json!({"service": ".."}),
        json!({"app": "value?org=foo"}),
        json!({"profile": ""}),
        json!({"scope": "internal"}),
        json!({"scope": "internal:example"}),
        json!({"scope": "org:internal"}),
        json!({"connection": ""}),
        json!({"subject": ""}),
        json!({"viewer": true}),
        json!({"token": PRIVATE}),
        json!({"pod": ""}),
        json!({"match": {"trace_id": PRIVATE}}),
        json!({"app_id": ""}),
    ] {
        let mut merged = h.target.clone();
        for (k, v) in patch_obj.as_object().unwrap() {
            merged[k] = v.clone();
        }
        h.invoke_err(&["check"], 1, Some(merged.to_string().as_bytes()));
        assert!(h.commands.is_empty());
    }

    for opts in [
        &["live", "--pod", ""][..],
        &["live", "--previous"],
        &["live", "--pod", "other-aaa"],
        &["check", "--pod", "api-a"],
        &["history"],
        &["history", "--start", START, "--end", END, "--pod", "api-a"],
        &["live", "--start", ""],
        &["live", "--preset", "all"],
        &["history", "--start", START, "--end", START],
        &["history", "--start", END, "--end", START],
        &["history", "--start", START, "--end", "2026-03-10T09:05:00Z"],
        &[
            "history",
            "--start",
            START,
            "--end",
            "2026-01-10T09:06:00+05:00",
        ],
        &["history", "--start", "2026-02-30T00:00:00Z", "--end", END],
    ] {
        h.invoke_err(opts, 1, None);
        assert!(h.commands.is_empty(), "commands ran for {opts:?}");
    }

    for bad_cli in [
        &["check", "--environment=production"][..],
        &["history", "--start", START, "--end", END, "--end", END],
        &["live", "--pod", "api-a", "--pod=api-b"],
        &["check", "--env", "other"],
        &["history", "--preset", PRIVATE],
        &[PRIVATE],
    ] {
        h.invoke_err(bad_cli, 2, None);
        assert!(h.commands.is_empty());
    }
}

#[test]
fn ambient_env_agent_key_and_connection_gates_block_proxy() {
    let mut h = LogsHarness::new();
    for env_key in [
        "NYXID_ACCESS_TOKEN",
        "NYXID_API_KEY",
        "NYXID_PROFILE",
        "NYXID_URL",
    ] {
        h.env.clear();
        h.env.insert(env_key.to_owned(), PRIVATE.to_owned());
        h.invoke_err(&["live"], 1, None);
        assert!(h.commands.is_empty());
    }
    h.env.clear();

    let valid_user = h.user.clone();
    for bad_user in [
        json!({}),
        json!({"id": "sample-subject"}),
        {
            let mut u = valid_user.clone();
            u["status"] = json!("expired");
            u
        },
        {
            let mut u = valid_user.clone();
            u["id"] = json!("wrong");
            u
        },
        {
            let mut u = valid_user.clone();
            u["scopes"] = json!(["read"]);
            u
        },
        {
            let mut u = valid_user.clone();
            u["allowed_service_ids"] = json!([]);
            u
        },
        {
            let mut u = valid_user.clone();
            u["allow_all_services"] = json!(true);
            u
        },
    ] {
        h.user = bad_user;
        h.invoke_err(&["live"], 1, None);
        assert_eq!(h.commands.len(), 1);
    }
    h.user = valid_user;

    let mut wrong_grant = h.user.clone();
    wrong_grant["allowed_service_ids"] = json!(["connection-b"]);
    h.user = wrong_grant;
    h.invoke_err(&["live"], 1, None);
    assert_eq!(h.commands.len(), 2);
}

#[test]
fn scoped_identity_pinning_viewer_grants_and_stage_error_redaction() {
    let mut h = LogsHarness::new();
    h.target["scope"] = json!("org:example");
    h.target["connection"] = json!("connection-b");
    h.target["app_id"] = json!("catalog-id");
    h.user["allow_all_services"] = json!(true);
    h.user["allowed_service_ids"] = json!([]);
    let mut conn_b = configured_conn();
    conn_b["id"] = json!("connection-b");
    conn_b["credential_source"] = json!({"type": "org", "allowed": true});
    h.rows.push(conn_b);
    h.account["owner_type"] = json!("org");
    h.app["owner"] = json!("example");

    h.invoke_ok(&["live"]);
    assert_eq!(
        vec![
            h.commands[2][3].as_str(),
            h.commands[3][3].as_str(),
            h.commands[4][3].as_str(),
            h.commands[5][3].as_str(),
        ],
        vec![
            "api/v1/account?org_id=example",
            "api/v1/projects/sample/apps/catalog?org_id=example&view=identity",
            "api/v1/projects/sample/apps/catalog/logs?org_id=example&service=api&tail=100",
            "api/v1/projects/sample/apps/catalog?org_id=example&view=identity",
        ]
    );

    // Internal scope encodes `org_id=internal%3Aexample`
    h.target["scope"] = json!("internal:example");
    h.target["bound_namespace"] = json!("example");
    h.app["owner"] = json!("internal:example");
    h.app["namespace"] = json!("example");
    h.account["namespace"] = json!("example");
    h.account["owner_type"] = json!("internal");
    h.invoke_ok(&["live"]);
    assert!(
        h.commands[2..6]
            .iter()
            .all(|c| c[3].contains("org_id=internal%3Aexample"))
    );

    // Failed GET reports only stage and fixed diagnostic without leaking HTTP codes or PRIVATE text
    let mut h2 = LogsHarness::new();
    for (idx, stage) in [
        (3usize, "account"),
        (4, "app identity"),
        (5, "log"),
        (6, "app recheck"),
    ] {
        for status in [401, 403, 404, 409, 429, 503] {
            h2.replies.clear();
            let raw_out = json!({"status": status, "body": PRIVATE})
                .to_string()
                .into_bytes();
            let raw_err = format!("HTTP {status}: {PRIVATE}").into_bytes();
            h2.replies.insert(idx, MockReply::Raw(1, raw_out, raw_err));
            let err = h2.invoke_err(&["live"], 1, None);
            assert_eq!(
                err,
                format!(
                    "Stopped: {stage} GET failed, check the selected connection and permissions\n"
                )
            );
            assert_eq!(h2.commands.len(), idx);
        }
    }

    // Mid-read app replacement and profile change withhold evidence immediately
    h2.replies.clear();
    h2.replies.insert(
        6,
        MockReply::Json(json!({
            "status": 200,
            "body": {
                "app_id": "replacement",
                "name": "catalog",
                "project": "sample",
                "owner": "sample-subject",
                "namespace": "test-ns"
            }
        })),
    );
    let err_rep = h2.invoke_err(&["live"], 1, None);
    assert!(
        err_rep.contains("app changed during the read, evidence withheld"),
        "got: {err_rep}"
    );
    h2.replies.clear();
    let mut changed_user = h2.user.clone();
    changed_user["agent_key_id"] = json!("other-key");
    h2.replies.insert(7, MockReply::Json(changed_user));
    let err_prof = h2.invoke_err(&["live"], 1, None);
    assert!(
        err_prof.contains("profile changed during the read, evidence withheld"),
        "got: {err_prof}"
    );

    // Viewer path stays strictly restricted (no `groups`, no `withheld_fields`, no `withheld_records`)
    let mut hv = LogsHarness::new();
    hv.target["scope"] = json!("org:example");
    hv.target["app_id"] = json!("viewer-app");
    hv.target["viewer"] = json!(true);
    hv.account = json!({
        "org_id": "example",
        "app_id": "viewer-app",
        "permissions": viewer_permissions(),
        "grants": [
            grant_view("viewer-app", "viewer"),
            {
                "id": "grant-expiring",
                "version": 1,
                "schema_version": 2,
                "principal_type": "person",
                "principal_id": "sample-subject",
                "role": "operator",
                "app_id": "viewer-app",
                "expired": false,
                "expires_at": "2026-01-10T10:00:00.001+01:00"
            }
        ]
    });
    hv.app = json!({
        "app_id": "viewer-app",
        "name": "catalog",
        "project": "sample",
        "generation": 3,
        "revision": 12,
        "services": ["api"]
    });
    hv.result = json!({
        "count": 2,
        "lines": [
            {"time": "2026-01-10T09:02:00Z", "pod": "api-a-b", "level": "ERROR"},
            {"time": "2026-01-10T09:01:00Z", "pod": "api-a-b", "level": "WARN"}
        ],
        "truncated": false
    });
    let viewer_out = hv.invoke_ok(&["history", "--start", START, "--end", END]);
    assert_eq!(viewer_out["levels"], json!({"ERROR": 1, "WARN": 1}));
    assert!(viewer_out.get("groups").is_none());
    assert!(viewer_out.get("withheld_fields").is_none());
    assert!(viewer_out.get("withheld_records").is_none());

    // Viewer rejects declared allowlists
    hv.target["known_routes"] = json!(["/api/healthz"]);
    hv.invoke_err(&["history", "--start", START, "--end", END], 1, None);
}

#[test]
fn issue_11_ordinary_reads_group_declared_allowlists_and_withhold_secrets_tokens_urls_and_pii() {
    let fake_sk = format!("sk_{}_{}", "example", "x".repeat(20));
    let fake_ghp = format!("ghp_{}", "z".repeat(30));
    let fake_hook = format!("/hooks/{fake_sk}");
    let fake_tok_path = format!("/t/{fake_ghp}");

    // 1. Without declared lists: ONLY fixed-set `method`, `status`, `count`, `first_time`, `last_time` are printed!
    let mut h = LogsHarness::new();
    h.result = history_rows(&[
        json!({
            "_time": "2026-01-10T09:03:00Z",
            "_msg": json!({
                "level": "ERROR",
                "event": "order_failed",
                "method": "POST",
                "route": "/orders/{order_id}",
                "status": 503,
                "duration_ms": 410,
                "message": PRIVATE
            }).to_string()
        }),
        json!({
            "_time": "2026-01-10T09:01:00Z",
            "_msg": json!({
                "level": "ERROR",
                "event": "order_failed",
                "method": "POST",
                "route": "/orders/{order_id}",
                "status": 503,
                "duration_ms": 220,
                "message": PRIVATE
            }).to_string()
        }),
    ]);
    let no_list = h.invoke_ok(&["history", "--start", START, "--end", END]);
    assert_eq!(no_list["groups"].as_array().unwrap().len(), 1);
    assert_eq!(
        no_list["groups"][0],
        json!({
            "count": 2,
            "event": null,
            "first_time": "2026-01-10T09:01:00Z",
            "last_time": "2026-01-10T09:03:00Z",
            "method": "POST",
            "route": null,
            "status": 503,
        })
    );
    assert_eq!(
        no_list["withheld_fields"],
        json!({"event": 2, "route": 2}),
        "without a declared list, route and event must be withheld and counted"
    );

    // 2. With reviewed OpenAPI `--routes-file` and `--events-file`:
    //    Declared templates/events are printed; EVERY adversarial value from the #11 review table is withheld!
    let tmp = tempfile::tempdir().expect("tempdir");
    let openapi_path = tmp.path().join("openapi.json");
    let events_path = tmp.path().join("events.json");
    fs::write(
        &openapi_path,
        json!({
            "openapi": "3.1.0",
            "paths": {
                "/users/settings": {},
                "/orders/{order_id}": {},
                "/reset/{token}": {}
            }
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        &events_path,
        json!(["http_request", "order_failed", "db_timeout"]).to_string(),
    )
    .unwrap();

    let adversarial_records = vec![
        // Admitted error group (2 occurrences across 09:04 and 09:01)
        json!({
            "_time": "2026-01-10T09:04:00Z",
            "_msg": json!({
                "level": "ERROR",
                "event": "order_failed",
                "method": "POST",
                "route": "/orders/{order_id}",
                "status": 503,
                "detail": PRIVATE
            }).to_string()
        }),
        json!({
            "_time": "2026-01-10T09:04:00Z",
            "_msg": json!({
                "level": "ERROR",
                "event": "http_request",
                "method": "GET",
                "route": "/reset/Xk29sLqPz81mVbTn4wRy",
                "status": 401
            }).to_string()
        }),
        json!({
            "_time": "2026-01-10T09:03:50Z",
            "_msg": json!({
                "level": "ERROR",
                "event": fake_sk,
                "method": "POST",
                "route": fake_hook,
                "status": 403
            }).to_string()
        }),
        json!({
            "_time": "2026-01-10T09:03:40Z",
            "_msg": json!({
                "level": "WARN",
                "event": fake_ghp,
                "method": "GET",
                "route": fake_tok_path,
                "status": 401
            }).to_string()
        }),
        json!({
            "_time": "2026-01-10T09:03:30Z",
            "_msg": json!({
                "level": "INFO",
                "event": "13800138000",
                "method": "GET",
                "route": "/users/alice.smith",
                "status": 200
            }).to_string()
        }),
        json!({
            "_time": "2026-01-10T09:03:20Z",
            "_msg": json!({
                "level": "INFO",
                "event": "100004821",
                "method": "GET",
                "route": "/users/zhang-wei",
                "status": 200
            }).to_string()
        }),
        json!({
            "_time": "2026-01-10T09:03:10Z",
            "_msg": json!({
                "level": "INFO",
                "event": "http_request",
                "method": "GET",
                "route": "/orders/ORD-2026-004512",
                "status": 404
            }).to_string()
        }),
        json!({
            "_time": "2026-01-10T09:02:00Z",
            "_msg": json!({
                "level": "INFO",
                "event": "http_request",
                "method": "GET",
                "route": "https://internal.example.invalid/api?token=secret",
                "status": 999
            }).to_string()
        }),
        json!({
            "_time": "2026-01-10T09:01:00Z",
            "_msg": json!({
                "level": "ERROR",
                "event": "order_failed",
                "method": "POST",
                "route": "/orders/{order_id}",
                "status": 503
            }).to_string()
        }),
    ];
    h.result = history_rows(&adversarial_records);

    let with_lists = h.invoke_ok(&[
        "history",
        "--start",
        START,
        "--end",
        END,
        "--routes-file",
        openapi_path.to_str().unwrap(),
        "--events-file",
        events_path.to_str().unwrap(),
    ]);
    let serialized = with_lists.to_string();
    for forbidden in [
        "Xk29sLqPz81mVbTn4wRy",
        fake_sk.as_str(),
        fake_ghp.as_str(),
        "alice.smith",
        "zhang-wei",
        "ORD-2026-004512",
        "13800138000",
        "100004821",
        "internal.example.invalid",
        "token=secret",
        "999",
        PRIVATE,
    ] {
        assert!(
            !serialized.contains(forbidden),
            "forbidden secret/PII/URL leaked in summary output: {forbidden} -> {serialized}"
        );
    }

    // Admitted `(order_failed, POST, /orders/{order_id}, 503)` group is surfaced with count=2 and exact timestamps!
    let groups = with_lists["groups"].as_array().unwrap();
    let order_err_group = groups
        .iter()
        .find(|g| g["event"] == "order_failed")
        .expect("declared order_failed group must be present");
    assert_eq!(
        *order_err_group,
        json!({
            "count": 2,
            "event": "order_failed",
            "first_time": "2026-01-10T09:01:00Z",
            "last_time": "2026-01-10T09:04:00Z",
            "method": "POST",
            "route": "/orders/{order_id}",
            "status": 503,
        })
    );
    assert_eq!(with_lists["withheld_fields"]["route"], 7);
    assert_eq!(with_lists["withheld_fields"]["event"], 4);
    assert_eq!(with_lists["withheld_fields"]["status"], 1);
    assert_eq!(with_lists["withheld_records"], 0);

    // 3. Second barrier ignores unsafe/unusual entries in declared allowlists (`declared_entries_ignored`)
    //    and never prints them even when present in both the file and log rows (#11, #25).
    let poisoned_events = tmp.path().join("poisoned_events.json");
    fs::write(
        &poisoned_events,
        json!(["13800138000", "order_failed"]).to_string(),
    )
    .unwrap();
    let res_poison = h.invoke_ok(&[
        "history",
        "--start",
        START,
        "--end",
        END,
        "--events-file",
        poisoned_events.to_str().unwrap(),
    ]);
    assert_eq!(res_poison["declared_entries_ignored"], 1);
    assert!(!res_poison.to_string().contains("13800138000"));
    assert!(
        res_poison["groups"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["event"] == "order_failed")
    );
}

fn install_nyxid_standin(dst: &std::path::Path) {
    fs::copy(env!("CARGO_BIN_EXE_test_standin"), dst).unwrap();
    fs::set_permissions(dst, fs::Permissions::from_mode(0o755)).unwrap();
    let mut cfg_os = dst.as_os_str().to_os_string();
    cfg_os.push(".standin.json");
    fs::write(
        std::path::PathBuf::from(cfg_os),
        r#"{"kind":"nyxid_logs_stub"}"#,
    )
    .unwrap();
}

#[test]
fn subprocess_caps_and_end_to_end_cli_execution() {
    let standin = env!("CARGO_BIN_EXE_test_standin");
    let ok = invoke_subprocess(&[
        standin.to_owned(),
        "--standin-print".to_owned(),
        "1\n".to_owned(),
    ])
    .expect("small command succeeds");
    assert_eq!(ok.0, 0);
    assert_eq!(ok.1, b"1\n");

    let big_out = invoke_subprocess(&[
        standin.to_owned(),
        "--standin-zeros-stdout".to_owned(),
        (MAX_STDOUT_BYTES + 2).to_string(),
    ])
    .expect_err("oversized stdout must stop");
    assert!(big_out.0.contains("too large"));

    let big_err = invoke_subprocess(&[
        standin.to_owned(),
        "--standin-zeros-stderr".to_owned(),
        (MAX_STDERR_BYTES + 2).to_string(),
    ])
    .expect_err("oversized stderr must stop");
    assert!(big_err.0.contains("too large"));

    let missing = invoke_subprocess(&["/nonexistent/nyxid-binary-xyz".to_owned()])
        .expect_err("missing binary must report unavailable");
    assert_eq!(missing.0, "NyxID CLI unavailable");

    // End-to-end `openchrono logs check` CLI execution with a synthetic `nyxid` stub on PATH
    let tmp = tempfile::tempdir().expect("tempdir");
    let fake_nyxid = tmp.path().join("nyxid");
    install_nyxid_standin(&fake_nyxid);

    let path_env = format!(
        "{}:{}",
        tmp.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut child = Command::new(openchrono_tests::openchrono_test_binary())
        .args(["logs", "check", "--environment", "preview"])
        .env("PATH", path_env)
        .env_remove("NYXID_ACCESS_TOKEN")
        .env_remove("NYXID_API_KEY")
        .env_remove("NYXID_PROFILE")
        .env_remove("NYXID_URL")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn openchrono logs check");

    let stdin_json = json!({
        "environment": "preview",
        "project": "sample",
        "app": "catalog",
        "service": "api",
        "profile": "example",
        "scope": "personal",
        "subject": "sample-subject",
        "agent_key_id": "key",
        "catalog_service_id": "chrono-catalog",
    })
    .to_string();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin_json.as_bytes())
        .unwrap();
    let out = child.wait_with_output().expect("wait openchrono logs");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: Value = serde_json::from_slice(&out.stdout).expect("parse cli json");
    assert_eq!(parsed["connection"], "present");
    assert_eq!(parsed["logs"], "not read");
}

#[test]
fn issue_25_non_utf8_env_and_args_multibyte_dates_and_tolerant_openapi_routes() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let tmp = tempfile::tempdir().expect("tempdir");
    let fake_nyxid = tmp.path().join("nyxid");
    install_nyxid_standin(&fake_nyxid);

    let bin = openchrono_tests::openchrono_test_binary().to_path_buf();
    let path_env = format!(
        "{}:{}",
        tmp.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let stdin_json = json!({
        "environment": "preview",
        "project": "sample",
        "app": "catalog",
        "service": "api",
        "profile": "example",
        "scope": "personal",
        "subject": "sample-subject",
        "agent_key_id": "key",
        "catalog_service_id": "chrono-catalog",
    })
    .to_string();

    // 1a. Unrelated non-UTF-8 environment variable does not crash or leak (#25 item 1)
    let non_utf8_unrelated = OsString::from_vec(b"invented-unrelated-\xff".to_vec());
    let mut child_unrelated = Command::new(&bin)
        .args(["logs", "check", "--environment", "preview"])
        .env("PATH", &path_env)
        .env("SOME_UNRELATED_VAR", &non_utf8_unrelated)
        .env_remove("NYXID_ACCESS_TOKEN")
        .env_remove("NYXID_API_KEY")
        .env_remove("NYXID_PROFILE")
        .env_remove("NYXID_URL")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child_unrelated
        .stdin
        .take()
        .unwrap()
        .write_all(stdin_json.as_bytes())
        .unwrap();
    let out_unrelated = child_unrelated.wait_with_output().unwrap();
    assert!(out_unrelated.status.success());
    assert!(
        !String::from_utf8_lossy(&out_unrelated.stderr).contains("invented-unrelated")
            && !String::from_utf8_lossy(&out_unrelated.stdout).contains("invented-unrelated")
    );

    // 1b. Non-UTF-8 NYXID_* variable stops with a fixed message and never prints the value
    let non_utf8_nyxid = OsString::from_vec(b"invented-nyxid-\xff".to_vec());
    let mut child_nyxid = Command::new(&bin)
        .args(["logs", "check", "--environment", "preview"])
        .env("PATH", &path_env)
        .env("NYXID_ACCESS_TOKEN", &non_utf8_nyxid)
        .env_remove("NYXID_API_KEY")
        .env_remove("NYXID_PROFILE")
        .env_remove("NYXID_URL")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child_nyxid
        .stdin
        .take()
        .unwrap()
        .write_all(stdin_json.as_bytes())
        .unwrap();
    let out_nyxid = child_nyxid.wait_with_output().unwrap();
    assert_eq!(out_nyxid.status.code(), Some(1));
    let nyxid_err = String::from_utf8_lossy(&out_nyxid.stderr);
    assert_eq!(
        nyxid_err.trim(),
        "Stopped: invalid UTF-8 in NYXID environment variable"
    );
    assert!(!nyxid_err.contains("invented-nyxid"));

    // 1c. Non-UTF-8 CLI argument stops with a fixed message and never prints the value
    let non_utf8_arg = OsString::from_vec(b"invented-arg-\xff".to_vec());
    let out_arg = Command::new(&bin)
        .arg("logs")
        .arg("check")
        .arg("--environment")
        .arg(&non_utf8_arg)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert_eq!(out_arg.status.code(), Some(2));
    let arg_err = String::from_utf8_lossy(&out_arg.stderr);
    assert_eq!(
        arg_err.trim(),
        "Stopped: invalid UTF-8 in command-line arguments"
    );
    assert!(!arg_err.contains("invented-arg"));

    // 2. Multi-byte UTF-8 characters in every date field end with a fixed message (#25 item 2)
    let mut h = LogsHarness::new();
    for bad_cli_ts in ["2026-01-10T09:00:0éZ", "2026-01-10T09:00:00.12éZ"] {
        let e1 = h.invoke_err(&["history", "--start", bad_cli_ts, "--end", END], 1, None);
        assert_eq!(e1.trim(), "Stopped: expected a UTC timestamp ending in Z");
        let e2 = h.invoke_err(&["history", "--start", START, "--end", bad_cli_ts], 1, None);
        assert_eq!(e2.trim(), "Stopped: expected a UTC timestamp ending in Z");
    }

    h.result = history_rows(&[json!({"_time": "2026-01-10T09:04:0éZ", "_msg": "x"})]);
    let e_row = h.invoke_err(&["history", "--start", START, "--end", END], 1, None);
    assert_eq!(
        e_row.trim(),
        "Stopped: expected a UTC timestamp ending in Z"
    );

    // Viewer grant `expires_at` with multi-byte UTF-8 right across `len - 6` (`2027-01-01T00:00:00é00:00`)
    let setup_viewer = |h: &mut LogsHarness| {
        h.target["scope"] = json!("org:org-a");
        h.target["app_id"] = json!("viewer-app");
        h.target["viewer"] = json!(true);
        h.account = json!({
            "org_id": "org-a",
            "app_id": "viewer-app",
            "permissions": viewer_permissions(),
            "grants": [grant_view("viewer-app", "viewer")]
        });
        h.app = json!({
            "app_id": "viewer-app",
            "name": "catalog",
            "project": "sample",
            "generation": 3,
            "revision": 12,
            "services": ["api"]
        });
    };
    let mut hv = LogsHarness::new();
    setup_viewer(&mut hv);
    hv.account["grants"][0]["expires_at"] = json!("2027-01-01T00:00:00é00:00");
    let e_grant = hv.invoke_err(&["check"], 1, None);
    assert_eq!(
        e_grant.trim(),
        "Stopped: no matching app viewer grant for logs"
    );

    // Viewer history `time` with multi-byte UTF-8
    let mut hv2 = LogsHarness::new();
    setup_viewer(&mut hv2);
    hv2.result = json!({
        "lines": [{"level": "ERROR", "time": "2026-01-10T09:04:0éZ", "pod": "api-7d4b-xk2p9"}],
        "count": 1,
        "truncated": false
    });
    let e_vtime = hv2.invoke_err(&["history", "--start", START, "--end", END], 1, None);
    assert_eq!(
        e_vtime.trim(),
        "Stopped: expected a UTC timestamp ending in Z"
    );

    // 3. OpenAPI allowlist with `{*path}`, `{user-id}`, >256 routes, and unusual routes (#25 item 3)
    let mut h3 = LogsHarness::new();
    let mut paths_map = serde_json::Map::new();
    paths_map.insert("/files/{*path}".to_owned(), json!({}));
    paths_map.insert("/users/{user-id}".to_owned(), json!({}));
    for idx in 0..300 {
        paths_map.insert(format!("/api/items/route-{idx}"), json!({}));
    }
    // 4 unusual routes that do not match the template pattern
    for unusual in [
        "/files/{id}:download",
        "/files/{name}.{ext}",
        "/api/users/",
        "/errors/404",
    ] {
        paths_map.insert(unusual.to_owned(), json!({}));
    }
    let big_openapi = tmp.path().join("big_openapi.json");
    fs::write(
        &big_openapi,
        json!({"openapi": "3.1.0", "paths": paths_map}).to_string(),
    )
    .unwrap();

    h3.result = history_rows(&[
        json!({
            "_time": "2026-01-10T09:04:00Z",
            "_msg": json!({"level": "ERROR", "method": "GET", "route": "/files/{*path}", "status": 500}).to_string()
        }),
        json!({
            "_time": "2026-01-10T09:03:00Z",
            "_msg": json!({"level": "WARN", "method": "PATCH", "route": "/users/{user-id}", "status": 429}).to_string()
        }),
        json!({
            "_time": "2026-01-10T09:02:00Z",
            "_msg": json!({"level": "ERROR", "method": "GET", "route": "/errors/404", "status": 404}).to_string()
        }),
    ]);
    let summary = h3.invoke_ok(&[
        "history",
        "--start",
        START,
        "--end",
        END,
        "--routes-file",
        big_openapi.to_str().unwrap(),
    ]);
    assert_eq!(summary["declared_entries_ignored"], 4);
    let groups = summary["groups"].as_array().unwrap();
    assert!(groups.iter().any(|g| g["route"] == "/files/{*path}"));
    assert!(groups.iter().any(|g| g["route"] == "/users/{user-id}"));
    assert!(!summary.to_string().contains("/errors/404"));
    assert_eq!(summary["withheld_fields"]["route"], 1);
}

/// Per-fact end-to-end tests for `openchrono logs` (`#34`).
///
/// Documented logical implications where one extracted fact cannot flip an invalid input alone:
/// - `ConnectionFacts::has_credential_source`: `logs.rs` extracts `source_is_personal` and
///   `source_is_explicitly_allowed_org` from `source_opt`, so when `credential_source` is absent
///   both role booleans are also `false`.
/// - `PersonGrantFacts::is_object_with_target_app`: when a grant entry is not a JSON object (or
///   `target.app_id` is absent), `is_current_person_grant` sets `app_id_matches`,
///   `is_person_principal`, `grant_id_valid`, `version_positive` and `schema_is_v2` to `false`.
/// - `ViewerAccountFacts::grants_is_array`: `has_viewer_or_operator_role` is only set inside the
///   `if let Some(grants_arr) = access.get("grants").and_then(Value::as_array)` loop, so a
///   non-array `grants` field always leaves `has_viewer_or_operator_role == false`.
#[test]
fn every_extracted_fact_in_logs_is_enforced_end_to_end_issue_34() {
    // 1. `LogReadPlanFacts`: exercise passing `--pod` and `--pod --previous` live reads
    //    (`is_live=false`, `has_nonempty_pod=false`, `pod_matches_service=false`) and
    //    every distinct history selector / fractional-second window error.
    let mut hp = LogsHarness::new();
    let live_pod = hp.invoke_ok(&["live", "--pod", "api-7d4b-xk2p9"]);
    assert_eq!(live_pod["observed"], 1);
    assert!(
        hp.commands[4][3].contains("pod=api-7d4b-xk2p9")
            && !hp.commands[4][3].contains("previous="),
        "live --pod without --previous must send pod without previous=, got: {}",
        hp.commands[4][3]
    );

    hp.result = json!({
        "service": "api",
        "previous": true,
        "pods": [{
            "pod": "api-7d4b-xk2p9",
            "uid": "pod-uid-1",
            "app_restarts": 1,
            "logs": PRIVATE
        }]
    });
    let live_prev = hp.invoke_ok(&["live", "--pod", "api-7d4b-xk2p9", "--previous"]);
    assert_eq!(live_prev["observed"], 1);
    assert!(
        hp.commands[4][3]
            .split_once('?')
            .is_some_and(|(_, q)| q.split('&').any(|kv| kv == "previous=true")),
        "live --pod --previous must send previous=true in query string (#83 point 7), got: {}",
        hp.commands[4][3]
    );

    assert_eq!(
        hp.invoke_err(&["history", "--end", END], 1, None),
        "Stopped: history requires a start and end without pod selectors\n"
    );
    assert_eq!(
        hp.invoke_err(&["history", "--start", START], 1, None),
        "Stopped: history requires a start and end without pod selectors\n"
    );
    assert_eq!(
        hp.invoke_err(
            &["history", "--start", "2026-01-10T09:00:00.5Z", "--end", END],
            1,
            None
        ),
        "Stopped: use whole UTC seconds and a positive window of at most 31 days\n"
    );
    assert_eq!(
        hp.invoke_err(
            &[
                "history",
                "--start",
                START,
                "--end",
                "2026-01-10T09:05:00.5Z"
            ],
            1,
            None
        ),
        "Stopped: use whole UTC seconds and a positive window of at most 31 days\n"
    );

    // 2. `AgentIdentityFacts`: change one `whoami` field at a time.
    let base_user = LogsHarness::new().user;
    for (label, mutate_user) in [
        (
            "credential_not_agent_key",
            Box::new(|u: &mut Value| u["credential_type"] = json!("session"))
                as Box<dyn Fn(&mut Value)>,
        ),
        (
            "agent_key_id_mismatch",
            Box::new(|u| u["agent_key_id"] = json!("other-key")),
        ),
        (
            "invalid_service_id_format",
            Box::new(|u| u["allowed_service_ids"] = json!(["bad/id"])),
        ),
        (
            "missing_allow_all_services_grant_field",
            Box::new(|u| {
                u.as_object_mut().unwrap().remove("allow_all_services");
            }),
        ),
    ] {
        let mut h = LogsHarness::new();
        let mut u = base_user.clone();
        mutate_user(&mut u);
        h.user = u;
        let err = h.invoke_err(&["check"], 1, None);
        assert!(
            !err.is_empty() && h.commands.len() == 1,
            "AgentIdentityFacts case {label} did not stop at whoami: {err}"
        );
    }

    // 3. `ConnectionFacts`: 0 matches, 2 matches, online node binding, and every single-field refusal.
    {
        let mut h0 = LogsHarness::new();
        h0.rows.clear();
        assert_eq!(
            h0.invoke_err(&["check"], 1, None),
            "Stopped: no matching chrono-cd connection visible in production NyxID\n"
        );

        let mut h2 = LogsHarness::new();
        let mut second = configured_conn();
        second["id"] = json!("connection-b");
        h2.rows = vec![configured_conn(), second];
        assert_eq!(
            h2.invoke_err(&["check"], 1, None),
            "Stopped: multiple chrono-cd connections, ask which one to use\n"
        );

        // Online node binding passes (`node_is_online=false` would break this valid case).
        let mut h_online = LogsHarness::new();
        let mut online_conn = configured_conn();
        online_conn["node_id"] = json!("node-1");
        online_conn["node_status"] = json!("online");
        h_online.rows = vec![online_conn];
        assert_eq!(h_online.invoke_ok(&["check"])["connection"], "present");
    }

    for (label, unrestricted, mutate_conn, expected_msg) in [
        (
            "invalid_connection_id",
            true,
            Box::new(|c: &mut Value| c["id"] = json!("bad/id")) as Box<dyn Fn(&mut Value)>,
            "cannot verify the selected chrono-cd connection or grant",
        ),
        (
            "non_http_service_type",
            false,
            Box::new(|c| c["service_type"] = json!("grpc")),
            "cannot verify the selected chrono-cd connection or grant",
        ),
        (
            "is_active_false",
            false,
            Box::new(|c| c["is_active"] = json!(false)),
            "chrono-cd connection is not ready",
        ),
        (
            "status_not_active",
            false,
            Box::new(|c| c["status"] = json!("disabled")),
            "chrono-cd connection is not ready",
        ),
        (
            "credential_missing_true",
            false,
            Box::new(|c| c["credential_missing"] = json!(true)),
            "chrono-cd connection is not ready",
        ),
        (
            "connected_false",
            false,
            Box::new(|c| c["connected"] = json!(false)),
            "chrono-cd connection is not ready",
        ),
        (
            "connection_status_broken",
            false,
            Box::new(|c| c["connection_status"] = json!("disconnected")),
            "chrono-cd connection is not ready",
        ),
        (
            "missing_credential_source",
            false,
            Box::new(|c| {
                c.as_object_mut().unwrap().remove("credential_source");
            }),
            "connection access is unavailable",
        ),
        (
            "personal_source_allowed_false",
            false,
            Box::new(|c| c["credential_source"] = json!({"type": "personal", "allowed": false})),
            "connection access is unavailable",
        ),
        (
            "org_source_without_explicit_allowed_true",
            false,
            Box::new(|c| c["credential_source"] = json!({"type": "org"})),
            "connection access is unavailable",
        ),
        (
            "unknown_credential_source_type_allowed_true",
            false,
            Box::new(|c| c["credential_source"] = json!({"type": "service", "allowed": true})),
            "connection access is unavailable",
        ),
        (
            "bound_node_offline",
            false,
            Box::new(|c| {
                c["node_id"] = json!("node-1");
                c["node_status"] = json!("offline");
            }),
            "connection node is unavailable",
        ),
    ] {
        let mut h = LogsHarness::new();
        if unrestricted {
            h.user["allow_all_services"] = json!(true);
            h.user["allowed_service_ids"] = json!([]);
        }
        let mut conn = configured_conn();
        mutate_conn(&mut conn);
        h.rows = vec![conn];
        let err = h.invoke_err(&["check"], 1, None);
        assert!(
            err.contains(expected_msg),
            "ConnectionFacts case {label} expected '{expected_msg}', got: {err}"
        );
        assert_eq!(h.commands.len(), 2, "case {label} must stop before proxy");
    }

    // 4. `admit_non_viewer_account`: subject mismatch and owner_type mismatch.
    {
        let mut h_subj = LogsHarness::new();
        h_subj.account["subject"] = json!("other-subject");
        assert!(
            h_subj
                .invoke_err(&["check"], 1, None)
                .contains("chrono-cd account or scope mismatch")
        );

        let mut h_kind = LogsHarness::new();
        h_kind.account["owner_type"] = json!("org");
        assert!(
            h_kind
                .invoke_err(&["check"], 1, None)
                .contains("chrono-cd account or scope mismatch")
        );
    }

    // 5. `AppIdentityFacts` (full mode + internal scope).
    {
        // Valid optional `cluster` passes.
        let mut h_cluster_ok = LogsHarness::new();
        h_cluster_ok.app["cluster"] = json!("cluster-a");
        assert_eq!(h_cluster_ok.invoke_ok(&["check"])["app"], "matched");

        for (label, pin_app_id, mutate_h) in [
            (
                "invalid_app_id_format",
                false,
                Box::new(|h: &mut LogsHarness| h.app["app_id"] = json!("bad/id"))
                    as Box<dyn Fn(&mut LogsHarness)>,
            ),
            (
                "app_id_mismatch_pinned_target",
                true,
                Box::new(|h| h.app["app_id"] = json!("other-valid-id")),
            ),
            (
                "project_mismatch",
                false,
                Box::new(|h| h.app["project"] = json!("other-project")),
            ),
            (
                "app_name_mismatch",
                false,
                Box::new(|h| h.app["name"] = json!("other-app")),
            ),
            (
                "extra_unallowed_full_key",
                false,
                Box::new(|h| h.app["unexpected"] = json!(true)),
            ),
            (
                "invalid_cluster_identifier",
                false,
                Box::new(|h| h.app["cluster"] = json!("bad/cluster")),
            ),
            (
                "owner_mismatch",
                false,
                Box::new(|h| h.app["owner"] = json!("other-owner")),
            ),
            (
                "invalid_dns_namespace_matching_access",
                false,
                Box::new(|h| {
                    h.app["namespace"] = json!("BAD_NS");
                    h.account["namespace"] = json!("BAD_NS");
                }),
            ),
            (
                "namespace_disagrees_with_account",
                false,
                Box::new(|h| h.app["namespace"] = json!("other-ns")),
            ),
        ] {
            let mut h = LogsHarness::new();
            if pin_app_id {
                h.target["app_id"] = json!("catalog-id");
            }
            mutate_h(&mut h);
            let err = h.invoke_err(&["check"], 1, None);
            assert!(
                err.contains("app identity mismatch")
                    || err.contains("app owner or namespace mismatch"),
                "AppIdentityFacts full case {label} unexpected error: {err}"
            );
        }

        // Internal scope where `app.namespace == account.namespace` ("other-ns") while
        // `target.bound_namespace` is "example": kills BOTH `is_internal_scope=false`
        // and `internal_bound_namespace_matches=true`.
        let mut h_int = LogsHarness::new();
        h_int.target["scope"] = json!("internal:example");
        h_int.target["bound_namespace"] = json!("example");
        h_int.target["app_id"] = json!("catalog-id");
        h_int.user["allow_all_services"] = json!(true);
        h_int.user["allowed_service_ids"] = json!([]);
        h_int.rows[0]["credential_source"] = json!({"type": "org", "allowed": true});
        h_int.account["owner_type"] = json!("internal");
        h_int.account["namespace"] = json!("other-ns");
        h_int.app["owner"] = json!("internal:example");
        h_int.app["namespace"] = json!("other-ns");
        let err_int = h_int.invoke_err(&["check"], 1, None);
        assert!(
            err_int.contains("app owner or namespace mismatch"),
            "got: {err_int}"
        );
    }

    // 6. `PersonGrantFacts`, `ViewerAccountFacts` and viewer-mode `AppIdentityFacts`.
    let make_valid_viewer = || {
        let mut hv = LogsHarness::new();
        hv.target["scope"] = json!("org:example");
        hv.target["app_id"] = json!("viewer-app");
        hv.target["viewer"] = json!(true);
        hv.account = json!({
            "org_id": "example",
            "app_id": "viewer-app",
            "permissions": viewer_permissions(),
            "grants": [grant_view("viewer-app", "viewer")]
        });
        hv.app = json!({
            "app_id": "viewer-app",
            "name": "catalog",
            "project": "sample",
            "generation": 3,
            "revision": 12,
            "services": ["api"]
        });
        hv
    };
    assert_eq!(make_valid_viewer().invoke_ok(&["check"])["app"], "matched");

    for (label, mutate_viewer) in [
        // `PersonGrantFacts` single-field mutations
        (
            "grant_not_object",
            Box::new(|h: &mut LogsHarness| h.account["grants"] = json!(["not-an-object"]))
                as Box<dyn Fn(&mut LogsHarness)>,
        ),
        (
            "grant_app_id_mismatch",
            Box::new(|h| h.account["grants"][0]["app_id"] = json!("other-app")),
        ),
        (
            "grant_principal_not_person",
            Box::new(|h| h.account["grants"][0]["principal_type"] = json!("service")),
        ),
        (
            "grant_principal_id_mismatch",
            Box::new(|h| h.account["grants"][0]["principal_id"] = json!("other-person")),
        ),
        (
            "grant_id_invalid",
            Box::new(|h| h.account["grants"][0]["id"] = json!("bad/grant")),
        ),
        (
            "grant_version_zero",
            Box::new(|h| h.account["grants"][0]["version"] = json!(0)),
        ),
        (
            "grant_schema_not_v2",
            Box::new(|h| h.account["grants"][0]["schema_version"] = json!(1)),
        ),
        (
            "grant_expired_flag_true",
            Box::new(|h| h.account["grants"][0]["expired"] = json!(true)),
        ),
        (
            "grant_expires_at_in_past",
            Box::new(|h| h.account["grants"][0]["expires_at"] = json!("2026-01-10T08:59:59Z")),
        ),
        (
            "grant_unknown_role",
            Box::new(|h| h.account["grants"][0]["role"] = json!("unknown_role")),
        ),
        // `ViewerAccountFacts` single-field mutations
        (
            "viewer_role_only_editor",
            Box::new(|h| h.account["grants"] = json!([grant_view("viewer-app", "editor")])),
        ),
        (
            "viewer_duplicate_grant_id_after_valid_viewer",
            Box::new(|h| {
                let g1 = grant_view("viewer-app", "viewer");
                let g2 = grant_view("viewer-app", "viewer");
                h.account["grants"] = json!([g1, g2]);
            }),
        ),
        (
            "viewer_grants_not_array",
            Box::new(|h| h.account["grants"] = json!({})),
        ),
        (
            "viewer_account_extra_key",
            Box::new(|h| h.account["extra"] = json!(1)),
        ),
        (
            "viewer_account_org_id_mismatch",
            Box::new(|h| h.account["org_id"] = json!("other-org")),
        ),
        (
            "viewer_account_app_id_mismatch",
            Box::new(|h| h.account["app_id"] = json!("other-app")),
        ),
        (
            "viewer_permissions_contain_non_string",
            Box::new(|h| {
                let mut perms: Vec<Value> =
                    viewer_permissions().into_iter().map(|s| json!(s)).collect();
                perms.push(json!(99));
                h.account["permissions"] = Value::Array(perms);
            }),
        ),
        (
            "viewer_missing_account_self_perm",
            Box::new(|h| {
                let perms: Vec<&str> = viewer_permissions()
                    .into_iter()
                    .filter(|p| *p != "account.self")
                    .collect();
                h.account["permissions"] = json!(perms);
            }),
        ),
        (
            "viewer_missing_app_view_perm",
            Box::new(|h| {
                let perms: Vec<&str> = viewer_permissions()
                    .into_iter()
                    .filter(|p| *p != "app.view")
                    .collect();
                h.account["permissions"] = json!(perms);
            }),
        ),
        (
            "viewer_missing_logs_read_perm",
            Box::new(|h| {
                let perms: Vec<&str> = viewer_permissions()
                    .into_iter()
                    .filter(|p| *p != "logs.read")
                    .collect();
                h.account["permissions"] = json!(perms);
            }),
        ),
        // Viewer-mode `AppIdentityFacts` single-field mutations
        (
            "viewer_app_extra_key",
            Box::new(|h| h.app["extra"] = json!(1)),
        ),
        (
            "viewer_app_generation_zero",
            Box::new(|h| h.app["generation"] = json!(0)),
        ),
        (
            "viewer_app_revision_zero",
            Box::new(|h| h.app["revision"] = json!(0)),
        ),
        (
            "viewer_app_services_missing_target",
            Box::new(|h| h.app["services"] = json!(["worker"])),
        ),
        (
            "viewer_app_services_duplicate",
            Box::new(|h| h.app["services"] = json!(["api", "api"])),
        ),
        (
            "viewer_app_services_invalid_dns",
            Box::new(|h| h.app["services"] = json!(["BAD_SVC"])),
        ),
    ] {
        let mut hv = make_valid_viewer();
        mutate_viewer(&mut hv);
        let err = hv.invoke_err(&["check"], 1, None);
        assert!(
            err.contains("no matching app viewer grant for logs")
                || err.contains("expected a restricted app view"),
            "Viewer/Grant case {label} unexpected error: {err}"
        );
    }
}

#[test]
fn live_pod_attribution_and_route_secret_prefixes_match_history_issue_55() {
    // 1. Service `api`, returned pod `api-worker-7d4b-xk2p9` (belongs to `api-worker`, NOT `api`):
    //    `live` MUST refuse it in both full and viewer modes, and `--pod api-worker-7d4b-xk2p9`
    //    MUST stop before any NyxID call in both modes.
    let mut h_full = LogsHarness::new();
    assert_eq!(
        h_full.invoke_err(&["live", "--pod", "api-worker-7d4b-xk2p9"], 1, None),
        "Stopped: check the service pod\n"
    );
    assert!(h_full.commands.is_empty());

    h_full.result = json!({
        "service": "api",
        "pods": [{"pod": "api-worker-7d4b-xk2p9", "logs": PRIVATE}],
    });
    assert_eq!(
        h_full.invoke_err(&["live"], 1, None),
        "Stopped: unexpected pod\n"
    );

    // Realistic deployment pod name `api-7d4b8c9f5d-xk2p9` passes in full mode.
    h_full.result = json!({
        "service": "api",
        "pods": [{"pod": "api-7d4b8c9f5d-xk2p9", "logs": PRIVATE}],
    });
    let full_ok = h_full.invoke_ok(&["live", "--pod", "api-7d4b8c9f5d-xk2p9"]);
    assert_eq!(full_ok["observed"], 1);

    // Viewer mode: `--pod api-worker-7d4b-xk2p9` and returned `api-worker-7d4b-xk2p9` are refused;
    // realistic pod `api-7d4b8c9f5d-xk2p9` passes.
    let mut hv = LogsHarness::new();
    hv.target["scope"] = json!("org:example");
    hv.target["app_id"] = json!("viewer-app");
    hv.target["viewer"] = json!(true);
    hv.account = json!({
        "org_id": "example",
        "app_id": "viewer-app",
        "permissions": viewer_permissions(),
        "grants": [grant_view("viewer-app", "viewer")]
    });
    hv.app = json!({
        "app_id": "viewer-app",
        "name": "catalog",
        "project": "sample",
        "generation": 3,
        "revision": 12,
        "services": ["api"]
    });
    assert_eq!(
        hv.invoke_err(&["live", "--pod", "api-worker-7d4b-xk2p9"], 1, None),
        "Stopped: check the service pod\n"
    );
    assert!(hv.commands.is_empty());

    hv.result = json!({
        "service": "api",
        "previous": false,
        "pods": [{"pod": "api-worker-7d4b-xk2p9", "count": 1, "levels": ["ERROR"]}],
    });
    assert_eq!(
        hv.invoke_err(&["live"], 1, None),
        "Stopped: unexpected pod\n"
    );

    hv.result = json!({
        "service": "api",
        "previous": false,
        "pods": [{"pod": "api-7d4b8c9f5d-xk2p9", "count": 2, "levels": ["ERROR", "WARN"]}],
    });
    let viewer_live_ok = hv.invoke_ok(&["live", "--pod", "api-7d4b8c9f5d-xk2p9"]);
    assert_eq!(viewer_live_ok["levels"], json!({"ERROR": 1, "WARN": 1}));

    // 2. Unified secret-prefix barrier across events and literal route segments:
    //    `/hooks/AKIA...` (as well as `sk_`, `pk_`, `rk_`, `ghp_`, `gho_`, `ghs_`, `ghu_`, `ghr_`)
    //    is ignored from declared route lists and never printed even if matched in log rows.
    let fake_akia = format!("AKIA{}", "I".repeat(16));
    let fake_akia_route = format!("/hooks/{fake_akia}");
    let mut h_sec = LogsHarness::new();
    h_sec.target["known_routes"] = json!([fake_akia_route, "/orders/{order_id}"]);
    h_sec.target["known_events"] = json!([fake_akia, "order_failed"]);
    h_sec.result = history_rows(&[
        json!({
            "_time": "2026-01-10T09:03:00Z",
            "_msg": json!({
                "level": "ERROR",
                "event": fake_akia,
                "method": "POST",
                "route": fake_akia_route,
                "status": 403
            }).to_string()
        }),
        json!({
            "_time": "2026-01-10T09:02:00Z",
            "_msg": json!({
                "level": "ERROR",
                "event": "order_failed",
                "method": "POST",
                "route": "/orders/{order_id}",
                "status": 503
            }).to_string()
        }),
    ]);
    let sec_out = h_sec.invoke_ok(&["history", "--start", START, "--end", END]);
    assert_eq!(sec_out["declared_entries_ignored"], 2);
    assert!(
        !sec_out.to_string().contains(&fake_akia),
        "AWS access key prefix leaked via route or event: {sec_out}"
    );
    assert_eq!(sec_out["withheld_fields"]["route"], 1);
    assert_eq!(sec_out["withheld_fields"]["event"], 1);
}

#[test]
fn single_sigint_or_sigterm_immediately_ends_logs_waiting_for_stdin_issue_69() {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let bin = openchrono_tests::openchrono_test_binary();
    for sig_name in ["INT", "TERM"] {
        let mut child = Command::new(bin)
            .args(["logs", "check", "--environment", "lab"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn openchrono logs waiting on stdin");
        // Keep the pipe's write handle open so `openchrono logs` blocks waiting for input,
        // just like an interactive terminal without a piped target.
        let _held_stdin = child.stdin.take().expect("piped stdin handle");
        std::thread::sleep(Duration::from_millis(120));
        assert!(
            child.try_wait().unwrap().is_none(),
            "openchrono logs should still be waiting for stdin before SIG{sig_name}"
        );

        let kill_st = Command::new("kill")
            .args(["-s", sig_name, &child.id().to_string()])
            .status()
            .expect("invoke POSIX kill utility");
        assert!(kill_st.success(), "kill -s {sig_name} failed");

        let deadline = Instant::now() + Duration::from_secs(3);
        let status = loop {
            if let Some(st) = child.try_wait().unwrap() {
                break st;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!(
                    "single SIG{sig_name} failed to end `openchrono logs` waiting for stdin (#69 point 7)"
                );
            }
            std::thread::sleep(Duration::from_millis(15));
        };
        assert!(
            !status.success(),
            "interrupted `openchrono logs` must not report success (status: {status:?})"
        );
    }
}

#[test]
fn issue_140_duration_ms_with_more_than_nine_decimal_places_is_kept_with_and_without_flattened_copy()
 {
    let slow_ms: f64 = 81.32000000000001;
    let slow_str = "81.32000000000001";
    let roundtrip_ms: f64 = 1000.0020000000001;
    let roundtrip_str = "1000.0020000000001";
    let roundtrip_msg = format!(
        "{{\"level\":\"INFO\",\"method\":\"GET\",\"status\":200,\"duration_ms\":{roundtrip_str}}}"
    );

    // 1. Without flattened copy (`"duration_ms"` JSON numbers only, including `1000.0020000000001` #144 point 2):
    let mut h_plain = LogsHarness::new();
    h_plain.result = history_rows(&[
        json!({
            "_time": "2026-01-10T09:03:00Z",
            "_msg": json!({
                "level": "INFO",
                "method": "GET",
                "status": 200,
                "duration_ms": 10
            }).to_string()
        }),
        json!({
            "_time": "2026-01-10T09:02:00Z",
            "_msg": json!({
                "level": "INFO",
                "method": "GET",
                "status": 200,
                "duration_ms": slow_ms
            }).to_string()
        }),
        json!({
            "_time": "2026-01-10T09:01:00Z",
            "_msg": roundtrip_msg
        }),
    ]);
    let out_plain = h_plain.invoke_ok(&["history", "--start", START, "--end", END]);
    assert_eq!(out_plain["metrics"]["duration_ms"]["count"], 3);
    assert_eq!(out_plain["metrics"]["duration_ms"]["min"], 10);
    assert_eq!(
        out_plain["metrics"]["duration_ms"]["max"]
            .as_f64()
            .expect("f64 max"),
        roundtrip_ms
    );

    // 2. With flattened VictoriaLogs copies (`"81.32000000000001"` and `"1000.0020000000001"` alongside JSON numbers):
    let mut h_flat = LogsHarness::new();
    h_flat.result = history_rows(&[
        json!({
            "_time": "2026-01-10T09:03:00Z",
            "app.duration_ms": "10",
            "_msg": json!({
                "level": "INFO",
                "method": "GET",
                "status": 200,
                "duration_ms": 10
            }).to_string()
        }),
        json!({
            "_time": "2026-01-10T09:02:00Z",
            "app.duration_ms": slow_str,
            "_msg": json!({
                "level": "INFO",
                "method": "GET",
                "status": 200,
                "duration_ms": slow_ms
            }).to_string()
        }),
        json!({
            "_time": "2026-01-10T09:01:00Z",
            "app.duration_ms": roundtrip_str,
            "_msg": roundtrip_msg
        }),
    ]);
    let out_flat = h_flat.invoke_ok(&["history", "--start", START, "--end", END]);
    assert_eq!(
        out_flat["metrics"]["duration_ms"]["count"], 3,
        "flattened duration strings (including 1000.0020000000001 float_roundtrip) must match JSON numbers (#140/#144): {out_flat}"
    );
    assert_eq!(out_flat["metrics"]["duration_ms"]["min"], 10);
    assert_eq!(
        out_flat["metrics"]["duration_ms"]["max"]
            .as_f64()
            .expect("f64 max"),
        roundtrip_ms
    );
    assert_eq!(out_flat["gaps"], out_plain["gaps"]);

    // 2b. Copies that genuinely differ (even by 1 ULP, e.g. `"1000.0020000000004"` vs `1000.0020000000001`) are still dropped:
    let mut h_mismatch = LogsHarness::new();
    h_mismatch.result = history_rows(&[
        json!({
            "_time": "2026-01-10T09:02:00Z",
            "app.duration_ms": "10",
            "_msg": json!({
                "level": "INFO",
                "method": "GET",
                "status": 200,
                "duration_ms": 10
            }).to_string()
        }),
        json!({
            "_time": "2026-01-10T09:01:00Z",
            "app.duration_ms": "1000.0020000000004",
            "_msg": roundtrip_msg
        }),
    ]);
    let out_mismatch = h_mismatch.invoke_ok(&["history", "--start", START, "--end", END]);
    assert_eq!(
        out_mismatch["metrics"]["duration_ms"]["count"], 1,
        "conflicting flattened and nested metric copies must still be dropped (#144): {out_mismatch}"
    );
    assert_eq!(out_mismatch["metrics"]["duration_ms"]["max"], 10);

    // 3. Strings with > 24 fractional digits (e.g. 25 digits) are still rejected:
    let mut h_over = LogsHarness::new();
    h_over.result = history_rows(&[json!({
        "_time": "2026-01-10T09:02:00Z",
        "app.duration_ms": "81.1234567890123456789012345",
        "_msg": json!({
            "level": "INFO",
            "method": "GET",
            "status": 200
        }).to_string()
    })]);
    let out_over = h_over.invoke_ok(&["history", "--start", START, "--end", END]);
    assert!(
        out_over["metrics"].get("duration_ms").is_none(),
        "metric string with 25 fractional digits must remain rejected: {out_over}"
    );
}
