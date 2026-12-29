//! Local disposable `chrono-cd` Compose rehearsal (`openchrono rehearse`).
//!
//! Exercises a trusted Chrono CD development checkout in a disposable Docker Compose
//! project bound strictly to loopback dynamic ports, a `0700` private evidence folder,
//! and simulated Kubernetes/Atlas backends.

use crate::json_strict::parse_json_strict;
use crate::process_runner::{run_bounded_cleanup_process, run_bounded_process};
use crate::verified_receipts::{
    ComposeModelFacts, DockerBuilderFacts, RehearsalExchangeFacts, admit_compose_model,
    admit_integrated_docker_builder, admit_local_docker_context, admit_rehearsal_exchange,
    admit_rehearsal_pre_write, admit_rehearsal_readiness, is_loopback_host_port,
    is_valid_ghcr_digest_image, is_valid_official_mongo_image,
};
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

const USAGE: &str = "Usage: openchrono rehearse <--plan CD_CHECKOUT | --run CD_CHECKOUT PUBLIC_GHCR_IMAGE@sha256:DIGEST>";

const LOCAL_OVERRIDE_YAML: &str = "services:\n  fake-idp:\n    ports: !override [\"127.0.0.1::9000\"]\n  mongo:\n    ports: !reset []\n  chrono-cd:\n    ports: !override [\"127.0.0.1::8080\"]\n";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RehearseMode {
    Help,
    Plan { checkout: PathBuf },
    Run { checkout: PathBuf, image: String },
}

// verus-boundary a168af68288eece62de2bad8ecac3ed972c6e19dd2ca55f18a036e71e5715954 Parses `openchrono rehearse` CLI arguments and validates the digest-pinned public GHCR image via verified_receipts::is_valid_ghcr_digest_image.
pub fn parse_rehearse_args(args: &[String]) -> Result<RehearseMode, String> {
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        return Ok(RehearseMode::Help);
    }
    match (args.len(), args.first().map(String::as_str)) {
        (2, Some("--plan")) => Ok(RehearseMode::Plan {
            checkout: PathBuf::from(&args[1]),
        }),
        (3, Some("--run")) => {
            if !is_valid_ghcr_digest_image(&args[2]) {
                return Err(
                    "Supply a digest-pinned public GHCR image for the synthetic service".to_owned(),
                );
            }
            Ok(RehearseMode::Run {
                checkout: PathBuf::from(&args[1]),
                image: args[2].clone(),
            })
        }
        _ => Err(USAGE.to_owned()),
    }
}

// verus-boundary 50843339071a88a8fa17d394efc5b01f967a702cf940f81dc8f5327e754609b3 Scans `docker buildx inspect` lines to extract driver and endpoint counts and delegates admission to verified_receipts::admit_integrated_docker_builder.
pub fn is_integrated_docker_builder(inspect_text: &str, expected_context: &str) -> bool {
    let mut driver_is_docker = false;
    let mut endpoint_nodes = 0usize;
    let mut endpoint_mismatch_count = 0usize;
    for line in inspect_text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 2 && cols[0] == "Driver:" && cols[1] == "docker" {
            driver_is_docker = true;
        }
        if cols.len() >= 2 && cols[0] == "Endpoint:" {
            endpoint_nodes += 1;
            if cols[1] != expected_context {
                endpoint_mismatch_count += 1;
            }
        }
    }
    admit_integrated_docker_builder(&DockerBuilderFacts {
        driver_is_docker,
        endpoint_nodes,
        endpoint_mismatch_count,
    })
}

// verus-boundary 7bf4c499a93c8a3159835a79298b550228e8b83cb8106245d09a7c05a5b2275f mechanical: classifies null and empty JSON array/object Compose defaults emitted by `docker compose config --format json`.
fn is_empty_compose_default(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::Array(a) => a.is_empty(),
        Value::Object(m) => m.is_empty(),
        _ => false,
    }
}

// verus-boundary e5d7b8e11bc073b93b1367af20983a358573f908ffbdc7e46e32ccd55519e4a0 mechanical: checks that a service's `networks` attachment in the Compose JSON model references only the isolated `default` project network without static addresses or extra options.
fn find_unexpected_service_network_key(svc_name: &str, v: &Value) -> Option<String> {
    if is_empty_compose_default(v) {
        return None;
    }
    match v {
        Value::Array(arr) => {
            if arr.len() == 1 && arr[0].as_str() == Some("default") {
                None
            } else {
                Some(format!("services.{svc_name}.networks"))
            }
        }
        Value::Object(map) => {
            for (nk, nv) in map {
                if nk != "default" {
                    return Some(format!("services.{svc_name}.networks.{nk}"));
                }
                if !is_empty_compose_default(nv) {
                    return Some(format!("services.{svc_name}.networks.default"));
                }
            }
            None
        }
        _ => Some(format!("services.{svc_name}.networks")),
    }
}

// verus-boundary 7e38914dd6515b2f8ef9f9eed0eeb4f88fcc4a92fc4efcb477bac4332bfa1b16 mechanical: checks that every port descriptor on a service contains only the allowlisted Compose port keys (`host_ip`, `target`, `published`, `mode`, `protocol`, `app_protocol`).
fn find_unexpected_service_port_key(svc_name: &str, v: &Value) -> Option<String> {
    let ports = v.as_array()?;
    for (idx, item) in ports.iter().enumerate() {
        let Some(p_obj) = item.as_object() else {
            return Some(format!("services.{svc_name}.ports[{idx}]"));
        };
        for (pk, pv) in p_obj {
            match pk.as_str() {
                "host_ip" | "target" | "published" => {}
                "mode" if pv.as_str() == Some("ingress") || pv.is_null() => {}
                "protocol" if pv.as_str() == Some("tcp") || pv.is_null() => {}
                "app_protocol" if pv.is_null() => {}
                _ if is_empty_compose_default(pv) => {}
                _ => return Some(format!("services.{svc_name}.ports[{idx}].{pk}")),
            }
        }
    }
    None
}

