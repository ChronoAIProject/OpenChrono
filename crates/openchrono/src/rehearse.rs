//! Local disposable `chrono-cd` Compose rehearsal (`openchrono rehearse`).
//!
//! Exercises a trusted Chrono CD development checkout in a disposable Docker Compose
//! project bound strictly to loopback dynamic ports and simulated Kubernetes/Atlas backends.

use crate::json_strict::parse_json_strict;
use crate::process_runner::run_bounded_process;
use crate::verified_receipts::is_valid_ghcr_digest_image;
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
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

// verus-boundary 9d3a53d99b560cb7658afaa8e9704e27ad2a6a47045da0e3a95f1a3b59e14a05 mechanical: checks `docker buildx inspect` text to confirm a single integrated `docker` driver bound to the active local Docker context.
pub fn is_integrated_docker_builder(inspect_text: &str, expected_context: &str) -> bool {
    let mut integrated = false;
    let mut nodes = 0usize;
    let mut mismatch = false;
    for line in inspect_text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 2 && cols[0] == "Driver:" && cols[1] == "docker" {
            integrated = true;
        }
        if cols.len() >= 2 && cols[0] == "Endpoint:" {
            nodes += 1;
            if cols[1] != expected_context {
                mismatch = true;
            }
        }
    }
    integrated && nodes == 1 && !mismatch
}

// verus-boundary 6576608347ce36382b7e43f28ff8be27c10b61d842d867d1ac108c0b20ea793e mechanical: validates the expanded Docker Compose JSON model for isolated loopback ports, read-only seed bind mount, and fake Kubernetes/Atlas backends.
pub fn validate_compose_model(config: &Value, project: &str, checkout_root: &str) -> bool {
    let Some(obj) = config.as_object() else {
        return false;
    };
    if obj.get("name").and_then(Value::as_str) != Some(project) {
        return false;
    }
    let volumes_empty = match obj.get("volumes") {
        None | Some(Value::Null) => true,
        Some(Value::Object(m)) => m.is_empty(),
        Some(_) => false,
    };
    if !volumes_empty {
        return false;
    }
    let Some(networks) = obj.get("networks").and_then(Value::as_object) else {
        return false;
    };
    if networks.len() != 1 {
        return false;
    }
    let Some(def_net) = networks.get("default").and_then(Value::as_object) else {
        return false;
    };
    if def_net.get("external") == Some(&Value::Bool(true))
        || def_net.get("name").and_then(Value::as_str) != Some(&format!("{project}_default"))
    {
        return false;
    }

    let Some(services) = obj.get("services").and_then(Value::as_object) else {
        return false;
    };
    let svc_keys: Vec<&str> = services.keys().map(String::as_str).collect();
    if svc_keys != ["chrono-cd", "fake-idp", "mongo"] {
        return false;
    }

    let cd = &services["chrono-cd"];
    let idp = &services["fake-idp"];
    let mongo = &services["mongo"];

    let cd_build_ok = cd["build"]["context"].as_str() == Some(checkout_root)
        && cd["build"]["dockerfile"].as_str() == Some("Dockerfile")
        && cd.get("image").is_none_or(Value::is_null);
    let idp_build_ok = idp["build"]["context"].as_str() == Some(checkout_root)
        && idp["build"]["dockerfile"].as_str() == Some("Dockerfile.fake-idp")
        && idp.get("image").is_none_or(Value::is_null);
    let mongo_ok = mongo.get("build").is_none_or(Value::is_null)
        && mongo["image"]
            .as_str()
            .is_some_and(|img| img.starts_with("mongo:"));
    if !cd_build_ok || !idp_build_ok || !mongo_ok {
        return false;
    }

    let mut total_volumes = 0usize;
    let mut total_ports = 0usize;
    for svc in [cd, idp, mongo] {
        let Some(s_obj) = svc.as_object() else {
            return false;
        };
        if !s_obj.get("network_mode").is_none_or(Value::is_null)
            || !s_obj.get("container_name").is_none_or(Value::is_null)
            || s_obj.get("privileged") == Some(&Value::Bool(true))
            || !s_obj.get("secrets").is_none_or(Value::is_null)
            || !s_obj.get("configs").is_none_or(Value::is_null)
        {
            return false;
        }
        if let Some(vols) = s_obj.get("volumes").and_then(Value::as_array) {
            total_volumes += vols.len();
        }
        if let Some(ports) = s_obj.get("ports").and_then(Value::as_array) {
            for p in ports {
                total_ports += 1;
                if p.get("host_ip").and_then(Value::as_str) != Some("127.0.0.1")
                    || !p.get("published").is_none_or(Value::is_null)
                {
                    return false;
                }
            }
        }
    }
    if total_volumes != 1 || total_ports != 2 {
        return false;
    }

    let expected_seed = format!("{checkout_root}/dev");
    let idp_vol = &idp["volumes"][0];
    let vol_ok = idp_vol.get("target").and_then(Value::as_str) == Some("/seed")
        && idp_vol.get("type").and_then(Value::as_str) == Some("bind")
        && idp_vol.get("source").and_then(Value::as_str) == Some(expected_seed.as_str())
        && idp_vol.get("read_only") == Some(&Value::Bool(true));
    let ports_ok = idp["ports"][0].get("target").and_then(Value::as_i64) == Some(9000)
        && cd["ports"][0].get("target").and_then(Value::as_i64) == Some(8080);

    let env_obj = &cd["environment"];
    let env_ok = env_obj
        .get("CHRONO_CD_KUBE_BACKEND")
        .and_then(Value::as_str)
        == Some("fake")
        && env_obj
            .get("CHRONO_CD_ATLAS_BACKEND")
            .and_then(Value::as_str)
            == Some("fake")
        && env_obj.get("NYXID_BASE_URL").and_then(Value::as_str) == Some("http://fake-idp:9000")
        && env_obj.get("CHRONO_CD_MONGODB_URI").and_then(Value::as_str)
            == Some("mongodb://mongo:27017");

    vol_ok && ports_ok && env_ok
}

