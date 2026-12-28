//! Behavior and counterexample tests for OpenChrono's strict-Verus decision core.

use openchrono::VERSION;
use openchrono::verified_dag::{
    check_topological_rank, compute_topological_rank, evaluate_dependency_graph,
};
use openchrono::verified_logs::{
    MAX_EVENT_LEN, MAX_LOG_GROUPS, MAX_ROUTE_LEN, admit_declared_event, admit_declared_route,
    is_safe_event, is_safe_http_method, is_safe_http_status, is_safe_route_template,
    is_valid_declared_event_list, is_valid_declared_route_list, verify_log_accounting,
};
use openchrono::verified_mutants::{
    MutantRunOutcome, ProofControlOutcome, is_mutant_killed, is_proof_control_verified,
};
use openchrono::verified_paths::{is_valid_relative_path, is_valid_safe_id};
use openchrono::verified_platform::{CommandRoute, classify_top_command, is_supported_platform};
use openchrono::verified_receipts::{
    LocalCheckVerdict, adjudicate_local_check, is_git_commit_oid, is_process_receipt_passing,
    is_untracked_artifact_allowed, is_valid_ghcr_digest_image, is_verus_run_verified,
};
use openchrono::verified_selection::{decide_boundary_function, decide_gate_coverage};
use std::process::Command;

#[test]
fn platform_support_restricts_to_linux_x86_64_and_macos_aarch64() {
    assert!(is_supported_platform("linux", "x86_64"));
    assert!(is_supported_platform("macos", "aarch64"));
    assert!(!is_supported_platform("macos", "x86_64"));
    assert!(!is_supported_platform("windows", "x86_64"));
    assert!(!is_supported_platform("linux", "aarch64"));
}

#[test]
fn top_level_command_routing_covers_all_planned_subcommands() {
    assert_eq!(classify_top_command(None), CommandRoute::Help);
    assert_eq!(
        classify_top_command(Some("--version")),
        CommandRoute::Version
    );
    assert_eq!(classify_top_command(Some("-V")), CommandRoute::Version);
    assert_eq!(classify_top_command(Some("--help")), CommandRoute::Help);
    assert_eq!(classify_top_command(Some("gates")), CommandRoute::Gates);
    assert_eq!(classify_top_command(Some("logs")), CommandRoute::Logs);
    assert_eq!(classify_top_command(Some("plan")), CommandRoute::Plan);
    assert_eq!(classify_top_command(Some("check")), CommandRoute::Check);
    assert_eq!(classify_top_command(Some("verus")), CommandRoute::Verus);
    assert_eq!(
        classify_top_command(Some("rehearse")),
        CommandRoute::Rehearse
    );
    assert_eq!(classify_top_command(Some("kit")), CommandRoute::Kit);
    assert_eq!(classify_top_command(Some("bogus")), CommandRoute::Unknown);
}

#[test]
fn safe_ids_and_relative_paths_reject_empty_dot_dotdot_git_and_escapes() {
    assert!(is_valid_safe_id("reserve-units-control_1"));
    assert!(is_valid_safe_id("_internal_0"));
    for bad_id in [
        "",
        ".",
        "..",
        "../escaped",
        "a/b",
        "a\\b",
        "-flag",
        "id:colon",
    ] {
        assert!(!is_valid_safe_id(bad_id), "expected invalid id: {bad_id:?}");
    }

    assert!(is_valid_relative_path(".", true));
    assert!(!is_valid_relative_path(".", false));
    assert!(is_valid_relative_path(
        "crates/openchrono/src/lib.rs",
        false
    ));
    assert!(is_valid_relative_path(
        ".chrono-harness/backend-gates.json",
        false
    ));
    for bad_path in [
        "",
        "..",
        "../outside",
        "crates/../outside.rs",
        "crates/./lib.rs",
        "/absolute/path",
        "trailing/",
        "double//slash",
        "C:drive.rs",
        "back\\slash.rs",
        ".git/config",
        "sub/.GiT/HEAD",
    ] {
        assert!(
            !is_valid_relative_path(bad_path, true),
            "expected invalid path: {bad_path:?}"
        );
    }
}