// verus-boundary b2957126274d2fef54f68b1ec6940fb36ae8d119349251d9a279f919493de99c mechanical: checks that `services.mongo.healthcheck.test` invokes in-container `mongosh --eval <expr>` without external host/URI targets.
fn is_private_mongo_healthcheck_test(arr: &[Value]) -> bool {
    if arr.len() < 4 || arr[0].as_str() != Some("CMD") || arr[1].as_str() != Some("mongosh") {
        return false;
    }
    let mut saw_eval = false;
    let mut idx = 2usize;
    while idx < arr.len() {
        let Some(arg) = arr[idx].as_str() else {
            return false;
        };
        match arg {
            "--quiet" | "--norc" => {
                idx += 1;
            }
            "mongodb://127.0.0.1:27017"
            | "mongodb://127.0.0.1:27017/admin"
            | "mongodb://localhost:27017"
            | "mongodb://localhost:27017/admin" => {
                idx += 1;
            }
            "--eval" => {
                let Some(script) = arr.get(idx + 1).and_then(Value::as_str) else {
                    return false;
                };
                if script.trim().is_empty()
                    || script.contains("://")
                    || script.contains("Mongo(")
                    || script.contains("connect(")
                {
                    return false;
                }
                saw_eval = true;
                idx += 2;
            }
            _ => return false,
        }
    }
    saw_eval
}

// verus-boundary 98d520254102b39c79ee19682bf5580a1ba599474406a8cc7d07e948234d70d2 mechanical: traverses top-level, network, service and subobject JSON maps of the expanded Compose model and returns the path of the first non-null, non-empty key outside the `chrono-cd` development recipe allowlist.
fn find_unexpected_compose_key(config: &Value) -> Option<String> {
    let top = config.as_object()?;
    for (k, v) in top {
        match k.as_str() {
            "name" | "networks" | "services" | "volumes" => {}
            _ if is_empty_compose_default(v) => {}
            _ => return Some(k.clone()),
        }
    }

    if let Some(def_net) = top
        .get("networks")
        .and_then(Value::as_object)
        .and_then(|n| n.get("default"))
        .and_then(Value::as_object)
    {
        for (k, v) in def_net {
            match k.as_str() {
                "name" | "external" => {}
                "driver" if v.as_str() == Some("bridge") || v.is_null() => {}
                _ if is_empty_compose_default(v) => {}
                _ => return Some(format!("networks.default.{k}")),
            }
        }
    }

    let services = top.get("services").and_then(Value::as_object)?;

    if let Some(cd) = services.get("chrono-cd").and_then(Value::as_object) {
        for (k, v) in cd {
            match k.as_str() {
                "build" => {
                    if let Some(b_obj) = v.as_object() {
                        for (bk, bv) in b_obj {
                            match bk.as_str() {
                                "context" | "dockerfile" => {}
                                "args"
                                    if is_empty_compose_default(bv)
                                        || bv.as_object().is_some_and(|a| {
                                            a.iter()
                                                .all(|(ak, av)| ak == "VERSION" && av.is_string())
                                        }) => {}
                                _ if is_empty_compose_default(bv) => {}
                                _ => return Some(format!("services.chrono-cd.build.{bk}")),
                            }
                        }
                    }
                }
                "ports" => {
                    if let Some(bad) = find_unexpected_service_port_key("chrono-cd", v) {
                        return Some(bad);
                    }
                }
                "environment" => {
                    if let Some(e_obj) = v.as_object() {
                        for (ek, ev) in e_obj {
                            let ok = match ek.as_str() {
                                "CHRONO_CD_KUBE_BACKEND"
                                | "CHRONO_CD_ATLAS_BACKEND"
                                | "NYXID_BASE_URL"
                                | "CHRONO_CD_MONGODB_URI" => true,
                                "CHRONO_CD_TARGET" => ev.as_str() == Some("legacy-server"),
                                "CHRONO_CD_LISTEN_ADDR" => ev.as_str() == Some(":8080"),
                                "CHRONO_CD_METRICS_ADDR" => ev.as_str() == Some(":9090"),
                                "CHRONO_CD_LOG_LEVEL" => ev.as_str().is_some_and(|s| !s.is_empty()),
                                "CHRONO_CD_IDENTITY_AUDIENCE" => {
                                    ev.as_str() == Some("http://localhost:8080")
                                }
                                "CHRONO_CD_BASE_DOMAIN" => ev.as_str() == Some("apps.localtest.me"),
                                _ => false,
                            };
                            if !ok {
                                return Some(format!("services.chrono-cd.environment.{ek}"));
                            }
                        }
                    } else if !is_empty_compose_default(v) {
                        return Some("services.chrono-cd.environment".to_owned());
                    }
                }
                "command" => {
                    if !is_empty_compose_default(v) && v != &json!(["-target=legacy-server"]) {
                        return Some("services.chrono-cd.command".to_owned());
                    }
                }
                "depends_on" => {
                    if !is_empty_compose_default(v) {
                        let Some(dep_obj) = v.as_object() else {
                            return Some("services.chrono-cd.depends_on".to_owned());
                        };
                        for (dk, dv) in dep_obj {
                            if dk != "fake-idp" && dk != "mongo" {
                                return Some(format!("services.chrono-cd.depends_on.{dk}"));
                            }
                            let Some(d_sub) = dv.as_object() else {
                                return Some(format!("services.chrono-cd.depends_on.{dk}"));
                            };
                            for (sk, sv) in d_sub {
                                let sub_ok = match sk.as_str() {
                                    "condition" => matches!(
                                        sv.as_str(),
                                        Some("service_started" | "service_healthy")
                                    ),
                                    "required" | "restart" => sv.is_boolean(),
                                    _ => is_empty_compose_default(sv),
                                };
                                if !sub_ok {
                                    return Some(format!(
                                        "services.chrono-cd.depends_on.{dk}.{sk}"
                                    ));
                                }
                            }
                        }
                    }
                }
                "networks" => {
                    if let Some(bad) = find_unexpected_service_network_key("chrono-cd", v) {
                        return Some(bad);
                    }
                }
                "image" | "volumes" | "network_mode" | "container_name" | "privileged"
                | "secrets" | "configs" => {}
                _ if is_empty_compose_default(v) => {}
                _ => return Some(format!("services.chrono-cd.{k}")),
            }
        }
    }

    if let Some(idp) = services.get("fake-idp").and_then(Value::as_object) {
        for (k, v) in idp {
            match k.as_str() {
                "build" => {
                    if let Some(b_obj) = v.as_object() {
                        for (bk, bv) in b_obj {
                            match bk.as_str() {
                                "context" | "dockerfile" => {}
                                _ if is_empty_compose_default(bv) => {}
                                _ => return Some(format!("services.fake-idp.build.{bk}")),
                            }
                        }
                    }
                }
                "ports" => {
                    if let Some(bad) = find_unexpected_service_port_key("fake-idp", v) {
                        return Some(bad);
                    }
                }
                "volumes" => {
                    if let Some(vols) = v.as_array() {
                        for (idx, item) in vols.iter().enumerate() {
                            if let Some(v_obj) = item.as_object() {
                                for (vk, vv) in v_obj {
                                    match vk.as_str() {
                                        "type" | "source" | "target" | "read_only" => {}
                                        "bind"
                                            if is_empty_compose_default(vv)
                                                || vv.as_object().is_some_and(|bo| {
                                                    bo.len() == 1
                                                        && bo
                                                            .get("create_host_path")
                                                            .is_some_and(Value::is_boolean)
                                                }) => {}
                                        _ if is_empty_compose_default(vv) => {}
                                        _ => {
                                            return Some(format!(
                                                "services.fake-idp.volumes[{idx}].{vk}"
                                            ));
                                        }
                                    }
                                }
                            } else {
                                return Some(format!("services.fake-idp.volumes[{idx}]"));
                            }
                        }
                    }
                }
                "environment" => {
                    if !is_empty_compose_default(v) {
                        let Some(e_obj) = v.as_object() else {
                            return Some("services.fake-idp.environment".to_owned());
                        };
                        for (ek, ev) in e_obj {
                            let ok = match ek.as_str() {
                                "IDP_FAKE_LISTEN" => ev.as_str() == Some(":9000"),
                                "IDP_FAKE_SEED" => ev.as_str() == Some("/seed/idp-seed.json"),
                                "IDP_FAKE_ISSUER" => ev.as_str() == Some("http://fake-idp:9000"),
                                _ => false,
                            };
                            if !ok {
                                return Some(format!("services.fake-idp.environment.{ek}"));
                            }
                        }
                    }
                }
                "networks" => {
                    if let Some(bad) = find_unexpected_service_network_key("fake-idp", v) {
                        return Some(bad);
                    }
                }
                "image" | "network_mode" | "container_name" | "privileged" | "secrets"
                | "configs" => {}
                _ if is_empty_compose_default(v) => {}
                _ => return Some(format!("services.fake-idp.{k}")),
            }
        }
    }

    if let Some(mongo) = services.get("mongo").and_then(Value::as_object) {
        for (k, v) in mongo {
            match k.as_str() {
                "image" | "build" | "ports" | "volumes" | "network_mode" | "container_name"
                | "privileged" | "secrets" | "configs" => {}
                "command" => {
                    if !is_empty_compose_default(v)
                        && v != &json!(["mongod", "--replSet", "dev", "--bind_ip_all"])
                    {
                        return Some("services.mongo.command".to_owned());
                    }
                }
                "healthcheck" => {
                    if !is_empty_compose_default(v) {
                        let Some(hc_obj) = v.as_object() else {
                            return Some("services.mongo.healthcheck".to_owned());
                        };
                        for (hk, hv) in hc_obj {
                            let hc_ok = match hk.as_str() {
                                "test" => hv
                                    .as_array()
                                    .is_some_and(|a| is_private_mongo_healthcheck_test(a)),
                                "interval" | "timeout" | "start_period" | "start_interval" => {
                                    hv.is_string()
                                }
                                "retries" => hv.is_u64() || hv.is_i64(),
                                "disable" => hv == &Value::Bool(false),
                                _ => is_empty_compose_default(hv),
                            };
                            if !hc_ok {
                                return Some(format!("services.mongo.healthcheck.{hk}"));
                            }
                        }
                    }
                }
                "networks" => {
                    if let Some(bad) = find_unexpected_service_network_key("mongo", v) {
                        return Some(bad);
                    }
                }
                _ if is_empty_compose_default(v) => {}
                _ => return Some(format!("services.mongo.{k}")),
            }
        }
    }

    None
}

