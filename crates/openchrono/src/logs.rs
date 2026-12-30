//! Verified read-only `chrono-cd` online log preflight and bounded summary (`openchrono logs`).
//!
//! Enforces production NyxID Agent Key preflight, connection readiness, viewer grant
//! boundaries, app identity pinning, and Verus-proved allowlists for `(event, method, route, status)`
//! log groups without ever printing raw log messages, URLs, tokens, secrets or PII.

use crate::json_strict::parse_json_strict;
use crate::process_runner::{interrupted_signal, run_bounded_process};
use crate::verified_logs::{
    AgentIdentityFacts, AgentIdentityVerdict, AmbientEnvFacts, AmbientEnvVerdict, AppIdentityFacts,
    AppIdentityVerdict, ConnectionFacts, ConnectionVerdict, GrantExpiry, GrantRole,
    LogReadPlanFacts, LogReadPlanVerdict, MAX_DECLARED_ALLOWLIST, MAX_LOG_GROUPS, PersonGrantFacts,
    ViewerAccountFacts, admit_app_recheck_unchanged, admit_declared_event, admit_declared_route,
    admit_non_viewer_account, admit_person_grant, admit_viewer_account, decide_agent_identity,
    decide_ambient_env, decide_app_identity, decide_log_read_plan, decide_service_connection,
    is_admitted_match_value_codepoints, is_dns_label, is_nyxid_identifier, is_nyxid_profile_name,
    is_projected_severity, is_replica_pod_name, is_safe_event, is_safe_http_method,
    is_safe_http_status, is_safe_route_template, is_valid_declared_event_list,
    is_valid_declared_route_list, is_valid_environment_selector as is_valid_environment,
    verify_log_accounting,
};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const PRODUCTION: &str = "https://api.nyxid.ai";
pub const SERVICE: &str = "chrono-cd";
pub const LIMIT: usize = 100;
pub const MAX_STDIN_BYTES: usize = 8192;
pub const MAX_ALLOWLIST_FILE_BYTES: u64 = 1024 * 1024;
pub const MAX_STDOUT_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_STDERR_BYTES: usize = 65536;

const METRICS: [&str; 5] = [
    "duration_ms",
    "query_ms",
    "rows_examined",
    "rows_returned",
    "response_bytes",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stop(pub String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliOutcome {
    Help(String),
    Parsed(LogsArgs),
    UsageError,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogsArgs {
    pub action: String,
    pub environment: String,
    pub pod: Option<String>,
    pub start: Option<String>,
    pub end: Option<String>,
    pub preset: Option<String>,
    pub previous: bool,
    pub routes_file: Option<String>,
    pub events_file: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TargetRecord {
    pub environment: String,
    pub profile: Option<String>,
    pub subject: String,
    pub agent_key_id: String,
    pub catalog_service_id: String,
    pub owner: String,
    pub kind: String,
    pub project: String,
    pub app: String,
    pub service: String,
    pub connection: Option<String>,
    pub app_id: Option<String>,
    pub viewer: bool,
    pub bound_namespace: Option<String>,
    pub match_filter: Option<(String, String)>,
    pub jobs: Vec<String>,
    pub declared_routes: Vec<String>,
    pub declared_events: Vec<String>,
    pub declared_entries_ignored: usize,
}

pub type SubprocessResult = Result<(i32, Vec<u8>, Vec<u8>), Stop>;

// verus-boundary f50793c1689e36c22c860d5f77c5abaa93f41e170e56d4b1dae92bb76904a555 Checks pod service prefix, total length, and DNS label segments via verified_logs::is_dns_label.
fn is_service_pod(name: &str, service: &str, single_label: bool) -> bool {
    let prefix = format!("{service}-");
    if !name.starts_with(&prefix) || name.len() > 253 {
        return false;
    }
    if single_label && name.contains('.') {
        return false;
    }
    name.split('.').all(is_dns_label)
}

// verus-boundary 7a1348fb8a91cc7b19a87857e65b388197a4cb9a729bd042afa6caf87f037777 mechanical: checks Gregorian calendar ranges and converts civil UTC timestamps to Unix epoch seconds.
fn civil_to_epoch_seconds(
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
) -> Option<i64> {
    if year < 1 || !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => return None,
    };
    if day < 1 || day > max_day {
        return None;
    }
    let y = i64::from(year) - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(second))
}

// verus-boundary 0428a6f040cf205982750d8be128af9ccfe3c08b1e41882b3e2e4785e892064a mechanical: parses `YYYY-MM-DDTHH:MM:SS[.fffffffff]Z` timestamps into UTC `(epoch_secs, nanos)`, rejecting non-ASCII input before byte slicing.
pub fn parse_utc_z(value: &str) -> Result<(i64, u32), Stop> {
    let err = || Stop("expected a UTC timestamp ending in Z".to_owned());
    if !value.is_ascii() {
        return Err(err());
    }
    let Some(without_z) = value.strip_suffix('Z') else {
        return Err(err());
    };
    let (dt_part, frac_part) = match without_z.split_once('.') {
        Some((d, f)) => {
            if f.is_empty() || f.len() > 9 || !f.bytes().all(|c| c.is_ascii_digit()) {
                return Err(err());
            }
            (d, f)
        }
        None => (without_z, ""),
    };
    let b = dt_part.as_bytes();
    if b.len() != 19
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return Err(err());
    }
    let year: i32 = dt_part[0..4].parse().map_err(|_| err())?;
    let month: u32 = dt_part[5..7].parse().map_err(|_| err())?;
    let day: u32 = dt_part[8..10].parse().map_err(|_| err())?;
    let hour: u32 = dt_part[11..13].parse().map_err(|_| err())?;
    let minute: u32 = dt_part[14..16].parse().map_err(|_| err())?;
    let second: u32 = dt_part[17..19].parse().map_err(|_| err())?;
    if !dt_part
        .bytes()
        .enumerate()
        .all(|(idx, ch)| matches!(idx, 4 | 7 | 10 | 13 | 16) || ch.is_ascii_digit())
    {
        return Err(err());
    }
    let secs = civil_to_epoch_seconds(year, month, day, hour, minute, second).ok_or_else(err)?;
    let mut padded = String::from(frac_part);
    while padded.len() < 9 {
        padded.push('0');
    }
    let nanos: u32 = padded.parse().map_err(|_| err())?;
    Ok((secs, nanos))
}

// verus-boundary 41096aa0886a417b020f7bc0bf2065645dcda1ecc7d1442fc9f2cbe99f0be107 mechanical: parses ISO-8601 viewer grant `expires_at` timestamps with `Z` or `[+-]HH:MM` offsets into UTC `(epoch_secs, nanos)`, rejecting non-ASCII input before byte slicing.
fn parse_grant_expiry(value: &str) -> Option<(i64, u32)> {
    if !value.is_ascii() {
        return None;
    }
    let (before_tz, offset_secs) = if let Some(prefix) = value.strip_suffix('Z') {
        (prefix, 0i64)
    } else if value.len() >= 25 {
        let split_at = value.len() - 6;
        let tz = &value[split_at..];
        let tb = tz.as_bytes();
        if (tb[0] != b'+' && tb[0] != b'-') || tb[3] != b':' {
            return None;
        }
        if !tb[1].is_ascii_digit()
            || !tb[2].is_ascii_digit()
            || !tb[4].is_ascii_digit()
            || !tb[5].is_ascii_digit()
        {
            return None;
        }
        let tz_h: u32 = tz[1..3].parse().ok()?;
        let tz_m: u32 = tz[4..6].parse().ok()?;
        if tz_h > 23 || tz_m > 59 {
            return None;
        }
        let total = i64::from(tz_h) * 3_600 + i64::from(tz_m) * 60;
        let signed = if tb[0] == b'+' { total } else { -total };
        (&value[..split_at], signed)
    } else {
        return None;
    };

    let (dt_part, frac_part) = match before_tz.split_once('.') {
        Some((d, f)) => {
            if f.is_empty() || f.len() > 9 || !f.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            (d, f)
        }
        None => (before_tz, ""),
    };
    let b = dt_part.as_bytes();
    if b.len() != 19
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    if !dt_part
        .bytes()
        .enumerate()
        .all(|(idx, ch)| matches!(idx, 4 | 7 | 10 | 13 | 16) || ch.is_ascii_digit())
    {
        return None;
    }
    let year: i32 = dt_part[0..4].parse().ok()?;
    let month: u32 = dt_part[5..7].parse().ok()?;
    let day: u32 = dt_part[8..10].parse().ok()?;
    let hour: u32 = dt_part[11..13].parse().ok()?;
    let minute: u32 = dt_part[14..16].parse().ok()?;
    let second: u32 = dt_part[17..19].parse().ok()?;
    let local_secs = civil_to_epoch_seconds(year, month, day, hour, minute, second)?;
    let mut padded = String::from(frac_part);
    while padded.len() < 9 {
        padded.push('0');
    }
    let nanos: u32 = padded.parse().ok()?;
    Some((local_secs - offset_secs, nanos))
}

// verus-boundary a398593a1e3caa0362dc14d44f23ae27f46d0dc878fc27a4b87ea2c6f024a87a mechanical: iterates URL query key/value pairs and percent-encodes them using RFC 3986 unreserved characters.
fn urlencode_params(params: &[(&str, String)]) -> String {
    let mut out = String::new();
    for (idx, (k, v)) in params.iter().enumerate() {
        if idx > 0 {
            out.push('&');
        }
        encode_component(k, &mut out);
        out.push('=');
        encode_component(v, &mut out);
    }
    out
}

// verus-boundary 2b9bb0af33b1ef4cd63c03f1e3b10f8873b1b592f13516161d847666981531c6 mechanical: encodes one query component byte-by-byte into uppercase `%XX` escapes.
fn encode_component(input: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else if b == b' ' {
            out.push('+');
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(b >> 4)]));
            out.push(char::from(HEX[usize::from(b & 0x0F)]));
        }
    }
}

