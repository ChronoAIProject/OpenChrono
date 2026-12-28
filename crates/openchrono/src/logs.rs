//! Verified read-only `chrono-cd` online log preflight and bounded summary (`openchrono logs`).
//!
//! Enforces production NyxID Agent Key preflight, connection readiness, viewer grant
//! boundaries, app identity pinning, and Verus-proved allowlists for `(event, method, route, status)`
//! log groups without ever printing raw log messages, URLs, tokens, secrets or PII.

use crate::json_strict::parse_json_strict;
use crate::process_runner::run_bounded_process;
use crate::verified_logs::{
    MAX_LOG_GROUPS, admit_declared_event, admit_declared_route, is_dns_label, is_nyxid_identifier,
    is_nyxid_profile_name, is_projected_severity, is_safe_http_method, is_safe_http_status,
    is_valid_declared_event_list, is_valid_declared_route_list, verify_log_accounting,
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
}

pub type SubprocessResult = Result<(i32, Vec<u8>, Vec<u8>), Stop>;

// verus-boundary b782b619b0711e097198c370b6fd857144f2d194cbc47033107ce0c591604725 mechanical: checks environment selector characters and rejects wildcard labels (`any`, `all`, `online`, `unknown`).
fn is_valid_environment(s: &str) -> bool {
    let b = s.as_bytes();
    if b.is_empty() || b.len() > 128 {
        return false;
    }
    if !(b[0].is_ascii_alphanumeric() || b[0] == b'_') {
        return false;
    }
    if !b
        .iter()
        .all(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'.' || *c == b'-')
    {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    !matches!(lower.as_str(), "any" | "all" | "online" | "unknown")
}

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

// verus-boundary e39272eb4d1e06d89467260cde87fe7f6170553a0b9773d6032ac79ce5523247 mechanical: checks Kubernetes Deployment/CronJob replica pod suffix `<stem>-[a-z0-9]+-[a-z0-9]+`.
fn is_replica_pod(name: &str, stem: &str) -> bool {
    let prefix = format!("{stem}-");
    let Some(rest) = name.strip_prefix(&prefix) else {
        return false;
    };
    let parts: Vec<&str> = rest.split('-').collect();
    if parts.len() != 2 {
        return false;
    }
    parts.iter().all(|seg| {
        !seg.is_empty()
            && seg
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    })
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

// verus-boundary 4b41dc0d68a23471bbe42d63908d78674904d106db588cf7a5bfb7bc92cea366 mechanical: parses `YYYY-MM-DDTHH:MM:SS[.fffffffff]Z` timestamps into UTC `(epoch_secs, nanos)`.
pub fn parse_utc_z(value: &str) -> Result<(i64, u32), Stop> {
    let err = || Stop("expected a UTC timestamp ending in Z".to_owned());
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

// verus-boundary b6105023ba3347ec959c2d7ad0237013596afe44c88afa7dc2e66f850b50f834 mechanical: parses ISO-8601 viewer grant `expires_at` timestamps with `Z` or `[+-]HH:MM` offsets into UTC `(epoch_secs, nanos)`.
fn parse_grant_expiry(value: &str) -> Option<(i64, u32)> {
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

// verus-boundary 207a343900ed051cce72a7c3eb8cc18e408d761d8d6166a494dd1c581bf11f38 mechanical: checks bounded printable non-whitespace match filter values up to 255 characters.
fn is_printable_nonblank_255(s: &str) -> bool {
    let count = s.chars().count();
    if count == 0 || count > 255 || s.trim().is_empty() {
        return false;
    }
    s.chars().all(|c| {
        if c == ' ' {
            true
        } else {
            !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}' | '\u{fff9}'..='\u{fffb}')
        }
    })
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

// verus-boundary c198ab3c4f5ee4757f858459d45c456b3d8b694f61a4b8c97dd1fbf8f0777b31 Validates the bounded stdin target record, identifiers, profile, scope bindings, scheduled job roster, and declared allowlists via verified_logs::is_dns_label, verified_logs::is_nyxid_identifier, verified_logs::is_nyxid_profile_name, verified_logs::is_valid_declared_route_list and verified_logs::is_valid_declared_event_list.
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
    let declared_routes: Vec<String> = route_set.into_iter().collect();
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
    let declared_events: Vec<String> = event_set.into_iter().collect();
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
    })
}

type QueryPairs = Vec<(&'static str, String)>;
type PlannedRead = (QueryPairs, String, String);

// verus-boundary d8170e8432bff357d0d4b0a9d241b1e6064438c24e07949c313d08e574c3f436 mechanical: validates history/live/check selectors and formats bounded `chrono-cd` query URLs.
fn plan_read(args: &LogsArgs, t: &TargetRecord) -> Result<PlannedRead, Stop> {
    let mut scope: Vec<(&'static str, String)> = Vec::new();
    if t.kind != "person" {
        scope.push(("org_id", t.owner.clone()));
    }
    let root = format!("api/v1/projects/{}/apps/{}", t.project, t.app);
    let mut params = scope.clone();
    params.push(("service", t.service.clone()));

    let suffix = if args.action == "history" {
        let (Some(start_str), Some(end_str)) = (&args.start, &args.end) else {
            return Err(Stop(
                "history requires a start and end without pod selectors".to_owned(),
            ));
        };
        if start_str.is_empty() || end_str.is_empty() || args.pod.is_some() || args.previous {
            return Err(Stop(
                "history requires a start and end without pod selectors".to_owned(),
            ));
        };
        let start = parse_utc_z(start_str)?;
        let end = parse_utc_z(end_str)?;
        let delta = end.0 - start.0;
        if start.1 != 0 || end.1 != 0 || delta <= 0 || delta > 31 * 86_400 {
            return Err(Stop(
                "use whole UTC seconds and a positive window of at most 31 days".to_owned(),
            ));
        }
        params.push(("start", start_str.clone()));
        params.push(("end", end_str.clone()));
        params.push((
            "preset",
            args.preset.clone().unwrap_or_else(|| "all".to_owned()),
        ));
        params.push(("limit", LIMIT.to_string()));
        "/telemetry/logs"
    } else {
        if args.start.is_some() || args.end.is_some() || args.preset.is_some() {
            return Err(Stop("use history for time or preset selectors".to_owned()));
        }
        let has_nonempty_pod = args.pod.as_deref().is_some_and(|p| !p.is_empty());
        if args.previous && !has_nonempty_pod {
            return Err(Stop("previous logs require a specific pod".to_owned()));
        }
        if let Some(pod_name) = &args.pod {
            if args.action != "live" || !is_service_pod(pod_name, &t.service, t.viewer) {
                return Err(Stop("check the service pod".to_owned()));
            }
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

// verus-boundary 568cffd3488c0958ba07a8b32015b77a9deba0bc44a5b22b2655e992393e2651 mechanical: checks ambient `NYXID_*` environment variables against the selected production profile.
fn check_ambient_env(t: &TargetRecord, env_map: &BTreeMap<String, String>) -> Result<(), Stop> {
    let url = env_map
        .get("NYXID_URL")
        .map_or(PRODUCTION, String::as_str)
        .trim_end_matches('/');
    if url != PRODUCTION {
        return Err(Stop("resolve the NyxID production origin first".to_owned()));
    }
    for key in ["NYXID_ACCESS_TOKEN", "NYXID_API_KEY"] {
        if env_map.get(key).is_some_and(|v| !v.is_empty()) {
            return Err(Stop(
                "an environment credential overrides the selected profile".to_owned(),
            ));
        }
    }
    if let Some(env_prof) = env_map.get("NYXID_PROFILE").filter(|v| !v.is_empty()) {
        if t.profile.as_deref() != Some(env_prof.as_str()) {
            return Err(Stop("resolve the NyxID profile selection first".to_owned()));
        }
    }
    Ok(())
}

// verus-boundary 94a14ff1798baa0c7cf228f73d0760e9ba128c1b9516b44e9dcad39e0a6cafa5 Verifies `nyxid whoami` returns an active non-provisioning Agent Key with `proxy` scope and service IDs validated via verified_logs::is_nyxid_identifier.
fn verify_agent_identity<F>(
    t: &TargetRecord,
    previous: Option<&Map<String, Value>>,
    invoker: &mut F,
) -> Result<Map<String, Value>, Stop>
where
    F: FnMut(&[String]) -> SubprocessResult,
{
    let user = call_nyxid(t, &["whoami"], None, invoker)?;
    if let Some(prev) = previous {
        if &user != prev {
            return Err(Stop(
                "profile changed during the read, evidence withheld".to_owned(),
            ));
        }
    }
    if user.get("id").and_then(Value::as_str) != Some(t.subject.as_str()) {
        return Err(Stop("unexpected production NyxID subject".to_owned()));
    }
    if user.get("credential_type").and_then(Value::as_str) != Some("agent_key")
        || user.get("agent_key_id").and_then(Value::as_str) != Some(t.agent_key_id.as_str())
        || user.get("status").and_then(Value::as_str) != Some("active")
    {
        return Err(Stop(
            "use an existing non-provisioning inventory".to_owned(),
        ));
    }
    let scopes_ok = user
        .get("scopes")
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some("proxy")));
    let unrestricted = user.get("allow_all_services").and_then(Value::as_bool);
    let allowed = user.get("allowed_service_ids").and_then(Value::as_array);
    let (Some(unres), Some(allow_arr)) = (unrestricted, allowed) else {
        return Err(Stop(
            "Agent Key lacks an applicable proxy or service grant".to_owned(),
        ));
    };
    let all_valid_ids = allow_arr
        .iter()
        .all(|v| v.as_str().is_some_and(is_nyxid_identifier));
    if !scopes_ok || !all_valid_ids || unres == (!allow_arr.is_empty()) {
        return Err(Stop(
            "Agent Key lacks an applicable proxy or service grant".to_owned(),
        ));
    }
    Ok(user)
}

// verus-boundary 068b48039f46bab2c6c61f1a18340a21fee6e72e457da5a1882b4e00c4ca8959 Verifies `nyxid service list` exposes one ready `chrono-cd` HTTP connection with an ID validated via verified_logs::is_nyxid_identifier.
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
    if matched.is_empty() {
        return Err(Stop(
            "no matching chrono-cd connection visible in production NyxID".to_owned(),
        ));
    }
    if matched.len() > 1 {
        return Err(Stop(
            "multiple chrono-cd connections, ask which one to use".to_owned(),
        ));
    }

    let row = matched[0];
    let key = row.get("id").and_then(Value::as_str).unwrap_or("");
    if !is_nyxid_identifier(key)
        || !(unrestricted || allowed_ids.contains(key))
        || row.get("service_type").and_then(Value::as_str) != Some("http")
    {
        return Err(Stop(
            "cannot verify the selected chrono-cd connection or grant".to_owned(),
        ));
    }

    let conn_status_ok = match row.get("connection_status") {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s == "active" || s == "connected",
        Some(_) => false,
    };
    let exec_reason_ok = match row.get("execution_unavailable_reason") {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.is_empty(),
        Some(_) => false,
    };
    if row.get("is_active") != Some(&Value::Bool(true))
        || row.get("status").and_then(Value::as_str) != Some("active")
        || row.get("credential_missing") != Some(&Value::Bool(false))
        || row.get("connected") != Some(&Value::Bool(true))
        || !conn_status_ok
        || !exec_reason_ok
    {
        return Err(Stop("chrono-cd connection is not ready".to_owned()));
    }

    let Some(source) = row.get("credential_source").and_then(Value::as_object) else {
        return Err(Stop("connection access is unavailable".to_owned()));
    };
    let source_allowed_default_true = match source.get("allowed") {
        None => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => false,
    };
    let source_type = source.get("type").and_then(Value::as_str);
    let source_ok = source_allowed_default_true
        && (source_type == Some("personal")
            || (source_type == Some("org") && source.get("allowed") == Some(&Value::Bool(true))));
    if !source_ok {
        return Err(Stop("connection access is unavailable".to_owned()));
    }

    let is_truthy = |v: Option<&Value>| match v {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_i64() != Some(0) && n.as_f64() != Some(0.0),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
        Some(Value::Bool(true)) => true,
    };
    if is_truthy(row.get("node_id")) || is_truthy(row.get("has_node_binding")) {
        if row.get("node_status").and_then(Value::as_str) != Some("online") {
            return Err(Stop("connection node is unavailable".to_owned()));
        }
    }

    Ok(key.to_owned())
}

// verus-boundary c46640e234de447570d8ccb4a790a7cea2b52cb04acfbedbbd6139e635b511fb Checks one active v2 person grant record, grant ID via verified_logs::is_nyxid_identifier, and optional ISO-8601 expiry.
fn is_current_person_grant(grant_val: &Value, t: &TargetRecord, now: (i64, u32)) -> bool {
    let Some(grant) = grant_val.as_object() else {
        return false;
    };
    let Some(app_id) = t.app_id.as_deref() else {
        return false;
    };
    let valid_version = grant
        .get("version")
        .and_then(Value::as_i64)
        .is_some_and(|v| v > 0);
    let valid_schema = grant.get("schema_version").and_then(Value::as_i64) == Some(2);
    let role = grant.get("role").and_then(Value::as_str).unwrap_or("");
    let role_ok = matches!(
        role,
        "viewer" | "operator" | "uploader" | "editor" | "deployer"
    );
    if grant.get("app_id").and_then(Value::as_str) != Some(app_id)
        || grant.get("principal_type").and_then(Value::as_str) != Some("person")
        || grant.get("principal_id").and_then(Value::as_str) != Some(t.subject.as_str())
        || !grant
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(is_nyxid_identifier)
        || !valid_version
        || !valid_schema
        || !role_ok
        || grant.get("expired") != Some(&Value::Bool(false))
    {
        return false;
    }
    match grant.get("expires_at") {
        None => true,
        Some(Value::String(exp_str)) => {
            let Some(exp) = parse_grant_expiry(exp_str) else {
                return false;
            };
            exp > now
        }
        Some(_) => false,
    }
}

// verus-boundary ec2ec4de207bf6a739dc1b4b9a49b852d9910adab5cbaf32d6af51c5c6e59398 mechanical: validates restricted viewer `/account` permissions and active v2 person grants.
fn verify_viewer_account(
    access: &Map<String, Value>,
    t: &TargetRecord,
    now: (i64, u32),
) -> Result<(), Stop> {
    let err = || Stop("no matching app viewer grant for logs".to_owned());
    let expected_keys = ["org_id", "app_id", "permissions", "grants"];
    if access.len() != 4 || !expected_keys.iter().all(|k| access.contains_key(*k)) {
        return Err(err());
    }
    if access.get("org_id").and_then(Value::as_str) != Some(t.owner.as_str())
        || access.get("app_id").and_then(Value::as_str) != t.app_id.as_deref()
    {
        return Err(err());
    }
    let Some(perms_arr) = access.get("permissions").and_then(Value::as_array) else {
        return Err(err());
    };
    let mut perm_set = BTreeSet::new();
    for p in perms_arr {
        let Some(ps) = p.as_str() else {
            return Err(err());
        };
        perm_set.insert(ps);
    }
    if !["account.self", "app.view", "logs.read"]
        .iter()
        .all(|req| perm_set.contains(req))
    {
        return Err(err());
    }
    let Some(grants_arr) = access.get("grants").and_then(Value::as_array) else {
        return Err(err());
    };
    let mut grant_ids = BTreeSet::new();
    let mut has_log_role = false;
    for g in grants_arr {
        if !is_current_person_grant(g, t, now) {
            return Err(err());
        }
        let gid = g["id"].as_str().unwrap_or("");
        if !grant_ids.insert(gid.to_owned()) {
            return Err(err());
        }
        let role = g["role"].as_str().unwrap_or("");
        if role == "viewer" || role == "operator" {
            has_log_role = true;
        }
    }
    if !has_log_role {
        return Err(err());
    }
    Ok(())
}

// verus-boundary 9436caa7dba7fc3eb267317dbbdd37bc88452a97c3b7f61cbf84be608edf1454 Executes a pinned read-only `GET` validated via verified_logs::is_safe_http_method through `nyxid proxy request chrono-cd` without exposing HTTP status codes or raw bodies.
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
    if !is_safe_http_method("GET") {
        return Err(Stop("unexpected HTTP method".to_owned()));
    }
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

// verus-boundary d3383dbf7debfc2940752953e85c4f84198b382585f6b4a9cfd93aa6002b58ea Fetches and validates app identity, cluster IDs via verified_logs::is_nyxid_identifier, and service/namespace labels via verified_logs::is_dns_label.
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
    if !is_nyxid_identifier(app_id)
        || app_id != expected_app_id
        || app.get("project").and_then(Value::as_str) != Some(t.project.as_str())
        || app.get("name").and_then(Value::as_str) != Some(t.app.as_str())
    {
        return Err(Stop("app identity mismatch".to_owned()));
    }

    if t.viewer {
        let req_keys = [
            "app_id",
            "name",
            "project",
            "generation",
            "revision",
            "services",
        ];
        if app.len() != 6 || !req_keys.iter().all(|k| app.contains_key(*k)) {
            return Err(Stop("expected a restricted app view".to_owned()));
        }
        let gen_ok = app
            .get("generation")
            .and_then(Value::as_i64)
            .is_some_and(|v| v > 0);
        let rev_ok = app
            .get("revision")
            .and_then(Value::as_i64)
            .is_some_and(|v| v > 0);
        let Some(services_arr) = app.get("services").and_then(Value::as_array) else {
            return Err(Stop("expected a restricted app view".to_owned()));
        };
        let mut seen_svc = BTreeSet::new();
        let mut has_target_svc = false;
        for s in services_arr {
            let Some(name) = s.as_str() else {
                return Err(Stop("expected a restricted app view".to_owned()));
            };
            if !is_dns_label(name) || !seen_svc.insert(name.to_owned()) {
                return Err(Stop("expected a restricted app view".to_owned()));
            }
            if name == t.service {
                has_target_svc = true;
            }
        }
        if !gen_ok || !rev_ok || !has_target_svc {
            return Err(Stop("expected a restricted app view".to_owned()));
        }
    } else {
        let allowed_keys = ["app_id", "owner", "namespace", "project", "name", "cluster"];
        if app.keys().any(|k| !allowed_keys.contains(&k.as_str())) {
            return Err(Stop("app owner or namespace mismatch".to_owned()));
        }
        if let Some(cluster_val) = app.get("cluster") {
            if !cluster_val.as_str().is_some_and(is_nyxid_identifier) {
                return Err(Stop("app owner or namespace mismatch".to_owned()));
            }
        }
        let ns = app.get("namespace").and_then(Value::as_str).unwrap_or("");
        let access_ns = access.get("namespace").and_then(Value::as_str);
        if app.get("owner").and_then(Value::as_str) != Some(t.owner.as_str())
            || !is_dns_label(ns)
            || Some(ns) != access_ns
            || (t.kind == "internal" && t.bound_namespace.as_deref() != Some(ns))
        {
            return Err(Stop("app owner or namespace mismatch".to_owned()));
        }
    }

    Ok(app)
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

// verus-boundary bff9cf767ffe087fd127007dc584f96a65c3c19dcd65710bd4907afb2c5843d8 Validates `/telemetry/logs` response envelope, pod labels via verified_logs::is_dns_label, projected viewer levels via verified_logs::is_projected_severity, and descending window bounds.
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
                || !is_replica_pod(pod, &t.service)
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
                    || !stems.iter().any(|stem| is_replica_pod(pod, stem))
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

// verus-boundary 08640a96e8b60c1efb9c56361a8384554421c2f7cba294fef4c2369e5412484a Validates `/logs` live or previous-instance pod records, projected viewer levels via verified_logs::is_projected_severity, and tail lengths.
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

// verus-boundary b09d3611040f86050e1e913cf082b60ede4872ace842c0680cf35f1fe9f219f2 mechanical: parses a bounded metric string `^[0-9]{1,13}(?:\.[0-9]{1,9})?$` or finite JSON number in `0..=1e12`.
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
                if f.is_empty() || f.len() > 9 || !f.bytes().all(|b| b.is_ascii_digit()) {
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

// verus-boundary 7dbe5bc4069a59c0de4c9fa595bcaec5d5dd7e925d1d5fe85ae21bc252bd87a4 Summarizes log rows into fixed counters, metric ranges, gaps, and (for non-viewer reads) allowlisted `(event, method, route, status)` groups admitted solely by verified_logs::admit_declared_event, verified_logs::is_safe_http_method, verified_logs::admit_declared_route, verified_logs::is_safe_http_status and verified_logs::verify_log_accounting.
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

// verus-boundary b7dc88645374b8287e2575476514959f5b9e994020488e99237b183ed6caffc7 mechanical: runs the complete preflight, account/app checks, optional log GET, identity rechecks and summary pipeline.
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
    let t = parse_target(args, stdin_bytes)?;
    let (scope, root, path) = plan_read(args, &t)?;
    check_ambient_env(&t, env_map)?;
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
    } else if access.get("subject").and_then(Value::as_str) != Some(t.subject.as_str())
        || access.get("owner_type").and_then(Value::as_str) != Some(t.kind.as_str())
    {
        return Err(Stop("chrono-cd account or scope mismatch".to_owned()));
    }

    let before_app =
        verify_app_identity(&t, &key, &root, &scope, &access, "app identity", invoker)?;
    let log_result = if args.action != "check" {
        let res = proxy_get(&t, &key, &path, "log", invoker)?;
        let after_app =
            verify_app_identity(&t, &key, &root, &scope, &access, "app recheck", invoker)?;
        if before_app != after_app {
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
        return Ok(json!({
            "account": "matched",
            "app": "matched",
            "connection": "present",
            "logs": "not read",
            "service": if t.viewer { "listed" } else { "checked on log read" },
        }));
    }

    summarize(
        log_result.as_ref().expect("log result present"),
        args,
        &t,
        &before_app,
    )
}

// verus-boundary 7bd7d721741c162c9d51bb5b150ab83617a540ad49f041fdfa520fab671d9d47 mechanical: reads bounded stdin, collects ambient environment and wall clock, and dispatches `openchrono logs`.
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

    let mut stdin_buf = Vec::new();
    if std::io::stdin()
        .take((MAX_STDIN_BYTES + 1) as u64)
        .read_to_end(&mut stdin_buf)
        .is_err()
    {
        eprintln!("Stopped: unrecognized input or response shape");
        return ExitCode::from(1);
    }
    let env_map: BTreeMap<String, String> = std::env::vars().collect();
    let now_utc = match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
        Err(_) => (0, 0),
    };

    let mut real_invoker = |cmd: &[String]| invoke_subprocess(cmd);
    match execute_with_io(&parsed, &stdin_buf, &env_map, now_utc, &mut real_invoker) {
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