// verus-boundary 23322bf5f57f92cd9aed7c4306c992a435ecb45777445eecab81b1cb1fb86f57 Extracts every allowlisted network, service, mount, port, official MongoDB tag (via verified_receipts::is_valid_official_mongo_image) and backend field from the expanded Docker Compose JSON model, delegates admission to verified_receipts::admit_compose_model, and names any unexpected Compose key.
pub fn check_compose_model(
    config: &Value,
    project: &str,
    checkout_root: &str,
) -> Result<(), String> {
    let obj_opt = config.as_object();
    let is_top_object = obj_opt.is_some();
    let unexpected_key = find_unexpected_compose_key(config);
    let no_unexpected_compose_keys = unexpected_key.is_none();
    let project_name_matches =
        obj_opt.and_then(|o| o.get("name")).and_then(Value::as_str) == Some(project);
    let top_volumes_empty = match obj_opt.and_then(|o| o.get("volumes")) {
        None | Some(Value::Null) => true,
        Some(Value::Object(m)) => m.is_empty(),
        Some(_) => false,
    };

    let networks_opt = obj_opt
        .and_then(|o| o.get("networks"))
        .and_then(Value::as_object);
    let def_net_opt = networks_opt
        .and_then(|n| n.get("default"))
        .and_then(Value::as_object);
    let single_default_network =
        networks_opt.is_some_and(|n| n.len() == 1) && def_net_opt.is_some();
    let network_not_external = def_net_opt.is_some_and(|d| {
        matches!(
            d.get("external"),
            None | Some(Value::Null) | Some(Value::Bool(false))
        )
    });
    let expected_net_name = format!("{project}_default");
    let network_name_matches = def_net_opt
        .and_then(|d| d.get("name"))
        .and_then(Value::as_str)
        == Some(expected_net_name.as_str());

    let services_opt = obj_opt
        .and_then(|o| o.get("services"))
        .and_then(Value::as_object);
    let cd_opt = services_opt
        .and_then(|s| s.get("chrono-cd"))
        .and_then(Value::as_object);
    let idp_opt = services_opt
        .and_then(|s| s.get("fake-idp"))
        .and_then(Value::as_object);
    let mongo_opt = services_opt
        .and_then(|s| s.get("mongo"))
        .and_then(Value::as_object);

    let exact_three_services = services_opt.is_some_and(|s| {
        let keys: Vec<&str> = s.keys().map(String::as_str).collect();
        keys == ["chrono-cd", "fake-idp", "mongo"]
    }) && cd_opt.is_some()
        && idp_opt.is_some()
        && mongo_opt.is_some();

    let cd_build_opt = cd_opt
        .and_then(|c| c.get("build"))
        .and_then(Value::as_object);
    let cd_build_context_matches = cd_build_opt
        .and_then(|b| b.get("context"))
        .and_then(Value::as_str)
        == Some(checkout_root);
    let cd_dockerfile_matches = cd_build_opt
        .and_then(|b| b.get("dockerfile"))
        .and_then(Value::as_str)
        == Some("Dockerfile");
    let cd_has_no_prebuilt_image =
        cd_opt.is_some_and(|c| c.get("image").is_none_or(Value::is_null));

    let idp_build_opt = idp_opt
        .and_then(|c| c.get("build"))
        .and_then(Value::as_object);
    let idp_build_context_matches = idp_build_opt
        .and_then(|b| b.get("context"))
        .and_then(Value::as_str)
        == Some(checkout_root);
    let idp_dockerfile_matches = idp_build_opt
        .and_then(|b| b.get("dockerfile"))
        .and_then(Value::as_str)
        == Some("Dockerfile.fake-idp");
    let idp_has_no_prebuilt_image =
        idp_opt.is_some_and(|c| c.get("image").is_none_or(Value::is_null));

    let mongo_has_no_build = mongo_opt.is_some_and(|m| m.get("build").is_none_or(Value::is_null));
    let mongo_image_is_official_tag = mongo_opt
        .and_then(|m| m.get("image"))
        .and_then(Value::as_str)
        .is_some_and(is_valid_official_mongo_image);

    let mut no_network_mode = true;
    let mut no_container_name = true;
    let mut no_privileged_container = true;
    let mut no_service_secrets = true;
    let mut no_service_configs = true;
    let mut volumes_fields_valid = true;
    let mut total_service_volumes = 0usize;
    let mut ports_fields_valid = true;
    let mut total_service_ports = 0usize;
    let mut all_ports_loopback_127_0_0_1 = true;
    let mut all_ports_dynamic_unpublished = true;

    for s_obj in [cd_opt, idp_opt, mongo_opt].into_iter().flatten() {
        if !s_obj.get("network_mode").is_none_or(Value::is_null) {
            no_network_mode = false;
        }
        if !s_obj.get("container_name").is_none_or(Value::is_null) {
            no_container_name = false;
        }
        if !matches!(
            s_obj.get("privileged"),
            None | Some(Value::Null) | Some(Value::Bool(false))
        ) {
            no_privileged_container = false;
        }
        if !s_obj.get("secrets").is_none_or(Value::is_null) {
            no_service_secrets = false;
        }
        if !s_obj.get("configs").is_none_or(Value::is_null) {
            no_service_configs = false;
        }
        match s_obj.get("volumes") {
            None | Some(Value::Null) => {}
            Some(Value::Array(vols)) => {
                total_service_volumes += vols.len();
            }
            Some(_) => {
                volumes_fields_valid = false;
            }
        }
        match s_obj.get("ports") {
            None | Some(Value::Null) => {}
            Some(Value::Array(ports)) => {
                for p in ports {
                    total_service_ports += 1;
                    if p.get("host_ip").and_then(Value::as_str) != Some("127.0.0.1") {
                        all_ports_loopback_127_0_0_1 = false;
                    }
                    if !p.get("published").is_none_or(Value::is_null) {
                        all_ports_dynamic_unpublished = false;
                    }
                }
            }
            Some(_) => {
                ports_fields_valid = false;
            }
        }
    }

    let expected_seed = format!("{checkout_root}/dev");
    let idp_vol0 = idp_opt
        .and_then(|i| i.get("volumes"))
        .and_then(Value::as_array)
        .and_then(|a| a.first());
    let seed_volume_target_is_seed = idp_vol0
        .and_then(|v| v.get("target"))
        .and_then(Value::as_str)
        == Some("/seed");
    let seed_volume_type_is_bind =
        idp_vol0.and_then(|v| v.get("type")).and_then(Value::as_str) == Some("bind");
    let seed_volume_source_matches_dev = idp_vol0
        .and_then(|v| v.get("source"))
        .and_then(Value::as_str)
        == Some(expected_seed.as_str());
    let seed_volume_is_read_only =
        idp_vol0.and_then(|v| v.get("read_only")) == Some(&Value::Bool(true));

    let idp_port0 = idp_opt
        .and_then(|i| i.get("ports"))
        .and_then(Value::as_array)
        .and_then(|a| a.first());
    let cd_port0 = cd_opt
        .and_then(|c| c.get("ports"))
        .and_then(Value::as_array)
        .and_then(|a| a.first());
    let idp_port_target_is_9000 = idp_port0
        .and_then(|p| p.get("target"))
        .and_then(Value::as_i64)
        == Some(9000);
    let cd_port_target_is_8080 = cd_port0
        .and_then(|p| p.get("target"))
        .and_then(Value::as_i64)
        == Some(8080);

    let env_opt = cd_opt
        .and_then(|c| c.get("environment"))
        .and_then(Value::as_object);
    let kube_backend_is_fake = env_opt
        .and_then(|e| e.get("CHRONO_CD_KUBE_BACKEND"))
        .and_then(Value::as_str)
        == Some("fake");
    let atlas_backend_is_fake = env_opt
        .and_then(|e| e.get("CHRONO_CD_ATLAS_BACKEND"))
        .and_then(Value::as_str)
        == Some("fake");
    let nyxid_url_is_fake_idp = env_opt
        .and_then(|e| e.get("NYXID_BASE_URL"))
        .and_then(Value::as_str)
        == Some("http://fake-idp:9000");
    let mongodb_uri_is_local_mongo = env_opt
        .and_then(|e| e.get("CHRONO_CD_MONGODB_URI"))
        .and_then(Value::as_str)
        == Some("mongodb://mongo:27017");

    let admitted = admit_compose_model(&ComposeModelFacts {
        is_top_object,
        no_unexpected_compose_keys,
        project_name_matches,
        top_volumes_empty,
        single_default_network,
        network_not_external,
        network_name_matches,
        exact_three_services,
        cd_build_context_matches,
        cd_dockerfile_matches,
        cd_has_no_prebuilt_image,
        idp_build_context_matches,
        idp_dockerfile_matches,
        idp_has_no_prebuilt_image,
        mongo_has_no_build,
        mongo_image_is_official_tag,
        no_network_mode,
        no_container_name,
        no_privileged_container,
        no_service_secrets,
        no_service_configs,
        volumes_fields_valid,
        total_service_volumes,
        ports_fields_valid,
        total_service_ports,
        all_ports_loopback_127_0_0_1,
        all_ports_dynamic_unpublished,
        seed_volume_target_is_seed,
        seed_volume_type_is_bind,
        seed_volume_source_matches_dev,
        seed_volume_is_read_only,
        idp_port_target_is_9000,
        cd_port_target_is_8080,
        kube_backend_is_fake,
        atlas_backend_is_fake,
        nyxid_url_is_fake_idp,
        mongodb_uri_is_local_mongo,
    });
    if admitted {
        Ok(())
    } else if let Some(bad_key) = unexpected_key {
        Err(format!(
            "Expected the isolated development recipe with fake backends (unexpected Compose key: {bad_key})"
        ))
    } else {
        Err("Expected the isolated development recipe with fake backends".to_owned())
    }
}