// verus-boundary 48acc07024b8acf7f4be2b0f1f20dfd001c994333172af71847ad4e4b292b4c0 mechanical: parses `openchrono logs` CLI flags and rejects duplicate or unknown options.
pub fn parse_cli_args(args: &[String]) -> CliOutcome {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        return CliOutcome::Help(
            "Usage: openchrono logs <check | live | history> --environment ENV [--pod POD] [--start UTC] [--end UTC] [--preset <all|errors|warnings>] [--previous] [--routes-file PATH] [--events-file PATH]\nSupply one private target record on stdin.".to_owned(),
        );
    }

    let mut seen_flags = BTreeSet::new();
    for raw_arg in args {
        if raw_arg.starts_with("--") {
            let flag_name = raw_arg.split('=').next().unwrap_or(raw_arg.as_str());
            if !seen_flags.insert(flag_name.to_owned()) {
                return CliOutcome::UsageError;
            }
        }
    }

    let mut action: Option<String> = None;
    let mut environment: Option<String> = None;
    let mut pod: Option<String> = None;
    let mut start: Option<String> = None;
    let mut end: Option<String> = None;
    let mut preset: Option<String> = None;
    let mut previous = false;
    let mut routes_file: Option<String> = None;
    let mut events_file: Option<String> = None;

    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--previous" {
            previous = true;
            i += 1;
        } else if let Some((flag, inline_val)) = arg.split_once('=') {
            if !flag.starts_with("--") {
                return CliOutcome::UsageError;
            }
            match flag {
                "--environment" => environment = Some(inline_val.to_owned()),
                "--pod" => pod = Some(inline_val.to_owned()),
                "--start" => start = Some(inline_val.to_owned()),
                "--end" => end = Some(inline_val.to_owned()),
                "--preset" => preset = Some(inline_val.to_owned()),
                "--routes-file" => routes_file = Some(inline_val.to_owned()),
                "--events-file" => events_file = Some(inline_val.to_owned()),
                _ => return CliOutcome::UsageError,
            }
            i += 1;
        } else if arg.starts_with('-') {
            let Some(next_val) = args.get(i + 1) else {
                return CliOutcome::UsageError;
            };
            match arg.as_str() {
                "--environment" => environment = Some(next_val.clone()),
                "--pod" => pod = Some(next_val.clone()),
                "--start" => start = Some(next_val.clone()),
                "--end" => end = Some(next_val.clone()),
                "--preset" => preset = Some(next_val.clone()),
                "--routes-file" => routes_file = Some(next_val.clone()),
                "--events-file" => events_file = Some(next_val.clone()),
                _ => return CliOutcome::UsageError,
            }
            i += 2;
        } else if action.is_none() {
            action = Some(arg.clone());
            i += 1;
        } else {
            return CliOutcome::UsageError;
        }
    }

    let Some(act) = action else {
        return CliOutcome::UsageError;
    };
    if !matches!(act.as_str(), "check" | "live" | "history") {
        return CliOutcome::UsageError;
    }
    let Some(env_val) = environment else {
        return CliOutcome::UsageError;
    };
    if let Some(p) = &preset {
        if !matches!(p.as_str(), "all" | "errors" | "warnings") {
            return CliOutcome::UsageError;
        }
    }

    CliOutcome::Parsed(LogsArgs {
        action: act,
        environment: env_val,
        pod,
        start,
        end,
        preset,
        previous,
        routes_file,
        events_file,
    })
}

// verus-boundary 8ced9c3532133562c834a71268828bc017bc30ca0a1e90104db98fa3d3092a91 mechanical: reads a bounded JSON route list or OpenAPI `paths` object from disk.
fn load_routes_file(path_str: &str) -> Result<Vec<String>, Stop> {
    let path = Path::new(path_str);
    let meta = fs::metadata(path)
        .map_err(|_| Stop("cannot read declared route allowlist file".to_owned()))?;
    if !meta.is_file() || meta.len() > MAX_ALLOWLIST_FILE_BYTES {
        return Err(Stop("cannot read declared route allowlist file".to_owned()));
    }
    let text = fs::read_to_string(path)
        .map_err(|_| Stop("cannot read declared route allowlist file".to_owned()))?;
    let val: Value = parse_json_strict(&text)
        .map_err(|_| Stop("invalid declared route or event allowlist".to_owned()))?;
    if let Some(arr) = val.as_array() {
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            let Some(s) = item.as_str() else {
                return Err(Stop("invalid declared route or event allowlist".to_owned()));
            };
            out.push(s.to_owned());
        }
        return Ok(out);
    }
    if let Some(obj) = val.as_object() {
        if let Some(paths_obj) = obj.get("paths").and_then(Value::as_object) {
            return Ok(paths_obj.keys().cloned().collect());
        }
    }
    Err(Stop("invalid declared route or event allowlist".to_owned()))
}

// verus-boundary 9527f570cee1a68f5b589dff2923bfccd6626f6258fe6887266c06df3a109cfa mechanical: reads a bounded JSON event name array from disk.
fn load_events_file(path_str: &str) -> Result<Vec<String>, Stop> {
    let path = Path::new(path_str);
    let meta = fs::metadata(path)
        .map_err(|_| Stop("cannot read declared event allowlist file".to_owned()))?;
    if !meta.is_file() || meta.len() > MAX_ALLOWLIST_FILE_BYTES {
        return Err(Stop("cannot read declared event allowlist file".to_owned()));
    }
    let text = fs::read_to_string(path)
        .map_err(|_| Stop("cannot read declared event allowlist file".to_owned()))?;
    let val: Value = parse_json_strict(&text)
        .map_err(|_| Stop("invalid declared route or event allowlist".to_owned()))?;
    let Some(arr) = val.as_array() else {
        return Err(Stop("invalid declared route or event allowlist".to_owned()));
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(s) = item.as_str() else {
            return Err(Stop("invalid declared route or event allowlist".to_owned()));
        };
        out.push(s.to_owned());
    }
    Ok(out)
}

// verus-boundary 128121103f53f152b2aeea1fa5a46726d7f5ad4e0e250464d97e9a1f7e8f8f2d Collects Unicode scalar codepoints of a match filter value and delegates printable non-blank validation to verified_logs::is_admitted_match_value_codepoints.
fn is_printable_nonblank_255(s: &str) -> bool {
    let cps: Vec<u32> = s.chars().map(u32::from).collect();
    is_admitted_match_value_codepoints(&cps)
}

// verus-boundary 790e51853ee592e5819dee659d239daec6229b7af483eec099bcbde9140e2de0 mechanical: parses strict JSON text into a top-level JSON object and maps format errors.
fn parse_strict_json_object(input: &str) -> Result<Map<String, Value>, Stop> {
    let val: Value = parse_json_strict(input).map_err(|e| {
        if e.contains("Duplicate JSON key") {
            Stop("duplicate JSON field".to_owned())
        } else {
            Stop("unrecognized input or response shape".to_owned())
        }
    })?;
    match val {
        Value::Object(map) => Ok(map),
        _ => Err(Stop(
            "check the target record against the online guide".to_owned(),
        )),
    }
}

// verus-boundary af39f7c04736aa28235d03a81a4fb854dfcee13f84448f93d1f17164590cbbac Validates the bounded stdin target record, identifiers, profile, scope bindings, scheduled job roster, and declared allowlists via verified_logs::is_dns_label, verified_logs::is_nyxid_identifier, verified_logs::is_nyxid_profile_name, verified_logs::is_safe_route_template, verified_logs::is_valid_declared_route_list, verified_logs::is_safe_event and verified_logs::is_valid_declared_event_list.
pub fn parse_target(args: &LogsArgs, stdin_bytes: &[u8]) -> Result<TargetRecord, Stop> {
    if stdin_bytes.is_empty() || stdin_bytes.len() > MAX_STDIN_BYTES {
        return Err(Stop("supply one small target record on stdin".to_owned()));
    }
    let stdin_str = std::str::from_utf8(stdin_bytes)
        .map_err(|_| Stop("unrecognized input or response shape".to_owned()))?;
    let data = parse_strict_json_object(stdin_str)?;

    let required = [
        "environment",
        "profile",
        "subject",
        "agent_key_id",
        "catalog_service_id",
        "scope",
        "project",
        "app",
        "service",
    ];
    let optional = [
        "connection",
        "app_id",
        "viewer",
        "bound_namespace",
        "match",
        "jobs",
        "known_routes",
        "known_events",
    ];
    for req in required {
        if !data.contains_key(req) {
            return Err(Stop(
                "check the target record against the online guide".to_owned(),
            ));
        }
    }
    for key in data.keys() {
        if !required.contains(&key.as_str()) && !optional.contains(&key.as_str()) {
            return Err(Stop(
                "check the target record against the online guide".to_owned(),
            ));
        }
    }

    let env_in_data = data["environment"].as_str().unwrap_or("");
    if !is_valid_environment(&args.environment) || env_in_data != args.environment {
        return Err(Stop("confirm one affected environment".to_owned()));
    }

    let project = data["project"]
        .as_str()
        .filter(|s| is_dns_label(s))
        .ok_or_else(|| Stop("check the project, app and service mapping".to_owned()))?
        .to_owned();
    let app = data["app"]
        .as_str()
        .filter(|s| is_dns_label(s))
        .ok_or_else(|| Stop("check the project, app and service mapping".to_owned()))?
        .to_owned();
    let service = data["service"]
        .as_str()
        .filter(|s| is_dns_label(s))
        .ok_or_else(|| Stop("check the project, app and service mapping".to_owned()))?
        .to_owned();

    let id_err = || Stop("invalid identity or connection reference".to_owned());
    let subject = data["subject"]
        .as_str()
        .filter(|s| is_nyxid_identifier(s))
        .ok_or_else(id_err)?
        .to_owned();
    let agent_key_id = data["agent_key_id"]
        .as_str()
        .filter(|s| is_nyxid_identifier(s))
        .ok_or_else(id_err)?
        .to_owned();
    let catalog_service_id = data["catalog_service_id"]
        .as_str()
        .filter(|s| is_nyxid_identifier(s))
        .ok_or_else(id_err)?
        .to_owned();
    let connection = match data.get("connection") {
        Some(v) => Some(
            v.as_str()
                .filter(|s| is_nyxid_identifier(s))
                .ok_or_else(id_err)?
                .to_owned(),
        ),
        None => None,
    };
    let app_id = match data.get("app_id") {
        Some(v) => Some(
            v.as_str()
                .filter(|s| is_nyxid_identifier(s))
                .ok_or_else(id_err)?
                .to_owned(),
        ),
        None => None,
    };

    let profile = match &data["profile"] {
        Value::Null => None,
        Value::String(s) if is_nyxid_profile_name(s) => Some(s.clone()),
        _ => return Err(Stop("choose a verified production profile".to_owned())),
    };

    let scope_str = data["scope"]
        .as_str()
        .ok_or_else(|| Stop("missing owner scope".to_owned()))?;
    let (kind, owner) = if scope_str == "personal" {
        ("person".to_owned(), subject.clone())
    } else if let Some((prefix, rest)) = scope_str.split_once(':') {
        if prefix == "org" && is_nyxid_identifier(rest) && rest != "internal" {
            ("org".to_owned(), rest.to_owned())
        } else if prefix == "internal" && is_dns_label(rest) {
            let bound = data.get("bound_namespace").and_then(Value::as_str);
            if bound != Some(rest) {
                return Err(Stop(
                    "confirm an existing deployment and namespace binding".to_owned(),
                ));
            }
            ("internal".to_owned(), scope_str.to_owned())
        } else {
            return Err(Stop(
                "select personal, org:ID or internal:NAMESPACE explicitly".to_owned(),
            ));
        }
    } else {
        return Err(Stop(
            "select personal, org:ID or internal:NAMESPACE explicitly".to_owned(),
        ));
    };

    let bound_namespace = match data.get("bound_namespace") {
        Some(v) => {
            if kind != "internal" {
                return Err(Stop("unexpected namespace selector".to_owned()));
            }
            v.as_str().map(str::to_owned)
        }
        None => None,
    };

    let viewer = match data.get("viewer") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            return Err(Stop(
                "a viewer grant requires an explicit organization and app ID".to_owned(),
            ));
        }
    };
    if viewer && (kind != "org" || app_id.is_none()) {
        return Err(Stop(
            "a viewer grant requires an explicit organization and app ID".to_owned(),
        ));
    }

    let mut jobs = Vec::new();
    if let Some(jobs_val) = data.get("jobs") {
        let Some(arr) = jobs_val.as_array() else {
            return Err(Stop(
                "confirm the scheduled jobs for this service".to_owned(),
            ));
        };
        if args.action != "history" || viewer {
            return Err(Stop(
                "confirm the scheduled jobs for this service".to_owned(),
            ));
        }
        if !arr.is_empty() && kind != "internal" {
            return Err(Stop("scheduled jobs require internal scope".to_owned()));
        }
        if arr.len() > 8 {
            return Err(Stop("at most eight scheduled jobs per app".to_owned()));
        }
        let mut seen_jobs = BTreeSet::new();
        for item in arr {
            let Some(j) = item.as_str() else {
                return Err(Stop(
                    "confirm the scheduled jobs for this service".to_owned(),
                ));
            };
            if !is_dns_label(j)
                || format!("{service}-{j}").len() > 52
                || !seen_jobs.insert(j.to_owned())
            {
                return Err(Stop(
                    "confirm the scheduled jobs for this service".to_owned(),
                ));
            }
            jobs.push(j.to_owned());
        }
    }

    let match_filter = match data.get("match") {
        None => None,
        Some(m_val) => {
            let Some(obj) = m_val.as_object() else {
                return Err(Stop(
                    "choose one available non-secret match field".to_owned(),
                ));
            };
            if args.action == "check" || viewer || obj.len() != 1 {
                return Err(Stop(
                    "choose one available non-secret match field".to_owned(),
                ));
            }
            let (k, v) = obj.iter().next().unwrap();
            if !matches!(k.as_str(), "event" | "trace_id" | "request_id" | "contains") {
                return Err(Stop(
                    "choose one available non-secret match field".to_owned(),
                ));
            }
            let Some(v_str) = v.as_str() else {
                return Err(Stop(
                    "choose one available non-secret match field".to_owned(),
                ));
            };
            if !is_printable_nonblank_255(v_str) {
                return Err(Stop(
                    "choose one available non-secret match field".to_owned(),
                ));
            }
            Some((k.clone(), v_str.to_owned()))
        }
    };

    if viewer
        && (data.contains_key("known_routes")
            || data.contains_key("known_events")
            || args.routes_file.is_some()
            || args.events_file.is_some())
    {
        return Err(Stop(
            "viewer reads do not accept route or event allowlists".to_owned(),
        ));
    }

    let mut declared_entries_ignored = 0usize;
    let mut route_set = BTreeSet::new();
    if let Some(kr) = data.get("known_routes") {
        let Some(arr) = kr.as_array() else {
            return Err(Stop("invalid declared route or event allowlist".to_owned()));
        };
        for item in arr {
            let Some(s) = item.as_str() else {
                return Err(Stop("invalid declared route or event allowlist".to_owned()));
            };
            route_set.insert(s.to_owned());
        }
    }
    if let Some(rf) = &args.routes_file {
        for r in load_routes_file(rf)? {
            route_set.insert(r);
        }
    }
    let mut declared_routes: Vec<String> = Vec::new();
    for r in route_set {
        if declared_routes.len() < MAX_DECLARED_ALLOWLIST && is_safe_route_template(&r) {
            declared_routes.push(r);
        } else {
            declared_entries_ignored += 1;
        }
    }
    let route_refs: Vec<&str> = declared_routes.iter().map(String::as_str).collect();
    if !is_valid_declared_route_list(&route_refs) {
        return Err(Stop("invalid declared route or event allowlist".to_owned()));
    }

    let mut event_set = BTreeSet::new();
    if let Some(ke) = data.get("known_events") {
        let Some(arr) = ke.as_array() else {
            return Err(Stop("invalid declared route or event allowlist".to_owned()));
        };
        for item in arr {
            let Some(s) = item.as_str() else {
                return Err(Stop("invalid declared route or event allowlist".to_owned()));
            };
            event_set.insert(s.to_owned());
        }
    }
    if let Some(ef) = &args.events_file {
        for ev in load_events_file(ef)? {
            event_set.insert(ev);
        }
    }
    let mut declared_events: Vec<String> = Vec::new();
    for ev in event_set {
        if declared_events.len() < MAX_DECLARED_ALLOWLIST && is_safe_event(&ev) {
            declared_events.push(ev);
        } else {
            declared_entries_ignored += 1;
        }
    }
    let event_refs: Vec<&str> = declared_events.iter().map(String::as_str).collect();
    if !is_valid_declared_event_list(&event_refs) {
        return Err(Stop("invalid declared route or event allowlist".to_owned()));
    }

    Ok(TargetRecord {
        environment: args.environment.clone(),
        profile,
        subject,
        agent_key_id,
        catalog_service_id,
        owner,
        kind,
        project,
        app,
        service,
        connection,
        app_id,
        viewer,
        bound_namespace,
        match_filter,
        jobs,
        declared_routes,
        declared_events,
        declared_entries_ignored,
    })
}

