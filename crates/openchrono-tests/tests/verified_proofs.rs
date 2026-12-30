//! Behavior and counterexample tests for OpenChrono's strict-Verus decision core.

use openchrono::VERSION;
use openchrono::ci_cmd::{display_version, format_display_version};
use openchrono::verified_dag::{
    check_topological_rank, compute_topological_rank, evaluate_dependency_graph,
};
use openchrono::verified_logs::{
    MAX_EVENT_LEN, MAX_LOG_GROUPS, MAX_ROUTE_LEN, admit_declared_event, admit_declared_route,
    is_safe_event, is_safe_http_method, is_safe_http_status, is_safe_route_template,
    is_valid_declared_event_list, is_valid_declared_route_list, verify_log_accounting,
};
use openchrono::verified_mutants::{
    MutantRunOutcome, ProofControlOutcome, admit_baseline_mutant_run, is_expected_test_name_match,
    is_mutant_killed, is_proof_control_verified, pos_in_span,
};
use openchrono::verified_paths::{is_valid_relative_path, is_valid_safe_id};
use openchrono::verified_platform::{
    CommandRoute, classify_top_command, is_matching_release_build, is_supported_platform,
};
use openchrono::verified_receipts::{
    HarnessPreflightFacts, HarnessPreflightVerdict, HarnessReportFacts, HarnessReportVerdict,
    LandedCheckFacts, LandedCheckVerdict, LandedPollStep, LicenseInventoryFacts,
    OperationReceiptFacts, PluginManifestFacts, PluginReleasePinFacts, ReleasePublishFacts,
    ReleasePublishVerdict, ReleaseTagFacts, ReleaseTagVerdict, TerminalExecutionFacts,
    admit_auto_merge_inputs, admit_documented_proven_functions, admit_harness_report,
    admit_license_inventory, admit_plugin_manifests, admit_plugin_release_pins,
    admit_post_check_stability, decide_harness_preflight, decide_landed_check_dispatch,
    decide_landed_poll_step, decide_release_publish, decide_release_tag,
    is_admitted_profile_rel_path, is_clean_ls_files_v_tag, is_git_commit_oid,
    is_loopback_host_port, is_operation_result_path, is_process_receipt_passing,
    is_untracked_artifact_allowed, is_valid_ghcr_digest_image, is_valid_official_mongo_image,
    is_verus_run_verified, parse_release_tag,
};
use openchrono::verified_selection::{
    decide_boundary_flow_coverage, decide_boundary_function, decide_gate_coverage,
    is_deciding_combinator, is_deciding_without_arguments,
};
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
    assert_eq!(classify_top_command(Some("ci")), CommandRoute::Ci);
    assert_eq!(
        classify_top_command(Some("frontend-scan")),
        CommandRoute::FrontendScan
    );
    assert_eq!(
        classify_top_command(Some("frontend_scan")),
        CommandRoute::Unknown
    );
    assert_eq!(classify_top_command(Some("bogus")), CommandRoute::Unknown);

    // Issue #58 point 8: `openchrono::VERSION` must derive directly from `env!("CARGO_PKG_VERSION")`
    // in `crates/openchrono/Cargo.toml` rather than a second hardcoded literal in `lib.rs`.
    let ws = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let lib_rs = std::fs::read_to_string(ws.join("crates/openchrono/src/lib.rs")).unwrap();
    assert!(
        lib_rs.contains("pub const VERSION: &str = env!(\"CARGO_PKG_VERSION\");"),
        "VERSION must come from env!(\"CARGO_PKG_VERSION\")"
    );
    let cargo_toml = std::fs::read_to_string(ws.join("crates/openchrono/Cargo.toml")).unwrap();
    assert!(
        cargo_toml.contains(&format!("version = \"{VERSION}\"")),
        "openchrono::VERSION ({VERSION}) must match crates/openchrono/Cargo.toml"
    );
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

    assert!(decide_boundary_flow_coverage(4, 3, 0, 0));
    assert!(!decide_boundary_flow_coverage(0, 3, 0, 0));
    assert!(!decide_boundary_flow_coverage(4, 0, 0, 0));
    assert!(!decide_boundary_flow_coverage(4, 3, 1, 0));
    assert!(!decide_boundary_flow_coverage(4, 3, 0, 1));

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

    for method in [
        "retain",
        "retain_mut",
        "partition",
        "extract_if",
        "take_if",
        "pop_if",
        "pop_front_if",
        "pop_back_if",
        "next_if",
        "rfind",
        "partition_point",
        "map_while",
        "min_by",
        "min_by_key",
        "max_by",
        "max_by_key",
        "dedup_by",
        "dedup_by_key",
        "binary_search_by",
        "binary_search_by_key",
    ] {
        assert!(
            is_deciding_combinator(method),
            "{method} must be classified as a deciding combinator"
        );
    }
    assert!(!is_deciding_combinator("push"));

    for zero_arg_deciding in ["min", "max", "unwrap_or_default"] {
        assert!(
            is_deciding_without_arguments(zero_arg_deciding),
            "{zero_arg_deciding} must count as deciding without arguments"
        );
    }
    for zero_arg_getter in ["partition", "position", "filter", "find", "push"] {
        assert!(
            !is_deciding_without_arguments(zero_arg_getter),
            "{zero_arg_getter} without arguments must be treated as a getter"
        );
    }
}