// verus-boundary fd71b767f309779eb472b77ecf39bbeea301a373df8859ef8c440abe07f10cfd mechanical: checks `127.0.0.1:<port>` loopback socket bindings returned by `docker compose port`.
pub fn is_loopback_port_binding(addr: &str) -> bool {
    let Some(port_str) = addr.trim().strip_prefix("127.0.0.1:") else {
        return false;
    };
    !port_str.is_empty() && port_str.bytes().all(|b| b.is_ascii_digit())
}

// verus-boundary 408e70441ff58c96301c559e8e2bb128032ef328d6588036d42074fd696b0d4b mechanical: polls a short local `docker` or `curl` command with bounded stdout/stderr.
fn run_tool(argv: &[String], timeout_secs: u64) -> Result<(i32, String), String> {
    let out = run_bounded_process(
        argv,
        None,
        &[],
        Duration::from_secs(timeout_secs),
        8 * 1024 * 1024,
        1024 * 1024,
    )?;
    if out.timed_out {
        return Err(format!("Command timed out: {}", argv[0]));
    }
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    Ok((out.exit_code.unwrap_or(1), text))
}

struct ComposeCleanupGuard {
    context: String,
    checkout: String,
    project: String,
    config_path: String,
    active: bool,
}

impl Drop for ComposeCleanupGuard {
    // verus-boundary 7534b438ed32dceceba2a40b32d719e0943b7e52e60101802442038f5baac772 mechanical: checks `active` state and spawns `docker compose down` and `docker image rm` to tear down the disposable Compose project on scope exit.
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let _ = Command::new("docker")
            .args([
                "--context",
                &self.context,
                "compose",
                "--env-file",
                "/dev/null",
                "--project-directory",
                &self.checkout,
                "-p",
                &self.project,
                "-f",
                &self.config_path,
                "down",
                "--volumes",
                "--rmi",
                "local",
                "--timeout",
                "15",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .status();
    }
}

// verus-boundary bc54f4bbaf39d0cd5b1e942082e835a867f19f5ba23b9bcac7f207b12cd1a6bf mechanical: fetches a short-lived synthetic `dev-user` token from `fake-idp` and sends one loopback HTTP request via `curl --header @-` without placing tokens in `argv`.
fn send_rehearsal_request(
    idp_addr: &str,
    api_addr: &str,
    method: &str,
    route: &str,
    output_file: &Path,
    extra_args: &[&str],
) -> Result<String, String> {
    let token_argv = vec![
        "curl".to_owned(),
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
    let (t_code, t_body) = run_tool(&token_argv, 15)?;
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

    let mut cmd = Command::new("curl");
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

// verus-boundary f380ead93c0b28ec5139776f12854b7e04a8c37032c70a22d5256d5305536212 mechanical: validates Docker context, Buildx builder, Compose configuration and (for `--run`) executes the full `If-Match` optimistic-concurrency rehearsal.
fn execute_rehearsal(checkout_arg: &Path, run_image: Option<&str>) -> Result<(), String> {
    if !checkout_arg.is_dir() {
        return Err("Expected a Chrono CD development checkout".to_owned());
    }
    let checkout = checkout_arg
        .canonicalize()
        .map_err(|_| "Expected a Chrono CD development checkout".to_owned())?;
    let checkout_str = checkout.to_string_lossy().into_owned();

    if std::env::var_os("DOCKER_HOST").is_some_and(|v| !v.is_empty())
        || std::env::var_os("BUILDX_BUILDER").is_some_and(|v| !v.is_empty())
    {
        return Err(
            "Select a local Docker context without endpoint or builder overrides".to_owned(),
        );
    }

    let (ctx_rc, ctx_out) = run_tool(
        &["docker".to_owned(), "context".to_owned(), "show".to_owned()],
        15,
    )?;
    let context = ctx_out.trim().to_owned();
    if ctx_rc != 0 || context.is_empty() {
        return Err(
            "This rehearsal requires a confirmed local Unix-socket Docker context".to_owned(),
        );
    }
    let (insp_rc, insp_out) = run_tool(
        &[
            "docker".to_owned(),
            "context".to_owned(),
            "inspect".to_owned(),
            context.clone(),
        ],
        15,
    )?;
    let unix_ok = insp_rc == 0
        && parse_json_strict::<Value>(&insp_out)
            .ok()
            .and_then(|v| {
                let arr = v.as_array()?;
                if arr.len() != 1 {
                    return None;
                }
                arr[0]["Endpoints"]["docker"]["Host"]
                    .as_str()
                    .map(|h| h.starts_with("unix://"))
            })
            .unwrap_or(false);
    if !unix_ok {
        return Err(
            "This rehearsal requires a confirmed local Unix-socket Docker context".to_owned(),
        );
    }

    let (bx_rc, bx_out) = run_tool(
        &[
            "docker".to_owned(),
            "--context".to_owned(),
            context.clone(),
            "buildx".to_owned(),
            "inspect".to_owned(),
        ],
        15,
    )?;
    if bx_rc != 0 || !is_integrated_docker_builder(&bx_out, &context) {
        return Err("Expected the selected context's integrated Docker builder".to_owned());
    }

    let compose_src = checkout.join("docker-compose.yml");
    let seed_src = checkout.join("dev/idp-seed.json");
    if !compose_src.is_file() || !seed_src.is_file() {
        return Err("Expected a Chrono CD development checkout".to_owned());
    }

    let stage = tempfile::Builder::new()
        .prefix("chrono-rehearse.")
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
    let (cfg_rc, cfg_json_str) = run_tool(
        &[
            "docker".to_owned(),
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
    )?;
    if cfg_rc != 0 {
        return Err("Expected the isolated development recipe with fake backends".to_owned());
    }
    fs::write(&config_path, &cfg_json_str)
        .map_err(|e| format!("Cannot save expanded Compose config: {e}"))?;
    let cfg_val: Value = parse_json_strict(&cfg_json_str)
        .map_err(|_| "Expected the isolated development recipe with fake backends".to_owned())?;
    if !validate_compose_model(&cfg_val, &project, &checkout_str) {
        return Err("Expected the isolated development recipe with fake backends".to_owned());
    }

    println!(
        "Plan checked. Local control plane, simulated Kubernetes and Atlas. No workload pods."
    );
    let Some(image) = run_image else {
        return Ok(());
    };

    let (_, existing) = run_tool(
        &[
            "docker".to_owned(),
            "--context".to_owned(),
            context.clone(),
            "ps".to_owned(),
            "--all".to_owned(),
            "--quiet".to_owned(),
            "--filter".to_owned(),
            format!("label=com.docker.compose.project={project}"),
        ],
        15,
    )?;
    if !existing.trim().is_empty() {
        return Err("Project already exists".to_owned());
    }

    let config_path_str = config_path.to_string_lossy().into_owned();
    let mut guard = ComposeCleanupGuard {
        context: context.clone(),
        checkout: checkout_str.clone(),
        project: project.clone(),
        config_path: config_path_str.clone(),
        active: true,
    };

    let compose_cmd = |extra: &[&str], timeout: u64| -> Result<(i32, String), String> {
        let mut argv = vec![
            "docker".to_owned(),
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
        run_tool(&argv, timeout)
    };

    let (up_rc, _) = compose_cmd(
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
        return Err("Failed starting disposable Compose rehearsal project".to_owned());
    }

    let (_, api_raw) = compose_cmd(&["port", "chrono-cd", "8080"], 15)?;
    let (_, idp_raw) = compose_cmd(&["port", "fake-idp", "9000"], 15)?;
    let api_addr = api_raw.trim().to_owned();
    let idp_addr = idp_raw.trim().to_owned();
    if !is_loopback_port_binding(&api_addr) || !is_loopback_port_binding(&idp_addr) {
        return Err("Unexpected port binding".to_owned());
    }

    let (jwks_rc, _) = run_tool(
        &[
            "curl".to_owned(),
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
    )?;
    let (ready_rc, ready_txt) = run_tool(
        &[
            "curl".to_owned(),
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
    )?;
    let _ = fs::write(stage.join("ready.json"), &ready_txt);
    let ready_ok = jwks_rc == 0
        && ready_rc == 0
        && parse_json_strict::<Value>(&ready_txt)
            .ok()
            .and_then(|v| v.get("status").and_then(Value::as_str).map(|s| s == "ok"))
            .unwrap_or(false);
    if !ready_ok {
        return Err("Local API did not report readiness".to_owned());
    }

    let expect_http = |expected: &str,
                       method: &str,
                       route: &str,
                       name: &str,
                       extra: &[&str]|
     -> Result<Value, String> {
        let out_file = stage.join(format!("{name}.json"));
        let status = send_rehearsal_request(&idp_addr, &api_addr, method, route, &out_file, extra)?;
        if status != expected {
            return Err(format!(
                "Unexpected HTTP {status} for {method} {route}. Inspect {name}.json"
            ));
        }
        let body =
            fs::read_to_string(&out_file).map_err(|_| "Cannot read response JSON".to_owned())?;
        parse_json_strict(&body).map_err(|_| format!("Malformed JSON in {name}.json"))
    };

    let target = "projects/rehearsal/apps/preview";
    let account = expect_http("200", "GET", "account", "account", &[])?;
    if account.get("can_deploy") != Some(&Value::Bool(true))
        || account.get("is_admin") != Some(&Value::Bool(false))
    {
        return Err("Unexpected synthetic rehearsal account permissions".to_owned());
    }

    let missing = expect_http("404", "GET", target, "missing", &[])?;
    if missing.get("error").and_then(Value::as_str) != Some("app_not_found") {
        return Err("Expected 404 app_not_found before initial create".to_owned());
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
    if created.get("generation").and_then(Value::as_i64) != Some(1)
        || created.get("project").and_then(Value::as_str) != Some("rehearsal")
        || created.get("name").and_then(Value::as_str) != Some("preview")
    {
        return Err("Unexpected generation 1 create response".to_owned());
    }

    let patch_body = "{\"services\":{\"web\":{\"health_path\":\"/healthz\"}}}";
    let updated = expect_http(
        "200",
        "PATCH",
        target,
        "updated",
        &["--header", "If-Match: 1", "--data-binary", patch_body],
    )?;
    if updated.get("generation").and_then(Value::as_i64) != Some(2) {
        return Err("Unexpected generation 2 update response".to_owned());
    }

    let stale = expect_http(
        "409",
        "PATCH",
        target,
        "stale",
        &["--header", "If-Match: 1", "--data-binary", patch_body],
    )?;
    if stale.get("error").and_then(Value::as_str) != Some("stale_generation") {
        return Err("Expected stale_generation refusal on duplicate If-Match: 1".to_owned());
    }

    let status_val = expect_http("200", "GET", &format!("{target}/status"), "status", &[])?;
    let final_val = expect_http("200", "GET", target, "final", &[])?;

    let expected_digest = image.split_once('@').map_or("", |(_, d)| d);
    let web = &final_val["spec"]["services"]["web"];
    let final_ok = final_val.get("generation").and_then(Value::as_i64) == Some(2)
        && final_val.get("owner") == created.get("owner")
        && final_val.get("project").and_then(Value::as_str) == Some("rehearsal")
        && final_val.get("name").and_then(Value::as_str) == Some("preview")
        && web.get("image").and_then(Value::as_str) == Some(image)
        && web.get("image_digest").and_then(Value::as_str) == Some(expected_digest)
        && web.get("health_path").and_then(Value::as_str) == Some("/healthz")
        && web.get("routes") == Some(&json!(["/"]))
        && web.get("port").and_then(Value::as_i64) == Some(8080);
    if !final_ok {
        return Err("Final app state did not preserve generation 2 spec and digest".to_owned());
    }

    let phase = status_val
        .get("phase")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Missing status phase".to_owned())?;
    let pods_len = status_val["services"]["web"]["pods"]
        .as_array()
        .ok_or_else(|| "Missing status pods array".to_owned())?
        .len();

    let summary = json!({
        "simulation": true,
        "rejected": stale["error"],
        "generation": final_val["generation"],
        "phase": phase,
        "pods": pods_len,
    });
    println!(
        "{}",
        serde_json::to_string(&summary).unwrap_or_else(|_| "{}".to_owned())
    );
    guard.active = true;
    Ok(())
}

// verus-boundary 435067ae0718403d41b8a9850871d762629b13ed2bd03c2d11f194371e7d73f0 mechanical: CLI entrypoint for `openchrono rehearse`, mapping usage/validation failures to exit 2.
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
        RehearseMode::Plan { checkout } => execute_rehearsal(&checkout, None),
        RehearseMode::Run { checkout, image } => execute_rehearsal(&checkout, Some(&image)),
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("{msg}");
            ExitCode::from(2)
        }
    }
}