type QueryPairs = Vec<(&'static str, String)>;
type PlannedRead = (QueryPairs, String, String);

// verus-boundary 954afa0a14c9a2f00e05df2b21f1642a9bf9f9a0859a90bd6c0c77835c0ddc44 Validates history/live/check selectors, deployment pod attribution via verified_logs::is_replica_pod_name, and 31-day UTC window bounds via verified_logs::decide_log_read_plan and formats bounded `chrono-cd` query URLs.
fn plan_read(args: &LogsArgs, t: &TargetRecord) -> Result<PlannedRead, Stop> {
    let mut scope: Vec<(&'static str, String)> = Vec::new();
    if t.kind != "person" {
        scope.push(("org_id", t.owner.clone()));
    }
    let root = format!("api/v1/projects/{}/apps/{}", t.project, t.app);
    let mut params = scope.clone();
    params.push(("service", t.service.clone()));

    let is_history = args.action == "history";
    let is_live = args.action == "live";
    let has_nonempty_start = args.start.as_deref().is_some_and(|s| !s.is_empty());
    let has_nonempty_end = args.end.as_deref().is_some_and(|s| !s.is_empty());
    let has_any_start_or_end = args.start.is_some() || args.end.is_some();
    let has_pod = args.pod.is_some();
    let has_nonempty_pod = args.pod.as_deref().is_some_and(|p| !p.is_empty());
    let pod_matches_service = args.pod.as_deref().is_some_and(|p| {
        is_service_pod(p, &t.service, t.viewer) && is_replica_pod_name(p, &t.service)
    });

    let (start_whole_seconds, end_whole_seconds, positive_window_at_most_31_days) =
        if is_history && has_nonempty_start && has_nonempty_end && !has_pod && !args.previous {
            let start = parse_utc_z(args.start.as_deref().unwrap_or(""))?;
            let end = parse_utc_z(args.end.as_deref().unwrap_or(""))?;
            let delta = end.0 - start.0;
            (start.1 == 0, end.1 == 0, delta > 0 && delta <= 31 * 86_400)
        } else {
            (false, false, false)
        };

    match decide_log_read_plan(&LogReadPlanFacts {
        is_history,
        is_live,
        has_nonempty_start,
        has_nonempty_end,
        has_any_start_or_end,
        has_preset: args.preset.is_some(),
        has_pod,
        has_nonempty_pod,
        pod_matches_service,
        previous: args.previous,
        start_whole_seconds,
        end_whole_seconds,
        positive_window_at_most_31_days,
    }) {
        LogReadPlanVerdict::Admitted => {}
        LogReadPlanVerdict::HistorySelectorError => {
            return Err(Stop(
                "history requires a start and end without pod selectors".to_owned(),
            ));
        }
        LogReadPlanVerdict::HistoryWindowError => {
            return Err(Stop(
                "use whole UTC seconds and a positive window of at most 31 days".to_owned(),
            ));
        }
        LogReadPlanVerdict::TimeOrPresetOnLiveCheck => {
            return Err(Stop("use history for time or preset selectors".to_owned()));
        }
        LogReadPlanVerdict::PreviousRequiresPod => {
            return Err(Stop("previous logs require a specific pod".to_owned()));
        }
        LogReadPlanVerdict::InvalidServicePod => {
            return Err(Stop("check the service pod".to_owned()));
        }
    }

    let suffix = if is_history {
        params.push(("start", args.start.clone().unwrap_or_default()));
        params.push(("end", args.end.clone().unwrap_or_default()));
        params.push((
            "preset",
            args.preset.clone().unwrap_or_else(|| "all".to_owned()),
        ));
        params.push(("limit", LIMIT.to_string()));
        "/telemetry/logs"
    } else {
        if let Some(pod_name) = &args.pod {
            params.push(("pod", pod_name.clone()));
        }
        if args.previous {
            params.push(("previous", "true".to_owned()));
        }
        params.push(("tail", LIMIT.to_string()));
        "/logs"
    };

    let full_path = format!("{root}{suffix}?{}", urlencode_params(&params));
    Ok((scope, root, full_path))
}

// verus-boundary ac2ddeb042c3bbde288d82e6c2e8b3be4e10f3f233c54721e521ee1cfd226b41 mechanical: polls a local CLI command in its own process group with 8 MiB stdout, 64 KiB stderr and 100s timeout, mapping timeout and output-cap flags.
pub fn invoke_subprocess(command: &[String]) -> SubprocessResult {
    if command.is_empty() {
        return Err(Stop("NyxID CLI unavailable".to_owned()));
    }
    let out = run_bounded_process(
        command,
        None,
        &[],
        Duration::from_secs(100),
        MAX_STDOUT_BYTES,
        MAX_STDERR_BYTES,
    )
    .map_err(|_| Stop("NyxID CLI unavailable".to_owned()))?;
    if out.timed_out {
        return Err(Stop(
            "NyxID timed out, check existing approvals before retrying".to_owned(),
        ));
    }
    if out.output_exceeded {
        return Err(Stop("response too large, narrow the read".to_owned()));
    }
    Ok((out.exit_code.unwrap_or(1), out.stdout, out.stderr))
}

// verus-boundary 4a60b3712bafda4d94b2bd10ccb73737428380ae0f5145da3aa5d734e3080de1 mechanical: invokes `nyxid` against `https://api.nyxid.ai` with JSON output, maps exit codes, and parses strict JSON objects.
fn call_nyxid<F>(
    t: &TargetRecord,
    subcommand: &[&str],
    failure_override: Option<&str>,
    invoker: &mut F,
) -> Result<Map<String, Value>, Stop>
where
    F: FnMut(&[String]) -> SubprocessResult,
{
    let mut argv: Vec<String> = Vec::with_capacity(subcommand.len() + 7);
    argv.push("nyxid".to_owned());
    for s in subcommand {
        argv.push((*s).to_owned());
    }
    argv.push("--base-url".to_owned());
    argv.push(PRODUCTION.to_owned());
    argv.push("--output".to_owned());
    argv.push("json".to_owned());
    if let Some(prof) = &t.profile {
        argv.push("--profile".to_owned());
        argv.push(prof.clone());
    }

    let (code, stdout, _stderr) = invoker(&argv)?;
    if code != 0 {
        if code == 2 {
            return Err(Stop(
                "check the existing request in NyxID Approvals before any retry".to_owned(),
            ));
        }
        if code == 3 && subcommand.first() == Some(&"whoami") {
            return Err(Stop(
                "production NyxID rejected the saved session, verify the profile".to_owned(),
            ));
        }
        let msg = match failure_override {
            Some(m) => m.to_owned(),
            None => format!(
                "{} failed, check the selected connection and permissions",
                subcommand.first().copied().unwrap_or("nyxid")
            ),
        };
        return Err(Stop(msg));
    }

    let text =
        std::str::from_utf8(&stdout).map_err(|_| Stop("unrecognized response shape".to_owned()))?;
    let val: Value = parse_json_strict(text).map_err(|e| {
        if e.contains("Duplicate JSON key") {
            Stop("duplicate JSON field".to_owned())
        } else {
            Stop("unrecognized response shape".to_owned())
        }
    })?;
    let Value::Object(map) = val else {
        return Err(Stop("unexpected NyxID response".to_owned()));
    };
    if map.contains_key("error") {
        return Err(Stop("unexpected NyxID response".to_owned()));
    }
    Ok(map)
}

// verus-boundary abd4ceb5ac6d8b0e7d7cb9a526ea956652f6a0487aa6c5e4050606374eb643c9 Checks ambient `NYXID_*` environment variables against the selected production profile and delegates the admission decision to verified_logs::decide_ambient_env.
fn check_ambient_env(
    t: &TargetRecord,
    env_map: &BTreeMap<String, String>,
    any_non_utf8_nyxid_var: bool,
) -> Result<(), Stop> {
    let url = env_map
        .get("NYXID_URL")
        .map_or(PRODUCTION, String::as_str)
        .trim_end_matches('/');
    let env_profile_conflicts = env_map
        .get("NYXID_PROFILE")
        .filter(|v| !v.is_empty())
        .is_some_and(|env_prof| t.profile.as_deref() != Some(env_prof.as_str()));

    let facts = AmbientEnvFacts {
        any_non_utf8_nyxid_var,
        url_matches_production: url == PRODUCTION,
        has_access_token_override: env_map
            .get("NYXID_ACCESS_TOKEN")
            .is_some_and(|v| !v.is_empty()),
        has_api_key_override: env_map.get("NYXID_API_KEY").is_some_and(|v| !v.is_empty()),
        env_profile_conflicts,
    };

    match decide_ambient_env(&facts) {
        AmbientEnvVerdict::Admitted => Ok(()),
        AmbientEnvVerdict::NonUtf8Var => Err(Stop(
            "invalid UTF-8 in NYXID environment variable".to_owned(),
        )),
        AmbientEnvVerdict::OriginMismatch => {
            Err(Stop("resolve the NyxID production origin first".to_owned()))
        }
        AmbientEnvVerdict::CredentialOverride => Err(Stop(
            "an environment credential overrides the selected profile".to_owned(),
        )),
        AmbientEnvVerdict::ProfileConflict => {
            Err(Stop("resolve the NyxID profile selection first".to_owned()))
        }
    }
}

// verus-boundary cde678b5b0bee9a02dd9039ed78900a4708a737448b37d10129327e2288298b6 Extracts `nyxid whoami` fields, checks service ID formats via verified_logs::is_nyxid_identifier, and delegates Agent Key admission to verified_logs::decide_agent_identity.
fn verify_agent_identity<F>(
    t: &TargetRecord,
    previous: Option<&Map<String, Value>>,
    invoker: &mut F,
) -> Result<Map<String, Value>, Stop>
where
    F: FnMut(&[String]) -> SubprocessResult,
{
    let user = call_nyxid(t, &["whoami"], None, invoker)?;
    let matches_previous_snapshot = match previous {
        Some(prev) => &user == prev,
        None => true,
    };
    let has_proxy_scope = user
        .get("scopes")
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some("proxy")));
    let unrestricted_opt = user.get("allow_all_services").and_then(Value::as_bool);
    let allowed_opt = user.get("allowed_service_ids").and_then(Value::as_array);
    let has_grant_fields = unrestricted_opt.is_some() && allowed_opt.is_some();
    let allow_all_services = unrestricted_opt.unwrap_or(false);
    let allowed_service_count = allowed_opt.map_or(0, Vec::len);
    let all_service_ids_valid = allowed_opt.is_some_and(|arr| {
        arr.iter()
            .all(|v| v.as_str().is_some_and(is_nyxid_identifier))
    });

    let facts = AgentIdentityFacts {
        matches_previous_snapshot,
        subject_matches: user.get("id").and_then(Value::as_str) == Some(t.subject.as_str()),
        is_agent_key_credential: user.get("credential_type").and_then(Value::as_str)
            == Some("agent_key"),
        agent_key_id_matches: user.get("agent_key_id").and_then(Value::as_str)
            == Some(t.agent_key_id.as_str()),
        status_is_active: user.get("status").and_then(Value::as_str) == Some("active"),
        has_grant_fields,
        has_proxy_scope,
        allow_all_services,
        allowed_service_count,
        all_service_ids_valid,
    };

    match decide_agent_identity(&facts) {
        AgentIdentityVerdict::Admitted => Ok(user),
        AgentIdentityVerdict::ProfileChanged => Err(Stop(
            "profile changed during the read, evidence withheld".to_owned(),
        )),
        AgentIdentityVerdict::SubjectMismatch => {
            Err(Stop("unexpected production NyxID subject".to_owned()))
        }
        AgentIdentityVerdict::InvalidInventory => Err(Stop(
            "use an existing non-provisioning inventory".to_owned(),
        )),
        AgentIdentityVerdict::MissingProxyOrServiceGrant => Err(Stop(
            "Agent Key lacks an applicable proxy or service grant".to_owned(),
        )),
    }
}