#[test]
fn mutant_and_proof_control_verdicts_require_exact_target_failures() {
    assert!(is_mutant_killed(true, MutantRunOutcome::NamedTestFailed));
    assert!(!is_mutant_killed(false, MutantRunOutcome::NamedTestFailed));
    assert!(admit_baseline_mutant_run(false, true, true));
    assert!(!admit_baseline_mutant_run(true, true, true));
    assert!(!admit_baseline_mutant_run(false, false, true));
    assert!(!admit_baseline_mutant_run(false, true, false));
    assert!(pos_in_span(3, 10, 3, 1, 3, 46));
    assert!(!pos_in_span(3, 71, 3, 1, 3, 46));
    assert!(pos_in_span(3, 71, 3, 47, 3, 91));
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

    assert!(is_expected_test_name_match("target", "target"));
    assert!(!is_expected_test_name_match("target::different", "target"));
    assert!(is_expected_test_name_match(
        "target::different",
        "different"
    ));
    assert!(is_expected_test_name_match(
        "target::different",
        "target::different"
    ));
    assert!(!is_expected_test_name_match(
        "other::different",
        "target::different"
    ));
    assert!(!is_expected_test_name_match("épreuve", "é"));
    assert!(is_expected_test_name_match("mod::épreuve", "épreuve"));
    assert!(!is_expected_test_name_match("", "target"));
    assert!(!is_expected_test_name_match("target", ""));
}

