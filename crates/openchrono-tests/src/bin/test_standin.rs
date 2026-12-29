//! Rust test stand-in binary replacing shell-script test fixtures across `openchrono-tests` (#56).
//!
//! Can be invoked directly via `--standin-*` CLI flags or copied to a target executable path
//! (`nyxid`, `verus`, `docker`, `curl`, `git`, `gh`, `chrono-harness`, `verify`) with an optional
//! `<executable>.standin.json` sidecar configuration. Without flags or a sidecar file, exits `0`.

use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::thread;
use std::time::Duration;

fn write_zero_bytes(mut sink: impl Write, total: usize) {
    let chunk = [0u8; 65536];
    let mut remaining = total;
    while remaining > 0 {
        let step = remaining.min(chunk.len());
        if sink.write_all(&chunk[..step]).is_err() {
            break;
        }
        remaining -= step;
    }
    let _ = sink.flush();
}

fn read_trimmed_if_exists(path: &Path) -> String {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_owned())
        .unwrap_or_default()
}

fn run_direct_mode(flag: &str, rest: &[String]) -> ExitCode {
    match flag {
        "--standin-print" => {
            if let Some(txt) = rest.first() {
                let _ = io::stdout().write_all(txt.as_bytes());
                let _ = io::stdout().flush();
            }
            ExitCode::SUCCESS
        }
        "--standin-zeros-stdout" => {
            let n: usize = rest.first().and_then(|s| s.parse().ok()).unwrap_or(0);
            write_zero_bytes(io::stdout().lock(), n);
            ExitCode::SUCCESS
        }
        "--standin-zeros-stderr" => {
            let n: usize = rest.first().and_then(|s| s.parse().ok()).unwrap_or(0);
            write_zero_bytes(io::stderr().lock(), n);
            ExitCode::SUCCESS
        }
        "--standin-sleep-ms" => {
            let ms: u64 = rest.first().and_then(|s| s.parse().ok()).unwrap_or(0);
            thread::sleep(Duration::from_millis(ms));
            ExitCode::SUCCESS
        }
        "--standin-spawn-hold-stdout" => {
            let Some(pid_file) = rest.first() else {
                return ExitCode::from(2);
            };
            let secs: u64 = rest.get(1).and_then(|s| s.parse().ok()).unwrap_or(60);
            let exe = std::env::current_exe().expect("current_exe");
            let mut child = Command::new(exe)
                .args(["--standin-sleep-ms", &(secs * 1000).to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit())
                .spawn()
                .expect("spawn sleep child");
            fs::write(pid_file, format!("{}\n", child.id())).expect("write child pid");
            let _ = child.wait();
            ExitCode::SUCCESS
        }
        "--standin-spawn-bg-and-print" => {
            let Some(pid_file) = rest.first() else {
                return ExitCode::from(2);
            };
            let secs: u64 = rest.get(1).and_then(|s| s.parse().ok()).unwrap_or(10);
            let line = rest.get(2).map_or("", String::as_str);
            let exe = std::env::current_exe().expect("current_exe");
            let child = Command::new(exe)
                .args(["--standin-sleep-ms", &(secs * 1000).to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit())
                .spawn()
                .expect("spawn background sleep child");
            fs::write(pid_file, format!("{}\n", child.id())).expect("write bg child pid");
            println!("{line}");
            let _ = io::stdout().flush();
            std::mem::forget(child);
            ExitCode::SUCCESS
        }
        "--standin-mutant-signal-helper" => {
            let Some(pid_file) = rest.first() else {
                return ExitCode::from(2);
            };
            let unmutated = fs::read_to_string("crates/adapter/src/lib.rs")
                .is_ok_and(|s| s.contains("store.write_balance(account, remaining)"));
            if unmutated {
                println!("test persists_verified_remainder ... ok");
                return ExitCode::SUCCESS;
            }
            let exe = std::env::current_exe().expect("current_exe");
            let mut child = Command::new(exe)
                .args(["--standin-sleep-ms", "60000"])
                .stdin(Stdio::null())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit())
                .spawn()
                .expect("spawn mutant endless child");
            fs::write(pid_file, format!("{}\n", child.id())).expect("write mutant child pid");
            let _ = child.wait();
            ExitCode::SUCCESS
        }
        _ => ExitCode::from(2),
    }
}

fn run_nyxid_logs_stub(args: &[String]) -> ExitCode {
    match args.first().map(String::as_str) {
        Some("whoami") => {
            print!(
                r#"{{"id":"sample-subject","credential_type":"agent_key","agent_key_id":"key","scopes":["proxy"],"allow_all_services":false,"status":"active","allowed_service_ids":["connection-a"]}}"#
            );
            ExitCode::SUCCESS
        }
        Some("service") => {
            print!(
                r#"{{"keys":[{{"id":"connection-a","catalog_service_slug":"chrono-cd","catalog_service_id":"chrono-catalog","service_type":"http","is_active":true,"credential_missing":false,"connected":true,"status":"active","credential_source":{{"type":"personal"}}}}]}}"#
            );
            ExitCode::SUCCESS
        }
        Some("proxy") => {
            if args
                .get(3)
                .is_some_and(|ep| ep.starts_with("api/v1/account"))
            {
                print!(
                    r#"{{"status":200,"body":{{"subject":"sample-subject","owner_type":"person","namespace":"test-ns"}}}}"#
                );
            } else {
                print!(
                    r#"{{"status":200,"body":{{"app_id":"catalog-id","name":"catalog","project":"sample","owner":"sample-subject","namespace":"test-ns"}}}}"#
                );
            }
            ExitCode::SUCCESS
        }
        _ => ExitCode::SUCCESS,
    }
}

fn find_verus_args(args: &[String]) -> (String, String) {
    let mut out = String::new();
    let mut src = String::new();
    let mut prev = "";
    for arg in args {
        if prev == "-o" {
            out.clone_from(arg);
        } else if arg.ends_with(".rs") {
            src.clone_from(arg);
        }
        prev = arg.as_str();
    }
    (out, src)
}

fn run_gates_fake_verus(args: &[String]) -> ExitCode {
    let (_, src) = find_verus_args(args);
    let content = fs::read_to_string(&src).unwrap_or_default();
    if content.contains("TIMEOUT_CTRL") {
        thread::sleep(Duration::from_secs(10));
        return ExitCode::from(1);
    }
    if content.contains("SYNTAX_ERR") {
        eprintln!("error: expected `;`");
        return ExitCode::from(1);
    }
    if content.contains("VACUOUS_OK") {
        println!(r#"{{"verification-results":{{"verified":1,"errors":0}}}}"#);
        return ExitCode::SUCCESS;
    }
    if content.contains("UNRELATED_FN_ERR") {
        eprintln!("error: postcondition not satisfied");
        eprintln!("  --> {src}:1:1");
        println!(r#"{{"verification-results":{{"verified":0,"errors":1}}}}"#);
        return ExitCode::from(1);
    }
    eprintln!("error: postcondition not satisfied");
    eprintln!("  --> {src}:11:5");
    println!(r#"{{"verification-results":{{"verified":0,"errors":1}}}}"#);
    ExitCode::from(1)
}

fn run_verus_all_stub(args: &[String]) -> ExitCode {
    if args.first().map(String::as_str) == Some("--version") {
        println!("Verus 0.2026.12.06.d8ac11a");
        return ExitCode::SUCCESS;
    }
    let (out, src) = find_verus_args(args);
    if !out.is_empty() {
        let _ = fs::write(&out, b"rlib");
        let _ = fs::write(format!("{out}.d"), b"dep");
    }
    if src.ends_with("policy/src/lib.rs") {
        eprintln!("error: postcondition not satisfied in reserve_units");
        println!(
            r#"{{"verus":{{"version":"0.2026.12.06.d8ac11a","commit":"d8ac11accc6e2977d3f2b528d81cca437b47f18f"}},"verification-results":{{"success":false,"errors":1,"verified":0,"is-verifying-entire-crate":true,"encountered-error":false,"encountered-vir-error":false}}}}"#
        );
        ExitCode::from(1)
    } else {
        println!(
            r#"{{"verus":{{"version":"0.2026.12.06.d8ac11a","commit":"d8ac11accc6e2977d3f2b528d81cca437b47f18f"}},"verification-results":{{"success":true,"errors":0,"verified":3,"is-verifying-entire-crate":true,"encountered-error":false,"encountered-vir-error":false}}}}"#
        );
        ExitCode::SUCCESS
    }
}

fn run_rehearse_docker(cfg: &Value, args: &[String]) -> ExitCode {
    let cd_root = cfg["cd_root"].as_str().unwrap_or("");
    let state_dir_opt = cfg["state_dir"].as_str().map(PathBuf::from);
    let mode = state_dir_opt
        .as_deref()
        .map(|d| read_trimmed_if_exists(&d.join("docker_mode")))
        .unwrap_or_default();

    let a0 = args.first().map_or("", String::as_str);
    let a1 = args.get(1).map_or("", String::as_str);
    let a2 = args.get(2).map_or("", String::as_str);
    let a3 = args.get(3).map_or("", String::as_str);

    if a0 == "context" && a1 == "show" {
        return match mode.as_str() {
            "ctx_show_fail" => {
                println!("desktop-linux");
                ExitCode::from(1)
            }
            "ctx_empty" => {
                println!();
                ExitCode::SUCCESS
            }
            _ => {
                println!("desktop-linux");
                ExitCode::SUCCESS
            }
        };
    }
    if a0 == "context" && a1 == "inspect" {
        return match mode.as_str() {
            "inspect_fail" => {
                println!(
                    r#"[{{"Endpoints":{{"docker":{{"Host":"unix:///var/run/docker.sock"}}}}}}]"#
                );
                ExitCode::from(1)
            }
            "two_contexts" => {
                println!(
                    r#"[{{"Endpoints":{{"docker":{{"Host":"unix:///var/run/docker.sock"}}}}}},{{"Endpoints":{{"docker":{{"Host":"unix:///var/run/docker.sock"}}}}}}]"#
                );
                ExitCode::SUCCESS
            }
            "tcp_host" => {
                println!(r#"[{{"Endpoints":{{"docker":{{"Host":"tcp://198.51.100.10:2376"}}}}}}]"#);
                ExitCode::SUCCESS
            }
            _ => {
                println!(
                    r#"[{{"Endpoints":{{"docker":{{"Host":"unix:///var/run/docker.sock"}}}}}}]"#
                );
                ExitCode::SUCCESS
            }
        };
    }
    if a2 == "buildx" && a3 == "inspect" {
        print!("Name: default\nDriver: docker\nNodes:\nEndpoint: desktop-linux\n");
        return ExitCode::SUCCESS;
    }
    if a2 == "ps" {
        return ExitCode::SUCCESS;
    }
    if a2 == "compose" {
        let mut proj = String::new();
        let mut sub = "";
        let mut prev = "";
        for a in args {
            if prev == "-p" {
                proj.clone_from(a);
            }
            if matches!(a.as_str(), "config" | "up" | "port" | "down") {
                sub = a.as_str();
            }
            prev = a.as_str();
        }
        return match sub {
            "config" => {
                let mongo_img = if mode == "mongo_registry_slash" {
                    "mongo:5000/example/other:1"
                } else {
                    "mongo:7"
                };
                let mut model = json!({
                    "name": proj,
                    "networks": {
                        "default": {
                            "name": format!("{proj}_default"),
                            "external": false
                        }
                    },
                    "services": {
                        "chrono-cd": {
                            "build": {
                                "context": cd_root,
                                "dockerfile": "Dockerfile"
                            },
                            "ports": [{
                                "host_ip": "127.0.0.1",
                                "target": 8080,
                                "published": Value::Null
                            }],
                            "environment": {
                                "CHRONO_CD_KUBE_BACKEND": "fake",
                                "CHRONO_CD_ATLAS_BACKEND": "fake",
                                "NYXID_BASE_URL": "http://fake-idp:9000",
                                "CHRONO_CD_MONGODB_URI": "mongodb://mongo:27017"
                            }
                        },
                        "fake-idp": {
                            "build": {
                                "context": cd_root,
                                "dockerfile": "Dockerfile.fake-idp"
                            },
                            "ports": [{
                                "host_ip": "127.0.0.1",
                                "target": 9000,
                                "published": Value::Null
                            }],
                            "volumes": [{
                                "type": "bind",
                                "source": format!("{cd_root}/dev"),
                                "target": "/seed",
                                "read_only": true
                            }]
                        },
                        "mongo": {
                            "image": mongo_img
                        }
                    }
                });
                if mode == "unknown_compose_key" {
                    model["services"]["chrono-cd"]["external_links"] = json!(["prod-mongo:mongo"]);
                } else if mode == "mongo_healthcheck_external_host" {
                    model["services"]["mongo"]["healthcheck"] = json!({
                        "test": ["CMD", "mongosh", "mongodb://other.invalid:27017", "--quiet", "--eval", "db.hello()"]
                    });
                }
                println!("{model}");
                ExitCode::SUCCESS
            }
            "up" => {
                if let Some(sd) = &state_dir_opt {
                    let _ = fs::write(sd.join("docker_up_ran"), "1\n");
                }
                let fail_env = std::env::var("FAKE_DOCKER_FAIL").unwrap_or_default();
                if fail_env == "up" || fail_env == "both" {
                    eprintln!("failed to solve: base image not found");
                    return ExitCode::from(1);
                }
                if let Ok(ready_path) = std::env::var("FAKE_DOCKER_UP_READY")
                    && !ready_path.is_empty()
                {
                    let _ = fs::write(ready_path, format!("{}\n", std::process::id()));
                    thread::sleep(Duration::from_secs(30));
                }
                ExitCode::SUCCESS
            }
            "port" => {
                if args.last().map(String::as_str) == Some("8080") {
                    println!("127.0.0.1:48080");
                } else {
                    println!("127.0.0.1:49000");
                }
                ExitCode::SUCCESS
            }
            "down" => {
                let fail_env = std::env::var("FAKE_DOCKER_FAIL").unwrap_or_default();
                if fail_env == "down" || fail_env == "both" {
                    eprintln!("Error response from daemon: volume in use");
                    return ExitCode::from(1);
                }
                if let Ok(done_path) = std::env::var("FAKE_DOCKER_DOWN_DONE")
                    && !done_path.is_empty()
                {
                    thread::sleep(Duration::from_millis(100));
                    let _ = fs::write(done_path, format!("down_completed:{proj}\n"));
                }
                ExitCode::SUCCESS
            }
            _ => ExitCode::from(1),
        };
    }
    ExitCode::from(1)
}

fn run_rehearse_curl(cfg: &Value, args: &[String]) -> ExitCode {
    let state_dir = PathBuf::from(cfg["state_dir"].as_str().unwrap_or("."));
    let img = cfg["image"].as_str().unwrap_or("");
    let dig = cfg["digest"].as_str().unwrap_or("");
    let get_file = cfg["get_file"]
        .as_str()
        .map(PathBuf::from)
        .unwrap_or_else(|| state_dir.join("get_seen"));
    let patch_file = cfg["patch_file"]
        .as_str()
        .map(PathBuf::from)
        .unwrap_or_else(|| state_dir.join("patch_seen"));
    let cmode = read_trimmed_if_exists(&state_dir.join("curl_mode"));

    let mut out_path = String::new();
    let mut method = "GET".to_owned();
    let mut url = String::new();
    let mut headers: Vec<String> = Vec::new();
    let mut prev = "";
    for a in args {
        if prev == "--output" {
            out_path.clone_from(a);
        } else if prev == "--request" {
            method.clone_from(a);
        } else if prev == "--header" {
            headers.push(a.clone());
        } else if a.starts_with("http://") {
            url.clone_from(a);
        }
        prev = a.as_str();
    }
    let if_match_opt = headers.iter().find_map(|h| {
        let (k, v) = h.split_once(':')?;
        if k.trim().eq_ignore_ascii_case("If-Match") {
            Some(v.trim())
        } else {
            None
        }
    });

    if url.ends_with("/.well-known/jwks.json") {
        if cmode == "jwks_fail" {
            return ExitCode::from(22);
        }
        println!("{{}}");
        return ExitCode::SUCCESS;
    }
    if url.ends_with("/readyz") {
        if cmode == "ready_exit_fail" {
            println!(r#"{{"status":"ok"}}"#);
            return ExitCode::from(22);
        }
        if cmode == "ready_status_bad" {
            println!(r#"{{"status":"starting"}}"#);
        } else {
            println!(r#"{{"status":"ok"}}"#);
        }
        return ExitCode::SUCCESS;
    }
    if url.ends_with("/dev/token") {
        println!(r#"{{"token":"synthetic-rehearsal-session"}}"#);
        return ExitCode::SUCCESS;
    }

    let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());

    const ACCOUNT_ID: &str = "11111111-1111-4111-8111-111111111111";
    const OTHER_ACCOUNT_ID: &str = "22222222-2222-4222-8222-222222222222";

    if method == "GET" && url.ends_with("/api/v1/account") {
        let can_dep = cmode != "account_cannot_deploy";
        let is_adm = cmode == "account_is_admin";
        let mut body = json!({"can_deploy": can_dep, "is_admin": is_adm});
        if cmode == "account_subject_blank" {
            body["subject"] = json!("   ");
        } else if cmode != "account_subject_missing" {
            body["subject"] = json!(ACCOUNT_ID);
        }
        fs::write(&out_path, body.to_string()).unwrap();
        print!("200");
        return ExitCode::SUCCESS;
    }
    if method == "GET" && url.ends_with("/api/v1/projects/rehearsal/apps/preview/status") {
        let body = if cmode == "status_empty_phase" {
            json!({"phase": "", "services": {"web": {"pods": [{"name": "web-0"}]}}})
        } else if cmode == "status_pods_not_array" {
            json!({"phase": "Running", "services": {"web": {"pods": Value::Null}}})
        } else {
            json!({"phase": "Running", "services": {"web": {"pods": [{"name": "web-0"}]}}})
        };
        fs::write(&out_path, body.to_string()).unwrap();
        print!("200");
        return ExitCode::SUCCESS;
    }
    if method == "GET" && url.ends_with("/api/v1/projects/rehearsal/apps/preview") {
        if !get_file.exists() {
            fs::write(&get_file, "1\n").unwrap();
            let err_code = if cmode == "missing_wrong_error" {
                "internal_error"
            } else {
                "app_not_found"
            };
            fs::write(&out_path, json!({"error": err_code}).to_string()).unwrap();
            print!("404");
        } else {
            let live_gen: u64 = if patch_file.exists() {
                match read_trimmed_if_exists(&patch_file).parse::<u64>() {
                    Ok(g) if g >= 2 => g,
                    _ => 2,
                }
            } else {
                1
            };
            let fgen = if cmode == "final_gen_bad" {
                1
            } else {
                live_gen
            };
            let fowner = if cmode == "final_owner_bad" {
                OTHER_ACCOUNT_ID
            } else if cmode == "owner_wrong_org_in_both" {
                "org:unrelated"
            } else {
                ACCOUNT_ID
            };
            let fproj = if cmode == "final_project_bad" {
                "other"
            } else {
                "rehearsal"
            };
            let fname = if cmode == "final_name_bad" {
                "other"
            } else {
                "preview"
            };
            let bad_img = format!("ghcr.io/chronoai/other@sha256:{}", "b".repeat(64));
            let bad_dig = format!("sha256:{}", "b".repeat(64));
            let fimg = if cmode == "final_image_bad" {
                bad_img.as_str()
            } else {
                img
            };
            let fdig = if cmode == "final_digest_bad" {
                bad_dig.as_str()
            } else {
                dig
            };
            let fhealth = if cmode == "final_health_bad" {
                "/ready"
            } else {
                "/healthz"
            };
            let froutes = if cmode == "final_routes_bad" {
                json!(["/v2"])
            } else {
                json!(["/"])
            };
            let fport = if cmode == "final_port_bad" {
                9090
            } else {
                8080
            };
            let mut body = json!({
                "generation": fgen,
                "project": fproj,
                "name": fname,
                "spec": {
                    "services": {
                        "web": {
                            "image": fimg,
                            "image_digest": fdig,
                            "health_path": fhealth,
                            "routes": froutes,
                            "port": fport
                        }
                    }
                }
            });
            if cmode == "owner_blank_in_both" {
                body["owner"] = json!("   ");
            } else if cmode != "owner_missing_in_both" {
                body["owner"] = json!(fowner);
            }
            fs::write(&out_path, body.to_string()).unwrap();
            print!("200");
        }
        return ExitCode::SUCCESS;
    }
    if method == "PUT" && url.ends_with("/api/v1/projects/rehearsal/apps/preview") {
        if if_match_opt != Some("0") {
            fs::write(&out_path, json!({"error": "stale_generation"}).to_string()).unwrap();
            print!("409");
            return ExitCode::SUCCESS;
        }
        let _ = fs::write(state_dir.join("put_seen"), "1\n");
        let _ = fs::remove_file(&patch_file);
        let cgen = if cmode == "created_gen_bad" { 2 } else { 1 };
        let cproj = if cmode == "created_project_bad" {
            "other"
        } else {
            "rehearsal"
        };
        let cname = if cmode == "created_name_bad" {
            "other"
        } else {
            "preview"
        };
        let mut body = json!({
            "generation": cgen,
            "project": cproj,
            "name": cname
        });
        if cmode == "owner_blank_in_both" {
            body["owner"] = json!("   ");
        } else if cmode == "owner_wrong_org_in_both" {
            body["owner"] = json!("org:unrelated");
        } else if cmode == "created_owner_bad" {
            body["owner"] = json!(OTHER_ACCOUNT_ID);
        } else if cmode != "owner_missing_in_both" && cmode != "created_owner_missing" {
            body["owner"] = json!(ACCOUNT_ID);
        }
        fs::write(&out_path, body.to_string()).unwrap();
        print!("201");
        return ExitCode::SUCCESS;
    }
    if method == "PATCH" && url.ends_with("/api/v1/projects/rehearsal/apps/preview") {
        let current_gen: u64 = if patch_file.exists() {
            match read_trimmed_if_exists(&patch_file).parse::<u64>() {
                Ok(g) if g >= 2 => g,
                _ => 2,
            }
        } else {
            1
        };
        let current_gen_str = current_gen.to_string();
        if if_match_opt == Some(current_gen_str.as_str()) {
            let next_gen = current_gen + 1;
            fs::write(&patch_file, format!("{next_gen}\n")).unwrap();
            let ugen = if cmode == "updated_gen_bad" && current_gen == 1 {
                1
            } else {
                next_gen
            };
            fs::write(&out_path, json!({"generation": ugen}).to_string()).unwrap();
            print!("200");
        } else {
            let serr = if cmode == "stale_wrong_error" {
                "other_conflict"
            } else {
                "stale_generation"
            };
            fs::write(&out_path, json!({"error": serr}).to_string()).unwrap();
            print!("409");
        }
        return ExitCode::SUCCESS;
    }
    ExitCode::from(1)
}

fn run_ci_git(cfg: &Value, args: &[String]) -> ExitCode {
    let s = PathBuf::from(cfg["state_dir"].as_str().unwrap_or("."));
    match args.first().map(String::as_str) {
        Some("fetch") => {
            if s.join("fail_fetch").exists() {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        Some("cat-file") => {
            if let Ok(bytes) = fs::read(s.join("tag_type")) {
                let _ = io::stdout().write_all(&bytes);
            }
            ExitCode::SUCCESS
        }
        Some("rev-parse") => {
            let file = if args.get(1).map(String::as_str) == Some("HEAD") {
                "head_sha"
            } else {
                "tag_commit"
            };
            if let Ok(bytes) = fs::read(s.join(file)) {
                let _ = io::stdout().write_all(&bytes);
            }
            ExitCode::SUCCESS
        }
        Some("merge-base") => {
            if s.join("not_ancestor").exists() {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        _ => ExitCode::from(1),
    }
}

fn run_ci_gh(cfg: &Value, args: &[String]) -> ExitCode {
    let s = PathBuf::from(cfg["state_dir"].as_str().unwrap_or("."));
    let head_sha = cfg["head_sha"].as_str().unwrap_or("");
    let newer_sha = cfg["newer_sha"].as_str().unwrap_or("");
    let joined = format!("{}\n", args.join(" "));

    if cfg["log_calls"].as_bool().unwrap_or(false)
        && let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(s.join("gh_calls.log"))
    {
        let _ = f.write_all(joined.as_bytes());
    }

    let a0 = args.first().map_or("", String::as_str);
    let a1 = args.get(1).map_or("", String::as_str);

    if a0 == "release" && a1 == "create" {
        if s.join("fail_release_create").exists() {
            eprintln!("release creation denied");
            return ExitCode::from(1);
        }
        fs::write(s.join("release_create.args"), joined).unwrap();
        return ExitCode::SUCCESS;
    }
    if a0 == "workflow" && a1 == "run" {
        if s.join("fail_workflow_run").exists() {
            eprintln!("workflow dispatch denied");
            return ExitCode::from(1);
        }
        let mut all_log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(s.join("workflow_run_all.log"))
            .unwrap();
        let _ = writeln!(all_log, "{}", joined.trim());
        fs::write(s.join("workflow_run.args"), joined).unwrap();
        return ExitCode::SUCCESS;
    }
    if a0 == "api" && a1 == "graphql" {
        if s.join("fail_graphql").exists() {
            eprintln!("graphql mutation failed");
            return ExitCode::from(1);
        }
        fs::write(s.join("graphql.args"), joined).unwrap();
        return ExitCode::SUCCESS;
    }
    if a0 == "api" {
        let ep = a1;
        let out_file = if ep.ends_with("/check-runs?per_page=100") {
            s.join("tag_check_runs.json")
        } else if let Some((_, branch)) = ep.split_once("/git/ref/heads/") {
            let safe_branch = branch.replace('/', "_");
            if s.join(format!("not_found_tip_{safe_branch}")).exists() {
                eprintln!("gh: Not Found (HTTP 404)");
                println!(r#"{{"message":"Not Found","status":"404"}}"#);
                return ExitCode::from(1);
            }
            if s.join(format!("error_tip_{safe_branch}")).exists() {
                eprintln!("gh: HTTP 502 Bad Gateway");
                return ExitCode::from(1);
            }
            let branch_marker = s.join(format!("tip_read_once_{safe_branch}"));
            let marker = s.join("tip_read_once");
            let recheck_branch = s.join(format!("recheck_tip_{safe_branch}.json"));
            let recheck = s.join("recheck_tip.json");
            let tip_branch = s.join(format!("tip_{safe_branch}.json"));
            if branch_marker.exists() && recheck_branch.exists() {
                recheck_branch
            } else if marker.exists() && recheck.exists() {
                recheck
            } else {
                let _ = fs::write(&branch_marker, "");
                let _ = fs::write(&marker, "");
                if tip_branch.exists() {
                    tip_branch
                } else {
                    s.join("tip.json")
                }
            }
        } else if ep.contains("/actions/workflows/check.yml/runs") {
            let q_sha = ep
                .split("head_sha=")
                .nth(1)
                .and_then(|rest| rest.split('&').next())
                .unwrap_or("");
            let per_sha_wf = s.join(format!("wf_runs_{q_sha}.json"));
            if !q_sha.is_empty() && per_sha_wf.exists() {
                per_sha_wf
            } else if !head_sha.is_empty()
                && ep.contains(&format!("head_sha={head_sha}"))
                && s.join("head_wf_runs.json").exists()
            {
                s.join("head_wf_runs.json")
            } else if s.join("target_wf_runs.json").exists() {
                s.join("target_wf_runs.json")
            } else {
                s.join("wf_runs.json")
            }
        } else if ep.contains("/check-runs?check_name=check") {
            let c_sha = ep
                .split("/commits/")
                .nth(1)
                .and_then(|rest| rest.split('/').next())
                .unwrap_or("");
            let per_sha_chk = s.join(format!("commit_checks_{c_sha}.json"));
            if !c_sha.is_empty() && per_sha_chk.exists() {
                per_sha_chk
            } else {
                s.join("commit_checks.json")
            }
        } else if ep.contains("/commits/") && ep.ends_with("/pulls") {
            s.join("commit_pulls.json")
        } else if let Some((_, pr_num)) = ep.split_once("/pulls/") {
            if s.join(format!("error_pr_{pr_num}")).exists() {
                eprintln!("gh: HTTP 500 Internal Server Error");
                return ExitCode::from(1);
            }
            let per_pr = s.join(format!("pr_{pr_num}.json"));
            if per_pr.exists() {
                per_pr
            } else {
                let marker = s.join("pr_polled_once");
                let pr_first = s.join("pr_first.json");
                if !marker.exists() && pr_first.exists() {
                    let _ = fs::write(&marker, "");
                    pr_first
                } else {
                    s.join("pr.json")
                }
            }
        } else if !newer_sha.is_empty()
            && ep.ends_with(&format!("/commits/{newer_sha}"))
            && s.join("newer_commit.json").exists()
        {
            s.join("newer_commit.json")
        } else if let Some((_, c_sha)) = ep.rsplit_once("/commits/") {
            let per_sha_commit = s.join(format!("commit_{c_sha}.json"));
            if per_sha_commit.exists() {
                per_sha_commit
            } else {
                s.join("commit.json")
            }
        } else {
            return ExitCode::from(1);
        };
        if let Ok(bytes) = fs::read(out_file) {
            let _ = io::stdout().write_all(&bytes);
        }
        return ExitCode::SUCCESS;
    }
    ExitCode::from(1)
}

fn run_verify_passthrough(cfg: &Value, args: &[String]) -> ExitCode {
    let cwd = std::env::current_dir()
        .and_then(|p| p.canonicalize())
        .expect("canonicalize cwd");
    println!("{}", cwd.display());
    for a in args {
        println!("{a}");
    }
    let code = cfg["exit_code"].as_i64().unwrap_or(0) as u8;
    ExitCode::from(code)
}

fn run_harness_runner(cfg: &Value) -> ExitCode {
    if let Some(pid_path) = cfg["write_pid_and_sleep"].as_str() {
        fs::write(pid_path, format!("{}\n", std::process::id())).unwrap();
        thread::sleep(Duration::from_secs(30));
        return ExitCode::SUCCESS;
    }
    if let Some(marker) = cfg["touch_marker"].as_str() {
        if let Some(parent) = Path::new(marker).parent() {
            let _ = fs::create_dir_all(parent);
        }
        fs::write(marker, "ran\n").unwrap();
    }
    if let Some(dirs) = cfg["mkdirs"].as_array() {
        for d in dirs.iter().filter_map(Value::as_str) {
            fs::create_dir_all(d).unwrap();
        }
    }
    if let Some(copies) = cfg["copies"].as_array() {
        for pair in copies.iter().filter_map(Value::as_array) {
            if let (Some(src), Some(dst)) = (
                pair.first().and_then(Value::as_str),
                pair.get(1).and_then(Value::as_str),
            ) {
                if let Some(parent) = Path::new(dst).parent() {
                    let _ = fs::create_dir_all(parent);
                }
                fs::copy(src, dst).unwrap();
            }
        }
    }
    match cfg["post_action"].as_str() {
        Some("move_head") => {
            let _ = Command::new("git")
                .args([
                    "-c",
                    "user.name=Example",
                    "-c",
                    "user.email=test@example.invalid",
                    "commit",
                    "--allow-empty",
                    "-q",
                    "--no-gpg-sign",
                    "-m",
                    "Moved",
                ])
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        Some("replace_host_inode") => {
            let host_cfg = cfg["host_config_path"]
                .as_str()
                .unwrap_or(".chrono-harness/config.json");
            let bytes = fs::read(host_cfg).unwrap();
            fs::remove_file(host_cfg).unwrap();
            fs::write(host_cfg, bytes).unwrap();
        }
        Some("change_enclosing_checkout") => {
            let _ = Command::new("git")
                .args(["init", "-q", "sub"])
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        _ => {}
    }
    if let Some(line) = cfg["stdout_line"].as_str() {
        println!("{line}");
    }
    let code = cfg["exit_code"].as_i64().unwrap_or(0) as u8;
    ExitCode::from(code)
}

fn run_fake_claude(cfg: &Value, args: &[String]) -> ExitCode {
    if let Some(log_path) = cfg["call_log"].as_str()
        && let Ok(mut f) = OpenOptions::new().create(true).append(true).open(log_path)
    {
        let _ = writeln!(f, "{}", serde_json::to_string(args).unwrap_or_default());
    }
    if let Some(writes) = cfg["workspace_writes"].as_object() {
        for (rel, content_val) in writes {
            if let Some(txt) = content_val.as_str() {
                let p = Path::new(rel);
                if let Some(parent) = p.parent()
                    && !parent.as_os_str().is_empty()
                {
                    let _ = fs::create_dir_all(parent);
                }
                fs::write(p, txt.as_bytes()).unwrap();
            }
        }
    }
    let model = cfg["model"].as_str().unwrap_or("claude-sonnet-5-6");
    println!(
        "{}",
        json!({
            "type": "system",
            "subtype": "init",
            "model": model
        })
    );

    let mut content = Vec::new();
    if let Some(ft) = cfg["first_tool"].as_str()
        && ft != "Skill"
    {
        content.push(json!({
            "type": "tool_use",
            "name": ft,
            "input": {}
        }));
    }
    if let Some(skills) = cfg["selected_skills"].as_array() {
        for sk in skills.iter().filter_map(Value::as_str) {
            content.push(json!({
                "type": "tool_use",
                "name": "Skill",
                "input": { "skill": sk }
            }));
        }
    }
    let final_text = cfg["final_text"].as_str().unwrap_or("completed");
    content.push(json!({
        "type": "text",
        "text": final_text
    }));
    println!(
        "{}",
        json!({
            "type": "assistant",
            "message": { "content": content }
        })
    );

    if !cfg["omit_result"].as_bool().unwrap_or(false) {
        let is_error = cfg["is_error"].as_bool().unwrap_or(false);
        println!(
            "{}",
            json!({
                "type": "result",
                "subtype": if is_error { "error_during_execution" } else { "success" },
                "is_error": is_error,
                "duration_ms": cfg["duration_ms"].as_u64().unwrap_or(120),
                "num_turns": cfg["num_turns"].as_u64().unwrap_or(2),
                "result": final_text,
                "usage": {
                    "input_tokens": cfg["input_tokens"].as_u64().unwrap_or(1000),
                    "cache_read_input_tokens": cfg["cache_read_input_tokens"].as_u64().unwrap_or(250),
                    "cache_creation_input_tokens": cfg["cache_creation_input_tokens"].as_u64().unwrap_or(50),
                    "output_tokens": cfg["output_tokens"].as_u64().unwrap_or(80)
                }
            })
        );
    }
    if let Some(err_txt) = cfg["stderr"].as_str() {
        eprintln!("{err_txt}");
    }
    let code = cfg["exit_code"].as_i64().unwrap_or(0) as u8;
    ExitCode::from(code)
}

fn main() -> ExitCode {
    let _ = (openchrono::VERSION, tempfile::tempdir as fn() -> _);
    let all_args: Vec<String> = std::env::args().collect();
    let args = if all_args.len() > 1 {
        &all_args[1..]
    } else {
        &[]
    };

    if let Some(first) = args.first()
        && first.starts_with("--standin-")
    {
        return run_direct_mode(first, &args[1..]);
    }

    let Ok(exe) = std::env::current_exe() else {
        return ExitCode::SUCCESS;
    };
    let mut cfg_os = exe.into_os_string();
    cfg_os.push(".standin.json");
    let cfg_path = PathBuf::from(cfg_os);
    let Ok(cfg_bytes) = fs::read(&cfg_path) else {
        return ExitCode::SUCCESS;
    };
    let cfg: Value = serde_json::from_slice(&cfg_bytes).expect("valid .standin.json");

    match cfg["kind"].as_str() {
        Some("nyxid_logs_stub") => run_nyxid_logs_stub(args),
        Some("gates_fake_verus") => run_gates_fake_verus(args),
        Some("verus_all_stub") => run_verus_all_stub(args),
        Some("rehearse_docker") => run_rehearse_docker(&cfg, args),
        Some("rehearse_curl") => run_rehearse_curl(&cfg, args),
        Some("ci_git") => run_ci_git(&cfg, args),
        Some("ci_gh") => run_ci_gh(&cfg, args),
        Some("verify_passthrough") => run_verify_passthrough(&cfg, args),
        Some("harness_runner") => run_harness_runner(&cfg),
        Some("fake_claude") => run_fake_claude(&cfg, args),
        _ => ExitCode::SUCCESS,
    }
}