// verus-boundary 7d63c3d29d81fa5ef66a28b98356eb4901b8d03618fdd7ccbcb01f7558d904a2 Extracts `nyxid service list` connection fields, checks ID format via verified_logs::is_nyxid_identifier, and delegates connection readiness/grant admission to verified_logs::decide_service_connection.
fn verify_connection<F>(
    t: &TargetRecord,
    user: &Map<String, Value>,
    invoker: &mut F,
) -> Result<String, Stop>
where
    F: FnMut(&[String]) -> SubprocessResult,
{
    let unrestricted = user["allow_all_services"].as_bool().unwrap_or(false);
    let allowed_ids: BTreeSet<&str> = user["allowed_service_ids"]
        .as_array()
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();

    let list_reply = call_nyxid(t, &["service", "list"], None, invoker)?;
    let Some(rows_arr) = list_reply.get("keys").and_then(Value::as_array) else {
        return Err(Stop("unrecognized connection inventory".to_owned()));
    };
    if !rows_arr.iter().all(Value::is_object) {
        return Err(Stop("unrecognized connection inventory".to_owned()));
    }

    let mut matched: Vec<&Map<String, Value>> = rows_arr
        .iter()
        .filter_map(Value::as_object)
        .filter(|r| {
            r.get("catalog_service_slug").and_then(Value::as_str) == Some(SERVICE)
                && r.get("catalog_service_id").and_then(Value::as_str)
                    == Some(t.catalog_service_id.as_str())
        })
        .collect();
    if let Some(conn_id) = &t.connection {
        matched.retain(|r| r.get("id").and_then(Value::as_str) == Some(conn_id.as_str()));
    }

    let mut key_out = String::new();
    let facts = if matched.len() == 1 {
        let row = matched[0];
        let key = row.get("id").and_then(Value::as_str).unwrap_or("");
        key_out = key.to_owned();
        let connection_status_ok = match row.get("connection_status") {
            None | Some(Value::Null) => true,
            Some(Value::String(s)) => s == "active" || s == "connected",
            Some(_) => false,
        };
        let execution_reason_empty = match row.get("execution_unavailable_reason") {
            None | Some(Value::Null) => true,
            Some(Value::String(s)) => s.is_empty(),
            Some(_) => false,
        };
        let source_opt = row.get("credential_source").and_then(Value::as_object);
        let source_allowed_default_true = match source_opt.and_then(|s| s.get("allowed")) {
            None => true,
            Some(Value::Bool(b)) => *b,
            Some(_) => false,
        };
        let source_type = source_opt
            .and_then(|s| s.get("type"))
            .and_then(Value::as_str);
        let source_is_explicitly_allowed_org = source_type == Some("org")
            && source_opt.and_then(|s| s.get("allowed")) == Some(&Value::Bool(true));

        let is_truthy = |v: Option<&Value>| match v {
            None | Some(Value::Null) | Some(Value::Bool(false)) => false,
            Some(Value::String(s)) => !s.is_empty(),
            Some(Value::Number(n)) => n.as_i64() != Some(0) && n.as_f64() != Some(0.0),
            Some(Value::Array(a)) => !a.is_empty(),
            Some(Value::Object(o)) => !o.is_empty(),
            Some(Value::Bool(true)) => true,
        };

        ConnectionFacts {
            matched_count: 1,
            id_valid: is_nyxid_identifier(key),
            key_authorized_for_agent: unrestricted || allowed_ids.contains(key),
            is_http_service: row.get("service_type").and_then(Value::as_str) == Some("http"),
            is_active_flag: row.get("is_active") == Some(&Value::Bool(true)),
            status_active: row.get("status").and_then(Value::as_str) == Some("active"),
            credential_not_missing: row.get("credential_missing") == Some(&Value::Bool(false)),
            is_connected: row.get("connected") == Some(&Value::Bool(true)),
            connection_status_ok,
            execution_reason_empty,
            has_credential_source: source_opt.is_some(),
            source_allowed_default_true,
            source_is_personal: source_type == Some("personal"),
            source_is_explicitly_allowed_org,
            has_node_binding: is_truthy(row.get("node_id"))
                || is_truthy(row.get("has_node_binding")),
            node_is_online: row.get("node_status").and_then(Value::as_str) == Some("online"),
        }
    } else {
        ConnectionFacts {
            matched_count: matched.len(),
            id_valid: false,
            key_authorized_for_agent: false,
            is_http_service: false,
            is_active_flag: false,
            status_active: false,
            credential_not_missing: false,
            is_connected: false,
            connection_status_ok: false,
            execution_reason_empty: false,
            has_credential_source: false,
            source_allowed_default_true: false,
            source_is_personal: false,
            source_is_explicitly_allowed_org: false,
            has_node_binding: false,
            node_is_online: false,
        }
    };

    match decide_service_connection(&facts) {
        ConnectionVerdict::Admitted => Ok(key_out),
        ConnectionVerdict::NoneVisible => Err(Stop(
            "no matching chrono-cd connection visible in production NyxID".to_owned(),
        )),
        ConnectionVerdict::MultipleVisible => Err(Stop(
            "multiple chrono-cd connections, ask which one to use".to_owned(),
        )),
        ConnectionVerdict::UnverifiedGrantOrType => Err(Stop(
            "cannot verify the selected chrono-cd connection or grant".to_owned(),
        )),
        ConnectionVerdict::NotReady => Err(Stop("chrono-cd connection is not ready".to_owned())),
        ConnectionVerdict::AccessUnavailable => {
            Err(Stop("connection access is unavailable".to_owned()))
        }
        ConnectionVerdict::NodeUnavailable => {
            Err(Stop("connection node is unavailable".to_owned()))
        }
    }
}