#[test]
fn local_check_receipt_adjudication_distinguishes_passed_unverified_and_failed() {
    let valid_report = HarnessReportFacts {
        report_schema_is_v1: true,
        no_transport_failure: true,
        pub_schema_is_v1: true,
        pub_exit_code_zero: true,
        pub_no_snapshot_failure: true,
        pub_slot_matches_report_path: true,
        request_ids_match: true,
        request_id_is_hex64: true,
        req_protocol_is_judge_v1: true,
        res_protocol_is_judge_v1: true,
        req_scope_is_none: true,
        req_candidate_matches_head: true,
        entry_cwd_matches_root: true,
        req_host_root_matches_root: true,
        entry_argv_matches: true,
        req_config_path_matches_host: true,
        req_config_sha_matches_profile: true,
        prep_host_sha_matches: true,
        prep_profile_sha_matches: true,
        prep_selection_is_all: true,
        prep_res_scope_is_null: true,
        prep_req_source_is_local: true,
        prep_res_source_is_local: true,
        prep_candidate_matches_head: true,
        prep_base_matches_req_base: true,
        prep_initial_matches_req_initial: true,
        response_status_is_passed: true,
        judge_process_passed: true,
        is_initial: false,
        caller_supplied_base: true,
        req_base_is_null: false,
        initial_commit_has_tree_header: false,
        initial_commit_has_no_parent: false,
        delta_base_is_valid_oid: true,
        delta_base_commit_exists: true,
        delta_base_differs_from_head: true,
        delta_base_matches_caller: true,
        changed_paths_nonempty: true,
        empty_delta_trees_valid_and_equal: false,
        evidence_base_matches_req: true,
        evidence_candidate_matches_head: true,
        evidence_mode_matches_initial: true,
        execution_evidence_schema_is_v2: true,
        evidence_scope_matches_profile_schema: true,
        no_test_is_blocked: true,
        policy_has_units: true,
        units_object_nonempty: true,
        grouped_acceptance_is_global: true,
        grouped_assigned_elsewhere_empty: true,
        grouped_execution_scope_is_null: true,
        grouped_selected_matches_global: true,
        ungrouped_schema_is_v2: false,
        ungrouped_has_no_unit_fields: false,
        plan_schema_is_v2: true,
        plan_id_is_hex64: true,
        plan_binding_base_matches: true,
        plan_binding_candidate_matches: true,
        plan_binding_run_matches: true,
        plan_binding_config_matches: true,
        plan_binding_entry_matches: true,
        plan_root_matches: true,
        plan_selected_matches_selected: true,
        plan_operations_match_operations: true,
        selected_tests_covered_by_operations: true,
        results_ids_unique: true,
        ci_inventory_passed: true,
        every_result_passed_or_not_required: true,
        executed_ops_unique: true,
        executed_matches_operations: true,
        executed_results_and_receipts_valid: true,
        selected_count: 1,
        operations_count: 2,
    };
    let valid_term = TerminalExecutionFacts {
        op_state_path_matches: true,
        schema_is_v1: true,
        is_terminal: true,
        state_is_returned: true,
        plan_id_matches: true,
        plan_orig_path_matches: true,
        stored_plan_matches_embedded: true,
        tests_count_matches_selected: true,
        all_selected_tests_passed: true,
        operations_count_matches_executed: true,
    };
    let valid_op = OperationReceiptFacts {
        path_valid: true,
        unique_operation: true,
        in_executed_set: true,
        schema_is_v1: true,
        state_is_completed: true,
        status_is_passed: true,
        has_no_error: true,
        receipt_fields_match_executed: true,
        process_receipt_passed: true,
    };

    let mut empty_rep = valid_report;
    empty_rep.selected_count = 0;
    empty_rep.operations_count = 0;
    assert_eq!(
        admit_harness_report(&empty_rep, &valid_term, &[]),
        HarnessReportVerdict::UnverifiedEmptySelection
    );
    let mut same_commit_rep = empty_rep;
    same_commit_rep.delta_base_differs_from_head = false;
    same_commit_rep.changed_paths_nonempty = false;
    same_commit_rep.empty_delta_trees_valid_and_equal = true;
    assert_eq!(
        admit_harness_report(&same_commit_rep, &valid_term, &[]),
        HarnessReportVerdict::UnverifiedNoChanges
    );
    assert_eq!(
        admit_harness_report(&valid_report, &valid_term, &[valid_op, valid_op]),
        HarnessReportVerdict::Passed
    );
    let mut failed_op = valid_op;
    failed_op.status_is_passed = false;
    assert_eq!(
        admit_harness_report(&valid_report, &valid_term, &[valid_op, failed_op]),
        HarnessReportVerdict::InvalidReport
    );
    assert_eq!(
        admit_harness_report(&valid_report, &valid_term, &[valid_op]),
        HarnessReportVerdict::InvalidReport
    );

    let mut missing_base_commit = valid_report;
    missing_base_commit.delta_base_commit_exists = false;
    assert_eq!(
        admit_harness_report(&missing_base_commit, &valid_term, &[valid_op, valid_op]),
        HarnessReportVerdict::BaseMismatch
    );

    assert!(is_clean_ls_files_v_tag(b'H'));
    for bad_tag in *b"hSsMRCK" {
        assert!(!is_clean_ls_files_v_tag(bad_tag));
    }
    for hidden_tag in *b"Shsmrckz" {
        assert!(openchrono::verified_receipts::is_hidden_ls_files_v_tag(
            hidden_tag
        ));
    }
    for non_hidden_tag in *b"HMRCK?" {
        assert!(!openchrono::verified_receipts::is_hidden_ls_files_v_tag(
            non_hidden_tag
        ));
    }
    assert!(openchrono::verified_receipts::admit_driver_passthrough(
        false, false
    ));
    assert!(openchrono::verified_receipts::admit_driver_passthrough(
        true, true
    ));
    assert!(!openchrono::verified_receipts::admit_driver_passthrough(
        true, false
    ));
    assert!(openchrono::verified_receipts::admit_rehearsal_pre_write(
        true, true, true, true
    ));
    assert!(!openchrono::verified_receipts::admit_rehearsal_pre_write(
        true, true, false, true
    ));
    assert!(!openchrono::verified_receipts::admit_rehearsal_pre_write(
        true, true, true, false
    ));

    let clean_pre = HarnessPreflightFacts {
        has_committed_head: true,
        source_is_local: true,
        no_hidden_index_flags: true,
        worktree_is_clean: true,
        registrations_committed_in_head: true,
        argv_matches_registered: true,
        runner_is_executable_file: true,
    };
    assert_eq!(
        decide_harness_preflight(&clean_pre),
        HarnessPreflightVerdict::Admitted
    );
    let mut pre_flagged = clean_pre;
    pre_flagged.no_hidden_index_flags = false;
    assert_eq!(
        decide_harness_preflight(&pre_flagged),
        HarnessPreflightVerdict::HiddenIndexFlags
    );
    let mut pre_uncommitted_reg = clean_pre;
    pre_uncommitted_reg.registrations_committed_in_head = false;
    assert_eq!(
        decide_harness_preflight(&pre_uncommitted_reg),
        HarnessPreflightVerdict::UncommittedRegistration
    );
    assert!(admit_post_check_stability(true, true, true, true));
    assert!(!admit_post_check_stability(true, false, true, true));

    assert!(!is_safe_event("AKIAIOSFODNN7EXAMPLE"));
    assert!(!is_safe_route_template("/hooks/AKIAIOSFODNN7EXAMPLE"));

    assert!(is_admitted_profile_rel_path(
        ".chrono-harness/ci/check.json"
    ));
    assert!(!is_admitted_profile_rel_path(
        ".chrono-harness/state/check.json"
    ));
    assert!(!is_admitted_profile_rel_path(
        ".chrono-harness/STATE/check.json"
    ));
    assert!(!is_admitted_profile_rel_path(".chrono-harness/config.json"));
    assert!(is_operation_result_path(
        ".chrono-harness/state/run.operation-0/result.json",
        ".chrono-harness/state/run"
    ));
    assert!(!is_operation_result_path(
        ".chrono-harness/state/run.operation-x/result.json",
        ".chrono-harness/state/run"
    ));
    assert!(is_loopback_host_port("127.0.0.1:8080"));
    assert!(!is_loopback_host_port("0.0.0.0:8080"));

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
    let nested_ghcr = format!("ghcr.io/chronoai/team/app@sha256:{}", "f".repeat(64));
    assert!(is_valid_ghcr_digest_image(&good_ghcr));
    assert!(is_valid_ghcr_digest_image(&nested_ghcr));
    assert!(!is_valid_ghcr_digest_image("ghcr.io/chronoai/app:v1"));
    for bad_ghcr in [
        format!("ghcr.io//@sha256:{}", "0".repeat(64)),
        format!("ghcr.io//app@sha256:{}", "0".repeat(64)),
        format!("ghcr.io/chronoai/@sha256:{}", "0".repeat(64)),
        format!("ghcr.io/chronoai//app@sha256:{}", "0".repeat(64)),
        format!("ghcr.io/single@sha256:{}", "0".repeat(64)),
    ] {
        assert!(
            !is_valid_ghcr_digest_image(&bad_ghcr),
            "expected invalid GHCR image rejected: {bad_ghcr}"
        );
    }

    for good_mongo in ["mongo:8.0", "mongo:7", "mongo:7.0.14-jammy"] {
        assert!(
            is_valid_official_mongo_image(good_mongo),
            "expected valid official mongo tag: {good_mongo}"
        );
    }
    for bad_mongo in [
        "mongo:",
        "mongo:5000/example/other:1",
        "mongo:7/other",
        "mongo:8.0@sha256:0000000000000000000000000000000000000000000000000000000000000000",
        "postgres:16",
    ] {
        assert!(
            !is_valid_official_mongo_image(bad_mongo),
            "expected non-official mongo image rejected: {bad_mongo}"
        );
    }

    let valid_lic = LicenseInventoryFacts {
        resolved_packages_nonempty: true,
        table_header_present: true,
        unlicensed_packages: 0,
        malformed_table_rows: 0,
        duplicate_table_rows: 0,
        unsorted_table_rows: 0,
        missing_packages: 0,
        extra_packages: 0,
        mismatched_licenses: 0,
    };
    assert!(admit_license_inventory(&valid_lic));
    for mutate in [
        |f: &mut LicenseInventoryFacts| f.resolved_packages_nonempty = false,
        |f: &mut LicenseInventoryFacts| f.table_header_present = false,
        |f: &mut LicenseInventoryFacts| f.unlicensed_packages = 1,
        |f: &mut LicenseInventoryFacts| f.malformed_table_rows = 1,
        |f: &mut LicenseInventoryFacts| f.duplicate_table_rows = 1,
        |f: &mut LicenseInventoryFacts| f.unsorted_table_rows = 1,
        |f: &mut LicenseInventoryFacts| f.missing_packages = 1,
        |f: &mut LicenseInventoryFacts| f.extra_packages = 1,
        |f: &mut LicenseInventoryFacts| f.mismatched_licenses = 1,
    ] {
        let mut bad = valid_lic;
        mutate(&mut bad);
        assert!(!admit_license_inventory(&bad));
    }

    assert_eq!(parse_release_tag("v0.5.0"), (true, false));
    assert_eq!(parse_release_tag("v0.5.1-rc.1"), (true, true));
    assert_eq!(parse_release_tag("plugin-v0.5.1"), (false, false));
    assert_eq!(parse_release_tag("0.5.0"), (false, false));
    assert_eq!(parse_release_tag("v0.5"), (false, false));
    assert_eq!(parse_release_tag("v0.5.0-"), (false, false));
    assert_eq!(parse_release_tag("v0.5.0-rc/1"), (false, false));

    assert!(admit_documented_proven_functions(true, 0));
    assert!(!admit_documented_proven_functions(false, 0));
    assert!(!admit_documented_proven_functions(true, 1));

    let valid_manifests = PluginManifestFacts {
        root_has_agent_plugins_schema: true,
        root_has_nonempty_version: true,
        root_name_is_openchrono: true,
        claude_name_is_openchrono: true,
        claude_omits_version: true,
        claude_mp_single_plugin: true,
        claude_mp_name_is_openchrono: true,
        claude_mp_source_is_dot_slash: true,
        claude_mp_omits_version: true,
        codex_mp_single_plugin: true,
        codex_mp_name_is_openchrono: true,
        codex_mp_source_is_local_dot_slash: true,
        codex_mp_omits_version: true,
    };
    assert!(admit_plugin_manifests(&valid_manifests));
    let mut claude_has_ver = valid_manifests;
    claude_has_ver.claude_omits_version = false;
    assert!(!admit_plugin_manifests(&claude_has_ver));
    let mut claude_mp_has_ver = valid_manifests;
    claude_mp_has_ver.claude_mp_omits_version = false;
    assert!(!admit_plugin_manifests(&claude_mp_has_ver));

    let valid_pins = PluginReleasePinFacts {
        sample_pin_valid: true,
        readme_en_names_plugin_tag: true,
        readme_zh_names_plugin_tag: true,
        readme_en_avoids_binary_branch_clone: true,
        readme_zh_avoids_binary_branch_clone: true,
        readme_en_pins_match_sample: true,
        readme_zh_pins_match_sample: true,
        guideline_names_pinned_version: true,
        sample_readme_names_pinned_version: true,
        host_mise_matches_sample: true,
        plugin_tag_required: true,
        plugin_tag_present: true,
        plugin_tag_is_annotated: true,
        plugin_tag_pins_match_sample: true,
    };
    assert!(admit_plugin_release_pins(&valid_pins));
    let mut untagged_during_pin_pr = valid_pins;
    untagged_during_pin_pr.plugin_tag_required = false;
    untagged_during_pin_pr.plugin_tag_present = false;
    untagged_during_pin_pr.plugin_tag_is_annotated = false;
    untagged_during_pin_pr.plugin_tag_pins_match_sample = false;
    assert!(admit_plugin_release_pins(&untagged_during_pin_pr));
    let mut missing_req_tag = valid_pins;
    missing_req_tag.plugin_tag_present = false;
    assert!(!admit_plugin_release_pins(&missing_req_tag));
    let mut stale_tag = valid_pins;
    stale_tag.plugin_tag_pins_match_sample = false;
    assert!(!admit_plugin_release_pins(&stale_tag));

    let valid_tag_facts = ReleaseTagFacts {
        tag_format_valid: true,
        tag_is_prerelease: false,
        plugin_manifest_matches_tag: true,
        claude_manifests_omit_version: true,
        crate_version_matches_tag: true,
        git_object_is_annotated_tag: true,
        head_oid_valid: true,
        tagged_commit_matches_head: true,
        head_is_main_ancestor: true,
        has_completed_passing_check_run: true,
    };
    assert_eq!(
        decide_release_tag(&valid_tag_facts),
        ReleaseTagVerdict::AdmitStable
    );
    let mut pre_tag_facts = valid_tag_facts;
    pre_tag_facts.tag_is_prerelease = true;
    assert_eq!(
        decide_release_tag(&pre_tag_facts),
        ReleaseTagVerdict::AdmitPrerelease
    );
    let mut bad_tag_facts = valid_tag_facts;
    bad_tag_facts.has_completed_passing_check_run = false;
    assert_eq!(
        decide_release_tag(&bad_tag_facts),
        ReleaseTagVerdict::Refuse
    );

    let valid_pub = ReleasePublishFacts {
        tag_format_valid: true,
        tag_is_prerelease: false,
        prerelease_arg_valid: true,
        prerelease_arg_matches_tag: true,
        linux_binary_present: true,
        linux_sha256_matches: true,
        macos_binary_present: true,
        macos_sha256_matches: true,
    };
    assert_eq!(
        decide_release_publish(&valid_pub),
        ReleasePublishVerdict::PublishStable
    );
    let mut bad_pub = valid_pub;
    bad_pub.macos_sha256_matches = false;
    assert_eq!(
        decide_release_publish(&bad_pub),
        ReleasePublishVerdict::Refuse
    );

    assert!(admit_auto_merge_inputs(true, true, true, true));
    assert!(!admit_auto_merge_inputs(true, true, false, true));
    assert_eq!(
        decide_landed_poll_step(true, false, false, false, true),
        LandedPollStep::Merged
    );
    assert_eq!(
        decide_landed_poll_step(false, true, true, true, true),
        LandedPollStep::StopNoMerge
    );
    assert_eq!(
        decide_landed_poll_step(false, true, true, false, true),
        LandedPollStep::WaitRetry
    );

    let valid_landed = LandedCheckFacts {
        head_sha_valid: true,
        merge_sha_valid: true,
        tip_sha_valid: true,
        target_matches_rechecked_tip: true,
        existing_workflow_runs: 0,
        existing_check_runs: 0,
        first_parent_sha_valid: true,
    };
    assert_eq!(
        decide_landed_check_dispatch(&valid_landed),
        LandedCheckVerdict::Dispatch
    );
    let mut already_checked = valid_landed;
    already_checked.existing_workflow_runs = 1;
    assert_eq!(
        decide_landed_check_dispatch(&already_checked),
        LandedCheckVerdict::AlreadyCheckedOrMoved
    );
    let mut missing_parent = valid_landed;
    missing_parent.first_parent_sha_valid = false;
    assert_eq!(
        decide_landed_check_dispatch(&missing_parent),
        LandedCheckVerdict::InvalidInput
    );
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
    // Exhaustive single-condition verification of `is_matching_release_build` and
    // `format_display_version` (#42: builds differing from the tagged release never report the
    // plain released version).
    assert!(is_matching_release_build(true, false, false, true));
    assert!(is_matching_release_build(false, true, true, true));
    assert!(!is_matching_release_build(true, true, true, false));
    assert!(!is_matching_release_build(false, false, true, true));
    assert!(!is_matching_release_build(false, true, false, true));
    assert!(!is_matching_release_build(false, false, false, true));

    // CI tag build (`GITHUB_REF == refs/tags/v0.5.1`, clean crate) -> exact `"0.5.1"`
    assert_eq!(
        format_display_version("0.5.1", "refs/tags/v0.5.1", "", "", true, "abcdef0"),
        "0.5.1"
    );
    // Dirty worktree even with matching `GITHUB_REF` or matching tree -> `.dirty`
    assert_eq!(
        format_display_version(
            "0.5.1",
            "refs/tags/v0.5.1",
            "tree111",
            "tree111",
            false,
            "abcdef0"
        ),
        "0.5.1-dev+abcdef0.dirty"
    );
    // Local checkout whose `crates/openchrono` tree matches `refs/tags/v0.5.1:crates/openchrono`
    // (including after a doc-only commit outside `crates/openchrono`) -> exact `"0.5.1"`
    assert_eq!(
        format_display_version(
            "0.5.1",
            "refs/heads/main",
            "tree111",
            "tree111",
            true,
            "abcdef0"
        ),
        "0.5.1"
    );
    // Build of `main` where `crates/openchrono` differs from `refs/tags/v0.5.1:crates/openchrono`
    // -> `"0.5.1-dev+<sha>"`, never `"0.5.1"`!
    assert_eq!(
        format_display_version(
            "0.5.1",
            "refs/heads/main",
            "tree222",
            "tree111",
            true,
            "88a23a0"
        ),
        "0.5.1-dev+88a23a0"
    );
    // Empty crate tree + empty tag tree (no git metadata) -> `"0.5.1-dev"` (not `"0.5.1"`!)
    assert_eq!(
        format_display_version("0.5.1", "", "", "", true, ""),
        "0.5.1-dev"
    );
    assert_eq!(
        format_display_version("0.5.1", "", "", "", false, ""),
        "0.5.1-dev"
    );

    let expected_display = display_version();
    assert!(
        expected_display == VERSION || expected_display.starts_with(&format!("{VERSION}-dev")),
        "unexpected display_version: {expected_display}"
    );

    let bin = openchrono_tests::openchrono_test_binary();
    let status_out = Command::new(bin)
        .arg("--version")
        .output()
        .expect("run openchrono --version");
    assert!(status_out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&status_out.stdout).trim(),
        format!("openchrono {expected_display}")
    );

    let unknown_out = Command::new(bin)
        .arg("unknown-command")
        .output()
        .expect("run openchrono unknown-command");
    assert_eq!(unknown_out.status.code(), Some(2));
}