// verus-boundary a2adc00fbf8c1be52a93e4c5ac83a2e9dd901f65126082fd016f12bc9079139c mechanical: forwards the expanded Compose model validation result from `check_compose_model` as a boolean verdict.
pub fn validate_compose_model(config: &Value, project: &str, checkout_root: &str) -> bool {
    check_compose_model(config, project, checkout_root).is_ok()
}

// verus-boundary 5e52be85579e68a5d7cdff3d25873dccdc906b5e173afe648a562523b534cae1 Trims trailing newline whitespace from `docker compose port` output and delegates loopback validation to verified_receipts::is_loopback_host_port.
pub fn is_loopback_port_binding(addr: &str) -> bool {
    is_loopback_host_port(addr.trim())
}

// verus-boundary 1c8020e90af5164119ed32d84b44cdfc8c54d5e2e5d383d30c994b838740e460 mechanical: formats a local `docker` failure message with bounded stderr text and the saved `.stderr` evidence path when available.
fn format_tool_failure(summary: &str, stderr_text: &str, err_file: Option<&Path>) -> String {
    let trimmed = stderr_text.trim();
    let snippet: String = trimmed.chars().take(2048).collect();
    match (!snippet.is_empty(), err_file) {
        (true, Some(p)) => format!("{summary}: {snippet} (stderr saved to {})", p.display()),
        (true, None) => format!("{summary}: {snippet}"),
        (false, Some(p)) => format!("{summary} (inspect {})", p.display()),
        (false, None) => summary.to_owned(),
    }
}