// verus-boundary 0ca366188c562e3fee6bbf7a7b4eb077bf84dc2c44a5b8ab8bd803b88bc97b8e Extracts one v2 person grant record, checks ID format via verified_logs::is_nyxid_identifier, and delegates grant validity and expiry comparison to verified_logs::admit_person_grant.
fn is_current_person_grant(grant_val: &Value, t: &TargetRecord, now: (i64, u32)) -> bool {
    let (Some(grant), Some(app_id)) = (grant_val.as_object(), t.app_id.as_deref()) else {
        return admit_person_grant(
            &PersonGrantFacts {
                is_object_with_target_app: false,
                app_id_matches: false,
                is_person_principal: false,
                principal_matches_subject: false,
                grant_id_valid: false,
                version_positive: false,
                schema_is_v2: false,
                role: GrantRole::Other,
                expired_flag_false: false,
                expiry: GrantExpiry::Malformed,
            },
            now.0,
            now.1,
        );
    };

    let role = match grant.get("role").and_then(Value::as_str).unwrap_or("") {
        "viewer" => GrantRole::Viewer,
        "operator" => GrantRole::Operator,
        "uploader" => GrantRole::Uploader,
        "editor" => GrantRole::Editor,
        "deployer" => GrantRole::Deployer,
        _ => GrantRole::Other,
    };
    let expiry = match grant.get("expires_at") {
        None => GrantExpiry::Absent,
        Some(Value::String(exp_str)) => match parse_grant_expiry(exp_str) {
            Some((sec, nanos)) => GrantExpiry::Timestamp { sec, nanos },
            None => GrantExpiry::Malformed,
        },
        Some(_) => GrantExpiry::Malformed,
    };

    let facts = PersonGrantFacts {
        is_object_with_target_app: true,
        app_id_matches: grant.get("app_id").and_then(Value::as_str) == Some(app_id),
        is_person_principal: grant.get("principal_type").and_then(Value::as_str) == Some("person"),
        principal_matches_subject: grant.get("principal_id").and_then(Value::as_str)
            == Some(t.subject.as_str()),
        grant_id_valid: grant
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(is_nyxid_identifier),
        version_positive: grant
            .get("version")
            .and_then(Value::as_i64)
            .is_some_and(|v| v > 0),
        schema_is_v2: grant.get("schema_version").and_then(Value::as_i64) == Some(2),
        role,
        expired_flag_false: grant.get("expired") == Some(&Value::Bool(false)),
        expiry,
    };
    admit_person_grant(&facts, now.0, now.1)
}

// verus-boundary bae017a0c4b43471be68c3da18c8bd678eca3959b6c7428659dd01a51019ae59 Extracts restricted viewer `/account` permissions and grant summaries and delegates viewer authorization to verified_logs::admit_viewer_account.
fn verify_viewer_account(
    access: &Map<String, Value>,
    t: &TargetRecord,
    now: (i64, u32),
) -> Result<(), Stop> {
    let expected_keys = ["org_id", "app_id", "permissions", "grants"];
    let exact_four_keys =
        access.len() == 4 && expected_keys.iter().all(|k| access.contains_key(*k));

    let mut permissions_are_strings = false;
    let mut perm_set = BTreeSet::new();
    if let Some(perms_arr) = access.get("permissions").and_then(Value::as_array) {
        permissions_are_strings = true;
        for p in perms_arr {
            if let Some(ps) = p.as_str() {
                perm_set.insert(ps);
            } else {
                permissions_are_strings = false;
            }
        }
    }

    let mut grants_is_array = false;
    let mut all_grants_current_and_unique = true;
    let mut has_viewer_or_operator_role = false;
    if let Some(grants_arr) = access.get("grants").and_then(Value::as_array) {
        grants_is_array = true;
        let mut grant_ids = BTreeSet::new();
        for g in grants_arr {
            if !is_current_person_grant(g, t, now) {
                all_grants_current_and_unique = false;
                break;
            }
            let gid = g["id"].as_str().unwrap_or("");
            if !grant_ids.insert(gid.to_owned()) {
                all_grants_current_and_unique = false;
                break;
            }
            let role = g["role"].as_str().unwrap_or("");
            if role == "viewer" || role == "operator" {
                has_viewer_or_operator_role = true;
            }
        }
    }

    let facts = ViewerAccountFacts {
        exact_four_keys,
        org_id_matches: access.get("org_id").and_then(Value::as_str) == Some(t.owner.as_str()),
        app_id_matches: access.get("app_id").and_then(Value::as_str) == t.app_id.as_deref(),
        permissions_are_strings,
        has_account_self_perm: perm_set.contains("account.self"),
        has_app_view_perm: perm_set.contains("app.view"),
        has_logs_read_perm: perm_set.contains("logs.read"),
        grants_is_array,
        all_grants_current_and_unique,
        has_viewer_or_operator_role,
    };

    if admit_viewer_account(&facts) {
        Ok(())
    } else {
        Err(Stop("no matching app viewer grant for logs".to_owned()))
    }
}

// verus-boundary d124b0a9c1feed9bca28079f9b8dd55f073a9cc02f3775ae51a5b106c4e3a579 mechanical: invokes `nyxid proxy request chrono-cd` with fixed read-only GET arguments, parses the JSON envelope, and maps non-200 or error payloads to redacted stage diagnostics.
fn proxy_get<F>(
    t: &TargetRecord,
    connection_key: &str,
    url: &str,
    stage: &str,
    invoker: &mut F,
) -> Result<Map<String, Value>, Stop>
where
    F: FnMut(&[String]) -> SubprocessResult,
{
    let res = call_nyxid(
        t,
        &[
            "proxy",
            "request",
            SERVICE,
            url,
            "--method",
            "GET",
            "--via-service",
            connection_key,
            "--envelope",
        ],
        Some("check the selected connection and permissions"),
        invoker,
    );
    let reply = match res {
        Ok(r) => r,
        Err(Stop(msg)) => return Err(Stop(format!("{stage} GET failed, {msg}"))),
    };
    let status_ok = reply.get("status").and_then(Value::as_i64) == Some(200);
    let body_obj = reply.get("body").and_then(Value::as_object);
    let Some(body) = body_obj.filter(|b| status_ok && !b.contains_key("error")) else {
        return Err(Stop(format!(
            "{stage} GET failed, chrono-cd refused the read or returned an unexpected response"
        )));
    };
    Ok(body.clone())
}