#[test]
fn dependency_dag_accepts_acyclic_allowlisted_graphs_and_rejects_cycles_or_disallowed_edges() {
    // 0: adapter -> 1: policy
    let edges = [(0usize, 1usize)];
    let rank = compute_topological_rank(2, &edges).expect("DAG should have topological rank");
    assert!(check_topological_rank(2, &edges, &rank));
    assert!(evaluate_dependency_graph(
        2,
        &edges,
        &rank,
        &[true, true],
        &[(true, false), (true, false)],
    ));

    // Disallowed external dependency (e.g., mongodb on core policy crate)
    assert!(!evaluate_dependency_graph(
        2,
        &edges,
        &rank,
        &[true],
        &[(false, false)],
    ));

    // Forbidden external dependency
    assert!(!evaluate_dependency_graph(
        2,
        &edges,
        &rank,
        &[true],
        &[(true, true)],
    ));

    // 2-cycle and 3-cycle must fail topological rank computation
    assert!(compute_topological_rank(2, &[(0, 1), (1, 0)]).is_none());
    assert!(compute_topological_rank(3, &[(0, 1), (1, 2), (2, 0)]).is_none());
    assert!(compute_topological_rank(1, &[(0, 0)]).is_none());
}

#[test]
fn selection_and_boundary_decisions_reject_empty_checks_unlisted_files_and_unexplained_flow() {
    assert!(decide_gate_coverage(3, 0, 0));
    assert!(!decide_gate_coverage(0, 0, 0));
    assert!(!decide_gate_coverage(3, 1, 0));
    assert!(!decide_gate_coverage(3, 0, 1));

    assert!(decide_boundary_function(
        0, false, false, false, false, false
    ));
    // Returning `bool` makes a decision even with zero control-flow tokens (#3)
    assert!(!decide_boundary_function(
        0, true, false, false, false, false
    ));
    assert!(decide_boundary_function(0, true, true, true, false, false));
    assert!(decide_boundary_function(0, true, true, false, false, true));
    // Naming an uncalled proven function fails even when control_flow_count == 0
    assert!(!decide_boundary_function(
        0, false, false, false, true, false
    ));
    assert!(!decide_boundary_function(
        1, false, false, false, false, false
    ));
    assert!(!decide_boundary_function(
        1, false, true, false, false, false
    ));
    assert!(!decide_boundary_function(
        1, false, false, true, false, false
    ));
    assert!(decide_boundary_function(2, false, true, true, false, false));
    assert!(decide_boundary_function(2, false, true, false, false, true));
    assert!(!decide_boundary_function(2, false, true, false, true, true));
}

#[test]
fn mutant_and_proof_control_verdicts_require_exact_target_failures() {
    assert!(is_mutant_killed(true, MutantRunOutcome::NamedTestFailed));
    assert!(!is_mutant_killed(false, MutantRunOutcome::NamedTestFailed));
    for bad in [
        MutantRunOutcome::Passed,
        MutantRunOutcome::OtherTestFailed,
        MutantRunOutcome::CompileError,
        MutantRunOutcome::TimedOut,
        MutantRunOutcome::UnknownRunner,
    ] {
        assert!(!is_mutant_killed(true, bad));
    }

    assert!(is_proof_control_verified(
        true,
        true,
        ProofControlOutcome::TargetVerificationFailed,
        true,
    ));
    assert!(!is_proof_control_verified(
        false,
        true,
        ProofControlOutcome::TargetVerificationFailed,
        true,
    ));
    assert!(!is_proof_control_verified(
        true,
        false,
        ProofControlOutcome::TargetVerificationFailed,
        true,
    ));
    assert!(!is_proof_control_verified(
        true,
        true,
        ProofControlOutcome::TargetVerificationFailed,
        false,
    ));
    for bad in [
        ProofControlOutcome::PassedVacuously,
        ProofControlOutcome::UnrelatedVerificationFailed,
        ProofControlOutcome::CompileOrSyntaxError,
        ProofControlOutcome::TimedOut,
    ] {
        assert!(!is_proof_control_verified(true, true, bad, true));
    }
}