// verus-boundary 19bb6c013f68ad9a74fa636b0312ebdb349ea8f6a97ef88b4ccd5027b2e87643 mechanical: polls a short local `docker` or `curl` command with bounded stdout/stderr and persists stderr to `err_file` when provided.
fn run_tool(
    argv: &[String],
    timeout_secs: u64,
    err_file: Option<&Path>,
) -> Result<(i32, String, String), String> {
    let out = run_bounded_process(
        argv,
        None,
        &[],
        Duration::from_secs(timeout_secs),
        8 * 1024 * 1024,
        1024 * 1024,
    )?;
    if let Some(p) = err_file {
        let _ = fs::write(p, &out.stderr);
    }
    let stdout_str = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr_str = String::from_utf8_lossy(&out.stderr).into_owned();
    if out.timed_out {
        return Err(format_tool_failure(
            &format!("Command timed out: {}", argv[0]),
            &stderr_str,
            err_file,
        ));
    }
    Ok((out.exit_code.unwrap_or(1), stdout_str, stderr_str))
}

struct ComposeCleanupGuard {
    docker_bin: String,
    context: String,
    checkout: String,
    project: String,
    config_path: String,
    down_stderr_path: PathBuf,
    active: bool,
}

// verus-boundary b82b2e9f7cc5b56f8a4025b127bfc6b1fe507966043b7ae6ce2a8a7e517d3f4a mechanical: formats an argument vector into a POSIX shell-quoted recovery command string for manual cleanup instructions.
fn format_shell_command(argv: &[String]) -> String {
    argv.iter()
        .map(|arg| {
            if !arg.is_empty()
                && arg.bytes().all(|b| {
                    b.is_ascii_alphanumeric()
                        || matches!(b, b'_' | b'-' | b'.' | b'/' | b':' | b'@' | b'=')
                })
            {
                arg.clone()
            } else {
                format!("'{}'", arg.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

impl ComposeCleanupGuard {
    // verus-boundary 8ccec232ff4d35c4851649507b4c5a09b6c0ecfb49656abf3aaae701ea15f609 mechanical: builds the fixed `docker compose down --volumes --rmi local` argument vector for tearing down the disposable rehearsal project.
    fn down_argv(&self) -> Vec<String> {
        vec![
            self.docker_bin.clone(),
            "--context".to_owned(),
            self.context.clone(),
            "compose".to_owned(),
            "--env-file".to_owned(),
            "/dev/null".to_owned(),
            "--project-directory".to_owned(),
            self.checkout.clone(),
            "-p".to_owned(),
            self.project.clone(),
            "-f".to_owned(),
            self.config_path.clone(),
            "down".to_owned(),
            "--volumes".to_owned(),
            "--rmi".to_owned(),
            "local".to_owned(),
            "--timeout".to_owned(),
            "15".to_owned(),
        ]
    }

    // verus-boundary 0c882c44b632304915ff3d3b2716679607cdb11f6dd2f3fcbc6b3a89b0611b2c mechanical: dispatches `docker compose down` via `run_bounded_cleanup_process` with a 60-second bound even after an earlier `SIGINT`/`SIGTERM`, propagating any teardown failure alongside the manual `docker compose … down` recovery command.
    fn cleanup(&mut self) -> Result<(), String> {
        self.active = false;
        let argv = self.down_argv();
        let manual_cmd = format_shell_command(&argv);
        let out = match run_bounded_cleanup_process(
            &argv,
            None,
            &[],
            Duration::from_secs(60),
            8 * 1024 * 1024,
            1024 * 1024,
        ) {
            Ok(o) => o,
            Err(e) => {
                return Err(format!(
                    "Failed tearing down disposable Compose rehearsal project ({e}). Run manual cleanup: {manual_cmd}"
                ));
            }
        };
        let _ = fs::write(&self.down_stderr_path, &out.stderr);
        let err_txt = String::from_utf8_lossy(&out.stderr).into_owned();
        if out.timed_out {
            let base = format_tool_failure(
                &format!("Cleanup timed out: {}", argv[0]),
                &err_txt,
                Some(&self.down_stderr_path),
            );
            return Err(format!("{base}\nRun manual cleanup: {manual_cmd}"));
        }
        if out.exit_code != Some(0) {
            let base = format_tool_failure(
                "Failed tearing down disposable Compose rehearsal project",
                &err_txt,
                Some(&self.down_stderr_path),
            );
            return Err(format!("{base}\nRun manual cleanup: {manual_cmd}"));
        }
        Ok(())
    }
}

impl Drop for ComposeCleanupGuard {
    // verus-boundary 1db27ba65d47676e2c7f17cece32631b79fe8526fdfd2c9abadbc98fa768f11c mechanical: checks `active` state and runs best-effort `docker compose down` teardown if `execute_rehearsal_with_tools` unwinds before explicit cleanup.
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        if let Err(e) = self.cleanup() {
            eprintln!("rehearse: {e}");
        }
    }
}

// verus-boundary 2503c40c0dda1f3eab6b5ec37d9fc86aa883b1b2016fca9af1b8523f899dc5be mechanical: fetches a short-lived synthetic `dev-user` token from `fake-idp` and sends one loopback HTTP request via `curl --header @-` without placing tokens in `argv`.
fn send_rehearsal_request(
    curl_bin: &str,
    idp_addr: &str,
    api_addr: &str,
    method: &str,
    route: &str,
    output_file: &Path,
    extra_args: &[&str],
) -> Result<String, String> {
    let token_argv = vec![
        curl_bin.to_owned(),
        "-q".to_owned(),
        "--noproxy".to_owned(),
        "*".to_owned(),
        "-fsS".to_owned(),
        "--max-time".to_owned(),
        "10".to_owned(),
        "--data".to_owned(),
        "{\"subject\":\"dev-user\"}".to_owned(),
        format!("http://{idp_addr}/dev/token"),
    ];
    let (t_code, t_body, _) = run_tool(&token_argv, 15, None)?;
    if t_code != 0 {
        return Err("Transport error. Inspect the isolated run before retrying.".to_owned());
    }
    let tok_json: Value = parse_json_strict(&t_body)
        .map_err(|_| "Transport error. Inspect the isolated run before retrying.".to_owned())?;
    let token = tok_json
        .get("token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Transport error. Inspect the isolated run before retrying.".to_owned())?;
    let header_line = format!("X-NyxID-Identity-Token: {token}\n");

    let mut cmd = Command::new(curl_bin);
    cmd.args([
        "-q",
        "--noproxy",
        "*",
        "-sS",
        "--max-time",
        "45",
        "--request",
        method,
        "--header",
        "@-",
        "--header",
        "Content-Type: application/json",
        "--output",
        &output_file.to_string_lossy(),
        "--write-out",
        "%{http_code}",
    ]);
    for a in extra_args {
        cmd.arg(a);
    }
    cmd.arg(format!("http://{api_addr}/api/v1/{route}"));
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|_| "Transport error. Inspect the isolated run before retrying.".to_owned())?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(header_line.as_bytes());
    }
    let out = child
        .wait_with_output()
        .map_err(|_| "Transport error. Inspect the isolated run before retrying.".to_owned())?;
    if !out.status.success() {
        return Err("Transport error. Inspect the isolated run before retrying.".to_owned());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

// verus-boundary 4fdbed0c6160f1c5ac12eeb0e676e51c28c7d69521589126173abf80f4fba4b0 Validates local Unix-socket Docker context via verified_receipts::admit_local_docker_context, Buildx builder, Compose isolation model, readiness via verified_receipts::admit_rehearsal_readiness, pre-write account/not-found checks via verified_receipts::admit_rehearsal_pre_write, optimistic-concurrency exchange via verified_receipts::admit_rehearsal_exchange, and explicit `docker compose down` cleanup.
pub fn execute_rehearsal_with_tools(
    checkout_arg: &Path,
    run_image: Option<&str>,
    docker_bin: &str,
    curl_bin: &str,
) -> Result<(), String> {
    if !checkout_arg.is_dir() {
        return Err("Expected a Chrono CD development checkout".to_owned());
    }
    let checkout = checkout_arg
        .canonicalize()
        .map_err(|_| "Expected a Chrono CD development checkout".to_owned())?;
    let checkout_str = checkout.to_string_lossy().into_owned();

    let no_docker_host = !std::env::var_os("DOCKER_HOST").is_some_and(|v| !v.is_empty());
    let no_buildx_override = !std::env::var_os("BUILDX_BUILDER").is_some_and(|v| !v.is_empty());

    let (ctx_rc, ctx_out, ctx_err) = run_tool(
        &[
            docker_bin.to_owned(),
            "context".to_owned(),
            "show".to_owned(),
        ],
        15,
        None,
    )?;
    let context = ctx_out.trim().to_owned();
    let (insp_rc, insp_out, insp_err) = if !context.is_empty() {
        run_tool(
            &[
                docker_bin.to_owned(),
                "context".to_owned(),
                "inspect".to_owned(),
                context.clone(),
            ],
            15,
            None,
        )?
    } else {
        (1, String::new(), String::new())
    };
    let parsed_ctx = parse_json_strict::<Value>(&insp_out).ok();
    let single_ctx = parsed_ctx
        .as_ref()
        .and_then(Value::as_array)
        .is_some_and(|a| a.len() == 1);
    let unix_host = parsed_ctx
        .as_ref()
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(|item| item["Endpoints"]["docker"]["Host"].as_str())
        .is_some_and(|h| h.starts_with("unix://"));

    if !admit_local_docker_context(
        no_docker_host,
        no_buildx_override,
        ctx_rc == 0,
        !context.is_empty(),
        insp_rc == 0,
        single_ctx,
        unix_host,
    ) {
        if !no_docker_host || !no_buildx_override {
            return Err(
                "Select a local Docker context without endpoint or builder overrides".to_owned(),
            );
        }
        let detail = if !ctx_err.trim().is_empty() {
            &ctx_err
        } else {
            &insp_err
        };
        return Err(format_tool_failure(
            "This rehearsal requires a confirmed local Unix-socket Docker context",
            detail,
            None,
        ));
    }

    let (bx_rc, bx_out, bx_err) = run_tool(
        &[
            docker_bin.to_owned(),
            "--context".to_owned(),
            context.clone(),
            "buildx".to_owned(),
            "inspect".to_owned(),
        ],
        15,
        None,
    )?;
    if bx_rc != 0 || !is_integrated_docker_builder(&bx_out, &context) {
        return Err(format_tool_failure(
            "Expected the selected context's integrated Docker builder",
            &bx_err,
            None,
        ));
    }

    let compose_src = checkout.join("docker-compose.yml");
    let seed_src = checkout.join("dev/idp-seed.json");
    if !compose_src.is_file() || !seed_src.is_file() {
        return Err("Expected a Chrono CD development checkout".to_owned());
    }

    let stage = tempfile::Builder::new()
        .prefix("chrono-rehearse.")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .map_err(|e| format!("Cannot create rehearsal evidence directory: {e}"))?
        .keep();
    let project: String = stage
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .map(|c| {
            if c == '.' {
                '-'
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect();
    let local_yml = stage.join("local.yml");
    fs::write(&local_yml, LOCAL_OVERRIDE_YAML)
        .map_err(|e| format!("Cannot write local Compose override: {e}"))?;
    eprintln!("Rehearsal: {project}, evidence: {}", stage.display());

    let config_path = stage.join("config.json");
    let cfg_err_path = stage.join("compose-config.stderr");
    let (cfg_rc, cfg_json_str, cfg_err) = run_tool(
        &[
            docker_bin.to_owned(),
            "--context".to_owned(),
            context.clone(),
            "compose".to_owned(),
            "--env-file".to_owned(),
            "/dev/null".to_owned(),
            "--project-directory".to_owned(),
            checkout_str.clone(),
            "-p".to_owned(),
            project.clone(),
            "-f".to_owned(),
            compose_src.to_string_lossy().into_owned(),
            "-f".to_owned(),
            local_yml.to_string_lossy().into_owned(),
            "config".to_owned(),
            "--format".to_owned(),
            "json".to_owned(),
        ],
        60,
        Some(&cfg_err_path),
    )?;
    if cfg_rc != 0 {
        return Err(format_tool_failure(
            "Expected the isolated development recipe with fake backends",
            &cfg_err,
            Some(&cfg_err_path),
        ));
    }
    fs::write(&config_path, &cfg_json_str)
        .map_err(|e| format!("Cannot save expanded Compose config: {e}"))?;
    let cfg_val: Value = parse_json_strict(&cfg_json_str)
        .map_err(|_| "Expected the isolated development recipe with fake backends".to_owned())?;
    check_compose_model(&cfg_val, &project, &checkout_str)?;

    println!(
        "Plan checked. Local control plane, simulated Kubernetes and Atlas. No workload pods."
    );
    let Some(image) = run_image else {
        return Ok(());
    };

    let ps_err_path = stage.join("docker-ps.stderr");
    let (ps_rc, existing, ps_err) = run_tool(
        &[
            docker_bin.to_owned(),
            "--context".to_owned(),
            context.clone(),
            "ps".to_owned(),
            "--all".to_owned(),
            "--quiet".to_owned(),
            "--filter".to_owned(),
            format!("label=com.docker.compose.project={project}"),
        ],
        15,
        Some(&ps_err_path),
    )?;
    if ps_rc != 0 {
        return Err(format_tool_failure(
            "Failed checking existing rehearsal containers",
            &ps_err,
            Some(&ps_err_path),
        ));
    }
    if !existing.trim().is_empty() {
        return Err("Project already exists".to_owned());
    }

    let config_path_str = config_path.to_string_lossy().into_owned();
    let mut guard = ComposeCleanupGuard {
        docker_bin: docker_bin.to_owned(),
        context: context.clone(),
        checkout: checkout_str.clone(),
        project: project.clone(),
        config_path: config_path_str.clone(),
        down_stderr_path: stage.join("compose-down.stderr"),
        active: true,
    };

    let rehearsal_res: Result<(Value, Value, Option<String>, usize), String> = (|| {
        let compose_cmd = |step: &str,
                           extra: &[&str],
                           timeout: u64|
         -> Result<(i32, String, String, PathBuf), String> {
            let mut argv = vec![
                docker_bin.to_owned(),
                "--context".to_owned(),
                context.clone(),
                "compose".to_owned(),
                "--env-file".to_owned(),
                "/dev/null".to_owned(),
                "--project-directory".to_owned(),
                checkout_str.clone(),
                "-p".to_owned(),
                project.clone(),
                "-f".to_owned(),
                config_path_str.clone(),
            ];
            for e in extra {
                argv.push((*e).to_owned());
            }
            let err_path = stage.join(format!("{step}.stderr"));
            let (rc, out, err) = run_tool(&argv, timeout, Some(&err_path))?;
            Ok((rc, out, err, err_path))
        };

        let (up_rc, _, up_err, up_err_path) = compose_cmd(
            "compose-up",
            &[
                "up",
                "--build",
                "--detach",
                "--wait",
                "--wait-timeout",
                "120",
            ],
            300,
        )?;
        if up_rc != 0 {
            return Err(format_tool_failure(
                "Failed starting disposable Compose rehearsal project",
                &up_err,
                Some(&up_err_path),
            ));
        }

        let (api_rc, api_raw, api_err, api_err_path) =
            compose_cmd("port-chrono-cd", &["port", "chrono-cd", "8080"], 15)?;
        if api_rc != 0 {
            return Err(format_tool_failure(
                "Failed querying chrono-cd loopback port",
                &api_err,
                Some(&api_err_path),
            ));
        }
        let (idp_rc, idp_raw, idp_err, idp_err_path) =
            compose_cmd("port-fake-idp", &["port", "fake-idp", "9000"], 15)?;
        if idp_rc != 0 {
            return Err(format_tool_failure(
                "Failed querying fake-idp loopback port",
                &idp_err,
                Some(&idp_err_path),
            ));
        }
        let api_addr = api_raw.trim().to_owned();
        let idp_addr = idp_raw.trim().to_owned();
        if !is_loopback_port_binding(&api_addr) || !is_loopback_port_binding(&idp_addr) {
            return Err("Unexpected port binding".to_owned());
        }

        let (jwks_rc, _, _) = run_tool(
            &[
                curl_bin.to_owned(),
                "-q".to_owned(),
                "--noproxy".to_owned(),
                "*".to_owned(),
                "-fsS".to_owned(),
                "--retry".to_owned(),
                "5".to_owned(),
                "--retry-connrefused".to_owned(),
                "--retry-max-time".to_owned(),
                "20".to_owned(),
                "--max-time".to_owned(),
                "4".to_owned(),
                format!("http://{idp_addr}/.well-known/jwks.json"),
            ],
            30,
            None,
        )?;
        let (ready_rc, ready_txt, _) = run_tool(
            &[
                curl_bin.to_owned(),
                "-q".to_owned(),
                "--noproxy".to_owned(),
                "*".to_owned(),
                "-fsS".to_owned(),
                "--retry".to_owned(),
                "5".to_owned(),
                "--retry-connrefused".to_owned(),
                "--retry-max-time".to_owned(),
                "20".to_owned(),
                "--max-time".to_owned(),
                "4".to_owned(),
                format!("http://{api_addr}/readyz"),
            ],
            30,
            None,
        )?;
        let _ = fs::write(stage.join("ready.json"), &ready_txt);
        let ready_status_ok = parse_json_strict::<Value>(&ready_txt)
            .ok()
            .and_then(|v| v.get("status").and_then(Value::as_str).map(|s| s == "ok"))
            .unwrap_or(false);
        if !admit_rehearsal_readiness(jwks_rc == 0, ready_rc == 0, ready_status_ok) {
            return Err("Local API did not report readiness".to_owned());
        }

        let expect_http = |expected: &str,
                           method: &str,
                           route: &str,
                           name: &str,
                           extra: &[&str]|
         -> Result<Value, String> {
            let out_file = stage.join(format!("{name}.json"));
            let status = send_rehearsal_request(
                curl_bin, &idp_addr, &api_addr, method, route, &out_file, extra,
            )?;
            if status != expected {
                return Err(format!(
                    "Unexpected HTTP {status} for {method} {route}. Inspect {name}.json"
                ));
            }
            let body = fs::read_to_string(&out_file)
                .map_err(|_| "Cannot read response JSON".to_owned())?;
            parse_json_strict(&body).map_err(|_| format!("Malformed JSON in {name}.json"))
        };

        let target = "projects/rehearsal/apps/preview";
        let account = expect_http("200", "GET", "account", "account", &[])?;
        let missing = expect_http("404", "GET", target, "missing", &[])?;
        let account_subject_opt = account
            .get("subject")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        let account_subject_nonempty = account_subject_opt.is_some();
        let account_can_deploy = account.get("can_deploy") == Some(&Value::Bool(true));
        let account_not_admin = account.get("is_admin") == Some(&Value::Bool(false));
        let missing_is_app_not_found =
            missing.get("error").and_then(Value::as_str) == Some("app_not_found");
        if !admit_rehearsal_pre_write(
            account_can_deploy,
            account_not_admin,
            account_subject_nonempty,
            missing_is_app_not_found,
        ) {
            return Err(
                "Rehearsal optimistic-concurrency exchange failed contract verification".to_owned(),
            );
        }

        let create_path = stage.join("create.json");
        fs::write(
            &create_path,
            json!({
                "services": {
                    "web": {
                        "image": image,
                        "port": 8080,
                        "routes": ["/"]
                    }
                }
            })
            .to_string(),
        )
        .map_err(|e| format!("Cannot write create payload: {e}"))?;
        let create_arg = format!("@{}", create_path.display());
        let created = expect_http(
            "201",
            "PUT",
            target,
            "created",
            &["--header", "If-Match: 0", "--data-binary", &create_arg],
        )?;

        let patch_body = "{\"services\":{\"web\":{\"health_path\":\"/healthz\"}}}";
        let updated = expect_http(
            "200",
            "PATCH",
            target,
            "updated",
            &["--header", "If-Match: 1", "--data-binary", patch_body],
        )?;
        let stale = expect_http(
            "409",
            "PATCH",
            target,
            "stale",
            &["--header", "If-Match: 1", "--data-binary", patch_body],
        )?;
        let status_val = expect_http("200", "GET", &format!("{target}/status"), "status", &[])?;
        let final_val = expect_http("200", "GET", target, "final", &[])?;

        let expected_digest = image.split_once('@').map_or("", |(_, d)| d);
        let web = &final_val["spec"]["services"]["web"];
        let phase_opt = status_val
            .get("phase")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let pods_opt = status_val["services"]["web"]["pods"].as_array();

        let created_owner_matches = account_subject_opt.is_some()
            && created.get("owner").and_then(Value::as_str) == account_subject_opt;
        let final_owner_matches = account_subject_opt.is_some()
            && final_val.get("owner").and_then(Value::as_str) == account_subject_opt;
        let ex_facts = RehearsalExchangeFacts {
            account_can_deploy,
            account_not_admin,
            account_subject_nonempty,
            missing_is_app_not_found,
            created_gen_is_1: created.get("generation").and_then(Value::as_i64) == Some(1),
            created_owner_matches_account_subject: created_owner_matches,
            created_project_matches: created.get("project").and_then(Value::as_str)
                == Some("rehearsal"),
            created_name_matches: created.get("name").and_then(Value::as_str) == Some("preview"),
            updated_gen_is_2: updated.get("generation").and_then(Value::as_i64) == Some(2),
            stale_is_stale_generation: stale.get("error").and_then(Value::as_str)
                == Some("stale_generation"),
            final_gen_is_2: final_val.get("generation").and_then(Value::as_i64) == Some(2),
            final_owner_matches_account_subject: final_owner_matches,
            final_project_matches: final_val.get("project").and_then(Value::as_str)
                == Some("rehearsal"),
            final_name_matches: final_val.get("name").and_then(Value::as_str) == Some("preview"),
            final_image_matches: web.get("image").and_then(Value::as_str) == Some(image),
            final_digest_matches: web.get("image_digest").and_then(Value::as_str)
                == Some(expected_digest),
            final_health_path_matches: web.get("health_path").and_then(Value::as_str)
                == Some("/healthz"),
            final_routes_match: web.get("routes") == Some(&json!(["/"])),
            final_port_is_8080: web.get("port").and_then(Value::as_i64) == Some(8080),
            status_has_phase: phase_opt.is_some(),
            status_has_pods_array: pods_opt.is_some(),
        };

        if !admit_rehearsal_exchange(&ex_facts) {
            return Err(
                "Rehearsal optimistic-concurrency exchange failed contract verification".to_owned(),
            );
        }
        Ok((stale, final_val, phase_opt, pods_opt.map_or(0, Vec::len)))
    })();

    let cleanup_res = guard.cleanup();
    let (stale, final_val, phase_opt, pods_count) = match (rehearsal_res, cleanup_res) {
        (Ok(vals), Ok(())) => vals,
        (Ok(_), Err(clean_err)) => return Err(clean_err),
        (Err(step_err), Ok(())) => return Err(step_err),
        (Err(step_err), Err(clean_err)) => {
            return Err(format!("{step_err}\nCleanup also failed: {clean_err}"));
        }
    };

    let summary = json!({
        "simulation": true,
        "rejected": stale["error"],
        "generation": final_val["generation"],
        "phase": phase_opt.as_deref().unwrap_or(""),
        "pods": pods_count,
    });
    println!(
        "{}",
        serde_json::to_string(&summary).unwrap_or_else(|_| "{}".to_owned())
    );
    Ok(())
}

// verus-boundary c887e9a264cbd7643976ca795d96c87202db045d0992c6917ce0b6ad45155d06 mechanical: CLI entrypoint for `openchrono rehearse`, mapping usage/validation/cleanup failures to exit 2.
pub fn cli_main(args: &[String]) -> ExitCode {
    let parsed = match parse_rehearse_args(args) {
        Ok(RehearseMode::Help) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(m) => m,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::from(2);
        }
    };
    let res = match parsed {
        RehearseMode::Help => Ok(()),
        RehearseMode::Plan { checkout } => {
            execute_rehearsal_with_tools(&checkout, None, "docker", "curl")
        }
        RehearseMode::Run { checkout, image } => {
            execute_rehearsal_with_tools(&checkout, Some(&image), "docker", "curl")
        }
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("{msg}");
            ExitCode::from(2)
        }
    }
}