// verus-boundary 75aa27063da3091d9df1e216e84bd209d7fa05375870f897b5c7555822039024 Fetches app identity, checks IDs via verified_logs::is_nyxid_identifier and labels via verified_logs::is_dns_label, and delegates app/owner/namespace admission to verified_logs::decide_app_identity.
fn verify_app_identity<F>(
    t: &TargetRecord,
    connection_key: &str,
    root: &str,
    scope: &[(&'static str, String)],
    access: &Map<String, Value>,
    stage: &str,
    invoker: &mut F,
) -> Result<Map<String, Value>, Stop>
where
    F: FnMut(&[String]) -> SubprocessResult,
{
    let mut query = scope.to_vec();
    if !t.viewer {
        query.push(("view", "identity".to_owned()));
    }
    let qs = urlencode_params(&query);
    let url = if qs.is_empty() {
        root.to_owned()
    } else {
        format!("{root}?{qs}")
    };
    let app = proxy_get(t, connection_key, &url, stage, invoker)?;
    let app_id = app.get("app_id").and_then(Value::as_str).unwrap_or("");
    let expected_app_id = t.app_id.as_deref().unwrap_or(app_id);

    let req_viewer_keys = [
        "app_id",
        "name",
        "project",
        "generation",
        "revision",
        "services",
    ];
    let viewer_exact_six_keys =
        app.len() == 6 && req_viewer_keys.iter().all(|k| app.contains_key(*k));
    let mut viewer_services_ok = false;
    if let Some(services_arr) = app.get("services").and_then(Value::as_array) {
        let mut seen_svc = BTreeSet::new();
        let mut has_target_svc = false;
        let mut all_valid = true;
        for s in services_arr {
            if let Some(name) = s.as_str() {
                if !is_dns_label(name) || !seen_svc.insert(name.to_owned()) {
                    all_valid = false;
                    break;
                }
                if name == t.service {
                    has_target_svc = true;
                }
            } else {
                all_valid = false;
                break;
            }
        }
        viewer_services_ok = all_valid && has_target_svc;
    }

    let allowed_full_keys = ["app_id", "owner", "namespace", "project", "name", "cluster"];
    let full_only_allowed_keys = app.keys().all(|k| allowed_full_keys.contains(&k.as_str()));
    let full_cluster_valid_or_absent = match app.get("cluster") {
        None => true,
        Some(v) => v.as_str().is_some_and(is_nyxid_identifier),
    };
    let ns = app.get("namespace").and_then(Value::as_str).unwrap_or("");
    let access_ns = access.get("namespace").and_then(Value::as_str);

    let facts = AppIdentityFacts {
        is_viewer: t.viewer,
        app_id_valid: is_nyxid_identifier(app_id),
        app_id_matches_expected: app_id == expected_app_id,
        project_matches: app.get("project").and_then(Value::as_str) == Some(t.project.as_str()),
        app_name_matches: app.get("name").and_then(Value::as_str) == Some(t.app.as_str()),
        viewer_exact_six_keys,
        viewer_generation_positive: app
            .get("generation")
            .and_then(Value::as_i64)
            .is_some_and(|v| v > 0),
        viewer_revision_positive: app
            .get("revision")
            .and_then(Value::as_i64)
            .is_some_and(|v| v > 0),
        viewer_services_valid_unique_with_target: viewer_services_ok,
        full_only_allowed_keys,
        full_cluster_valid_or_absent,
        full_owner_matches: app.get("owner").and_then(Value::as_str) == Some(t.owner.as_str()),
        full_namespace_valid: is_dns_label(ns),
        full_namespace_matches_access: Some(ns) == access_ns,
        is_internal_scope: t.kind == "internal",
        internal_bound_namespace_matches: t.bound_namespace.as_deref() == Some(ns),
    };

    match decide_app_identity(&facts) {
        AppIdentityVerdict::Admitted => Ok(app),
        AppIdentityVerdict::IdentityMismatch => Err(Stop("app identity mismatch".to_owned())),
        AppIdentityVerdict::InvalidViewerProjection => {
            Err(Stop("expected a restricted app view".to_owned()))
        }
        AppIdentityVerdict::OwnerOrNamespaceMismatch => {
            Err(Stop("app owner or namespace mismatch".to_owned()))
        }
    }
}

// verus-boundary 2e4efd90b5e7d983b891050f10da2c7e88b453cff0a31448c3445f9a03a8e252 mechanical: normalizes string or numeric log severity values into the fixed 7-level taxonomy.
fn normalize_severity(val: &Value) -> &'static str {
    let upper = match val {
        Value::String(s) => s.to_ascii_uppercase(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else {
                String::new()
            }
        }
        _ => String::new(),
    };
    match upper.as_str() {
        "10" | "TRACE" => "TRACE",
        "20" | "DEBUG" => "DEBUG",
        "30" | "INFO" => "INFO",
        "40" | "WARN" | "WARNING" => "WARN",
        "50" | "ERROR" => "ERROR",
        "60" | "FATAL" => "FATAL",
        _ => "UNKNOWN",
    }
}

// verus-boundary bc4a35c96b4b1d0b0831df65194fdd824f6b3fd63a2fdb48208d6027a68243a9 Validates `/telemetry/logs` response envelope, pod labels and replica stems via verified_logs::is_dns_label and verified_logs::is_replica_pod_name, projected viewer levels via verified_logs::is_projected_severity, and descending window bounds.
fn extract_history_records(
    body: &Map<String, Value>,
    args: &LogsArgs,
    t: &TargetRecord,
    app: &Map<String, Value>,
) -> Result<Vec<Map<String, Value>>, Stop> {
    let Some(rows_arr) = body.get("lines").and_then(Value::as_array) else {
        return Err(Stop(
            "unrecognized history, count or truncation status".to_owned(),
        ));
    };
    let count_i64 = body.get("count").and_then(Value::as_i64);
    let truncated_bool = body.get("truncated").and_then(Value::as_bool);
    if count_i64 != Some(rows_arr.len() as i64)
        || rows_arr.len() > LIMIT
        || truncated_bool.is_none()
    {
        return Err(Stop(
            "unrecognized history, count or truncation status".to_owned(),
        ));
    }

    let start_str = args.start.as_deref().unwrap_or("");
    let end_str = args.end.as_deref().unwrap_or("");
    let start_ts = parse_utc_z(start_str)?;
    let end_ts = parse_utc_z(end_str)?;

    if t.viewer {
        let req = ["lines", "count", "truncated"];
        if body.len() != 3 || !req.iter().all(|k| body.contains_key(*k)) {
            return Err(Stop("expected restricted history".to_owned()));
        }
    } else {
        let preset_query = match args.preset.as_deref().unwrap_or("all") {
            "all" => "*",
            "errors" => "i(error) OR i(fatal) OR i(panic) OR i(exception)",
            "warnings" => "i(warn) OR i(warning)",
            _ => "*",
        };
        let body_start = body
            .get("start")
            .and_then(Value::as_str)
            .ok_or_else(|| Stop("expected a UTC timestamp ending in Z".to_owned()))?;
        let body_end = body
            .get("end")
            .and_then(Value::as_str)
            .ok_or_else(|| Stop("expected a UTC timestamp ending in Z".to_owned()))?;
        if body.get("service").and_then(Value::as_str) != Some(t.service.as_str())
            || body.get("limit").and_then(Value::as_i64) != Some(LIMIT as i64)
            || body.get("query").and_then(Value::as_str) != Some(preset_query)
            || parse_utc_z(body_start)? != start_ts
            || parse_utc_z(body_end)? != end_ts
        {
            return Err(Stop("unexpected history scope, window or limit".to_owned()));
        }
    }

    let mut last_ts = end_ts;
    let mut records = Vec::with_capacity(rows_arr.len());
    let mut stems = Vec::with_capacity(1 + t.jobs.len());
    stems.push(t.service.clone());
    for job in &t.jobs {
        stems.push(format!("{}-{job}", t.service));
    }

    for row_val in rows_arr {
        let Some(row) = row_val.as_object() else {
            return Err(Stop("invalid log row".to_owned()));
        };
        if t.viewer {
            let req = ["level", "time", "pod"];
            let pod = row.get("pod").and_then(Value::as_str).unwrap_or("");
            let level_ok = row
                .get("level")
                .and_then(Value::as_str)
                .is_some_and(is_projected_severity);
            if row.len() != 3
                || !req.iter().all(|k| row.contains_key(*k))
                || !is_dns_label(pod)
                || !is_replica_pod_name(pod, &t.service)
                || !level_ok
            {
                return Err(Stop("unexpected viewer fields".to_owned()));
            }
        } else {
            let owner_ok = match row.get("chrono_owner_id") {
                None => true,
                Some(v) => v.as_str() == Some(t.owner.as_str()),
            };
            let app_id_str = app.get("app_id").and_then(Value::as_str).unwrap_or("");
            let app_ok = match row.get("chrono_app_id") {
                None => true,
                Some(v) => v.as_str() == Some(app_id_str),
            };
            let ns_str = app.get("namespace").and_then(Value::as_str).unwrap_or("");
            let ns_ok = match row.get("kubernetes.pod_namespace") {
                None => true,
                Some(v) => v.as_str() == Some(ns_str),
            };
            if !owner_ok || !app_ok || !ns_ok {
                return Err(Stop("log attribution mismatch".to_owned()));
            }
            if let Some(pod_val) = row.get("kubernetes.pod_name") {
                let pod = pod_val.as_str().unwrap_or("");
                if !is_service_pod(pod, &t.service, false)
                    || !stems.iter().any(|stem| is_replica_pod_name(pod, stem))
                {
                    return Err(Stop(
                        "confirm service and scheduled job attribution".to_owned(),
                    ));
                }
            }
        }

        let time_key = if t.viewer { "time" } else { "_time" };
        let time_str = row
            .get(time_key)
            .and_then(Value::as_str)
            .ok_or_else(|| Stop("expected a UTC timestamp ending in Z".to_owned()))?;
        let stamp = parse_utc_z(time_str)?;
        if stamp < start_ts || stamp > end_ts {
            return Err(Stop("log row outside the requested window".to_owned()));
        }
        if stamp > last_ts {
            return Err(Stop("unexpected chronological order".to_owned()));
        }
        last_ts = stamp;
        records.push(row.clone());
    }
    Ok(records)
}

// verus-boundary f266849f5cec15eaeea33ed3bfeb46982e7a250b91ad82fd271c666cb8e11fff Validates `/logs` live or previous-instance pod records, deployment pod attribution via verified_logs::is_replica_pod_name, projected viewer levels via verified_logs::is_projected_severity, and tail lengths.
fn extract_live_records(
    body: &Map<String, Value>,
    args: &LogsArgs,
    t: &TargetRecord,
) -> Result<Vec<Map<String, Value>>, Stop> {
    let Some(pods_arr) = body.get("pods").and_then(Value::as_array) else {
        return Err(Stop("unexpected live log response".to_owned()));
    };
    let prev_field = match body.get("previous") {
        None => Some(false),
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => None,
    };
    if body.get("service").and_then(Value::as_str) != Some(t.service.as_str())
        || prev_field != Some(args.previous)
    {
        return Err(Stop("unexpected live log response".to_owned()));
    }
    if t.viewer {
        let req = ["service", "previous", "pods"];
        if body.len() != 3 || !req.iter().all(|k| body.contains_key(*k)) {
            return Err(Stop("expected restricted live logs".to_owned()));
        }
    }
    if pods_arr.is_empty() {
        let reason = body.get("reason").and_then(Value::as_str);
        if args.previous {
            if let Some(r) = reason {
                if r == "no_previous_instance" || r == "changed_during_read" {
                    return Err(Stop(format!("{r}, no stable previous log evidence")));
                }
            }
        }
        return Err(Stop(
            "no matching visible replica, log evidence unavailable".to_owned(),
        ));
    }
    if body.contains_key("reason") || (args.pod.is_some() && pods_arr.len() != 1) {
        return Err(Stop("unexpected live log coverage".to_owned()));
    }

    let mut seen_pods = BTreeSet::new();
    let mut records = Vec::new();
    for pod_val in pods_arr {
        let Some(pod_obj) = pod_val.as_object() else {
            return Err(Stop("invalid pod record".to_owned()));
        };
        let pod_name = pod_obj.get("pod").and_then(Value::as_str).unwrap_or("");
        if !is_service_pod(pod_name, &t.service, t.viewer)
            || !is_replica_pod_name(pod_name, &t.service)
            || !seen_pods.insert(pod_name.to_owned())
            || args.pod.as_deref().is_some_and(|p| p != pod_name)
        {
            return Err(Stop("unexpected pod".to_owned()));
        }
        if t.viewer {
            let req = ["pod", "count", "levels"];
            let Some(levels_arr) = pod_obj.get("levels").and_then(Value::as_array) else {
                return Err(Stop("unexpected viewer log fields".to_owned()));
            };
            let count_ok =
                pod_obj.get("count").and_then(Value::as_i64) == Some(levels_arr.len() as i64);
            if pod_obj.len() != 3
                || !req.iter().all(|k| pod_obj.contains_key(*k))
                || !count_ok
                || levels_arr.len() > LIMIT
                || !levels_arr
                    .iter()
                    .all(|lv| lv.as_str().is_some_and(is_projected_severity))
            {
                return Err(Stop("unexpected viewer log fields".to_owned()));
            }
            for lv in levels_arr {
                let mut m = Map::new();
                m.insert("level".to_owned(), lv.clone());
                records.push(m);
            }
        } else {
            if args.previous {
                let uid_ok = pod_obj
                    .get("uid")
                    .and_then(Value::as_str)
                    .is_some_and(|u| !u.trim().is_empty());
                let restarts_ok = pod_obj
                    .get("app_restarts")
                    .and_then(Value::as_i64)
                    .is_some_and(|r| r > 0);
                if !uid_ok || !restarts_ok {
                    return Err(Stop("missing previous instance provenance".to_owned()));
                }
            }
            let Some(logs_str) = pod_obj.get("logs").and_then(Value::as_str) else {
                return Err(Stop("live log text unavailable".to_owned()));
            };
            let mut lines: Vec<&str> = logs_str.split('\n').collect();
            if lines.last() == Some(&"") {
                lines.pop();
            }
            if lines.len() > LIMIT {
                return Err(Stop("unexpected live tail length".to_owned()));
            }
            for line in lines {
                let mut m = Map::new();
                m.insert("_msg".to_owned(), Value::String(line.to_owned()));
                records.push(m);
            }
        }
    }
    Ok(records)
}

// verus-boundary b927dfa2b4bd5a1906538a3f3afdefee07be1bd8cd0dee44f8d9cafc948adf59 mechanical: collects direct, nested `fields`, and flattened `fields.` / `app.` / `app.fields.` candidate values from a log record.
fn collect_field_values<'a>(
    parsed_fields: &'a Map<String, Value>,
    record: &'a Map<String, Value>,
    name: &str,
) -> Vec<&'a Value> {
    let mut items = Vec::new();
    for obj in [parsed_fields, record] {
        for prefix in ["", "fields.", "app.", "app.fields."] {
            let key = format!("{prefix}{name}");
            if let Some(v) = obj.get(&key) {
                items.push(v);
            }
        }
        if let Some(nested) = obj.get("fields").and_then(Value::as_object) {
            if let Some(v) = nested.get(name) {
                items.push(v);
            }
        }
    }
    items
}