#[test]
fn local_check_receipt_adjudication_distinguishes_passed_unverified_and_failed() {
    assert_eq!(
        adjudicate_local_check(0, &[]),
        LocalCheckVerdict::UnverifiedEmptySelection
    );
    assert_eq!(
        adjudicate_local_check(2, &[true, true]),
        LocalCheckVerdict::Passed
    );
    assert_eq!(
        adjudicate_local_check(2, &[true, false]),
        LocalCheckVerdict::Failed
    );
    assert_eq!(
        adjudicate_local_check(2, &[true]),
        LocalCheckVerdict::Failed
    );

    assert!(is_process_receipt_passing(
        true, true, true, true, true, true, true
    ));
    assert!(!is_process_receipt_passing(
        true, true, true, true, true, true, false
    ));

    assert!(is_git_commit_oid(&"a".repeat(40)));
    assert!(is_git_commit_oid(&"f".repeat(64)));
    assert!(!is_git_commit_oid(&"A".repeat(40)));
    assert!(!is_git_commit_oid(&"a".repeat(41)));

    assert!(is_untracked_artifact_allowed(
        "?? .chrono-harness/pr.json",
        &[".chrono-harness/pr.json"],
        &[".chrono-harness/state/"]
    ));
    assert!(is_untracked_artifact_allowed(
        "?? .chrono-harness/state/check.json",
        &[".chrono-harness/pr.json"],
        &[".chrono-harness/state/"]
    ));
    assert!(!is_untracked_artifact_allowed(
        " M .chrono-harness/pr.json",
        &[".chrono-harness/pr.json"],
        &[".chrono-harness/state/"]
    ));

    assert!(is_verus_run_verified(
        true, true, true, true, true, true, true, true, true, 1
    ));
    assert!(!is_verus_run_verified(
        true, true, true, true, true, true, true, true, true, 0
    ));

    let good_ghcr = format!("ghcr.io/chronoai/app@sha256:{}", "0".repeat(64));
    assert!(is_valid_ghcr_digest_image(&good_ghcr));
    assert!(!is_valid_ghcr_digest_image("ghcr.io/chronoai/app:v1"));
}