// verus-boundary da179ab17112ac2af53b0847e83f524c908593c665b852c913e999bd819f3805 mechanical: parses a bounded metric string `^[0-9]{1,13}(?:\.[0-9]{1,24})?$` or finite JSON number in `0..=1e12`.
fn parse_metric_number(val: &Value) -> Option<f64> {
    let num = match val {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => {
            let (int_part, frac_opt) = match s.split_once('.') {
                Some((i, f)) => (i, Some(f)),
                None => (s.as_str(), None),
            };
            if int_part.is_empty()
                || int_part.len() > 13
                || !int_part.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            if let Some(f) = frac_opt {
                if f.is_empty() || f.len() > 24 || !f.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
            }
            s.parse::<f64>().ok()?
        }
        _ => return None,
    };
    if num.is_finite() && (0.0..=1_000_000_000_000.0).contains(&num) {
        Some(num)
    } else {
        None
    }
}

// verus-boundary 3f4e9ed5688e1ccc9594c8a38f5dec8ae93a8e1b5342f39df5b271bdcc62aef0 mechanical: formats whole metric extrema as JSON integers and fractional extrema as JSON floats.
fn format_metric_value(v: f64) -> Value {
    if v.fract() == 0.0 && v >= 0.0 && v <= 1_000_000_000_000.0 {
        Value::from(v as i64)
    } else {
        json!(v)
    }
}

// verus-boundary 4a79b6504d509dde5c83c86bf81b3f5ba61b2d9c9f5360ae08042a0fece3f0fd mechanical: extracts one unambiguous non-blank string candidate when all occurrences in a record agree.
fn extract_unambiguous_str<'a>(candidates: &[&'a Value]) -> Result<Option<&'a str>, ()> {
    if candidates.is_empty() {
        return Ok(None);
    }
    let Some(first) = candidates[0].as_str().filter(|s| !s.trim().is_empty()) else {
        return Err(());
    };
    for c in &candidates[1..] {
        if c.as_str() != Some(first) {
            return Err(());
        }
    }
    Ok(Some(first))
}

// verus-boundary ea616927ea3798a047f9aac4a94b6d2f7dd7bae7111a53cfdbcbcc1c08a42649 mechanical: extracts one unambiguous HTTP status integer from JSON integer or digit-string candidates.
fn extract_unambiguous_status(candidates: &[&Value]) -> Result<Option<i64>, ()> {
    if candidates.is_empty() {
        return Ok(None);
    }
    let parse_one = |v: &Value| -> Option<i64> {
        match v {
            Value::Number(n) => n.as_i64(),
            Value::String(s)
                if s.len() <= 4 && !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) =>
            {
                s.parse::<i64>().ok()
            }
            _ => None,
        }
    };
    let Some(first) = parse_one(candidates[0]) else {
        return Err(());
    };
    for c in &candidates[1..] {
        if parse_one(c) != Some(first) {
            return Err(());
        }
    }
    Ok(Some(first))
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct GroupKey {
    event: Option<String>,
    method: Option<String>,
    route: Option<String>,
    status: Option<i64>,
}

#[derive(Debug, Clone)]
struct GroupStats {
    count: usize,
    first_time: Option<((i64, u32), String)>,
    last_time: Option<((i64, u32), String)>,
}

// verus-boundary b4024a6343bb201cde9aefb040f5b22d3b47802fd468b190fc3e07e3136ad570 mechanical: extracts a validated UTC `...Z` timestamp from a history or live log record.
fn extract_record_utc_timestamp(
    historical: bool,
    parsed_fields: &Map<String, Value>,
    record: &Map<String, Value>,
) -> Option<((i64, u32), String)> {
    if historical {
        let s = record.get("_time").and_then(Value::as_str)?;
        let ts = parse_utc_z(s).ok()?;
        return Some((ts, s.to_owned()));
    }
    for key in ["_time", "time", "timestamp"] {
        let cands = collect_field_values(parsed_fields, record, key);
        if let Ok(Some(s)) = extract_unambiguous_str(&cands) {
            if let Ok(ts) = parse_utc_z(s) {
                return Some((ts, s.to_owned()));
            }
        }
    }
    None
}

// verus-boundary 43be8cb27dc3cd7b255f4673a6310b5e387072e8ff13e529dbdae8456ee36351 Summarizes log rows into fixed counters, metric ranges, gaps, and (for non-viewer reads) allowlisted `(event, method, route, status)` groups admitted solely by verified_logs::admit_declared_event, verified_logs::is_safe_http_method, verified_logs::admit_declared_route, verified_logs::is_safe_http_status and verified_logs::verify_log_accounting.
fn summarize(
    body: &Map<String, Value>,
    args: &LogsArgs,
    t: &TargetRecord,
    app: &Map<String, Value>,
) -> Result<Value, Stop> {
    let historical = args.action == "history";
    let records = if historical {
        extract_history_records(body, args, t, app)?
    } else {
        extract_live_records(body, args, t)?
    };

    let mut level_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut metric_samples: BTreeMap<String, (usize, f64, f64)> = BTreeMap::new();
    let mut missing_text = 0usize;
    let mut total = 0usize;
    let mut selected = 0usize;
    let mut unavailable = 0usize;
    let mut ambiguous = 0usize;

    let (filter_field, filter_val) = match &t.match_filter {
        Some((f, v)) => (f.as_str(), Some(v.as_str())),
        None => ("none", None),
    };

    let route_refs: Vec<&str> = t.declared_routes.iter().map(String::as_str).collect();
    let event_refs: Vec<&str> = t.declared_events.iter().map(String::as_str).collect();
    let mut groups_map: BTreeMap<GroupKey, GroupStats> = BTreeMap::new();
    let mut withheld_fields: BTreeMap<&'static str, usize> = BTreeMap::new();

    for record in &records {
        total += 1;
        let msg_opt = record
            .get("_msg")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        if msg_opt.is_none() {
            missing_text += 1;
        }

        let empty_obj = Map::new();
        let parsed_obj: Option<Map<String, Value>> = if let Some(msg) = msg_opt {
            match parse_json_strict::<Value>(msg) {
                Ok(Value::Object(m)) => Some(m),
                Ok(_) => None,
                Err(e) if e.contains("Duplicate JSON key") => {
                    ambiguous += 1;
                    if filter_field != "none" {
                        unavailable += 1;
                    }
                    continue;
                }
                Err(_) => None,
            }
        } else {
            None
        };
        let fields = parsed_obj.as_ref().unwrap_or(&empty_obj);

        if filter_field == "contains" {
            let Some(msg) = msg_opt else {
                unavailable += 1;
                continue;
            };
            if !msg.contains(filter_val.unwrap_or("")) {
                continue;
            }
        } else if filter_field != "none" {
            let cands = collect_field_values(fields, record, filter_field);
            let first_str = cands
                .first()
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty());
            let all_valid_and_equal = first_str.is_some_and(|fs| {
                cands
                    .iter()
                    .all(|v| v.as_str().filter(|s| !s.trim().is_empty()) == Some(fs))
            });
            if cands.is_empty() || !all_valid_and_equal {
                if cands.len() > 1 && cands.iter().any(|v| *v != cands[0]) {
                    ambiguous += 1;
                }
                unavailable += 1;
                continue;
            }
            if first_str != filter_val {
                continue;
            }
        }

        selected += 1;

        let level_cands = collect_field_values(fields, record, "level");
        let level_set: BTreeSet<&str> = level_cands.iter().map(|v| normalize_severity(v)).collect();
        let resolved_level = if level_set.len() == 1 {
            *level_set.iter().next().unwrap()
        } else {
            "UNKNOWN"
        };
        *level_counts.entry(resolved_level.to_owned()).or_insert(0) += 1;

        for metric_name in METRICS {
            let entries = collect_field_values(fields, record, metric_name);
            if entries.is_empty() {
                continue;
            }
            let parsed_nums: Option<Vec<f64>> =
                entries.iter().map(|v| parse_metric_number(v)).collect();
            let Some(nums) = parsed_nums else {
                continue;
            };
            let first_num = nums[0];
            if !nums.iter().all(|n| *n == first_num) {
                continue;
            }
            metric_samples
                .entry(metric_name.to_owned())
                .and_modify(|(cnt, min_v, max_v)| {
                    *cnt += 1;
                    if first_num < *min_v {
                        *min_v = first_num;
                    }
                    if first_num > *max_v {
                        *max_v = first_num;
                    }
                })
                .or_insert((1, first_num, first_num));
        }

        if !t.viewer {
            let ev_cands = collect_field_values(fields, record, "event");
            let safe_event = match extract_unambiguous_str(&ev_cands) {
                Ok(None) => None,
                Ok(Some(s)) if admit_declared_event(s, &event_refs) => Some(s.to_owned()),
                _ => {
                    *withheld_fields.entry("event").or_insert(0) += 1;
                    None
                }
            };

            let m_cands = collect_field_values(fields, record, "method");
            let safe_method = match extract_unambiguous_str(&m_cands) {
                Ok(None) => None,
                Ok(Some(s)) if is_safe_http_method(s) => Some(s.to_owned()),
                _ => {
                    *withheld_fields.entry("method").or_insert(0) += 1;
                    None
                }
            };

            let r_cands = collect_field_values(fields, record, "route");
            let safe_route = match extract_unambiguous_str(&r_cands) {
                Ok(None) => None,
                Ok(Some(s)) if admit_declared_route(s, &route_refs) => Some(s.to_owned()),
                _ => {
                    *withheld_fields.entry("route").or_insert(0) += 1;
                    None
                }
            };

            let st_cands = collect_field_values(fields, record, "status");
            let safe_status = match extract_unambiguous_status(&st_cands) {
                Ok(None) => None,
                Ok(Some(code)) if is_safe_http_status(code) => Some(code),
                _ => {
                    *withheld_fields.entry("status").or_insert(0) += 1;
                    None
                }
            };

            let rec_ts = extract_record_utc_timestamp(historical, fields, record);
            let key = GroupKey {
                event: safe_event,
                method: safe_method,
                route: safe_route,
                status: safe_status,
            };
            groups_map
                .entry(key)
                .and_modify(|st| {
                    st.count += 1;
                    if let Some((ts_num, ts_str)) = &rec_ts {
                        if st
                            .first_time
                            .as_ref()
                            .is_none_or(|(cur_num, _)| ts_num < cur_num)
                        {
                            st.first_time = Some((*ts_num, ts_str.clone()));
                        }
                        if st
                            .last_time
                            .as_ref()
                            .is_none_or(|(cur_num, _)| ts_num > cur_num)
                        {
                            st.last_time = Some((*ts_num, ts_str.clone()));
                        }
                    }
                })
                .or_insert_with(|| GroupStats {
                    count: 1,
                    first_time: rec_ts.clone(),
                    last_time: rec_ts,
                });
        }
    }

    let truncated_val = if historical {
        body.get("truncated").cloned().unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    let is_truncated = truncated_val == Value::Bool(true);

    let mut gaps: Vec<Value> = Vec::new();
    if !historical {
        gaps.push(json!("tail_only"));
    }
    if args.previous {
        gaps.push(json!("confirm_restart_and_timestamps"));
    }
    if is_truncated {
        gaps.push(json!("narrow_window"));
    }
    if missing_text > 0 {
        gaps.push(json!("missing_text"));
    }
    if unavailable > 0 {
        gaps.push(json!("match_field_unavailable"));
    }
    if ambiguous > 0 {
        gaps.push(json!("ambiguous_record"));
    }
    if historical && !t.viewer {
        if let Some(lines_arr) = body.get("lines").and_then(Value::as_array) {
            if lines_arr.iter().any(|r| {
                r.as_object().is_some_and(|o| {
                    !o.contains_key("kubernetes.pod_namespace")
                        || !o.contains_key("kubernetes.pod_name")
                })
            }) {
                gaps.push(json!("check_historical_placement"));
            }
            if lines_arr.iter().any(|r| {
                r.as_object().is_some_and(|o| {
                    !o.contains_key("chrono_app_id") || !o.contains_key("chrono_owner_id")
                })
            }) {
                gaps.push(json!("check_historical_app_identity"));
            }
        }
    }
    if total == 0 {
        gaps.push(json!("no_observations"));
    }

    let mut metrics_json = Map::new();
    for (k, (cnt, min_v, max_v)) in metric_samples {
        metrics_json.insert(
            k,
            json!({
                "count": cnt,
                "max": format_metric_value(max_v),
                "min": format_metric_value(min_v),
            }),
        );
    }

    let mut levels_json = Map::new();
    for (k, v) in level_counts {
        levels_json.insert(k, json!(v));
    }

    let mut out = Map::new();
    out.insert("ambiguous".to_owned(), json!(ambiguous));
    out.insert("filter".to_owned(), json!(filter_field));

    if !t.viewer {
        let mut ordered_groups: Vec<(GroupKey, GroupStats)> = groups_map.into_iter().collect();
        ordered_groups.sort_by(|a, b| b.1.count.cmp(&a.1.count).then_with(|| a.0.cmp(&b.0)));

        let mut emitted_counts = Vec::new();
        let mut groups_json = Vec::new();
        let mut withheld_records = 0usize;
        for (idx, (gk, gs)) in ordered_groups.into_iter().enumerate() {
            if idx < MAX_LOG_GROUPS {
                emitted_counts.push(gs.count);
                groups_json.push(json!({
                    "count": gs.count,
                    "event": gk.event,
                    "first_time": gs.first_time.map(|(_, s)| s),
                    "last_time": gs.last_time.map(|(_, s)| s),
                    "method": gk.method,
                    "route": gk.route,
                    "status": gk.status,
                }));
            } else {
                withheld_records += gs.count;
            }
        }
        if withheld_records > 0 {
            gaps.push(json!("groups_truncated"));
        }
        if !verify_log_accounting(selected, &emitted_counts, withheld_records) {
            return Err(Stop("internal log accounting invariant failed".to_owned()));
        }
        let mut wf_json = Map::new();
        for (fk, fv) in withheld_fields {
            wf_json.insert(fk.to_owned(), json!(fv));
        }
        out.insert(
            "declared_entries_ignored".to_owned(),
            json!(t.declared_entries_ignored),
        );
        out.insert("groups".to_owned(), Value::Array(groups_json));
        out.insert("withheld_fields".to_owned(), Value::Object(wf_json));
        out.insert("withheld_records".to_owned(), json!(withheld_records));
    }

    out.insert("gaps".to_owned(), Value::Array(gaps));
    out.insert("levels".to_owned(), Value::Object(levels_json));
    out.insert("metrics".to_owned(), Value::Object(metrics_json));
    out.insert("observed".to_owned(), json!(total));
    out.insert("selected".to_owned(), json!(selected));
    out.insert("text_unavailable".to_owned(), json!(missing_text));
    out.insert("truncated".to_owned(), truncated_val);
    out.insert("unfilterable".to_owned(), json!(unavailable));
    Ok(Value::Object(out))
}

// verus-boundary d431b49c5875f7caf1beedce062ce3a7f8f42435c1e063f3a1b2029532113dd9 Delegates `execute_with_io` to `execute_with_checked_env` when ambient environment strings are already validated UTF-8.
pub fn execute_with_io<F>(
    args: &LogsArgs,
    stdin_bytes: &[u8],
    env_map: &BTreeMap<String, String>,
    now_utc: (i64, u32),
    invoker: &mut F,
) -> Result<Value, Stop>
where
    F: FnMut(&[String]) -> SubprocessResult,
{
    execute_with_checked_env(args, stdin_bytes, env_map, false, now_utc, invoker)
}

// verus-boundary 7784ae7496e91354210c7fb45ae65d9a488f17eab595313401a47c842a292dbe Runs the complete preflight, account/app checks (delegating non-viewer account matching to verified_logs::admit_non_viewer_account), optional log GET, identity rechecks (via verified_logs::admit_app_recheck_unchanged) and summary pipeline.
pub fn execute_with_checked_env<F>(
    args: &LogsArgs,
    stdin_bytes: &[u8],
    env_map: &BTreeMap<String, String>,
    any_non_utf8_nyxid_var: bool,
    now_utc: (i64, u32),
    invoker: &mut F,
) -> Result<Value, Stop>
where
    F: FnMut(&[String]) -> SubprocessResult,
{
    let t = parse_target(args, stdin_bytes)?;
    let (scope, root, path) = plan_read(args, &t)?;
    check_ambient_env(&t, env_map, any_non_utf8_nyxid_var)?;
    let user = verify_agent_identity(&t, None, invoker)?;
    let key = verify_connection(&t, &user, invoker)?;

    let mut account_query = scope.clone();
    if t.viewer {
        if let Some(aid) = &t.app_id {
            account_query.push(("app_id", aid.clone()));
        }
    }
    let account_qs = urlencode_params(&account_query);
    let account_url = if account_qs.is_empty() {
        "api/v1/account".to_owned()
    } else {
        format!("api/v1/account?{account_qs}")
    };
    let access = proxy_get(&t, &key, &account_url, "account", invoker)?;
    if t.viewer {
        verify_viewer_account(&access, &t, now_utc)?;
    } else if !admit_non_viewer_account(
        access.get("subject").and_then(Value::as_str) == Some(t.subject.as_str()),
        access.get("owner_type").and_then(Value::as_str) == Some(t.kind.as_str()),
    ) {
        return Err(Stop("chrono-cd account or scope mismatch".to_owned()));
    }

    let before_app =
        verify_app_identity(&t, &key, &root, &scope, &access, "app identity", invoker)?;
    let log_result = if args.action != "check" {
        let res = proxy_get(&t, &key, &path, "log", invoker)?;
        let after_app =
            verify_app_identity(&t, &key, &root, &scope, &access, "app recheck", invoker)?;
        if !admit_app_recheck_unchanged(before_app == after_app) {
            return Err(Stop(
                "app changed during the read, evidence withheld".to_owned(),
            ));
        }
        Some(res)
    } else {
        None
    };

    verify_agent_identity(&t, Some(&user), invoker)?;

    if args.action == "check" {
        let mut chk = json!({
            "account": "matched",
            "app": "matched",
            "connection": "present",
            "logs": "not read",
            "service": if t.viewer { "listed" } else { "checked on log read" },
        });
        if !t.viewer && t.declared_entries_ignored > 0 {
            if let Some(obj) = chk.as_object_mut() {
                obj.insert(
                    "declared_entries_ignored".to_owned(),
                    json!(t.declared_entries_ignored),
                );
            }
        }
        return Ok(chk);
    }

    summarize(
        log_result.as_ref().expect("log result present"),
        args,
        &t,
        &before_app,
    )
}

// verus-boundary 71c3f309fa71db0c7cdae350649b9e6b812a3b888e3a0b503cd0e831beedf630 mechanical: reads only the four `NYXID_*` environment variables via `var_os` without touching or printing unrelated variables.
pub fn collect_nyxid_env_os() -> (BTreeMap<String, String>, bool) {
    let mut env_map = BTreeMap::new();
    let mut any_non_utf8 = false;
    for key in [
        "NYXID_URL",
        "NYXID_ACCESS_TOKEN",
        "NYXID_API_KEY",
        "NYXID_PROFILE",
    ] {
        if let Some(os_val) = std::env::var_os(key) {
            match os_val.into_string() {
                Ok(s) => {
                    env_map.insert(key.to_owned(), s);
                }
                Err(_) => {
                    any_non_utf8 = true;
                }
            }
        }
    }
    (env_map, any_non_utf8)
}

// verus-boundary dcc30ac2cbaf2b8857337129ef57c703da393964bf00046a07824e59c24bd3ce mechanical: reads up to `limit` bytes from a blocking reader while aborting immediately if a POSIX termination signal arrives.
fn read_bounded_interruptible<R: Read>(
    mut reader: R,
    limit: usize,
) -> Result<Vec<u8>, Option<i32>> {
    let mut out = Vec::new();
    let mut chunk = [0u8; 4096];
    while out.len() < limit {
        if let Some(sig) = interrupted_signal() {
            return Err(Some(sig));
        }
        let want = (limit - out.len()).min(chunk.len());
        match reader.read(&mut chunk[..want]) {
            Ok(0) => break,
            Ok(n) => out.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {
                if let Some(sig) = interrupted_signal() {
                    return Err(Some(sig));
                }
            }
            Err(_) => return Err(None),
        }
    }
    if let Some(sig) = interrupted_signal() {
        return Err(Some(sig));
    }
    Ok(out)
}

// verus-boundary 3b322abaee1f558dadb17561e6a57b550d1a806c71ab380e53bf2a5adbfbd6a5 mechanical: reads bounded stdin, collects the four `NYXID_*` variables via `var_os` and wall clock, and dispatches `openchrono logs`.
pub fn cli_main(args: &[String]) -> ExitCode {
    let parsed = match parse_cli_args(args) {
        CliOutcome::Help(text) => {
            println!("{text}");
            return ExitCode::SUCCESS;
        }
        CliOutcome::UsageError => {
            eprintln!("Stopped: invalid arguments, see --help");
            return ExitCode::from(2);
        }
        CliOutcome::Parsed(p) => p,
    };

    let stdin_buf = match read_bounded_interruptible(std::io::stdin(), MAX_STDIN_BYTES + 1) {
        Ok(b) => b,
        Err(Some(sig)) => {
            let sig_code = (128i32.saturating_add(sig)).clamp(1, 255) as u8;
            return ExitCode::from(sig_code);
        }
        Err(None) => {
            eprintln!("Stopped: unrecognized input or response shape");
            return ExitCode::from(1);
        }
    };
    let (env_map, any_non_utf8) = collect_nyxid_env_os();
    let now_utc = match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
        Err(_) => (0, 0),
    };

    let mut real_invoker = |cmd: &[String]| invoke_subprocess(cmd);
    match execute_with_checked_env(
        &parsed,
        &stdin_buf,
        &env_map,
        any_non_utf8,
        now_utc,
        &mut real_invoker,
    ) {
        Ok(val) => {
            println!(
                "{}",
                serde_json::to_string(&val).unwrap_or_else(|_| "{}".to_owned())
            );
            ExitCode::SUCCESS
        }
        Err(Stop(reason)) => {
            eprintln!("Stopped: {reason}");
            ExitCode::from(1)
        }
    }
}