#[test]
fn log_allowlist_and_accounting_block_urls_tokens_pii_and_preserve_totals() {
    for m in ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"] {
        assert!(is_safe_http_method(m));
    }
    for bad_m in ["", "get", "CONNECT", "POST /login", "BEARER"] {
        assert!(!is_safe_http_method(bad_m));
    }

    assert!(is_safe_http_status(200));
    assert!(is_safe_http_status(503));
    assert!(!is_safe_http_status(99));
    assert!(!is_safe_http_status(600));

    assert!(is_safe_event("http_request"));
    assert!(is_safe_event("db.timeout:read"));
    let fake_sk = format!("sk_{}_{}", "example", "x".repeat(20));
    let fake_ghp = format!("ghp_{}", "z".repeat(30));
    for bad_ev in [
        "",
        "https://api.example.invalid/secret",
        "alice@example.invalid",
        "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9",
        "0123456789abcdef0123456789abcdef",
        "13800138000",
        "100004821",
        fake_sk.as_str(),
        fake_ghp.as_str(),
        "raw message with spaces",
        &"x".repeat(MAX_EVENT_LEN + 1),
    ] {
        assert!(!is_safe_event(bad_ev), "expected unsafe event: {bad_ev:?}");
    }

    assert!(is_safe_route_template("/"));
    assert!(is_safe_route_template("/api/healthz"));
    assert!(is_safe_route_template(
        "/api/v1/projects/{project}/apps/{app}"
    ));
    assert!(is_safe_route_template("/api/v1/items/:item_id/status"));
    assert!(is_safe_route_template("/files/{*path}"));
    assert!(is_safe_route_template("/users/{user-id}"));
    let fake_hook_route = format!("/hooks/{fake_sk}");
    let fake_token_route = format!("/t/{fake_ghp}");
    for bad_route in [
        "",
        "api/v1/items",
        "//evil.example.invalid/path",
        "/api/v1/items?token=secret",
        "/api/v1/items#frag",
        "/api/v1/users/alice@example.invalid",
        "/api/v1/users/12345",
        "/api/v1/users/550e8400-e29b-41d4-a716-446655440000",
        "/api/v1/reset/eyJhbGciOiJIUzI1NiJ9",
        fake_hook_route.as_str(),
        fake_token_route.as_str(),
        &format!("/api/{}", "a".repeat(MAX_ROUTE_LEN)),
    ] {
        assert!(
            !is_safe_route_template(bad_route),
            "expected unsafe route: {bad_route:?}"
        );
    }

    // Declared-list membership is required for printing any route or event (#11)
    let declared_routes = ["/users/settings", "/orders/{order_id}", "/reset/{token}"];
    let declared_events = ["http_request", "order_failed"];
    assert!(is_valid_declared_route_list(&declared_routes));
    assert!(is_valid_declared_event_list(&declared_events));
    assert!(!is_valid_declared_route_list(&["/users/12345"]));
    assert!(!is_valid_declared_event_list(&["13800138000"]));

    assert!(admit_declared_route("/users/settings", &declared_routes));
    assert!(admit_declared_route("/orders/{order_id}", &declared_routes));
    for withheld_route in [
        "/reset/Xk29sLqPz81mVbTn4wRy",
        fake_hook_route.as_str(),
        fake_token_route.as_str(),
        "/users/alice.smith",
        "/users/zhang-wei",
        "/orders/ORD-2026-004512",
    ] {
        assert!(
            !admit_declared_route(withheld_route, &declared_routes),
            "undeclared route must be withheld: {withheld_route:?}"
        );
        assert!(!admit_declared_route(withheld_route, &[]));
    }

    assert!(admit_declared_event("http_request", &declared_events));
    for withheld_event in [
        "13800138000",
        "100004821",
        fake_sk.as_str(),
        fake_ghp.as_str(),
        "undeclared_event",
    ] {
        assert!(
            !admit_declared_event(withheld_event, &declared_events),
            "undeclared event must be withheld: {withheld_event:?}"
        );
        assert!(!admit_declared_event(withheld_event, &[]));
    }

    assert!(verify_log_accounting(10, &[3, 5], 2));
    assert!(!verify_log_accounting(10, &[3, 5], 1));
    assert!(!verify_log_accounting(10, &[0, 8], 2));
    let too_many = vec![1usize; MAX_LOG_GROUPS + 1];
    assert!(!verify_log_accounting(MAX_LOG_GROUPS + 1, &too_many, 0));
}

#[test]
fn openchrono_cli_prints_version_and_rejects_unknown_subcommands() {
    let status_out = Command::new("cargo")
        .args([
            "run",
            "--quiet",
            "--locked",
            "--manifest-path",
            "../openchrono/Cargo.toml",
            "--target-dir",
            "../../.chrono-harness/state/openchrono-cargo",
            "--",
            "--version",
        ])
        .output()
        .expect("run openchrono --version");
    assert!(status_out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&status_out.stdout).trim(),
        format!("openchrono {VERSION}")
    );

    let unknown_out = Command::new("cargo")
        .args([
            "run",
            "--quiet",
            "--locked",
            "--manifest-path",
            "../openchrono/Cargo.toml",
            "--target-dir",
            "../../.chrono-harness/state/openchrono-cargo",
            "--",
            "unknown-command",
        ])
        .output()
        .expect("run openchrono unknown-command");
    assert_eq!(unknown_out.status.code(), Some(2));
}
